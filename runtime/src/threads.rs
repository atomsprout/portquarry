use crate::bsd::{Files, SelectWait, SocketWait, EINVAL, ENOMEM, ETIMEDOUT};
use crate::events::EventWait;
use crate::mach::{Mach, Receive, KERN_OPERATION_TIMED_OUT, KERN_TERMINATED, THREAD_PORT};
use crate::vm::Vm;
use pqcpu::cpu::{Cpu, State};
use pqcpu::mem::{Fault, Memory, PAGE_SIZE, PROT_R, PROT_W};
use pqcpu::{state_reg_write, REG_PC_INTERWORK};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

const WORKER_STACK: u32 = 512 * 1024;
const MAX_WORKERS: usize = 512;
const PTHREAD_START_CUSTOM: u32 = 0x01000000;
const OVERCOMMIT: u32 = 0x10000;
const REUSE: u32 = 0x20000;
const NEWSPI: u32 = 0x40000;
const SEQUENCE_MASK: u32 = 0xffffff00;
const SEQUENCE_STEP: u32 = 0x100;
const MUTEX_FIRST_FIT: u32 = 0x80;
const MUTEX_GRANTED: u32 = 0x03;
const MUTEX_PREPOST: u32 = 0x02;
const RW_WRITER_PENDING: u32 = 0x04;
const RW_OVERLAP: u32 = 0x40;
const RW_SAVED_WAITERS: u32 = 0x1c;
const CV_CLEARED: u32 = 0x01;
const CV_PREPOSTED: u32 = 0x02;

fn generation_distance(sequence: u32, previous: u32) -> u32 {
    sequence.wrapping_sub(previous) & SEQUENCE_MASK
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Continue,
    Yield,
    ReturnWorker,
    Terminate,
    WaitSemaphore(SemaphoreWait),
    WaitEvents(EventWait),
    WaitSelect(SelectWait),
    WaitSocket(SocketWait),
    WaitMach(Receive),
    WaitException,
    SleepUntil(Instant),
    WaitLock(u64),
    WaitCondition(u32, ConditionWait),
    WaitMutex {
        address: u32,
        generation: u32,
    },
    WaitRwlock {
        address: u32,
        generation: u32,
        writer: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct SemaphoreWait {
    pub(crate) port: u32,
    pub(crate) deadline: Option<Instant>,
    pub(crate) bsd: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ConditionWait {
    sequence: u32,
    deadline: Option<Instant>,
}

#[derive(Clone, Copy)]
pub(crate) struct Thread {
    pub(crate) id: u32,
    pub(crate) port: u32,
    pub(crate) signal_mask: u32,
    pub(crate) name: [u8; 63],
    pub(crate) background: bool,
    worker_stack: Option<u32>,
}

struct Registration {
    thread_entry: u32,
    worker_entry: u32,
    pthread_size: u32,
}

#[derive(Default)]
struct WorkQueue {
    pending: [VecDeque<(u32, u32)>; 4],
    idle: Vec<(Thread, State)>,
    workers: usize,
}

#[derive(Default)]
struct Mutex {
    prepost: Option<u32>,
    waiters: VecDeque<(u32, Thread, State)>,
}

#[derive(Default)]
struct Condition {
    waiters: Vec<(ConditionWait, Thread, State)>,
    preposted: HashSet<u32>,
}

#[derive(Default)]
struct Rwlock {
    waiters: Vec<(u32, bool, Thread, State)>,
    pending_release: Option<[u32; 3]>,
    last_unlock: Option<u32>,
    reader_generation: Option<u32>,
}

impl Rwlock {
    fn grant(&mut self, release: [u32; 3], ready: &mut VecDeque<(Thread, State)>) -> u32 {
        let [lock, unlock, sequence] = release;
        let span = generation_distance(lock, unlock);
        if span == 0 || span >= 0x8000_0000 {
            return 0;
        }
        let eligible = self
            .waiters
            .iter()
            .filter(|(generation, _, _, _)| {
                (1..=span).contains(&generation_distance(*generation, unlock))
            })
            .count();
        if eligible < (span / SEQUENCE_STEP) as usize {
            if self
                .pending_release
                .is_none_or(|previous| generation_distance(sequence, previous[2]) < 0x8000_0000)
            {
                self.pending_release = Some(release);
                return lock;
            }
            return 0;
        }
        self.pending_release = None;
        self.last_unlock = Some(sequence & SEQUENCE_MASK);
        self.waiters
            .sort_by_key(|(generation, _, _, _)| generation_distance(*generation, unlock));
        let first_writer = self.waiters.iter().position(|(_, writer, _, _)| *writer);
        let granted = first_writer.unwrap_or(self.waiters.len()).max(1);
        let mut result = granted as u32 * SEQUENCE_STEP;
        self.reader_generation = if first_writer.is_none() {
            Some(sequence.wrapping_add(result) & SEQUENCE_MASK)
        } else {
            None
        };
        if first_writer == Some(0) {
            result |= MUTEX_GRANTED;
        }
        if self.waiters[granted..]
            .iter()
            .any(|(_, writer, _, _)| *writer)
        {
            result |= RW_WRITER_PENDING | 1;
        }
        for (_, _, thread, mut state) in self.waiters.drain(..granted) {
            state.r[0] = result;
            state.c = false;
            ready.push_back((thread, state));
        }
        result
    }
}

impl Condition {
    fn state(&self) -> u32 {
        if !self.preposted.is_empty() {
            CV_PREPOSTED
        } else if self.waiters.is_empty() {
            CV_CLEARED
        } else {
            0
        }
    }
}

impl Mutex {
    fn grant(&self, sequence: u32) -> u32 {
        self.waiters
            .iter()
            .map(|(generation, _, _)| *generation)
            .chain([sequence])
            .max_by_key(|generation| generation.wrapping_sub(sequence) & SEQUENCE_MASK)
            .unwrap()
            | MUTEX_GRANTED
    }
}

impl WorkQueue {
    fn can_dispatch(&self) -> bool {
        (!self.idle.is_empty() || self.workers < MAX_WORKERS)
            && self.pending.iter().any(|queue| !queue.is_empty())
    }
}

pub(crate) struct Scheduler {
    pub(crate) current: Thread,
    initial: State,
    next_id: u32,
    registration: Option<Registration>,
    ready: VecDeque<(Thread, State)>,
    semaphores: VecDeque<(SemaphoreWait, Thread, State)>,
    events: VecDeque<(EventWait, Thread, State)>,
    selections: VecDeque<(SelectWait, Thread, State)>,
    sockets: VecDeque<(SocketWait, Thread, State)>,
    mach_waits: VecDeque<(Receive, Thread, State)>,
    exceptions: Vec<Thread>,
    sleeping: VecDeque<(Instant, Thread, State)>,
    file_locks: VecDeque<(u64, Thread, State)>,
    conditions: HashMap<u32, Condition>,
    mutexes: HashMap<u32, Mutex>,
    rwlocks: HashMap<u32, Rwlock>,
    workqueue: Option<WorkQueue>,
}

impl Scheduler {
    /// Where every thread that is not running waits, for a report on a guest that stopped
    /// making progress: thread, kind of wait, pc and lr.
    pub(crate) fn waiting(&self) -> String {
        let mut text = String::new();
        let mut add = |kind: &str, thread: &Thread, state: &State| {
            use std::fmt::Write;
            let _ = write!(text, " {}:{kind}@{:08x}/{:08x}", thread.id, state.r[15], state.r[14]);
        };
        self.ready.iter().for_each(|(thread, state)| add("ready", thread, state));
        self.semaphores.iter().for_each(|(_, thread, state)| add("semaphore", thread, state));
        self.events.iter().for_each(|(_, thread, state)| add("event", thread, state));
        self.selections.iter().for_each(|(_, thread, state)| add("select", thread, state));
        self.sockets.iter().for_each(|(_, thread, state)| add("socket", thread, state));
        for (receive, thread, state) in &self.mach_waits {
            add(&format!("mach port {:#x}", receive.port_name()), thread, state);
        }
        self.sleeping.iter().for_each(|(_, thread, state)| add("sleep", thread, state));
        self.file_locks.iter().for_each(|(_, thread, state)| add("file lock", thread, state));
        for condition in self.conditions.values() {
            condition.waiters.iter().for_each(|(_, thread, state)| add("condition", thread, state));
        }
        for mutex in self.mutexes.values() {
            mutex.waiters.iter().for_each(|(_, thread, state)| add("mutex", thread, state));
        }
        for lock in self.rwlocks.values() {
            lock.waiters.iter().for_each(|(_, _, thread, state)| add("rwlock", thread, state));
        }
        text
    }

    pub(crate) fn new(initial: State) -> Self {
        Self {
            current: Thread {
                id: 1,
                port: THREAD_PORT,
                signal_mask: 0,
                name: [0; 63],
                background: false,
                worker_stack: None,
            },
            initial,
            next_id: 2,
            registration: None,
            ready: VecDeque::new(),
            semaphores: VecDeque::new(),
            events: VecDeque::new(),
            selections: VecDeque::new(),
            sockets: VecDeque::new(),
            mach_waits: VecDeque::new(),
            exceptions: Vec::new(),
            sleeping: VecDeque::new(),
            file_locks: VecDeque::new(),
            conditions: HashMap::new(),
            mutexes: HashMap::new(),
            rwlocks: HashMap::new(),
            workqueue: None,
        }
    }

    pub(crate) fn has_runnable(&self) -> bool {
        !self.ready.is_empty() || self.workqueue.as_ref().is_some_and(WorkQueue::can_dispatch)
    }

    pub(crate) fn prefer_thread(&mut self, port: u32) {
        if let Some(index) = self
            .ready
            .iter()
            .position(|(thread, _)| thread.port == port)
        {
            let thread = self.ready.remove(index).unwrap();
            self.ready.push_front(thread);
        }
    }

    pub(crate) fn yield_to_ready_thread(&mut self, port: u32, cpu: &mut Cpu) {
        if let Some(index) = self.ready.iter().position(|(thread, _)| thread.port == port) {
            let (thread, context) = self.ready.remove(index).unwrap();
            self.ready.push_back((self.current, cpu.st));
            self.resume_thread(cpu, thread, context);
        }
    }

    pub(crate) fn resume_sleeping(&mut self) {
        let now = Instant::now();
        self.sleeping.retain(|(deadline, thread, state)| {
            if *deadline > now {
                return true;
            }
            self.ready.push_back((*thread, *state));
            false
        });
    }

    pub(crate) fn thread_state(&self, port: u32, running: State) -> Option<State> {
        if port == self.current.port {
            return Some(running);
        }
        self.ready
            .iter()
            .map(|(thread, state)| (thread, state))
            .chain(
                self.semaphores
                    .iter()
                    .map(|(_, thread, state)| (thread, state)),
            )
            .chain(self.events.iter().map(|(_, thread, state)| (thread, state)))
            .chain(
                self.selections
                    .iter()
                    .map(|(_, thread, state)| (thread, state)),
            )
            .chain(
                self.sockets
                    .iter()
                    .map(|(_, thread, state)| (thread, state)),
            )
            .chain(
                self.mach_waits
                    .iter()
                    .map(|(_, thread, state)| (thread, state)),
            )
            .chain(
                self.file_locks
                    .iter()
                    .map(|(_, thread, state)| (thread, state)),
            )
            .chain(self.conditions.values().flat_map(|condition| {
                condition
                    .waiters
                    .iter()
                    .map(|(_, thread, state)| (thread, state))
            }))
            .chain(self.mutexes.values().flat_map(|mutex| {
                mutex
                    .waiters
                    .iter()
                    .map(|(_, thread, state)| (thread, state))
            }))
            .chain(self.rwlocks.values().flat_map(|lock| {
                lock.waiters
                    .iter()
                    .map(|(_, _, thread, state)| (thread, state))
            }))
            .chain(
                self.workqueue
                    .iter()
                    .flat_map(|queue| queue.idle.iter().map(|(thread, state)| (thread, state))),
            )
            .chain(
                self.sleeping
                    .iter()
                    .map(|(_, thread, state)| (thread, state)),
            )
            .find_map(|(thread, state)| (thread.port == port).then_some(*state))
    }

    pub(crate) fn earliest_deadline(&self) -> Option<Instant> {
        self.semaphores
            .iter()
            .filter_map(|(wait, _, _)| wait.deadline)
            .chain(self.events.iter().filter_map(|(wait, _, _)| wait.deadline))
            .chain(
                self.selections
                    .iter()
                    .filter_map(|(wait, _, _)| wait.deadline),
            )
            .chain(
                (!self.selections.is_empty()
                    || !self.sockets.is_empty()
                    || self
                        .events
                        .iter()
                        .any(|(event, _, _)| event.watches_descriptors))
                .then(|| Instant::now() + Duration::from_millis(2)),
            )
            .chain(
                self.mach_waits
                    .iter()
                    .filter_map(|(wait, _, _)| wait.deadline),
            )
            .chain(self.conditions.values().flat_map(|condition| {
                condition
                    .waiters
                    .iter()
                    .filter_map(|(wait, _, _)| wait.deadline)
            }))
            .chain(self.sleeping.iter().map(|(deadline, _, _)| *deadline))
            .min()
    }

    pub(crate) fn resume_mach(&mut self, mach: &mut Mach, memory: &mut Memory) {
        self.mach_waits.retain_mut(|(wait, thread, context)| {
            let Some(result) = mach.receive(*wait, memory) else {
                return true;
            };
            context.r[0] = result;
            self.ready.push_back((*thread, *context));
            false
        });
    }

    pub(crate) fn resume_exceptions(&mut self, mach: &mut Mach) -> Option<(Thread, State, Fault)> {
        let mut unhandled = None;
        self.exceptions.retain(|thread| {
            let Some((state, fault)) = mach.finish_exception(thread.port) else {
                return true;
            };
            if let Some(fault) = fault {
                unhandled = Some((*thread, state, fault));
            } else {
                self.ready.push_back((*thread, state));
            }
            false
        });
        unhandled
    }

    pub(crate) fn has_waiters(&self) -> bool {
        !self.semaphores.is_empty()
            || !self.events.is_empty()
            || !self.selections.is_empty()
            || !self.sockets.is_empty()
            || !self.mach_waits.is_empty()
            || !self.exceptions.is_empty()
            || !self.sleeping.is_empty()
            || !self.file_locks.is_empty()
            || self
                .conditions
                .values()
                .any(|condition| !condition.waiters.is_empty())
            || self.mutexes.values().any(|mutex| !mutex.waiters.is_empty())
            || self.rwlocks.values().any(|lock| !lock.waiters.is_empty())
    }

    pub(crate) fn resume_file_locks(&mut self, files: &mut Files) {
        self.file_locks.retain(|(ticket, thread, state)| {
            let Some(result) = files.lock_result(*ticket) else {
                return true;
            };
            let mut state = *state;
            state.c = result.is_err();
            state.r[0] = result.unwrap_or_else(|error| error);
            self.ready.push_back((*thread, state));
            false
        });
    }

    pub(crate) fn resume_conditions(&mut self) {
        let now = Instant::now();
        self.conditions.retain(|_, condition| {
            let mut remaining = condition.waiters.len();
            condition.waiters.retain(|(wait, thread, state)| {
                if wait.deadline.is_none_or(|deadline| now < deadline) {
                    return true;
                }
                remaining -= 1;
                let mut state = *state;
                state.c = true;
                state.r[0] = ETIMEDOUT;
                if remaining == 0 && condition.preposted.is_empty() {
                    state.r[0] |= SEQUENCE_STEP;
                }
                self.ready.push_back((*thread, state));
                false
            });
            condition.state() != CV_CLEARED
        });
    }

    pub(crate) fn resume_events(
        &mut self,
        files: &mut Files,
        memory: &mut Memory,
        mach: &mut Mach,
    ) {
        let now = Instant::now();
        self.events.retain_mut(|(wait, thread, context)| {
            let result = files.poll_queue(memory, mach, wait);
            if result == Ok(0) && !wait.deadline.is_some_and(|deadline| deadline <= now) {
                return true;
            }
            context.c = result.is_err();
            context.r[0] = result.unwrap_or_else(|error| error);
            self.ready.push_back((*thread, *context));
            false
        });
    }

    pub(crate) fn resume_select(&mut self, files: &Files, memory: &mut Memory) {
        self.selections.retain_mut(|(wait, thread, context)| {
            match files.poll_select(memory, wait) {
                Ok(None) => return true,
                Ok(Some(count)) => {
                    context.c = false;
                    context.r[0] = count;
                }
                Err(error) => {
                    context.c = true;
                    context.r[0] = error;
                }
            }
            self.ready.push_back((*thread, *context));
            false
        });
    }

    pub(crate) fn resume_sockets(&mut self, files: &mut Files, memory: &mut Memory) {
        self.sockets.retain_mut(|(wait, thread, context)| {
            let result = match files.poll_socket(memory, wait) {
                Ok(None) => return true,
                Ok(Some(value)) => Ok(value),
                Err(error) => Err(error),
            };
            context.c = result.is_err();
            context.r[0] = result.unwrap_or_else(|error| error);
            self.ready.push_back((*thread, *context));
            false
        });
    }

    pub(crate) fn resume_semaphores(&mut self, mach: &Mach) {
        let now = Instant::now();
        self.semaphores.retain_mut(|(wait, thread, context)| {
            let error = if !mach.has_semaphore(wait.port) {
                if wait.bsd {
                    EINVAL
                } else {
                    KERN_TERMINATED
                }
            } else if wait.deadline.is_some_and(|deadline| deadline <= now) {
                if wait.bsd {
                    ETIMEDOUT
                } else {
                    KERN_OPERATION_TIMED_OUT
                }
            } else {
                return true;
            };
            context.r[0] = error;
            if wait.bsd {
                context.c = true;
            }
            self.ready.push_back((*thread, *context));
            false
        });
    }

    pub(crate) fn signal_semaphore(&mut self, port: u32, target: Option<u32>, all: bool) -> bool {
        let mut signaled = false;
        self.semaphores.retain(|(wait, thread, context)| {
            if (signaled && !all)
                || wait.port != port
                || target.is_some_and(|target| thread.port != target)
            {
                return true;
            }
            self.ready.push_back((*thread, *context));
            signaled = true;
            false
        });
        signaled
    }

    pub(crate) fn register(
        &mut self,
        thread_entry: u32,
        worker_entry: u32,
        pthread_size: u32,
    ) -> Result<u32, u32> {
        if self.registration.is_some() || !(1..=64 * 1024).contains(&pthread_size) {
            return Err(EINVAL);
        }
        self.registration = Some(Registration {
            thread_entry,
            worker_entry,
            pthread_size,
        });
        Ok(0)
    }

    pub(crate) fn psynch_mutex(
        &mut self,
        waiting: bool,
        address: u32,
        lock: u32,
        unlock: u32,
        flags: u32,
    ) -> Result<(u32, Action), u32> {
        if address == 0 || !address.is_multiple_of(4) {
            return Err(EINVAL);
        }
        let lock = lock & SEQUENCE_MASK;
        let unlock = unlock & SEQUENCE_MASK;
        let first_fit = flags & MUTEX_FIRST_FIT != 0;
        let mutex = self.mutexes.entry(address).or_default();
        if waiting {
            if mutex
                .prepost
                .is_some_and(|pending| first_fit || pending == lock)
            {
                mutex.prepost = None;
                let value = mutex.grant(lock);
                if mutex.waiters.is_empty() {
                    self.mutexes.remove(&address);
                }
                return Ok((value, Action::Continue));
            }
            if !first_fit
                && mutex
                    .waiters
                    .iter()
                    .any(|(generation, _, _)| *generation == lock)
            {
                return Err(16); // EBUSY, duplicate waiter in the same generation.
            }
            return Ok((
                0,
                Action::WaitMutex {
                    address,
                    generation: lock,
                },
            ));
        }
        let next = unlock.wrapping_add(SEQUENCE_STEP) & SEQUENCE_MASK;
        if let Some(index) = mutex
            .waiters
            .iter()
            .position(|(generation, _, _)| first_fit || *generation == next)
        {
            let (generation, thread, mut state) = mutex.waiters.remove(index).unwrap();
            state.r[0] = mutex.grant(generation);
            state.c = false;
            self.ready.push_back((thread, state));
            if mutex.waiters.is_empty() && mutex.prepost.is_none() {
                self.mutexes.remove(&address);
            }
            return Ok((0, Action::Continue));
        }
        mutex.prepost = Some(if first_fit { lock } else { next });
        Ok((
            if first_fit { lock | MUTEX_PREPOST } else { 0 },
            Action::Continue,
        ))
    }

    pub(crate) fn psynch_condition(
        &mut self,
        number: u32,
        [address, sequence, _, third, fourth, fifth, sixth]: [u32; 7],
        memory: &Memory,
        stack: u32,
    ) -> Result<(u32, Action), u32> {
        if address == 0 || !address.is_multiple_of(4) {
            return Err(EINVAL);
        }
        let sequence = sequence & SEQUENCE_MASK;
        if number == 305 {
            // The ARM syscall wrapper leaves four more argument words above r4–r6.
            let mut tail = [0; 16];
            if !stack
                .checked_add(28)
                .is_some_and(|p| memory.read_raw(p, &mut tail))
            {
                return Err(crate::bsd::EFAULT);
            }
            let flags = crate::macho::word(&tail, 0);
            let seconds = i64::from_le_bytes(tail[4..12].try_into().unwrap());
            let nanos = crate::macho::word(&tail, 12) & 0x3fffffff;
            if seconds < 0 || nanos >= 1_000_000_000 {
                return Err(EINVAL);
            }
            let timeout = Duration::new(seconds as u64, nanos);
            let deadline = (!timeout.is_zero())
                .then(|| Instant::now().checked_add(timeout).ok_or(EINVAL))
                .transpose()?;
            if fourth != 0 {
                self.psynch_mutex(false, fourth, fifth, sixth, flags)?;
            }
            if let Some(condition) = self.conditions.get_mut(&address) {
                if condition.preposted.remove(&sequence) {
                    let state = if condition.preposted.is_empty() {
                        CV_CLEARED
                    } else {
                        CV_PREPOSTED
                    };
                    if condition.state() == CV_CLEARED {
                        self.conditions.remove(&address);
                    }
                    return Ok((SEQUENCE_STEP | state, Action::Continue));
                }
            }
            return Ok((
                0,
                Action::WaitCondition(address, ConditionWait { sequence, deadline }),
            ));
        }
        if number == 312 {
            if let Some(condition) = self.conditions.get_mut(&address) {
                let last = fifth & SEQUENCE_MASK;
                condition
                    .preposted
                    .retain(|sequence| generation_distance(last, *sequence) >= 0x80000000);
                if condition.state() == CV_CLEARED {
                    self.conditions.remove(&address);
                }
            }
            return Ok((0, Action::Continue));
        }
        let broadcast = number == 303;
        let previous = if broadcast { fourth } else { third } & SEQUENCE_MASK;
        let target = if broadcast { 0 } else { fourth };
        let span = generation_distance(sequence, previous);
        if span >= 0x80000000 || broadcast && span > MAX_WORKERS as u32 * SEQUENCE_STEP {
            return Err(EINVAL);
        }
        let condition = self.conditions.entry(address).or_default();
        let distance = |wait: &ConditionWait| generation_distance(wait.sequence, previous);
        let mut matching: Vec<_> = condition
            .waiters
            .iter()
            .enumerate()
            .filter(|(_, (wait, thread, _))| {
                (1..=span).contains(&distance(wait)) && (target == 0 || target == thread.port)
            })
            .map(|(index, (wait, _, _))| (distance(wait), index))
            .collect();
        matching.sort_unstable();
        if broadcast {
            for step in (SEQUENCE_STEP..=span).step_by(SEQUENCE_STEP as usize) {
                if matching
                    .binary_search_by_key(&step, |&(distance, _)| distance)
                    .is_err()
                {
                    condition
                        .preposted
                        .insert(previous.wrapping_add(step) & SEQUENCE_MASK);
                }
            }
        } else {
            matching.truncate(1);
            if matching.is_empty() && span != 0 && target == 0 {
                condition.preposted.insert(sequence);
            }
        }
        for &(_, index) in &matching {
            let (_, thread, mut state) = condition.waiters[index];
            state.c = false;
            state.r[0] = 0;
            self.ready.push_back((thread, state));
        }
        let count = matching.len() as u32;
        matching.sort_unstable_by_key(|&(_, index)| index);
        for (_, index) in matching.into_iter().rev() {
            condition.waiters.remove(index);
        }
        let state = condition.state();
        if state == CV_CLEARED {
            self.conditions.remove(&address);
        }
        Ok(((count * SEQUENCE_STEP) | state, Action::Continue))
    }

    pub(crate) fn psynch_rwlock(
        &mut self,
        number: u32,
        address: u32,
        generation: u32,
        unlock: u32,
        sequence: u32,
    ) -> Result<(u32, Action), u32> {
        if address == 0 || !address.is_multiple_of(4) || generation & 0x38 != 0 {
            return Err(EINVAL);
        }
        let lock = self.rwlocks.entry(address).or_default();
        if number == 308 {
            let value = if lock
                .last_unlock
                .is_some_and(|last| generation_distance(unlock, last) >= 0x8000_0000)
            {
                0
            } else {
                lock.grant([generation, unlock, sequence], &mut self.ready)
            };
            return Ok((value, Action::Continue));
        }
        let writer = number == 307;
        if !writer && generation & RW_WRITER_PENDING == 0 && sequence & RW_SAVED_WAITERS == 0 {
            if let Some(reader) = lock
                .reader_generation
                .filter(|&reader| generation_distance(reader, sequence) < 0x8000_0000)
            {
                lock.reader_generation = Some(reader.wrapping_add(SEQUENCE_STEP) & SEQUENCE_MASK);
                return Ok((SEQUENCE_STEP | RW_OVERLAP, Action::Continue));
            }
        }
        Ok((
            0,
            Action::WaitRwlock {
                address,
                generation: generation & SEQUENCE_MASK,
                writer,
            },
        ))
    }

    pub(crate) fn open_workqueue(&mut self) -> Result<u32, u32> {
        if self
            .registration
            .as_ref()
            .is_none_or(|value| value.worker_entry == 0)
        {
            return Err(EINVAL);
        }
        self.workqueue.get_or_insert_with(WorkQueue::default);
        Ok(0)
    }

    pub(crate) fn workqueue_operation(
        &mut self,
        operation: u32,
        item: u32,
        count: u32,
        priority: u32,
    ) -> Result<Action, u32> {
        if operation == 0x10 {
            return Ok(Action::Continue); // WQOPS_QUEUE_NEWSPISUPP can precede workq_open.
        }
        let queue = self.workqueue.as_mut().ok_or(EINVAL)?;
        if operation == 4 && self.current.worker_stack.is_some() {
            return Ok(Action::ReturnWorker);
        }
        let category = (priority & !OVERCOMMIT) as usize;
        let pending = queue.pending.get_mut(category).ok_or(EINVAL)?;
        match operation {
            1 if item != 0 => pending.push_back((item, 0)),
            0x20 if item == 0 && (1..=MAX_WORKERS as u32).contains(&count) => {
                pending.extend(std::iter::repeat_n((0, priority | NEWSPI), count as usize));
            }
            _ => return Err(EINVAL),
        }
        Ok(Action::Yield)
    }

    pub(crate) fn create_thread(
        &mut self,
        machine: &mut Cpu,
        vm: &mut Vm,
        mach: &mut Mach,
        [function, argument, size, custom_pthread, flags]: [u32; 5],
    ) -> Result<(u32, u32), u32> {
        let registration = self.registration.as_ref().ok_or(EINVAL)?;
        let entry = registration.thread_entry;
        if entry == 0 || function == 0 {
            return Err(EINVAL);
        }
        let (stack, pthread) = if flags & PTHREAD_START_CUSTOM != 0 {
            if size < 32 || custom_pthread == 0 {
                return Err(EINVAL);
            }
            (size, custom_pthread)
        } else {
            if size < PAGE_SIZE {
                return Err(EINVAL);
            }
            let base = reserve_stack(&mut machine.mem, vm, size, registration.pthread_size)?;
            (base + size, base + size)
        };
        let thread = self.allocate_thread(mach, None)?;
        let context = thread_start(
            self.initial,
            entry,
            stack,
            [pthread, thread.port, function, argument, size, flags],
            false,
        );
        self.ready.push_back((thread, context));
        Ok((pthread, thread.port))
    }

    pub(crate) fn switch(
        &mut self,
        action: Action,
        cpu: &mut Cpu,
        vm: &mut Vm,
        mach: &mut Mach,
    ) -> Result<bool, u32> {
        match action {
            Action::Continue => return Ok(true),
            Action::Yield => self.ready.push_back((self.current, cpu.st)),
            Action::ReturnWorker => self
                .workqueue
                .as_mut()
                .unwrap()
                .idle
                .push((self.current, cpu.st)),
            Action::Terminate => {
                if self.current.worker_stack.is_some() {
                    self.workqueue.as_mut().unwrap().workers -= 1;
                }
            }
            Action::WaitSemaphore(wait) => self.semaphores.push_back((wait, self.current, cpu.st)),
            Action::WaitEvents(wait) => self.events.push_back((wait, self.current, cpu.st)),
            Action::WaitSelect(wait) => self.selections.push_back((wait, self.current, cpu.st)),
            Action::WaitSocket(wait) => self.sockets.push_back((wait, self.current, cpu.st)),
            Action::WaitMach(wait) => self.mach_waits.push_back((wait, self.current, cpu.st)),
            Action::WaitException => self.exceptions.push(self.current),
            Action::SleepUntil(deadline) => {
                self.sleeping.push_back((deadline, self.current, cpu.st))
            }
            Action::WaitLock(ticket) => self.file_locks.push_back((ticket, self.current, cpu.st)),
            Action::WaitCondition(address, wait) => self
                .conditions
                .entry(address)
                .or_default()
                .waiters
                .push((wait, self.current, cpu.st)),
            Action::WaitMutex {
                address,
                generation,
            } => self.mutexes.entry(address).or_default().waiters.push_back((
                generation,
                self.current,
                cpu.st,
            )),
            Action::WaitRwlock {
                address,
                generation,
                writer,
            } => {
                let lock = self.rwlocks.entry(address).or_default();
                lock.waiters
                    .push((generation, writer, self.current, cpu.st));
                if let Some(release) = lock.pending_release {
                    lock.grant(release, &mut self.ready);
                }
            }
        }
        // Returning a worker can immediately make another pending job runnable.
        self.dispatch(cpu, vm, mach)
    }

    pub(crate) fn dispatch(
        &mut self,
        cpu: &mut Cpu,
        vm: &mut Vm,
        mach: &mut Mach,
    ) -> Result<bool, u32> {
        let next = self
            .take_worker(cpu, vm, mach)?
            .or_else(|| self.ready.pop_front());
        let Some((thread, context)) = next else {
            return Ok(false);
        };
        self.resume_thread(cpu, thread, context);
        Ok(true)
    }

    fn resume_thread(&mut self, cpu: &mut Cpu, thread: Thread, mut context: State) {
        if self.current.id != thread.id {
            context.excl_valid = false;
        }
        self.current = thread;
        cpu.st = context;
    }

    fn allocate_thread(
        &mut self,
        mach: &mut Mach,
        worker_stack: Option<u32>,
    ) -> Result<Thread, u32> {
        let id = self.next_id;
        let next = id.checked_add(1).ok_or(ENOMEM)?;
        let port = mach.new_thread_port().ok_or(ENOMEM)?;
        self.next_id = next;
        Ok(Thread {
            id,
            port,
            signal_mask: 0,
            name: [0; 63],
            background: false,
            worker_stack,
        })
    }

    fn take_worker(
        &mut self,
        cpu: &mut Cpu,
        vm: &mut Vm,
        mach: &mut Mach,
    ) -> Result<Option<(Thread, State)>, u32> {
        let Some(queue) = self.workqueue.as_mut().filter(|value| value.can_dispatch()) else {
            return Ok(None);
        };
        let registration = self.registration.as_ref().unwrap();
        let (entry, pthread_size) = (registration.worker_entry, registration.pthread_size);
        let priority = queue
            .pending
            .iter()
            .position(|priority| !priority.is_empty())
            .unwrap();
        let reused = !queue.idle.is_empty();
        let (thread, state) = if let Some(idle) = queue.idle.pop() {
            idle
        } else {
            let stack = reserve_stack(&mut cpu.mem, vm, WORKER_STACK, pthread_size)?;
            let thread = self.allocate_thread(mach, Some(stack))?;
            self.workqueue.as_mut().unwrap().workers += 1;
            (thread, self.initial)
        };
        let (item, flags) = self.workqueue.as_mut().unwrap().pending[priority]
            .pop_front()
            .unwrap();
        let stack = thread.worker_stack.unwrap();
        let pthread = stack + WORKER_STACK;
        let flags = if flags == 0 {
            u32::from(reused)
        } else {
            flags | if reused { REUSE } else { 0 }
        };
        let state = thread_start(
            state,
            entry,
            pthread,
            [pthread, thread.port, stack, item, flags, 0],
            reused,
        );
        Ok(Some((thread, state)))
    }
}

fn reserve_stack(
    memory: &mut Memory,
    vm: &mut Vm,
    size: u32,
    pthread_size: u32,
) -> Result<u32, u32> {
    let total = size.checked_add(PAGE_SIZE + pthread_size).ok_or(ENOMEM)?;
    let guard = vm.allocate(memory, total, (PROT_R | PROT_W) as u32)?;
    let protected = memory.protect(guard, u64::from(PAGE_SIZE), 0);
    debug_assert!(protected);
    Ok(guard + PAGE_SIZE)
}

fn thread_start(
    mut state: State,
    entry: u32,
    stack: u32,
    registers: [u32; 6],
    reuse_tls: bool,
) -> State {
    if !reuse_tls {
        state.tls_ro = 0;
    }
    state.it = 0;
    state.excl_valid = false;
    state.r[..registers.len()].copy_from_slice(&registers);
    state.r[13] = (stack - 16) & !15;
    state.r[14] = 0;
    state_reg_write(&mut state, REG_PC_INTERWORK, u64::from(entry));
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rwlock_releases_waiting_readers_before_the_next_writer() {
        let cpu = Cpu::new();
        let mut scheduler = Scheduler::new(cpu.st);
        let address = 0x1000;
        let first = scheduler.current;
        let second = Thread { id: 2, ..first };
        let lock = scheduler.rwlocks.entry(address).or_default();
        lock.waiters
            .extend([(0x100, false, first, cpu.st), (0x200, true, second, cpu.st)]);
        assert!(matches!(
            scheduler.psynch_rwlock(308, address, 0x200, 0, 0x100),
            Ok((0x105, Action::Continue))
        ));
        let (thread, state) = scheduler.ready.pop_front().unwrap();
        assert_eq!(thread.id, first.id);
        assert_eq!(state.r[0], 0x105);
        assert_eq!(scheduler.rwlocks[&address].waiters.len(), 1);
        assert!(matches!(
            scheduler.psynch_rwlock(308, address, 0x200, 0, 0x200),
            Ok((0, Action::Continue))
        ));
        assert!(matches!(
            scheduler.psynch_rwlock(308, address, 0x200, 0x100, 0x200),
            Ok((0x103, Action::Continue))
        ));
        let (thread, state) = scheduler.ready.pop_front().unwrap();
        assert_eq!(thread.id, second.id);
        assert_eq!(state.r[0], 0x103);
    }

    #[test]
    fn condition_signal_preserves_generation_and_wait_timeout() {
        let mut cpu = Cpu::new();
        let mut vm = Vm::default();
        let mut mach = Mach::new(true);
        let mut scheduler = Scheduler::new(cpu.st);
        let page = 0x1000;
        assert!(cpu.mem.map(page, 0x1000, 3));
        let condition = page + 256;
        let args = [condition, SEQUENCE_STEP, 0, 0, 0, 0, 0];
        assert!(matches!(
            scheduler.psynch_condition(304, args, &cpu.mem, page),
            Ok((CV_PREPOSTED, Action::Continue))
        ));
        assert!(matches!(
            scheduler.psynch_condition(305, args, &cpu.mem, page),
            Ok((0x101, Action::Continue))
        ));
        assert!(cpu.mem.write_raw(page + 40, &1u32.to_le_bytes()));
        let (_, wait) = scheduler
            .psynch_condition(305, args, &cpu.mem, page)
            .unwrap();
        assert!(!scheduler
            .switch(wait, &mut cpu, &mut vm, &mut mach)
            .unwrap());
        assert!(scheduler.earliest_deadline().is_some());
        scheduler.resume_conditions();
        assert!(scheduler.dispatch(&mut cpu, &mut vm, &mut mach).unwrap());
        assert_eq!(cpu.st.r[0], ETIMEDOUT | SEQUENCE_STEP);
        assert!(cpu.st.c);
    }
}
