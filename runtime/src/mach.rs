use crate::macho::word;
use crate::notify::{self, Notify};
use crate::vm::{Vm, MEMORY_SIZE};
use pqcpu::cpu::State;
use pqcpu::mem::Memory;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod configd;
mod sc_helper;
pub(crate) mod distnote;
mod exception;
mod lsd;
mod media_server;
mod accounts;
mod locationd;
mod installation;
mod hid_events;
mod iokit;
pub(crate) mod keychain;
mod local;
mod memory_entry;
mod photos;
mod plist15;
mod port_notifications;
mod search;
pub(crate) mod bridge;
mod springboard_services;
mod status_bar;
mod tcc;
mod trust;
mod web_bookmarks;
mod wifi;
mod workspace;
mod xpc;
pub(crate) use hid_events::Sensor;
pub(crate) use photos::PhotoRelay;
pub(crate) use tcc::ASSETSD;
pub(crate) use workspace::Launch as WorkspaceLaunch;

const HOST_PORT: u32 = 0x103;
const TASK_PORT: u32 = 0x10b;
pub(crate) const THREAD_PORT: u32 = 0x10f;
const BOOTSTRAP_PORT: u32 = 0x113;
const SYSTEM_CLOCK_PORT: u32 = 0x117;
const CALENDAR_CLOCK_PORT: u32 = 0x11b;
const IO_MASTER_PORT: u32 = 0x11f;
const NOTIFY_PORT: u32 = 0x123;
const HOST_INFO: u32 = 200;
const HOST_STATISTICS: u32 = 216;
const HOST_GET_IO_MASTER: u32 = 205;
const HOST_GET_CLOCK_SERVICE: u32 = 206;
const TASK_THREADS: u32 = 3402;
const MACH_PORTS_LOOKUP: u32 = 3404;
const MACH_PORT_REQUEST_NOTIFICATION: u32 = 3213;
const TASK_GET_SPECIAL_PORT: u32 = 3409;
const TASK_GET_EXCEPTION_PORTS: u32 = 3414;
const SEMAPHORE_CREATE: u32 = 3418;
const SEMAPHORE_DESTROY: u32 = 3419;
const HEADER_SIZE: usize = 24;
const MAX_MESSAGE: u32 = 1024 * 1024;
const QUEUE_LIMIT: usize = 5;
pub(crate) const NDR: [u8; 8] = [0, 0, 0, 0, 1, 0, 0, 0];
const KERN_INVALID_ADDRESS: u32 = 1;
const KERN_RESOURCE_SHORTAGE: u32 = 6;
pub(crate) const KERN_INVALID_ARGUMENT: u32 = 4;
const KERN_INVALID_NAME: u32 = 15;
pub(crate) const KERN_NOT_WAITING: u32 = 24;
pub(crate) const KERN_TERMINATED: u32 = 37;
pub(crate) const KERN_OPERATION_TIMED_OUT: u32 = 49;
pub(crate) const KERN_INVALID_VALUE: u32 = 18;

const SEND: u32 = 1;
pub(crate) const RECEIVE: u32 = 2;
const RECEIVE_LARGE: u32 = 4;
const SEND_TIMEOUT: u32 = 0x10;
const SEND_NOTIFY: u32 = 0x80;
const RECEIVE_TIMEOUT: u32 = 0x100;
const SEND_INVALID_DATA: u32 = 0x10000002;
const SEND_INVALID_DEST: u32 = 0x10000003;
pub(crate) const SEND_TIMED_OUT: u32 = 0x10000004;
const RECEIVE_INVALID_NAME: u32 = 0x10004002;
const RECEIVE_TIMED_OUT: u32 = 0x10004003;
const RECEIVE_TOO_LARGE: u32 = 0x10004004;
const RECEIVE_INVALID_DATA: u32 = 0x10004008;
const RECEIVE_INVALID_TRAILER: u32 = 0x1000400f;
pub(crate) const EVENT_RECEIVE_OPTIONS: u32 = RECEIVE | RECEIVE_LARGE | 0xff000000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Receive {
    address: u32,
    capacity: u32,
    name: u32,
    options: u32,
    pub(crate) deadline: Option<Instant>,
}

impl Receive {
    pub(crate) fn port_name(&self) -> u32 {
        self.name
    }
}

pub(crate) enum MessageResult {
    Complete(u32),
    Pending(Receive),
    /// The destination's queue is full. XNU blocks the sender until the receiver makes room or
    /// the send timeout passes, so the caller runs the whole call again later.
    SendFull { timeout: Option<Duration> },
}

struct ReceivePort {
    messages: VecDeque<QueuedMessage>,
    queue_limit: usize,
    sequence: u32,
    context: u64,
    made_sends: u32,
}

struct QueuedMessage {
    arrival: u64,
    bytes: Vec<u8>,
    sender_pid: Option<u32>,
}

impl ReceivePort {
    fn new() -> Self {
        Self {
            messages: VecDeque::new(),
            queue_limit: QUEUE_LIMIT,
            sequence: 0,
            context: 0,
            made_sends: 0,
        }
    }

    fn dequeue(&mut self) {
        self.messages.pop_front();
        self.sequence = self.sequence.wrapping_add(1);
    }
}

pub(crate) struct Mach {
    started: Instant,
    /// Layer tree commits bring the guest's next vsync forward; `PQ_COMMIT_VSYNC=0` turns it off.
    commit_vsync: bool,
    next_port: u32,
    replies: HashMap<u32, ReceivePort>,
    port_sets: HashMap<u32, BTreeSet<u32>>,
    next_message: u64,
    send_rights: HashMap<u32, u32>,
    send_once: HashMap<u32, u32>,
    dead_names: HashMap<u32, u32>,
    semaphores: HashMap<u32, u32>,
    threads: BTreeSet<u32>,
    bad_access_ports: HashMap<u32, (u32, u32)>,
    exceptions: HashMap<u32, exception::Exception>,
    wide_context: bool,
    notify: Notify,
    pub(crate) keychain: keychain::Keychain,
    configd: configd::Configd,
    sc_helper: sc_helper::ScHelper,
    services: HashMap<Vec<u8>, u32>,
    owned_prefix: Option<Vec<u8>>,
    timers: BTreeMap<u32, Option<u64>>,
    iokit: iokit::IoKit,
    springboard_services: Option<springboard_services::SpringBoardServices>,
    status_bar: Option<status_bar::StatusBar>,
    clock: status_bar::Clock,
    battery: crate::battery::HostBattery,
    wifi: wifi::Wifi,
    hid_events: hid_events::HidEvents,
    port_notifications: port_notifications::Requests,
    installation: Option<installation::Installation>,
    privacy: Option<tcc::Privacy>,
    trust_port: Option<u32>,
    lsd_port: Option<u32>,
    lsd_store: Option<Vec<u8>>,
    web_bookmarks: Option<web_bookmarks::WebBookmarks>,
    search: Option<search::Search>,
    locationd: Option<locationd::Locationd>,
    accounts: Option<accounts::Accounts>,
    media_server: Option<media_server::MediaServer>,
    distnote: Option<distnote::Distnote>,
    workspace: Option<workspace::Workspace>,
    photo_proxy: Option<photos::PhotoProxy>,
    memory_entries: HashMap<u32, memory_entry::MemoryEntry>,
    pub(crate) pid: u32,
}

impl Mach {
    pub(crate) fn new(wide_context: bool) -> Self {
        Self {
            started: Instant::now(),
            commit_vsync: std::env::var_os("PQ_COMMIT_VSYNC").is_none_or(|value| value != "0"),
            next_port: 0x203,
            replies: HashMap::new(),
            port_sets: HashMap::new(),
            next_message: 0,
            send_rights: [
                TASK_PORT,
                HOST_PORT,
                THREAD_PORT,
                BOOTSTRAP_PORT,
                IO_MASTER_PORT,
                NOTIFY_PORT,
            ]
            .into_iter()
            .map(|port| (port, 1))
            .collect(),
            send_once: HashMap::new(),
            dead_names: HashMap::new(),
            semaphores: HashMap::new(),
            threads: BTreeSet::from([THREAD_PORT]),
            bad_access_ports: HashMap::new(),
            exceptions: HashMap::new(),
            wide_context,
            notify: Notify::new(),
            keychain: keychain::Keychain::default(),
            configd: configd::Configd::default(),
            sc_helper: sc_helper::ScHelper::default(),
            services: [(notify::SERVICE.to_vec(), NOTIFY_PORT)].into(),
            owned_prefix: None,
            timers: BTreeMap::new(),
            iokit: iokit::IoKit::default(),
            springboard_services: None,
            status_bar: None,
            clock: status_bar::Clock::default(),
            battery: Default::default(),
            wifi: wifi::Wifi::default(),
            hid_events: hid_events::HidEvents::default(),
            port_notifications: port_notifications::Requests::default(),
            installation: None,
            privacy: None,
            trust_port: None,
            lsd_port: None,
            lsd_store: None,
            web_bookmarks: None,
            search: None,
            locationd: None,
            accounts: None,
            media_server: None,
            distnote: None,
            workspace: None,
            photo_proxy: None,
            memory_entries: HashMap::new(),
            pid: crate::process::PID,
        }
    }

    pub(crate) fn trap(
        &mut self,
        number: i32,
        registers: &[u32; 16],
        memory: &mut Memory,
        current_thread: u32,
        vm: &mut Vm,
    ) -> Option<u32> {
        Some(match number {
            -15..=-10 if registers[0] != TASK_PORT => KERN_INVALID_ARGUMENT,
            -10 => vm.mach_allocate(
                memory,
                registers[1],
                wide_word(registers[2], registers[3]),
                registers[4],
                true,
            ),
            -11 => vm.mach_allocate(
                memory,
                registers[1],
                u64::from(registers[2]),
                registers[3],
                false,
            ),
            -12 => vm.mach_deallocate(
                memory,
                wide_word(registers[1], registers[2]),
                wide_word(registers[3], registers[4]),
            ),
            -13 => vm.mach_deallocate(memory, u64::from(registers[1]), u64::from(registers[2])),
            -14 if registers[5] > 1 => KERN_INVALID_ARGUMENT,
            -14 if registers[2] != 0 || registers[4] != 0 => KERN_INVALID_ADDRESS,
            -14 => vm.mach_protect(
                memory,
                u64::from(registers[1]),
                u64::from(registers[3]),
                registers[5] != 0,
                registers[6],
            ),
            -15 if registers[3] > 1 => KERN_INVALID_ARGUMENT,
            -15 => vm.mach_protect(
                memory,
                u64::from(registers[1]),
                u64::from(registers[2]),
                registers[3] != 0,
                registers[4],
            ),
            -16 => {
                let [task, right, output] = registers[..3].try_into().unwrap();
                if task != TASK_PORT || !matches!(right, 1 | 3) {
                    KERN_INVALID_ARGUMENT
                } else if let Some(port) = self.allocate_name() {
                    if !memory.write_raw(output, &port.to_le_bytes()) {
                        KERN_INVALID_ADDRESS
                    } else {
                        if right == 1 {
                            self.replies.insert(port, ReceivePort::new());
                        } else {
                            self.port_sets.insert(port, BTreeSet::new());
                        }
                        0
                    }
                } else {
                    KERN_RESOURCE_SHORTAGE
                }
            }
            -17 if registers[0] == TASK_PORT => self.destroy_port(registers[1], false),
            -17 => KERN_INVALID_ARGUMENT,
            -18 => self.deallocate_send(registers[0], registers[1]),
            -19 => self.change_port_refs(
                registers[0],
                registers[1],
                registers[2],
                registers[3] as i32,
            ),
            -20 if registers[0] == TASK_PORT => self.move_member(registers[1], registers[2]),
            -22 | -23 if registers[0] == TASK_PORT => {
                self.change_membership(registers[1], registers[2], number == -22)
            }
            -20 | -22 | -23 => KERN_INVALID_ARGUMENT,
            -21 => {
                let [task, name, port, disposition] = registers[..4].try_into().unwrap();
                if task != TASK_PORT
                    || name != port
                    || disposition != 20
                    || !self.replies.contains_key(&port)
                {
                    KERN_INVALID_ARGUMENT
                } else {
                    self.make_send(port);
                    0
                }
            }
            -26 => self.allocate_receive().unwrap_or(0),
            -27 => self.issue_send(current_thread),
            -28 => self.issue_send(TASK_PORT),
            -29 => self.issue_send(HOST_PORT),
            -89 => {
                let timebase = [1, 0, 0, 0, 1, 0, 0, 0];
                if memory.write_raw(registers[0], &timebase) {
                    0
                } else {
                    1
                } // KERN_INVALID_ADDRESS
            }
            -94..=-91 => self.timer(number, registers[0], registers[1], registers[2], memory),
            _ => return None,
        })
    }

    pub(crate) fn monotonic_ticks(&self) -> u64 {
        self.started.elapsed().as_nanos() as u64
    }

    pub(crate) fn timer_deadline(&self) -> Option<Instant> {
        self.timers
            .values()
            .filter_map(|&time| time)
            .min()
            .and_then(|time| self.started.checked_add(Duration::from_nanos(time)))
    }

    pub(crate) fn expire_timers(&mut self) {
        if self.timers.is_empty() {
            return;
        }
        let now = self.monotonic_ticks();
        let mut ready = Vec::new();
        for (&name, deadline) in &mut self.timers {
            if deadline.is_some_and(|deadline| deadline <= now) {
                *deadline = None;
                ready.push(name);
            }
        }
        for name in ready {
            let mut message: Vec<_> = [17u32 << 8, 48, 0, name, 0, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            message.resize(48, 0);
            // Each timer can have one outstanding kernel message, even at the queue limit.
            if !self.replies[&name]
                .messages
                .iter()
                .any(|queued| queued.bytes == message)
            {
                self.enqueue(name, message);
            }
        }
    }

    fn timer(&mut self, trap: i32, name: u32, low: u32, high: u32, memory: &mut Memory) -> u32 {
        if trap == -91 {
            let Some(name) = self.allocate_receive() else {
                return 0;
            };
            self.timers.insert(name, None);
            return name;
        }
        let Some(timer) = self.timers.get_mut(&name) else {
            return if self.replies.contains_key(&name) {
                KERN_INVALID_ARGUMENT
            } else {
                KERN_INVALID_NAME
            };
        };
        match trap {
            -92 => self.destroy_port(name, false),
            -93 => {
                let deadline = wide_word(low, high);
                if self
                    .started
                    .checked_add(Duration::from_nanos(deadline))
                    .is_none()
                {
                    return KERN_INVALID_ARGUMENT;
                }
                *timer = Some(deadline);
                0
            }
            -94 => {
                let previous = timer.take().unwrap_or_default();
                if low != 0 && !memory.write_raw(low, &previous.to_le_bytes()) {
                    5
                } else {
                    0
                }
            }
            _ => unreachable!(),
        }
    }

    fn allocate_receive(&mut self) -> Option<u32> {
        let port = self.allocate_name()?;
        self.replies.insert(port, ReceivePort::new());
        Some(port)
    }

    fn move_member(&mut self, name: u32, group: u32) -> u32 {
        if !self.replies.contains_key(&name) || (group != 0 && !self.port_sets.contains_key(&group))
        {
            return KERN_INVALID_ARGUMENT;
        }
        for group in self.port_sets.values_mut() {
            group.remove(&name);
        }
        if group != 0 {
            self.port_sets.get_mut(&group).unwrap().insert(name);
        }
        0
    }

    fn change_membership(&mut self, name: u32, group: u32, joining: bool) -> u32 {
        let Some(group) = self.port_sets.get_mut(&group) else {
            return 17;
        }; // KERN_INVALID_RIGHT.
        if !self.replies.contains_key(&name) {
            return 20;
        } // KERN_INVALID_CAPABILITY.
        if joining {
            if group.insert(name) {
                0
            } else {
                11
            } // KERN_ALREADY_IN_SET.
        } else if group.remove(&name) {
            0
        } else {
            12
        } // KERN_NOT_IN_SET.
    }

    fn destroy_port(&mut self, name: u32, keep_refs: bool) -> u32 {
        if self.port_sets.remove(&name).is_some() {
            return 0;
        }
        if self.dead_names.remove(&name).is_some() {
            self.port_notifications_retire(name, false);
            return 0;
        }
        if self.memory_entries.remove(&name).is_some() {
            self.send_rights.remove(&name);
            self.port_notifications_retire(name, false);
            return 0;
        }
        if self.replies.remove(&name).is_none() {
            return if self.send_rights.contains_key(&name) {
                17
            } else {
                KERN_INVALID_NAME
            };
        }
        if let Some(rights) = self.send_rights.remove(&name).filter(|_| keep_refs) {
            self.dead_names.insert(name, rights);
        }
        self.port_notifications_retire(name, keep_refs);
        self.send_once.retain(|_, receiver| *receiver != name);
        self.timers.remove(&name);
        for group in self.port_sets.values_mut() {
            group.remove(&name);
        }
        self.notify.remove_port(name);
        self.iokit.remove_destination(name);
        if let Some(installation) = &mut self.installation {
            installation.remove_port(name);
        }
        if let Some(privacy) = &mut self.privacy {
            privacy.remove_port(name);
        }
        if let Some(bookmarks) = &mut self.web_bookmarks {
            bookmarks.remove_port(name);
        }
        if let Some(search) = &mut self.search {
            search.remove_port(name);
        }
        if let Some(locationd) = &mut self.locationd {
            locationd.remove_port(name);
        }
        if let Some(accounts) = &mut self.accounts {
            accounts.remove_port(name);
        }
        if let Some(media) = &mut self.media_server {
            media.remove_port(name);
        }
        if let Some(distnote) = &mut self.distnote {
            distnote.remove_port(name);
        }
        if let Some(workspace) = &mut self.workspace {
            for (alias, reply) in workspace.remove_port(name) {
                self.send_once.remove(&alias);
                if reply != name {
                    self.destroy_port(reply, false);
                }
            }
        }
        if let Some(photos) = &mut self.photo_proxy {
            photos.remove_port(name);
        }
        for port in self.services.values_mut().filter(|port| **port == name) {
            *port = 0;
        }
        0
    }

    fn enqueue(&mut self, port: u32, bytes: Vec<u8>) {
        self.enqueue_from(port, bytes, true);
    }

    fn enqueue_guest(&mut self, port: u32, bytes: Vec<u8>) {
        self.enqueue_from(port, bytes, false);
    }

    fn enqueue_from(&mut self, port: u32, bytes: Vec<u8>, kernel: bool) {
        let arrival = self.next_message;
        self.next_message = self.next_message.wrapping_add(1);
        self.replies
            .get_mut(&port)
            .unwrap()
            .messages
            .push_back(QueuedMessage {
                arrival,
                bytes,
                sender_pid: (!kernel).then_some(self.pid),
            });
    }

    pub(crate) fn declare_services(
        &mut self,
        services: impl IntoIterator<Item = Vec<u8>>,
        owned_prefix: Option<Vec<u8>>,
    ) {
        for service in services {
            self.declare_service(service);
        }
        self.owned_prefix = owned_prefix;
    }

    /// The IDs of the messages nobody has received yet, by service, for a report on a guest
    /// that stopped making progress.
    pub(crate) fn unread(&self) -> String {
        let mut text = String::new();
        for (name, port) in &self.services {
            let Some(queue) = self.replies.get(port).filter(|queue| !queue.messages.is_empty()) else {
                continue;
            };
            use std::fmt::Write;
            let _ = write!(text, " {} ({port:#x}):", String::from_utf8_lossy(name));
            for message in queue.messages.iter().take(8) {
                let _ = write!(text, " {}", word(&message.bytes, 20));
            }
        }
        text
    }

    pub(crate) fn declare_service(&mut self, name: Vec<u8>) {
        self.services.entry(name).or_default();
    }

    pub(crate) fn reserve_service_port(&mut self, name: &[u8]) -> Option<()> {
        let port = self.allocate_receive()?;
        self.services.insert(name.to_vec(), port);
        Some(())
    }

    pub(crate) fn service_is_active(&self, name: &[u8]) -> bool {
        self.services.get(name).is_some_and(|&port| port != 0)
    }

    pub(crate) fn service_is_listening(&self, name: &[u8]) -> bool {
        self.services
            .get(name)
            .is_some_and(|port| self.replies.contains_key(port))
    }

    pub(crate) fn request_guest_service(
        &mut self,
        name: &[u8],
        message: u32,
        memory: &mut Memory,
        vm: &mut Vm,
    ) -> Result<Option<u32>, u32> {
        let Some(&service) = self
            .services
            .get(name)
            .filter(|port| self.replies.contains_key(port))
        else {
            return Ok(None);
        };
        let receiver = self.allocate_receive().ok_or(KERN_RESOURCE_SHORTAGE)?;
        self.issue_send(service);
        let packet: Vec<_> = [0x1513, HEADER_SIZE as u32, service, receiver, 0, message]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        self.send_local(&packet, memory, vm)?;
        Ok(Some(receiver))
    }

    pub(crate) fn take_service_reply(&mut self, receiver: u32) -> Option<Vec<u8>> {
        let message = self.replies.get_mut(&receiver)?.messages.pop_front()?;
        self.destroy_port(receiver, false);
        Some(message.bytes)
    }

    pub(crate) fn connect_guest_xpc(
        &mut self,
        name: &[u8],
        memory: &mut Memory,
        vm: &mut Vm,
    ) -> Result<Option<(u32, u32)>, u32> {
        let Some(&listener) = self
            .services
            .get(name)
            .filter(|port| self.replies.contains_key(port))
        else {
            return Ok(None);
        };
        let request = self.allocate_receive().ok_or(KERN_RESOURCE_SHORTAGE)?;
        let Some(events) = self.allocate_receive() else {
            self.destroy_port(request, false);
            return Err(KERN_RESOURCE_SHORTAGE);
        };
        self.issue_send(listener);
        self.issue_send(request);
        let packet: Vec<_> = [
            0x80000013,
            52,
            listener,
            0,
            0,
            xpc::CONNECT,
            2,
            request,
            0,
            16 << 16,
            events,
            0,
            20 << 16,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        if let Err(error) = self.send_local(&packet, memory, vm) {
            self.destroy_port(request, false);
            self.destroy_port(events, false);
            return Err(error);
        }
        Ok(Some((request, events)))
    }

    pub(crate) fn send_guest_xpc_plist(
        &mut self,
        receiver: u32,
        value: &plist::Value,
        memory: &mut Memory,
        vm: &mut Vm,
    ) -> Result<(), u32> {
        let encoded = plist15::encode(value).map_err(|_| SEND_INVALID_DATA)?;
        let body = installation::xpc_message(&encoded)?;
        let mut packet: Vec<_> = [
            0x13,
            (HEADER_SIZE + body.len()) as u32,
            receiver,
            0,
            0,
            xpc::MESSAGE,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        packet.extend(body);
        self.send_local(&packet, memory, vm)
    }

    pub(crate) fn uses_ios6_input(&self) -> bool {
        self.wide_context
    }

    fn input_destination(&self) -> Option<u32> {
        let name = if self.wide_context {
            b"PurpleSystemAppPort".as_slice()
        } else {
            b"PurpleSystemEventPort"
        };
        self.services
            .get(name)
            .copied()
            .filter(|port| self.replies.contains_key(port))
    }

    pub(crate) fn input_queue_empty(&self) -> bool {
        self.input_destination()
            .is_some_and(|port| self.replies[&port].messages.is_empty())
    }

    pub(crate) fn input_queue_idle(&self) -> bool {
        self.input_destination()
            .is_none_or(|port| self.replies[&port].messages.is_empty())
    }

    pub(crate) fn post_input(&mut self, event: &[u8]) -> bool {
        let Some(port) = self.input_destination() else {
            return false;
        };
        let queue = &self.replies[&port];
        if queue.messages.len() >= queue.queue_limit {
            return false;
        }
        let mut message: Vec<_> = [
            17u32 << 8,
            (HEADER_SIZE + event.len()) as u32,
            0,
            port,
            0,
            123,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        message.extend(event);
        self.enqueue_guest(port, message);
        true
    }

    pub(crate) fn wake_run_loop(&mut self, port: u32) {
        if self.replies.get(&port).is_some_and(|queue| queue.messages.is_empty()) {
            // CFRunLoopWakeUp sends an empty, id-zero message to the run loop's wake port.
            let packet = [17u32 << 8, HEADER_SIZE as u32, 0, port, 0, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            self.enqueue_guest(port, packet);
        }
    }

    pub(crate) fn new_thread_port(&mut self) -> Option<u32> {
        let port = self.allocate_name()?;
        self.threads.insert(port);
        Some(self.issue_send(port))
    }

    fn allocate_name(&mut self) -> Option<u32> {
        let port = self.next_port;
        self.next_port = port.checked_add(4)?;
        Some(port)
    }

    pub(crate) fn release_thread_send(&mut self, port: u32) {
        self.threads.remove(&port);
        self.bad_access_ports.remove(&port);
        self.deallocate_send(TASK_PORT, port);
    }

    pub(crate) fn new_semaphore(&mut self, initial: u32) -> Option<u32> {
        let port = self.allocate_name()?;
        self.semaphores.insert(port, initial);
        Some(self.issue_send(port))
    }

    pub(crate) fn has_semaphore(&self, port: u32) -> bool {
        self.semaphores.contains_key(&port)
    }

    pub(crate) fn has_send(&self, port: u32) -> bool {
        self.send_rights.contains_key(&port)
    }

    pub(crate) fn semaphore_acquire(&mut self, port: u32) -> Option<bool> {
        self.semaphores.get_mut(&port).map(|count| {
            let available = *count != 0;
            *count -= u32::from(available);
            available
        })
    }

    pub(crate) fn semaphore_give(&mut self, port: u32) {
        if let Some(count) = self.semaphores.get_mut(&port) {
            *count = count.saturating_add(1);
        }
    }

    fn issue_send(&mut self, port: u32) -> u32 {
        let rights = self.send_rights.entry(port).or_default();
        *rights = rights.saturating_add(1);
        port
    }

    fn make_send(&mut self, port: u32) {
        if let Some(receiver) = self.replies.get_mut(&port) {
            receiver.made_sends = receiver.made_sends.saturating_add(1);
        }
        self.issue_send(port);
    }

    fn deallocate_send(&mut self, task: u32, port: u32) -> u32 {
        if task == TASK_PORT && self.send_once.remove(&port).is_some() {
            return 0;
        }
        let right = if self.dead_names.contains_key(&port) {
            4
        } else {
            0
        };
        self.change_port_refs(task, port, right, -1)
    }

    fn change_port_refs(&mut self, task: u32, port: u32, right: u32, delta: i32) -> u32 {
        if task != TASK_PORT {
            return KERN_INVALID_ARGUMENT;
        }
        let table = match right {
            0 => &mut self.send_rights,
            4 => &mut self.dead_names,
            1 | 3 if matches!(delta, 0 | -1) => {
                let exists = if right == 1 {
                    self.replies.contains_key(&port)
                } else {
                    self.port_sets.contains_key(&port)
                };
                if !exists {
                    return KERN_INVALID_NAME;
                }
                return if delta == 0 {
                    0
                } else {
                    self.destroy_port(port, right == 1)
                };
            }
            _ => return KERN_INVALID_ARGUMENT,
        };
        let Some(rights) = table.get_mut(&port) else {
            return KERN_INVALID_NAME;
        };
        let Some(remaining) = rights.checked_add_signed(delta) else {
            return KERN_INVALID_NAME;
        };
        if remaining == 0 {
            table.remove(&port);
            if right == 0 {
                self.memory_entries.remove(&port);
                self.iokit.release(port);
                self.wifi.release(port);
                self.configd.release(port);
                self.sc_helper.release(port);
                self.notify_no_senders(port);
            }
        } else {
            *rights = remaining;
        }
        0
    }

    pub(crate) fn message(
        &mut self,
        [address, options, send_size, capacity, name, timeout]: [u32; 6],
        memory: &mut Memory,
        vm: &mut Vm,
        thread_state: impl Fn(u32) -> Option<State>,
    ) -> MessageResult {
        if options
            & !(SEND
                | RECEIVE
                | RECEIVE_LARGE
                | SEND_TIMEOUT
                | SEND_NOTIFY
                | RECEIVE_TIMEOUT
                | 0x0f000000)
            != 0
            || options & (SEND | RECEIVE) == 0
        {
            return MessageResult::Complete(if options & SEND != 0 {
                SEND_INVALID_DATA
            } else {
                RECEIVE_INVALID_DATA
            });
        }
        if options & SEND != 0 {
            if !(HEADER_SIZE as u32..=MAX_MESSAGE).contains(&send_size) || send_size % 4 != 0 {
                return MessageResult::Complete(SEND_INVALID_DATA);
            }
            let mut request = vec![0; send_size as usize];
            if !memory.read_raw(address, &mut request) {
                return MessageResult::Complete(SEND_INVALID_DATA);
            }
            if let Err(error) = self.send(&request, memory, vm, thread_state) {
                let waits = options & SEND_TIMEOUT == 0 || timeout != 0;
                if error == SEND_TIMED_OUT && waits && self.destination_full(&request) {
                    return MessageResult::SendFull {
                        timeout: (options & SEND_TIMEOUT != 0)
                            .then(|| Duration::from_millis(u64::from(timeout))),
                    };
                }
                return MessageResult::Complete(error);
            }
        }
        if options & RECEIVE == 0 {
            return MessageResult::Complete(0);
        }
        let deadline = (options & RECEIVE_TIMEOUT != 0)
            .then(|| Instant::now() + Duration::from_millis(u64::from(timeout)));
        let request = Receive {
            address,
            capacity,
            name,
            options,
            deadline,
        };
        match self.receive(request, memory) {
            Some(status) => MessageResult::Complete(status),
            None => MessageResult::Pending(request),
        }
    }

    /// Whether a message goes to a guest port whose queue is at its limit. Send-once rights are
    /// exempt from the limit, as in XNU.
    fn destination_full(&self, request: &[u8]) -> bool {
        let remote = word(request, 8);
        matches!(word(request, 0) as u8, 17 | 19)
            && self.send_rights.contains_key(&remote)
            && self.replies.get(&remote).is_some_and(|port| port.messages.len() >= port.queue_limit)
    }

    pub(crate) fn has_port_set(&self, name: u32) -> bool {
        self.port_sets.contains_key(&name)
    }

    pub(crate) fn port_set_event(&self, name: u32) -> Option<(u64, u32)> {
        self.port_sets
            .get(&name)?
            .iter()
            .filter_map(|&port| Some((self.replies.get(&port)?.messages.front()?.arrival, port)))
            .min()
    }

    pub(crate) fn receive_event(
        &mut self,
        (name, member): (u32, u32),
        (address, capacity): (u32, u32),
        options: u32,
        memory: &mut Memory,
    ) -> (u32, u32) {
        let size = self
            .replies
            .get(&member)
            .and_then(|port| port.messages.front())
            .map_or(0, |message| message.bytes.len() as u32);
        let request = Receive {
            address,
            capacity,
            name,
            options,
            deadline: Some(Instant::now()),
        };
        let status = self.receive(request, memory).unwrap_or(RECEIVE_TIMED_OUT);
        let size = if matches!(status, 0 | RECEIVE_TOO_LARGE) {
            size
        } else {
            0
        };
        (status, size)
    }

    pub(crate) fn receive(&mut self, request: Receive, memory: &mut Memory) -> Option<u32> {
        let Receive {
            address,
            capacity,
            name,
            options,
            deadline,
        } = request;
        let trailer_words = match options >> 24 {
            0 => 2,
            1 => 3,
            2 => 5,
            3 => 13,
            4 => 15,
            7 | 8 => 17,
            _ => return Some(RECEIVE_INVALID_TRAILER),
        };
        let receive_port = if self.has_port_set(name) {
            self.port_set_event(name).map(|(_, port)| port)
        } else if self.replies.contains_key(&name) {
            Some(name)
        } else {
            return Some(RECEIVE_INVALID_NAME);
        };
        let Some((port_name, port)) =
            receive_port.and_then(|name| self.replies.get_mut(&name).map(|port| (name, port)))
        else {
            return deadline
                .filter(|deadline| *deadline <= Instant::now())
                .map(|_| RECEIVE_TIMED_OUT);
        };
        let Some(message) = port.messages.front() else {
            return deadline
                .filter(|deadline| *deadline <= Instant::now())
                .map(|_| RECEIVE_TIMED_OUT);
        };
        let reply = &message.bytes;
        let aligned = reply.len().next_multiple_of(4);
        let trailer_size = trailer_words * 4;
        if (capacity as usize) < aligned + trailer_size {
            let size = word(reply, 4).to_le_bytes();
            if options & RECEIVE_LARGE == 0 {
                port.dequeue();
                self.notify_send_possible(port_name);
            }
            if capacity >= 8
                && !address
                    .checked_add(4)
                    .is_some_and(|pointer| memory.write_raw(pointer, &size))
            {
                return Some(RECEIVE_INVALID_DATA);
            }
            return Some(RECEIVE_TOO_LARGE);
        }
        let mut trailer = [0u32; 17];
        trailer[1] = trailer_size as u32; // MACH_MSG_TRAILER_FORMAT_0.
        trailer[2] = port.sequence;
        if let Some(pid) = message.sender_pid {
            trailer[3..10].fill(501); // Effective, real and audit identities of the mobile guest.
            trailer[10] = pid;
        } else {
            trailer[4] = 1; // Kernel security token.
        }
        trailer[13] = port.context as u32;
        trailer[14] = (port.context >> 32) as u32;
        let mut packet = Vec::with_capacity(aligned + trailer_size);
        packet.extend(reply);
        packet.resize(aligned, 0);
        packet.extend(
            trailer[..trailer_words]
                .iter()
                .flat_map(|word| word.to_le_bytes()),
        );
        if !memory.write_raw(address, &packet) {
            return Some(RECEIVE_INVALID_DATA);
        }
        port.dequeue();
        self.notify_send_possible(port_name);
        Some(0)
    }

    fn send(
        &mut self,
        request: &[u8],
        memory: &mut Memory,
        vm: &mut Vm,
        thread_state: impl Fn(u32) -> Option<State>,
    ) -> Result<(), u32> {
        let destination = word(request, 8);
        if word(request, 20) == 40002 {
            self.display_commit();
        }
        if self.lsd_port.is_some() && self.lsd_port == Some(destination) {
            return self.lsd_message(destination, request, memory, vm);
        }
        if self.trust_port == Some(destination) {
            return self.trust_message(destination, request, memory, vm);
        }
        if self.springboard_services.as_ref().is_some_and(|services| services.owns(destination)) {
            return self.springboard_services_message(destination, request);
        }
        if self.web_bookmarks.as_ref().is_some_and(|service| service.owns(destination)) {
            return self.web_bookmarks_message(destination, request);
        }
        if self.search.as_ref().is_some_and(|service| service.owns(destination)) {
            return self.search_message(destination, request);
        }
        if self.distnote.as_ref().is_some_and(|service| service.owns(destination)) {
            return self.distnote_message(destination, request);
        }
        if self.accounts.as_ref().is_some_and(|service| service.owns(destination)) {
            return self.accounts_message(destination, request);
        }
        if self.media_server.as_ref().is_some_and(|service| service.owns(destination)) {
            return self.media_server_message(destination, request, memory, vm);
        }
        if self.locationd.as_ref().is_some_and(|service| service.owns(destination)) {
            return self.locationd_message(destination, request);
        }
        if self
            .photo_proxy
            .as_ref()
            .is_some_and(|proxy| proxy.owns(destination))
        {
            return self.photo_proxy_message(destination, request, memory, vm);
        }
        if self
            .workspace
            .as_ref()
            .is_some_and(|workspace| workspace.owns(destination))
        {
            return self.workspace_message(destination, request);
        }
        if self
            .privacy
            .as_ref()
            .is_some_and(|privacy| privacy.owns(destination))
        {
            return self.privacy_message(destination, request);
        }
        if self
            .installation
            .as_ref()
            .is_some_and(|installation| installation.owns(destination))
        {
            return self.installation_message(destination, request, memory, vm);
        }
        if self.replies.contains_key(&destination) || self.send_once.contains_key(&destination) {
            return self.send_local(request, memory, vm);
        }
        if !self.send_rights.contains_key(&destination) {
            return Err(SEND_INVALID_DEST);
        }
        let message_id = word(request, 20);
        if self.iokit.is_oneway(destination, message_id) {
            return self.backboard_oneway(destination, request);
        }
        let route = (destination, message_id);
        let request_bits = word(request, 0);
        if self.hid_events.owns(destination) && word(request, 12) == 0 {
            return self.hid_oneway(message_id, request_bits, &request[HEADER_SIZE..]);
        }
        if self.wifi.owns(destination) && word(request, 12) == 0 {
            return self.wifi_oneway(
                destination,
                message_id,
                request_bits,
                &request[HEADER_SIZE..],
                memory,
            );
        }
        let expected_bits = if route == (TASK_PORT, SEMAPHORE_DESTROY)
            || route == (BOOTSTRAP_PORT, 403)
            || destination == TASK_PORT
                && matches!(
                    message_id,
                    MACH_PORT_REQUEST_NOTIFICATION | 3413 | 3415 | 3812 | 3814 | 3825 | 3826 | 4811 | 4813
                )
            || message_id == 3613 && self.threads.contains(&destination)
            || destination == NOTIFY_PORT && request_bits & 0x80000000 != 0
            || self.iokit.expects_complex(destination, message_id)
            || self.wifi.expects_complex(destination, message_id)
            || self.configd.expects_complex(destination, message_id)
            || self.sc_helper.expects_complex(destination, message_id)
            || self.hid_events.expects_complex(destination, message_id)
        {
            0x80001513
        } else {
            0x1513
        };
        if request_bits != expected_bits {
            return Err(SEND_INVALID_DATA);
        }
        let reply_port = word(request, 12);
        let queue = self.replies.get(&reply_port).ok_or(SEND_INVALID_DATA)?;
        if queue.messages.len() >= queue.queue_limit {
            return Err(SEND_TIMED_OUT);
        }
        let body = &request[HEADER_SIZE..];
        let mut reply = vec![0; HEADER_SIZE];
        let mut reply_bits = 18u32 << 8;
        if route == (HOST_PORT, HOST_INFO) || route == (HOST_PORT, HOST_STATISTICS) {
            if body.len() != 16 {
                return Err(SEND_INVALID_DATA);
            }
            reply.extend(NDR);
            let words: &[u32] = match (route.1, word(body, 8)) {
                (HOST_INFO, 1) => &[1, 1, MEMORY_SIZE, 12, 9, 0, 1, 1, 1, 1, MEMORY_SIZE, 0],
                (HOST_INFO, 5) => &[80, 64, 52, 31, 0, 0, 0, 127],
                // HOST_VM_INFO, in pages: free, active, inactive, wired, then counters. Games
                // read it to choose texture quality, or stop when it fails; a third of the
                // iPhone 4's 512 MB is free.
                (HOST_STATISTICS, 2) => &[MEMORY_SIZE / 4096 / 3, MEMORY_SIZE / 4096 / 3, MEMORY_SIZE / 4096 / 6, MEMORY_SIZE / 4096 / 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                // HOST_CPU_LOAD_INFO: user, system, idle and nice ticks.
                (HOST_STATISTICS, 3) => &[1000, 500, 8500, 0],
                _ => &[],
            };
            if body[..8] != NDR || words.is_empty() {
                reply.extend(4u32.to_le_bytes()); // KERN_INVALID_ARGUMENT
            } else {
                let count = word(body, 12).min(words.len() as u32);
                reply.extend(0u32.to_le_bytes());
                reply.extend(count.to_le_bytes());
                for word in &words[..count as usize] {
                    reply.extend(word.to_le_bytes());
                }
            }
        } else if route == (HOST_PORT, HOST_GET_IO_MASTER) {
            if !body.is_empty() {
                return Err(SEND_INVALID_DATA);
            }
            self.issue_send(IO_MASTER_PORT);
            reply_bits |= 0x80000000;
            append_port(&mut reply, IO_MASTER_PORT, 17);
        } else if self.sc_helper.owns(destination) {
            reply.extend(self.sc_helper_request(destination, message_id, body, memory)?);
            reply_bits |= 0x80000000;
        } else if self.configd.owns(destination) {
            let (complex, payload) =
                self.configd_request(destination, message_id, body, memory, vm)?;
            if complex {
                reply_bits |= 0x80000000;
            }
            reply.extend(payload);
        } else if self.hid_events.owns(destination) {
            let (complex, payload) = self.hid_request(destination, message_id, body, memory, vm)?;
            if complex {
                reply_bits |= 0x80000000;
            }
            reply.extend(payload);
        } else if self.wifi.owns(destination) {
            let (complex, payload) =
                self.wifi_request(destination, message_id, body, memory, vm)?;
            if complex {
                reply_bits |= 0x80000000;
            }
            reply.extend(payload);
        } else if destination == IO_MASTER_PORT || self.iokit.owns(destination) {
            let (complex, payload) =
                self.iokit_request(destination, message_id, body, memory, vm)?;
            if complex {
                reply_bits |= 0x80000000;
            }
            reply.extend(payload);
        } else if message_id == 1000
            && matches!(destination, SYSTEM_CLOCK_PORT | CALENDAR_CLOCK_PORT)
        {
            if !body.is_empty() {
                return Err(SEND_INVALID_DATA);
            }
            let ticks = if destination == SYSTEM_CLOCK_PORT {
                Duration::from_nanos(self.monotonic_ticks())
            } else {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
            };
            reply.extend(NDR);
            reply.extend(0u32.to_le_bytes());
            reply.extend((ticks.as_secs() as u32).to_le_bytes());
            reply.extend(ticks.subsec_nanos().to_le_bytes());
        } else if matches!(
            (destination, message_id),
            (HOST_PORT, HOST_GET_CLOCK_SERVICE) | (TASK_PORT, TASK_GET_SPECIAL_PORT)
        ) {
            if body.len() != 12 {
                return Err(SEND_INVALID_DATA);
            }
            let port = match (destination, word(body, 8)) {
                (TASK_PORT, 4) => Some(BOOTSTRAP_PORT),
                (HOST_PORT, 0) => Some(SYSTEM_CLOCK_PORT),
                (HOST_PORT, 1) => Some(CALENDAR_CLOCK_PORT),
                _ => None,
            };
            if let Some(port) = port.filter(|_| body[..8] == NDR) {
                self.issue_send(port);
                reply_bits |= 0x80000000;
                append_port(&mut reply, port, 17);
            } else {
                reply.extend(NDR);
                reply.extend(4u32.to_le_bytes());
            }
        } else if route == (TASK_PORT, MACH_PORT_REQUEST_NOTIFICATION) {
            match self.request_port_notification(body)? {
                Ok(previous) => {
                    reply_bits |= 0x80000000;
                    append_port(&mut reply, previous, 18);
                }
                Err(status) => {
                    reply.extend(NDR);
                    reply.extend(status.to_le_bytes());
                }
            }
        } else if route == (BOOTSTRAP_PORT, 416)
            && body.len() == 24
            && body[..8] == NDR
            && word(body, 8) == 0
            && word(body, 12) == 5
        {
            // vproc_swap_integer(VPROC_GSK_IS_MANAGED): this guest has no launchd job.
            reply.extend(NDR);
            reply.extend(0u32.to_le_bytes());
            reply.extend(0u64.to_le_bytes());
        } else if destination == BOOTSTRAP_PORT && (402..=404).contains(&message_id) {
            let (complex, body) = self.bootstrap(message_id, body).ok_or(SEND_INVALID_DATA)?;
            if complex {
                reply_bits |= 0x80000000;
            }
            reply.extend(body);
        } else if destination == NOTIFY_PORT {
            let result = self
                .notify
                .request(message_id, body, memory, |port| {
                    self.replies.contains_key(&port)
                })
                .ok_or(SEND_INVALID_DATA)?;
            for (port, token) in result.posts {
                self.post_notification(port, token);
            }
            reply.extend(result.body);
        } else if route == (TASK_PORT, 3825) {
            match self.make_memory_entry(body, memory).ok_or(SEND_INVALID_DATA)? {
                Ok((port, size)) => {
                    reply_bits |= 0x80000000;
                    append_port(&mut reply, port, 17);
                    reply.extend(NDR);
                    reply.extend(size.to_le_bytes());
                }
                Err(status) => {
                    reply.extend(NDR);
                    reply.extend(status.to_le_bytes());
                }
            }
        } else if destination == TASK_PORT && matches!(message_id, 3812 | 3826 | 4811) {
            reply.extend(NDR);
            match vm_map(self, message_id, body, memory, vm).ok_or(SEND_INVALID_DATA)? {
                Ok(address) => {
                    reply.extend(0u32.to_le_bytes());
                    reply.extend(address.to_le_bytes());
                    if message_id == 4811 {
                        reply.extend(0u32.to_le_bytes());
                    }
                }
                Err(status) => reply.extend(status.to_le_bytes()),
            }
        } else if destination == TASK_PORT && matches!(message_id, TASK_THREADS | MACH_PORTS_LOOKUP)
        {
            if !body.is_empty() {
                return Err(SEND_INVALID_DATA);
            }
            reply_bits |= 0x80000000;
            let names: Vec<_> = if message_id == TASK_THREADS {
                self.threads.iter().copied().collect()
            } else {
                vec![0; 3]
            };
            let count = names.len() as u32;
            let address = if count == 0 {
                0
            } else {
                vm.allocate(memory, count * 4, 3)
                    .map_err(|_| SEND_TIMED_OUT)?
            };
            let words: Vec<_> = names.iter().flat_map(|name| name.to_le_bytes()).collect();
            if !memory.write_raw(address, &words) {
                return Err(SEND_INVALID_DATA);
            }
            for name in names.into_iter().filter(|&name| name != 0) {
                self.issue_send(name);
            }
            reply.extend(1u32.to_le_bytes());
            reply.extend(address.to_le_bytes());
            reply.extend(count.to_le_bytes());
            reply.extend([1, 1, 17, 2]);
            reply.extend(NDR);
            reply.extend(count.to_le_bytes());
        } else if self.threads.contains(&destination) && matches!(message_id, 3601 | 3603) {
            if body.len() != 16 {
                return Err(SEND_INVALID_DATA);
            }
            reply.extend(NDR);
            let exception = self.exceptions.get(&destination);
            let flavor = word(body, 8);
            let count = word(body, 12);
            let general = if body[..8] == NDR && flavor == 1 && count >= 17 {
                exception
                    .map(|exception| exception.state)
                    .or_else(|| thread_state(destination))
            } else {
                None
            };
            if let Some(state) = general {
                reply.extend(0u32.to_le_bytes());
                reply.extend(17u32.to_le_bytes());
                reply.extend(
                    state
                        .r
                        .into_iter()
                        .chain([state.cpsr()])
                        .flat_map(u32::to_le_bytes),
                );
            } else if let Some(state) = self
                .exception_state(destination)
                .filter(|_| body[..8] == NDR && flavor == 3 && count >= 3)
            {
                reply.extend(0u32.to_le_bytes());
                reply.extend(3u32.to_le_bytes());
                reply.extend(state.into_iter().flat_map(u32::to_le_bytes));
            } else {
                reply.extend(KERN_INVALID_ARGUMENT.to_le_bytes());
            }
        } else if self.threads.contains(&destination) && message_id == 3604 {
            reply.extend(NDR);
            let status = match self.exceptions.get_mut(&destination) {
                Some(exception)
                    if body.len() == 84 && body[..8] == NDR
                        && word(body, 8) == 1 && word(body, 12) == 17 =>
                {
                    for (i, register) in exception.state.r.iter_mut().enumerate() {
                        *register = word(body, 16 + i * 4);
                    }
                    exception.state.set_cpsr(word(body, 80));
                    exception.state.r[15] &= if exception.state.thumb { !1 } else { !3 };
                    0
                }
                _ => KERN_INVALID_ARGUMENT,
            };
            reply.extend(status.to_le_bytes());
        } else if self.threads.contains(&destination) && message_id == 3613 {
            if body.len() != 36 {
                return Err(SEND_INVALID_DATA);
            }
            reply.extend(NDR);
            reply.extend(self.set_bad_access_port(destination, body).to_le_bytes());
        } else if self.threads.contains(&destination) && message_id == 3614 {
            if body.len() != 12 || body[..8] != NDR {
                return Err(SEND_INVALID_DATA);
            }
            reply_bits |= 0x80000000;
            self.get_bad_access_port(destination, word(body, 8), &mut reply);
        } else if route == (TASK_PORT, 3413) {
            // Crash reporters register task-wide handlers. Only thread-local delivery is emulated.
            if body.len() != 36 {
                return Err(SEND_INVALID_DATA);
            }
            reply.extend(NDR);
            reply.extend(0u32.to_le_bytes());
        } else if route == (TASK_PORT, TASK_GET_EXCEPTION_PORTS) || route == (TASK_PORT, 3415) {
            // task_swap_exception_ports sets like the call above and returns the old handlers
            // the way task_get_exception_ports does: there are none.
            if body.len() != if message_id == 3415 { 36 } else { 12 } {
                return Err(SEND_INVALID_DATA);
            }
            reply_bits |= 0x80000000;
            reply.extend(32u32.to_le_bytes());
            for _ in 0..32 {
                reply.extend([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 17, 0]);
            }
            reply.extend(NDR);
            reply.extend(0u32.to_le_bytes());
        } else if destination == TASK_PORT && matches!(message_id, 3814 | 4813) {
            let wide = message_id == 4813;
            let result = vm_remap(wide, body, memory, vm).ok_or(SEND_INVALID_DATA)?;
            reply.extend(NDR);
            match result {
                Ok([address, protection, maximum]) => {
                    reply.extend(0u32.to_le_bytes());
                    if wide {
                        reply.extend(u64::from(address).to_le_bytes());
                    } else {
                        reply.extend(address.to_le_bytes());
                    }
                    reply.extend(protection.to_le_bytes());
                    reply.extend(maximum.to_le_bytes());
                }
                Err(code) => reply.extend(code.to_le_bytes()),
            }
        } else if route == (TASK_PORT, 3800) {
            if body.len() != 20 {
                return Err(SEND_INVALID_DATA);
            }
            let count = match word(body, 12) {
                9 => 9u32,
                10 => 8u32,
                _ => 0,
            };
            if body[..8] != NDR || count == 0 || word(body, 16) < count {
                reply.extend(NDR);
                reply.extend(KERN_INVALID_ARGUMENT.to_le_bytes());
            } else if let Some([first, length, protection, maximum]) =
                vm.region(memory, word(body, 8))
            {
                reply_bits |= 0x80000000;
                append_port(&mut reply, 0, 17);
                reply.extend(NDR);
                for value in [first, length, count, protection, maximum, 1, 0, 0] {
                    reply.extend(value.to_le_bytes());
                }
                reply.resize(reply.len() + (count as usize - 5) * 4, 0);
            } else {
                reply.extend(NDR);
                reply.extend(3u32.to_le_bytes()); // KERN_NO_SPACE.
            }
        } else if route == (TASK_PORT, 3808) {
            if body.len() != 20 {
                return Err(SEND_INVALID_DATA);
            }
            let status = if body[..8] != NDR {
                KERN_INVALID_ARGUMENT
            } else {
                vm.copy(memory, word(body, 8), word(body, 16), word(body, 12))
            };
            reply.extend(NDR);
            reply.extend(status.to_le_bytes());
        } else if route == (TASK_PORT, 3830) {
            if body.len() != 20 {
                return Err(SEND_INVALID_DATA);
            }
            reply.extend(NDR);
            let result = if body[..8] == NDR {
                vm.purgeable_control(memory, word(body, 8), word(body, 12), word(body, 16))
            } else {
                Err(KERN_INVALID_ARGUMENT)
            };
            match result {
                Ok(old) => {
                    reply.extend(0u32.to_le_bytes());
                    reply.extend(old.to_le_bytes());
                }
                Err(status) => reply.extend(status.to_le_bytes()),
            }
        } else if route == (TASK_PORT, 3201) {
            if body.len() != 12 {
                return Err(SEND_INVALID_DATA);
            }
            let name = word(body, 8);
            let rights = (u32::from(self.send_rights.contains_key(&name)) << 16)
                | (u32::from(self.replies.contains_key(&name)) << 17)
                | (u32::from(self.send_once.contains_key(&name)) << 18)
                | (u32::from(self.port_sets.contains_key(&name)) << 19)
                | (u32::from(self.dead_names.contains_key(&name)) << 20);
            reply.extend(NDR);
            if body[..8] != NDR {
                reply.extend(KERN_INVALID_ARGUMENT.to_le_bytes());
            } else if rights == 0 {
                reply.extend(KERN_INVALID_NAME.to_le_bytes());
            } else {
                reply.extend(0u32.to_le_bytes());
                reply.extend(rights.to_le_bytes());
            }
        } else if route == (TASK_PORT, 3217) {
            if body.len() != 20 {
                return Err(SEND_INVALID_DATA);
            }
            let port = self.replies.get(&word(body, 8));
            reply.extend(NDR);
            if body[..8] != NDR || word(body, 12) != 1 || word(body, 16) == 0 {
                reply.extend(KERN_INVALID_ARGUMENT.to_le_bytes());
            } else if let Some(port) = port {
                reply.extend(0u32.to_le_bytes());
                reply.extend(1u32.to_le_bytes());
                reply.extend((port.queue_limit as u32).to_le_bytes());
            } else {
                reply.extend(KERN_INVALID_NAME.to_le_bytes());
            }
        } else if route == (TASK_PORT, 3218) {
            if body.len() < 20 {
                return Err(SEND_INVALID_DATA);
            }
            let (flavor, count) = (word(body, 12), word(body, 16) as usize);
            if count > (body.len() - 20) / 4 || body.len() != 20 + count * 4 {
                return Err(SEND_INVALID_DATA);
            }
            let mut status = KERN_INVALID_ARGUMENT;
            if let Some(port) = self
                .replies
                .get_mut(&word(body, 8))
                .filter(|_| body[..8] == NDR)
            {
                if flavor == 1 && count != 0 && word(body, 20) <= 1024 {
                    port.queue_limit = word(body, 20) as usize;
                    status = 0;
                } else if flavor == 4 && count == 0 && self.wide_context {
                    // All receive rights belong to this task, so no priority donation is needed.
                    status = 0;
                }
            }
            reply.extend(NDR);
            reply.extend(status.to_le_bytes());
        } else if destination == TASK_PORT && matches!(message_id, 3228 | 3229) {
            let setting = message_id == 3229;
            let width = if self.wide_context { 8 } else { 4 };
            if body.len() != 12 + if setting { width } else { 0 } {
                return Err(SEND_INVALID_DATA);
            }
            reply.extend(NDR);
            if let Some(port) = self
                .replies
                .get_mut(&word(body, 8))
                .filter(|_| body[..8] == NDR)
            {
                if setting {
                    let mut context = [0; 8];
                    context[..width].copy_from_slice(&body[12..]);
                    port.context = u64::from_le_bytes(context);
                }
                reply.extend(0u32.to_le_bytes());
                if !setting {
                    reply.extend(&port.context.to_le_bytes()[..width]);
                }
            } else {
                reply.extend(KERN_INVALID_ARGUMENT.to_le_bytes());
            }
        } else if route == (TASK_PORT, SEMAPHORE_CREATE) {
            if body.len() != 16 {
                return Err(SEND_INVALID_DATA);
            }
            let initial = word(body, 12);
            let status = if body[..8] != NDR || word(body, 8) > 1 || initial > i32::MAX as u32 {
                KERN_INVALID_ARGUMENT
            } else if let Some(port) = self.allocate_name() {
                self.semaphores.insert(port, initial);
                self.issue_send(port);
                reply_bits |= 0x80000000;
                append_port(&mut reply, port, 17);
                0
            } else {
                KERN_RESOURCE_SHORTAGE
            };
            if status != 0 {
                reply.extend(NDR);
                reply.extend(status.to_le_bytes());
            }
        } else if route == (TASK_PORT, SEMAPHORE_DESTROY) {
            if body.len() != 16
                || word(body, 0) != 1
                || body[15] != 0
                || !matches!(body[14], 17 | 19)
            {
                return Err(SEND_INVALID_DATA);
            }
            let status = if self.semaphores.remove(&word(body, 4)).is_some() {
                0
            } else {
                KERN_INVALID_ARGUMENT
            };
            reply.extend(NDR);
            reply.extend(status.to_le_bytes());
        } else {
            reply.extend(NDR);
            reply.extend((-303i32).to_le_bytes()); // MIG_BAD_ID
        }
        let size = reply.len() as u32;
        reply[0..4].copy_from_slice(&reply_bits.to_le_bytes());
        reply[4..8].copy_from_slice(&size.to_le_bytes());
        reply[12..16].copy_from_slice(&reply_port.to_le_bytes());
        reply[20..24].copy_from_slice(&message_id.wrapping_add(100).to_le_bytes());
        self.enqueue(reply_port, reply);
        Ok(())
    }

    fn bootstrap(&mut self, id: u32, mut body: &[u8]) -> Option<(bool, Vec<u8>)> {
        let status = |result: u32| {
            let mut body = NDR.to_vec();
            body.extend(result.to_le_bytes());
            (false, body)
        };
        let (registration, disposition) = if id == 403 {
            if body.len() < 16
                || word(body, 0) != 1
                || body[15] != 0
                || !matches!(body[14], 17 | 19 | 20)
            {
                return None;
            }
            let values = (word(body, 4), body[14]);
            body = &body[16..];
            values
        } else {
            (0, 0)
        };
        if body.len() < 136 || body[..8] != NDR {
            return None;
        }
        let name = &body[8..136];
        let end = name.iter().position(|&byte| byte == 0)?;
        if end == 0 {
            return None;
        }
        let name = &name[..end];
        let present = self.services.get(name).copied();
        if id == 403 {
            let valid = if disposition == 20 {
                self.replies.contains_key(&registration)
            } else {
                self.send_rights.contains_key(&registration)
            };
            if !valid {
                return Some(status(KERN_INVALID_ARGUMENT));
            }
            if present.is_some_and(|port| port != 0 && port != registration) {
                return Some(status(1103));
            }
            self.services.insert(name.to_vec(), registration);
            if disposition == 17 {
                self.deallocate_send(TASK_PORT, registration);
            }
            return Some(status(0));
        }
        if id == 404 {
            let Some(port) = present.filter(|port| *port != 0) else {
                return Some(status(1102));
            };
            self.issue_send(port);
            let mut body = Vec::new();
            append_port(&mut body, port, 17);
            return Some((true, body));
        }
        if present.is_some_and(|port| port != 0) {
            return Some(status(1103));
        }
        if present.is_none()
            && !self
                .owned_prefix
                .as_ref()
                .is_some_and(|prefix| name.starts_with(prefix))
        {
            return Some(status(1102));
        }
        let Some(port) = self.allocate_receive() else {
            return Some(status(KERN_RESOURCE_SHORTAGE));
        };
        self.services.insert(name.to_vec(), port);
        let mut body = Vec::new();
        append_port(&mut body, port, 16);
        body.extend(NDR);
        body.extend([0; 16]);
        Some((true, body))
    }

    /// Gives `name` a new state and tells its observers.
    pub(crate) fn publish_state(&mut self, name: &[u8], value: u64) {
        self.notify.set_state(name, value);
        self.publish_notification(name);
    }

    /// The system-wide notifications this process posted since the last call.
    pub(crate) fn take_system_notifications(&mut self) -> Vec<Vec<u8>> {
        self.notify.take_outgoing()
    }

    pub(crate) fn publish_notification(&mut self, name: &[u8]) {
        for (port, token) in self.notify.publish(name) {
            self.post_notification(port, token);
        }
    }

    fn post_notification(&mut self, destination: u32, token: u32) {
        let Some(port) = self.replies.get(&destination) else {
            return;
        };
        if port.messages.len() >= port.queue_limit {
            return;
        }
        let message: Vec<_> = [17u32 << 8, HEADER_SIZE as u32, 0, destination, 0, token]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        self.enqueue(destination, message);
    }
}

fn ool_body(address: u32, size: u32) -> Vec<u8> {
    let mut body = 1u32.to_le_bytes().to_vec();
    append_ool(&mut body, address, size);
    body.extend(NDR);
    body.extend(size.to_le_bytes());
    body
}

fn ool_plist(value: plist::Value, memory: &mut Memory, vm: &mut Vm) -> Result<Vec<u8>, u32> {
    let (address, length) = allocate_plist(value, memory, vm)?;
    Ok(ool_body(address, length))
}

fn append_ool(body: &mut Vec<u8>, address: u32, length: u32) {
    body.extend(address.to_le_bytes());
    body.extend(length.to_le_bytes());
    body.extend([1, 1, 0, 1]);
}

fn allocate_plist(
    value: plist::Value,
    memory: &mut Memory,
    vm: &mut Vm,
) -> Result<(u32, u32), u32> {
    let mut bytes = Vec::new();
    value
        .to_writer_binary(&mut bytes)
        .map_err(|_| SEND_INVALID_DATA)?;
    let length = bytes.len() as u32;
    let address = vm.allocate(memory, length, 3).map_err(|_| SEND_TIMED_OUT)?;
    if !memory.write_raw(address, &bytes) {
        let _ = vm.deallocate(memory, address, length);
        return Err(SEND_INVALID_DATA);
    }
    Ok((address, length))
}

fn append_port(reply: &mut Vec<u8>, port: u32, disposition: u8) {
    reply.extend(1u32.to_le_bytes());
    reply.extend(port.to_le_bytes());
    reply.extend([0, 0, 0, 0, 0, 0, disposition, 0]);
}

fn wide_word(low: u32, high: u32) -> u64 {
    u64::from(low) | (u64::from(high) << 32)
}

fn vm_remap(
    wide: bool,
    body: &[u8],
    memory: &mut Memory,
    vm: &mut Vm,
) -> Option<Result<[u32; 3], u32>> {
    if body.len() != if wide { 68 } else { 52 }
        || word(body, 0) != 1
        || body[14..16] != [19, 0]
        || body[16..24] != NDR
    {
        return None;
    }
    let long = |offset| wide_word(word(body, offset), word(body, offset + 4));
    let (request, flags, source, copy, inheritance) = if wide {
        (
            [long(24), long(32), long(40)],
            word(body, 48),
            long(52),
            word(body, 60),
            word(body, 64),
        )
    } else {
        (
            [
                u64::from(word(body, 24)),
                u64::from(word(body, 28)),
                u64::from(word(body, 32)),
            ],
            word(body, 36),
            u64::from(word(body, 40)),
            word(body, 44),
            word(body, 48),
        )
    };
    if word(body, 4) != TASK_PORT || copy > 1 || inheritance > 2 {
        return Some(Err(KERN_INVALID_ARGUMENT));
    }
    Some(vm.remap(memory, request, flags, source, copy != 0))
}

fn vm_map(
    mach: &Mach,
    id: u32,
    body: &[u8],
    memory: &mut Memory,
    vm: &mut Vm,
) -> Option<Result<u32, u32>> {
    let expected = match id {
        3812 => 60,
        3826 => 64,
        4811 => 76,
        _ => return None,
    };
    if body.len() != expected
        || word(body, 0) != 1
        || body[15] != 0
        || !matches!(body[14], 17 | 19)
        || body[16..24] != NDR
    {
        return None;
    }
    let u32_at = |index| word(body, index);
    let u64_at = |index| wide_word(u32_at(index), u32_at(index + 4));
    let args = if id == 4811 {
        [u64_at(24), u64_at(32), u64_at(40)]
    } else {
        [
            u64::from(u32_at(24)),
            u64::from(u32_at(28)),
            u64::from(u32_at(32)),
        ]
    };
    let flags = u32_at(if id == 4811 { 48 } else { 36 });
    let offset = match id {
        3812 => u64::from(u32_at(40)),
        3826 => u64_at(40),
        _ => u64_at(52),
    };
    let tail = expected - 16;
    let port = word(body, 4);
    let copy = u32_at(tail);
    if (port == 0 && offset != 0) || copy > 1 || u32_at(tail + 12) > 2 {
        return Some(Err(KERN_INVALID_ARGUMENT));
    }
    let options = [flags, u32_at(tail + 4), u32_at(tail + 8)];
    Some(if port == 0 {
        vm.mach_map(memory, args, options)
    } else {
        mach.memory_entry(port)
            .ok_or(KERN_INVALID_ARGUMENT)
            .and_then(|entry| entry.map(memory, vm, args, options, offset, copy != 0))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{Outcome, Queue};

    /// mach_absolute_time (trap -3 reads `monotonic_ticks`) counts nanoseconds of wall time,
    /// as the timebase of 1/1 tells the guest: games that step by it keep real speed (#66).
    #[test]
    fn guest_absolute_time_runs_at_wall_clock_speed() {
        let mut mach = Mach::new(true);
        let mut memory = Memory::new();
        assert!(memory.map(0x1000, 0x1000, 3));
        let mut registers = [0; 16];
        registers[0] = 0x1000;
        assert_eq!(mach.trap(-89, &registers, &mut memory, THREAD_PORT, &mut Vm::default()), Some(0));
        let mut timebase = [0; 8];
        assert!(memory.read_raw(0x1000, &mut timebase));
        assert_eq!(timebase, [1, 0, 0, 0, 1, 0, 0, 0]);

        let wall = Instant::now();
        let first = mach.monotonic_ticks();
        std::thread::sleep(Duration::from_millis(300));
        let guest = mach.monotonic_ticks() - first;
        let host = wall.elapsed().as_nanos() as f64;
        let ratio = guest as f64 / host;
        assert!((0.98..=1.02).contains(&ratio), "guest clock ran at {ratio:.3} of wall time");
    }

    #[test]
    fn touch_release_delay_is_measured_from_the_consumed_press() {
        use crate::input::{Input, TouchPhase};

        let mut mach = Mach::new(true);
        let port = mach.allocate_receive().unwrap();
        mach.services.insert(b"PurpleSystemAppPort".to_vec(), port);
        let mut input = Input::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert!(input.touch(TouchPhase::Down, 100.0, 100.0, Some(start)));
        input.deliver_at(&mut mach, start);
        assert!(mach.replies.get_mut(&port).unwrap().messages.pop_front().is_some());
        input.deliver_at(&mut mach, at(5));

        assert!(input.touch(TouchPhase::Up, 100.0, 100.0, Some(at(80))));
        input.deliver_at(&mut mach, at(80));
        assert!(input.deadline().is_none());
        assert!(mach.replies.get_mut(&port).unwrap().messages.pop_front().is_some());

        assert!(input.touch(TouchPhase::Down, 100.0, 100.0, Some(at(100))));
        assert!(input.touch(TouchPhase::Up, 100.0, 100.0, Some(at(101))));
        input.deliver_at(&mut mach, at(105));
        assert!(mach.replies.get_mut(&port).unwrap().messages.pop_front().is_some());
        input.deliver_at(&mut mach, at(107));
        assert_eq!(input.deadline(), Some(at(157)));
        assert!(mach.input_queue_empty());
        input.deliver_at(&mut mach, at(157));
        assert!(!mach.input_queue_empty());
    }

    #[test]
    fn a_very_short_tap_ends_one_digitizer_report_after_it_began() {
        use crate::input::{Input, TouchPhase};

        let mut mach = Mach::new(true);
        mach.started = Instant::now() - Duration::from_secs(1);
        let port = mach.allocate_receive().unwrap();
        mach.services.insert(b"PurpleSystemAppPort".to_vec(), port);
        let mut input = Input::default();
        let now = Instant::now();
        let pressed = now - Duration::from_millis(100);
        // Rounding on the host can put the release before the press.
        assert!(input.touch(TouchPhase::Down, 160.0, 361.0, Some(pressed)));
        assert!(input.touch(TouchPhase::Up, 160.0, 361.0, Some(pressed - Duration::from_millis(1))));
        let tick = |input: &mut Input, mach: &mut Mach, now| {
            input.deliver_at(mach, now);
            let message = mach.replies.get_mut(&port).unwrap().messages.pop_front().unwrap();
            let time = HEADER_SIZE + 28;
            u64::from_le_bytes(message.bytes[time..time + 8].try_into().unwrap())
        };
        let down = tick(&mut input, &mut mach, now);
        // The guest has taken the press. Its release follows 50 ms later.
        input.deliver_at(&mut mach, now);
        let up = tick(&mut input, &mut mach, now + Duration::from_millis(60));
        assert_eq!(up - down, 16_667_000);
    }

    #[test]
    fn a_move_waits_for_the_guest_and_then_carries_the_latest_position() {
        use crate::input::{Input, TouchPhase};

        let mut mach = Mach::new(true);
        let port = mach.allocate_receive().unwrap();
        mach.services.insert(b"PurpleSystemAppPort".to_vec(), port);
        let mut input = Input::default();
        let start = Instant::now();
        let take = |mach: &mut Mach| mach.replies.get_mut(&port).unwrap().messages.pop_front();
        assert!(input.touch(TouchPhase::Down, 10.0, 100.0, Some(start)));
        input.deliver_at(&mut mach, start);
        assert!(take(&mut mach).is_some());
        assert!(!input.only_moving());
        for x in [11.0, 12.0] {
            assert!(input.touch(TouchPhase::Move, x, 100.0, Some(start)));
            input.deliver_at(&mut mach, start);
        }
        // The first move is in the guest's queue. Later ones wait and replace each other.
        assert!(input.touch(TouchPhase::Move, 13.5, 100.0, Some(start)));
        let at = |ms| start + Duration::from_millis(ms);
        input.deliver_at(&mut mach, at(20));
        assert_eq!(mach.replies[&port].messages.len(), 1);
        assert!(input.only_moving() && !input.drained(&mach));
        // The guest took it but has not drawn it yet.
        assert!(take(&mut mach).is_some());
        input.deliver_at(&mut mach, at(21));
        assert!(mach.input_queue_empty());
        assert_eq!(input.deadline(), Some(at(100)));
        input.finish_move();
        input.deliver_at(&mut mach, at(22));
        assert_eq!(mach.replies[&port].messages.len(), 1);
        // A release does not wait for the drawing.
        assert!(input.touch(TouchPhase::Up, 13.5, 100.0, Some(start)));
        assert!(!input.only_moving());
        input.deliver_at(&mut mach, at(23));
        assert_eq!(mach.replies[&port].messages.len(), 2);
        assert!(!input.only_moving());
    }

    #[test]
    fn receive_distinguishes_guest_audit_identity_from_kernel_identity() {
        let mut mach = Mach::new(true);
        let port = mach.allocate_receive().unwrap();
        let page = 0x1000;
        let mut memory = Memory::new();
        assert!(memory.map(page, 0x1000, 3));
        let packet = [0u32, 24, 0, port, 0, 99]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        mach.enqueue_guest(port, packet.clone());
        mach.enqueue(port, packet);
        let request = Receive {
            address: page,
            capacity: 128,
            name: port,
            options: RECEIVE | (3 << 24),
            deadline: None,
        };
        let mut data = [0; 76];
        assert_eq!(mach.receive(request, &mut memory), Some(0));
        assert!(memory.read_raw(page, &mut data));
        assert_eq!(word(&data, 24 + 4 * 3), 501);
        assert_eq!(word(&data, 24 + 4 * 10), crate::process::PID);
        assert_eq!(mach.receive(request, &mut memory), Some(0));
        assert!(memory.read_raw(page, &mut data));
        assert_eq!(word(&data, 24 + 4 * 4), 1);
        assert_eq!(word(&data, 24 + 4 * 10), 0);
    }

    #[test]
    fn releasing_a_receive_right_converts_remaining_sends_to_dead_names() {
        let mut mach = Mach::new(true);
        let port = mach.allocate_receive().unwrap();
        mach.issue_send(port);
        mach.issue_send(port);
        assert_eq!(mach.change_port_refs(TASK_PORT, port, 1, -1), 0);
        assert!(!mach.replies.contains_key(&port));
        assert!(!mach.send_rights.contains_key(&port));
        assert_eq!(mach.dead_names.get(&port), Some(&2));
        assert_eq!(mach.deallocate_send(TASK_PORT, port), 0);
        assert_eq!(mach.change_port_refs(TASK_PORT, port, 4, -1), 0);
        assert_eq!(mach.deallocate_send(TASK_PORT, port), KERN_INVALID_NAME);
    }

    #[test]
    fn no_senders_notification_reports_the_make_send_count_once() {
        let mut mach = Mach::new(true);
        let port = mach.allocate_receive().unwrap();
        let receiver = mach.allocate_receive().unwrap();
        mach.make_send(port);
        mach.issue_send(port);
        let mut body = Vec::new();
        append_port(&mut body, receiver, 21);
        body.extend(NDR);
        for value in [port, 70, 1] {
            body.extend(value.to_le_bytes());
        }
        assert_eq!(mach.request_port_notification(&body), Ok(Ok(0)));
        assert_eq!(mach.deallocate_send(TASK_PORT, port), 0);
        assert!(mach.replies[&receiver].messages.is_empty());
        assert_eq!(mach.deallocate_send(TASK_PORT, port), 0);
        let message = &mach.replies[&receiver].messages[0];
        assert_eq!(message.sender_pid, None);
        assert_eq!(word(&message.bytes, 20), 70);
        assert_eq!(word(&message.bytes, 32), 1);
        mach.make_send(port);
        assert_eq!(mach.deallocate_send(TASK_PORT, port), 0);
        assert_eq!(mach.replies[&receiver].messages.len(), 1);
    }

    #[test]
    fn a_send_to_a_full_queue_waits_unless_its_timeout_is_zero() {
        let mut mach = Mach::new(true);
        let mut memory = Memory::new();
        let page = 0x1000;
        assert!(memory.map(page, 0x1000, 3));
        let port = mach.allocate_receive().unwrap();
        mach.make_send(port);
        // A layer tree commit as Core Animation sends it: copy-send, no reply port.
        let header: Vec<_> = [19u32, HEADER_SIZE as u32, port, 0, 0, 40002]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        assert!(memory.write_raw(page, &header));
        let mut send = |mach: &mut Mach, options: u32, timeout: u32| {
            mach.message([page, options, HEADER_SIZE as u32, 0, 0, timeout], &mut memory, &mut Vm::default(), |_| None)
        };
        for _ in 0..QUEUE_LIMIT {
            assert!(matches!(send(&mut mach, SEND, 0), MessageResult::Complete(0)));
        }
        assert!(matches!(send(&mut mach, SEND, 0), MessageResult::SendFull { timeout: None }));
        assert!(matches!(
            send(&mut mach, SEND | SEND_TIMEOUT, 5),
            MessageResult::SendFull { timeout: Some(timeout) } if timeout == Duration::from_millis(5)
        ));
        assert!(matches!(send(&mut mach, SEND | SEND_TIMEOUT, 0), MessageResult::Complete(SEND_TIMED_OUT)));
        assert_eq!(mach.replies[&port].messages.len(), QUEUE_LIMIT);
        mach.replies.get_mut(&port).unwrap().dequeue();
        assert!(matches!(send(&mut mach, SEND, 0), MessageResult::Complete(0)));
    }

    #[test]
    fn timer_fires_once_and_kevent64_can_receive_it_from_a_port_set() {
        let mut mach = Mach::new(true);
        let mut memory = Memory::new();
        let page = 0x1000;
        assert!(memory.map(page, 0x1000, 3));
        let port = mach.timer(-91, 0, 0, 0, &mut memory);
        assert_ne!(port, 0);
        mach.port_sets.insert(0x600, BTreeSet::from([port]));
        let message = page + 0x200;
        let result = mach.message(
            [message, RECEIVE, 0, 56, port, 0],
            &mut memory,
            &mut Vm::default(),
            |_| None,
        );
        let MessageResult::Pending(wait) = result else {
            panic!("empty timer port should block")
        };
        assert_eq!(mach.timer(-93, port, 0, 0, &mut memory), 0);
        mach.expire_timers();
        assert_eq!(mach.timer(-93, port, 0, 0, &mut memory), 0);
        mach.expire_timers();
        assert_eq!(mach.replies[&port].messages.len(), 1);

        let event: Vec<_> = [
            0x600, 0, 0x0031fff8, RECEIVE, 0, 0, 42, 0, message, 0, 56, 0,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        assert!(memory.write_raw(page, &event));
        let mut queue = Queue::default();
        let event_output = page + 0x100;
        assert!(matches!(
            queue.submit(
                3,
                &mut memory,
                &mut mach,
                [page, 1, event_output, 1, 0],
                true,
                |_, _| unreachable!("the Mach test does not install a descriptor filter")
            ),
            Ok(Outcome::Ready(1))
        ));
        let mut output = [0; 48];
        assert!(memory.read_raw(event_output, &mut output));
        assert_eq!(word(&output, 12), 0);
        assert_eq!(word(&output, 16), 0);
        assert_eq!(word(&output, 24), 42);
        assert_eq!(word(&output, 32), message);
        assert_eq!(word(&output, 40), 48);
        let mut packet = [0; 56];
        assert!(memory.read_raw(message, &mut packet));
        assert_eq!(word(&packet, 4), 48);
        assert_eq!(word(&packet, 12), port);
        assert_eq!(word(&packet, 48 + 4), 8);
        assert_eq!(mach.receive(wait, &mut memory), None);
        assert_eq!(mach.timer(-93, port, 0, 0, &mut memory), 0);
        mach.expire_timers();
        assert_eq!(
            queue.poll(&mut memory, &mut mach, event_output, 1, |_, _| {
                unreachable!("the Mach test does not install a descriptor filter")
            }),
            Ok(0)
        );
        assert_eq!(mach.receive(wait, &mut memory), Some(0));
        assert_eq!(mach.timer(-92, port, 0, 0, &mut memory), 0);
        assert_eq!(mach.receive(wait, &mut memory), Some(RECEIVE_INVALID_NAME));
    }
}
