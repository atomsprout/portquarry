use crate::{
    guest_call::{Argument, Script},
    macho::Image,
    vm::{range_allows, Vm},
};
use pqcpu::cpu::Cpu;
use pqcpu::mem::{Memory, PAGE_SIZE, PROT_R, PROT_W};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::io;
use std::ptr;
use std::sync::Mutex;

#[cfg(target_os = "android")]
mod android_codec;
mod offline;
mod virtual_queue;
#[cfg(target_vendor = "apple")]
use host::*;
#[cfg(target_os = "android")]
use virtual_queue::*;

const BAD_PARAMETER: i32 = -50;
const NO_MEMORY: i32 = -108;
const INVALID_PROPERTY: i32 = 0x70726f70; // 'prop'
/// kAudioQueueErr_InvalidOfflineMode.
const INVALID_OFFLINE_MODE: i32 = -66626;
const MAGIC_COOKIE: u32 = u32::from_be_bytes(*b"aqmc");
const CHANNEL_LAYOUT: u32 = u32::from_be_bytes(*b"aqcl");
const HARDWARE_CODEC_POLICY: u32 = u32::from_be_bytes(*b"aqcp");
const IS_RUNNING: u32 = u32::from_be_bytes(*b"aqrn");
const VOLUME: u32 = 1;
const MAX_QUEUES: usize = 32;
/// For one queue. PopCap's music stream allocates 64; the bytes are capped apart.
const MAX_BUFFERS: usize = 256;
const MAX_BYTES: u32 = 1024 * 1024;
const MAX_BUFFER_BYTES: u32 = 32 * 1024 * 1024;
const BUFFER_HEADER: u32 = 32;
const PACKET_DESCRIPTION: u32 = 16;

// AudioToolbox exports from the verified iPhone3,1 10A403 shared cache.
const NEW_OUTPUT: u32 = 0x376cfa84;
const HOOKS: &[(u32, Call, &[u8])] = &[
    (NEW_OUTPUT, Call::NewOutput, b"NewOutput"),
    (
        0x376d0840,
        Call::AddPropertyListener,
        b"AddPropertyListener",
    ),
    (0x376d7218, Call::AllocateBuffer, b"AllocateBuffer"),
    (0x376d9a08, Call::GetProperty, b"GetProperty"),
    (0x376da3b8, Call::Reset, b"Reset"),
    (0x376da878, Call::Enqueue, b"EnqueueBuffer"),
    (
        0x376da8a8,
        Call::EnqueueWithParameters,
        b"EnqueueBufferWithParameters",
    ),
    (0x376dc9b0, Call::SetProperty, b"SetProperty"),
    (0x376ddf98, Call::SetParameter, b"SetParameter"),
    (0x376de24c, Call::Start, b"Start"),
    (0x376de598, Call::Stop, b"Stop"),
    (0x376df75c, Call::GetCurrentTime, b"GetCurrentTime"),
    (
        0x3772d314,
        Call::AllocateBufferWithPacketDescriptions,
        b"AllocateBufferWithPacketDescriptions",
    ),
    (0x3772cea0, Call::Dispose, b"Dispose"),
    (0x3772d33c, Call::FreeBuffer, b"FreeBuffer"),
    (0x3772d668, Call::Prime, b"Prime"),
    (0x3772d858, Call::Pause, b"Pause"),
    (0x3772da34, Call::Flush, b"Flush"),
    (0x3772e018, Call::CreateTimeline, b"CreateTimeline"),
    (0x3772e214, Call::DisposeTimeline, b"DisposeTimeline"),
    (
        0x3772eb18,
        Call::SetOfflineRenderFormat,
        b"SetOfflineRenderFormat",
    ),
    (0x3772edd4, Call::OfflineRender, b"OfflineRender"),
];

#[derive(Clone, Copy)]
enum Call {
    NewOutput,
    AddPropertyListener,
    AllocateBuffer,
    AllocateBufferWithPacketDescriptions,
    GetProperty,
    Reset,
    Enqueue,
    EnqueueWithParameters,
    SetProperty,
    SetParameter,
    Start,
    Stop,
    GetCurrentTime,
    Dispose,
    FreeBuffer,
    Prime,
    Pause,
    Flush,
    CreateTimeline,
    DisposeTimeline,
    SetOfflineRenderFormat,
    OfflineRender,
}

pub(crate) struct AudioQueues {
    queues: HashMap<u32, Queue>,
    next_queue: u32,
    enabled: bool,
    pub(crate) worker: u32,
    pub(crate) worker_thread: Option<u32>,
    #[cfg(target_os = "android")]
    next_poll: std::time::Instant,
    /// Buffer callbacks an offline render makes before it returns, by thread.
    rendering: HashMap<u32, Script>,
    /// The callbacks the last call asked for.
    callbacks: Vec<(u32, [u32; 3])>,
}

/// PQ_TRACE_AUDIO_QUEUE=1 prints the AudioQueue calls and callbacks.
fn trace() -> bool {
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TRACE.get_or_init(|| std::env::var_os("PQ_TRACE_AUDIO_QUEUE").is_some())
}

/// What a hooked AudioQueue call did.
pub(crate) enum Outcome {
    /// Return this status to the caller.
    Return(u32),
    /// The thread runs buffer callbacks before the call returns.
    Running,
}

/// Where buffer callbacks made during an offline render return, past the worker's breakpoint.
const CALLBACK_RETURN: u32 = 4;
/// AVFoundation's function that passes an AVAudioPlayer's events (finished, interrupted, decode
/// error) from its audio queue's thread to the main thread; the player is its first argument.
pub(crate) const PLAYER_EVENT: u32 = 0x30603f08;
/// Where in the worker's page `player_guard` is, and its stop for `is_deallocating`.
const PLAYER_GUARD: u32 = 16;
const PLAYER_GUARD_CHECK: u32 = PLAYER_GUARD + 8;
/// The 10A403 libobjc's table of objects with extra retain counts: a lock, then the count
/// and the address of its (inverted object, count) pairs. Bit 0 of a count marks an object that
/// is being deallocated.
const RETAIN_COUNTS: u32 = 0x3984cb00;

/// Thumb code run in place of PLAYER_EVENT's entry. It retains the player, stops for the host
/// to say in r12 whether the player is being deallocated, and if not runs the function and
/// releases the player.
///
/// The function asks the main thread to perform a selector on the player, which retains it,
/// but only some hundred instructions in. An app that releases the player when its sound
/// should be over can do so in between: the player is then in `dealloc`, waiting for the
/// listener's lock, the retain no longer keeps it, and the main thread performs the selector
/// on freed memory. World of Goo 1.5 quit this way at the end of a level in one run of seven.
/// So the retain comes first, and an event for a player already in `dealloc` is dropped.
fn player_guard() -> Vec<u8> {
    let code: [u16; 26] = [
        0xb51f, // push {r0-r4, lr}
        0xf8df, 0xc030, // ldr.w r12, objc_retain
        0x47e0, // blx r12
        0xbf00, // nop                    ; PLAYER_GUARD_CHECK
        0xf1bc, 0x0f00, // cmp.w r12, #0
        0xbc0f, // pop {r0-r3}
        0xd10e, // bne return
        0x4604, // mov r4, r0
        0xf20f, 0x0e10, // adr.w lr, after
        0xf10e, 0x0e01, // add.w lr, lr, #1
        0xb5f0, // push {r4-r7, lr}       ; the function's own first two instructions
        0xaf03, // add r7, sp, #12
        0xf8df, 0xc018, // ldr.w r12, rest
        0x4760, // bx r12
        0xbf00, // nop
        0x4620, // after: mov r0, r4
        0xf8df, 0xc00c, // ldr.w r12, objc_release
        0x47e0, // blx r12
        0xbd10, // return: pop {r4, pc}
        0xbf00, // nop
    ];
    code.iter()
        .flat_map(|half| half.to_le_bytes())
        .chain([0x31a24520u32 | 1, 0x31a24f20 | 1, (PLAYER_EVENT + 4) | 1].iter().flat_map(|word| word.to_le_bytes()))
        .collect()
}

/// Whether the object is in `dealloc`.
pub(crate) fn is_deallocating(memory: &Memory, object: u32) -> bool {
    let word = |bytes: &[u8]| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let Ok(table) = read_bytes(memory, RETAIN_COUNTS + 4, 8) else {
        return false;
    };
    let (count, pairs) = (word(&table), word(&table[4..]));
    if count > 1 << 22 {
        return false;
    }
    let Ok(pairs) = read_bytes(memory, pairs, count * 8) else {
        return false;
    };
    pairs.chunks_exact(8).any(|pair| word(pair) == !object && word(&pair[4..]) & 1 != 0)
}

impl AudioQueues {
    pub(crate) fn supports(image: &Image) -> bool {
        supports_imports(image.imported_symbols())
    }

    pub(crate) fn install(cpu: &mut Cpu, enabled: bool) -> Self {
        for &(address, _, _) in HOOKS {
            cpu.breaks.insert(address);
            cpu.mark(address);
        }
        Self {
            queues: HashMap::new(),
            next_queue: 1,
            enabled,
            worker: 0,
            worker_thread: None,
            #[cfg(target_os = "android")]
            next_poll: std::time::Instant::now(),
            rendering: HashMap::new(),
            callbacks: Vec::new(),
        }
    }

    pub(crate) fn prepare_worker(&mut self, cpu: &mut Cpu, vm: &mut Vm) -> Result<u32, i32> {
        if self.worker == 0 {
            let address = vm
                .allocate(&mut cpu.mem, PAGE_SIZE, (PROT_R | PROT_W) as u32)
                .map_err(|_| NO_MEMORY)?;
            // Thumb NOPs: the worker's loop, then where offline render callbacks return.
            if !cpu.mem.write_raw(address, &[0, 0xbf, 0, 0xbf, 0, 0xbf])
                || !cpu.mem.write_raw(address + PLAYER_GUARD, &player_guard())
                || !cpu.mem.protect(address, u64::from(PAGE_SIZE), 5)
            {
                return Err(NO_MEMORY);
            }
            for stop in [address, address + CALLBACK_RETURN, address + PLAYER_GUARD_CHECK, PLAYER_EVENT] {
                cpu.breaks.insert(stop);
                cpu.mark(stop);
            }
            self.worker = address;
        }
        Ok(self.worker | 1)
    }

    /// Where a call of PLAYER_EVENT goes instead, a Thumb address.
    pub(crate) fn player_guard(&self) -> u32 {
        (self.worker + PLAYER_GUARD) | 1
    }

    /// The guard's stop: whether the player it has saved on the stack is being deallocated.
    pub(crate) fn player_guard_check(&self, cpu: &Cpu, address: u32) -> Option<u32> {
        if self.worker == 0 || address != self.worker + PLAYER_GUARD_CHECK {
            return None;
        }
        let player = read_bytes(&cpu.mem, cpu.st.r[13], 4)
            .map_or(0, |bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
        let gone = is_deallocating(&cpu.mem, player);
        if gone && trace() {
            eprintln!("[aq] dropped an event for player {player:#x}, which is being deallocated");
        }
        Some(u32::from(gone))
    }

    /// Whether a queue plays: offline queues call back only while they render.
    pub(crate) fn has_queues(&self) -> bool {
        self.queues.values().any(|queue| queue.offline.is_none())
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        for queue in self.queues.values() {
            unsafe {
                AudioQueueSetParameter(queue.host, VOLUME, if enabled { queue.volume } else { 0.0 })
            };
        }
    }

    /// The worker's next callback.
    pub(crate) fn take_callback(&mut self) -> Option<(u32, [u32; 3])> {
        let callback = self.next_callback();
        if let (Some((function, [context, queue, what])), true) = (callback, trace()) {
            eprintln!("[aq] callback {function:#x} context {context:#x} queue {queue:#x} argument {what:#x}");
        }
        callback
    }

    fn next_callback(&mut self) -> Option<(u32, [u32; 3])> {
        // Queues standing in for ones the host couldn't open finish their buffers on this clock.
        #[cfg(target_vendor = "apple")]
        for queue in self.queues.values() {
            if host::is_virtual(queue.host) {
                unsafe { virtual_queue::poll(queue.host) };
            }
        }
        for (&id, queue) in &mut self.queues {
            if let Some((callback, context)) = queue.pending_listeners.pop_front() {
                return Some((callback, [context, id, IS_RUNNING]));
            }
            let mut completed = queue.completed.lock().unwrap();
            while let Some(event) = completed.pop_front() {
                match event {
                    Event::Buffer(host) => {
                        if let Some((&address, buffer)) = queue
                            .buffers
                            .iter_mut()
                            .find(|(_, buffer)| buffer.host as usize == host)
                        {
                            buffer.queued = false;
                            return Some((queue.callback, [queue.context, id, address]));
                        }
                    }
                    Event::RunningChanged => {
                        queue
                            .pending_listeners
                            .extend(queue.running_listeners.iter().copied());
                        if let Some((callback, context)) = queue.pending_listeners.pop_front() {
                            return Some((callback, [context, id, IS_RUNNING]));
                        }
                    }
                }
            }
        }
        None
    }

    #[cfg(target_os = "android")]
    pub(crate) fn poll_output(&mut self) -> Option<u32> {
        if self.queues.is_empty() {
            return None;
        }
        let now = std::time::Instant::now();
        if now < self.next_poll {
            return None;
        }
        self.next_poll = now + std::time::Duration::from_millis(8);
        let mut pending = false;
        for queue in self.queues.values() {
            unsafe { virtual_queue::poll(queue.host) };
            pending |= !queue.pending_listeners.is_empty() || !queue.completed.lock().unwrap().is_empty();
        }
        if pending { self.worker_thread } else { None }
    }

    pub(crate) fn is_new_output(address: u32) -> bool {
        address == NEW_OUTPUT
    }

    /// Handles a hooked call, or the return of a callback an offline render made, on `thread`.
    pub(crate) fn invoke(&mut self, cpu: &mut Cpu, vm: &mut Vm, thread: u32) -> io::Result<Option<Outcome>> {
        let address = cpu.st.r[15];
        if self.worker != 0 && address == self.worker + CALLBACK_RETURN {
            let script = self
                .rendering
                .get_mut(&thread)
                .ok_or_else(|| io::Error::other("unexpected AudioQueue callback return"))?;
            if !script.returned(cpu)? {
                return Ok(Some(Outcome::Running));
            }
            self.rendering.remove(&thread).unwrap().finish(cpu);
            return Ok(Some(Outcome::Return(0)));
        }
        let Some(&(_, call, _)) = HOOKS.iter().find(|&&(hook, _, _)| hook == address) else {
            return Ok(None);
        };
        self.callbacks.clear();
        let arguments = cpu.st.r;
        let status = self.call(call, cpu, vm).err().unwrap_or(0);
        if trace()
            && !matches!(
                call,
                Call::Enqueue | Call::EnqueueWithParameters | Call::GetCurrentTime | Call::SetParameter | Call::OfflineRender
            )
        {
            let name = HOOKS
                .iter()
                .find(|&&(hook, _, _)| hook == address)
                .map_or("?", |hook| std::str::from_utf8(hook.2).unwrap_or("?"));
            eprintln!("[aq] thread {thread} {name} {:x?} from {:#x} status {status}", &arguments[..4], arguments[14]);
        }
        if status != 0 || self.callbacks.is_empty() || self.rendering.contains_key(&thread) {
            return Ok(Some(Outcome::Return(status as u32)));
        }
        let calls = self
            .callbacks
            .drain(..)
            .map(|(callback, arguments)| (callback, arguments.map(Argument::Number).to_vec()))
            .collect();
        let script = Script::start(cpu, calls, self.worker + CALLBACK_RETURN)?;
        self.rendering.insert(thread, script);
        Ok(Some(Outcome::Running))
    }

    fn call(&mut self, call: Call, cpu: &mut Cpu, vm: &mut Vm) -> Result<(), i32> {
        let [id, second, third, fourth, ..] = cpu.st.r;
        let stack = cpu.st.r[13];
        let memory = &mut cpu.mem;
        if matches!(call, Call::NewOutput) {
            if self.queues.len() >= MAX_QUEUES || second == 0 {
                return Err(BAD_PARAMETER);
            }
            let output = read_word(memory, stack.wrapping_add(8))?;
            if !writable(memory, output, 4) {
                return Err(BAD_PARAMETER);
            }
            // ARM iOS and the host both lay out ASBD as a double followed by eight UInt32s.
            let format = read_record::<40>(memory, id)?;
            let next = self.next_queue.checked_add(1).ok_or(NO_MEMORY)?;
            let queue = Queue::open(&format, second, third, self.next_queue)?;
            if !self.enabled {
                unsafe { AudioQueueSetParameter(queue.host, VOLUME, 0.0) };
            }
            write_word(memory, output, self.next_queue)?;
            self.queues.insert(self.next_queue, queue);
            self.next_queue = next;
            return Ok(());
        }

        if matches!(call, Call::AllocateBuffer | Call::AllocateBufferWithPacketDescriptions) {
            let total: u32 = self
                .queues
                .values()
                .flat_map(|queue| queue.buffers.values())
                .map(|buffer| buffer.capacity)
                .sum();
            if second > MAX_BUFFER_BYTES.saturating_sub(total) {
                return Err(NO_MEMORY);
            }
        }
        let queue = self.queues.get_mut(&id).ok_or(BAD_PARAMETER)?;
        if let Some(offline) = queue.offline.as_mut() {
            // An offline queue plays nothing; its host queue stays stopped.
            match call {
                Call::Start | Call::Pause => return Ok(()),
                Call::Prime => {
                    return if third == 0 { Ok(()) } else { write_word(memory, third, 0) };
                }
                Call::Stop if second == 0 => {
                    offline.flush();
                    return Ok(());
                }
                Call::Stop | Call::Reset => {
                    // FMOD enqueues again itself after stopping, so no callbacks come.
                    offline.reset();
                    for buffer in queue.buffers.values_mut() {
                        buffer.queued = false;
                    }
                    return Ok(());
                }
                Call::Flush => {
                    offline.flush();
                    return Ok(());
                }
                _ => (),
            }
        }
        match call {
            Call::NewOutput => unreachable!(),
            Call::SetOfflineRenderFormat => {
                if second == 0 {
                    queue.offline = None;
                    for buffer in queue.buffers.values_mut() {
                        buffer.queued = false;
                    }
                    return Ok(());
                }
                let output = align_record(read_record::<40>(memory, second)?);
                // The channel layout at `third` only names the channels the format counts.
                queue.offline = Some(offline::Offline::new(queue.format, &queue.cookie, output)?);
                Ok(())
            }
            Call::OfflineRender => {
                let offline = queue.offline.as_mut().ok_or(INVALID_OFFLINE_MODE)?;
                if second == 0 || !range_allows(memory, second, 64, PROT_R as u32) {
                    return Err(BAD_PARAMETER);
                }
                let buffer = queue.buffers.get(&third).ok_or(BAD_PARAMETER)?;
                let frame = offline.bytes_per_frame();
                if buffer.queued || u64::from(fourth) * u64::from(frame) > u64::from(buffer.capacity) {
                    return Err(BAD_PARAMETER);
                }
                let data = read_word(memory, third + 4)?;
                let size = fourth * frame;
                if size != 0 && !writable(memory, data, u64::from(size)) {
                    return Err(BAD_PARAMETER);
                }
                let (pcm, used) = offline.render(fourth);
                if !pcm.is_empty() && !memory.write_raw(data, &pcm) {
                    return Err(BAD_PARAMETER);
                }
                write_word(memory, third + 8, pcm.len() as u32)?;
                if crate::audio_tap::recording() && fourth != 0 {
                    let audible = offline.is_pcm16() && crate::audio_tap::audible_pcm16(&pcm);
                    crate::audio_tap::record(crate::audio_tap::AudioPath::QueueOfflineRender, id, pcm.len() as u32, audible);
                }
                for address in used {
                    if let Some(buffer) = queue.buffers.get_mut(&address) {
                        buffer.queued = false;
                        self.callbacks.push((queue.callback, [queue.context, id, address]));
                    }
                }
                Ok(())
            }
            Call::AllocateBuffer => queue.allocate(memory, vm, second, 0, third),
            Call::AllocateBufferWithPacketDescriptions => {
                queue.allocate(memory, vm, second, third, fourth)
            }
            Call::GetProperty => {
                if second != IS_RUNNING {
                    return Err(INVALID_PROPERTY);
                }
                if !writable(memory, third, 4)
                    || !writable(memory, fourth, 4)
                    || read_word(memory, fourth)? < 4
                {
                    return Err(BAD_PARAMETER);
                }
                let mut running = 0;
                let mut size = 4;
                status(unsafe {
                    AudioQueueGetProperty(queue.host, second, &mut running, &mut size)
                })?;
                write_word(memory, third, running)?;
                write_word(memory, fourth, size)
            }
            Call::AddPropertyListener => queue.add_property_listener(second, third, fourth),
            Call::FreeBuffer => queue.free(memory, vm, second),
            Call::Dispose => {
                // Closing from the process thread waits for host completion callbacks.
                queue.close()?;
                let queue = self.queues.remove(&id).unwrap();
                for (address, buffer) in &queue.buffers {
                    let _ = vm.deallocate(memory, *address, buffer.length);
                }
                Ok(())
            }
            Call::Enqueue | Call::EnqueueWithParameters => {
                let mut options = EnqueueOptions::default();
                if matches!(call, Call::EnqueueWithParameters) {
                    options.trim_start = read_word(memory, stack)?;
                    options.trim_end = read_word(memory, stack.wrapping_add(4))?;
                    let events = read_word(memory, stack.wrapping_add(8))?;
                    let time = read_word(memory, stack.wrapping_add(16))?;
                    options.timestamp_out = read_word(memory, stack.wrapping_add(20))?;
                    if events != 0
                        || options.timestamp_out != 0
                            && !writable(memory, options.timestamp_out, 64)
                    {
                        return Err(BAD_PARAMETER);
                    }
                    options.timestamp = timestamp(memory, time)?;
                }
                queue.enqueue(memory, second, third, fourth, options)?;
                if crate::audio_tap::recording() {
                    let size = read_word(memory, second.wrapping_add(8)).unwrap_or(0);
                    let samples = read_bytes(memory, second + BUFFER_HEADER, size).unwrap_or_default();
                    let audible = !queue.linear_pcm || crate::audio_tap::audible_pcm16(&samples);
                    crate::audio_tap::record(crate::audio_tap::AudioPath::QueueBuffer, id, size, audible);
                }
                Ok(())
            }
            Call::Start => {
                let time = timestamp(memory, second)?;
                status(unsafe { AudioQueueStart(queue.host, optional_ref(&time)) })
            }
            Call::Prime => {
                if third != 0 && !writable(memory, third, 4) {
                    return Err(BAD_PARAMETER);
                }
                let mut prepared = 0;
                status(unsafe { AudioQueuePrime(queue.host, second, &mut prepared) })?;
                if third != 0 {
                    write_word(memory, third, prepared)?;
                }
                Ok(())
            }
            Call::Stop => status(unsafe { AudioQueueStop(queue.host, u8::from(second != 0)) }),
            Call::Pause => status(unsafe { AudioQueuePause(queue.host) }),
            Call::Reset => status(unsafe { AudioQueueReset(queue.host) }),
            Call::Flush => status(unsafe { AudioQueueFlush(queue.host) }),
            Call::SetParameter => {
                let value = f32::from_bits(third);
                if !value.is_finite() {
                    return Err(BAD_PARAMETER);
                }
                let result = unsafe {
                    AudioQueueSetParameter(
                        queue.host,
                        second,
                        if second == VOLUME && !self.enabled {
                            0.0
                        } else {
                            value
                        },
                    )
                };
                if result == 0 && second == VOLUME {
                    queue.volume = value;
                }
                status(result)
            }
            Call::SetProperty => {
                // The magic cookie and channel layout are plain bytes. CF objects and other
                // pointer-bearing AudioToolbox properties require translation before forwarding.
                match second {
                    MAGIC_COOKIE => {
                        let cookie = read_bytes(memory, third, fourth)?;
                        if let Some(offline) = queue.offline.as_mut() {
                            offline.set_cookie(&cookie)?;
                        }
                        queue.cookie.clone_from(&cookie);
                        status(unsafe {
                            AudioQueueSetProperty(queue.host, second, cookie.as_ptr().cast(), fourth)
                        })
                    }
                    CHANNEL_LAYOUT => {
                        // AudioChannelLayout: three UInt32s, then 20-byte channel descriptions.
                        let layout = read_bytes(memory, third, fourth)?;
                        let channels = layout
                            .get(8..12)
                            .map(|count| u64::from(u32::from_le_bytes(count.try_into().unwrap())));
                        if channels.is_none_or(|channels| u64::from(fourth) < 12 + channels * 20) {
                            return Err(BAD_PARAMETER);
                        }
                        match unsafe {
                            AudioQueueSetProperty(queue.host, second, layout.as_ptr().cast(), fourth)
                        } {
                            // The stream format's channel count already gives the default layout.
                            INVALID_PROPERTY => Ok(()),
                            result => status(result),
                        }
                    }
                    // The host picks its own decoder; a software or hardware preference is moot.
                    HARDWARE_CODEC_POLICY if fourth == 4 => read_word(memory, third).map(drop),
                    HARDWARE_CODEC_POLICY => Err(BAD_PARAMETER),
                    _ => Err(INVALID_PROPERTY),
                }
            }
            Call::CreateTimeline => {
                if !writable(memory, second, 4) || queue.timelines.len() >= MAX_BUFFERS {
                    return Err(BAD_PARAMETER);
                }
                let next = queue.next_timeline.checked_add(1).ok_or(NO_MEMORY)?;
                let mut host = ptr::null_mut();
                status(unsafe { AudioQueueCreateTimeline(queue.host, &mut host) })?;
                write_word(memory, second, queue.next_timeline)?;
                queue.timelines.insert(queue.next_timeline, host);
                queue.next_timeline = next;
                Ok(())
            }
            Call::DisposeTimeline => {
                let &timeline = queue.timelines.get(&second).ok_or(BAD_PARAMETER)?;
                status(unsafe { AudioQueueDisposeTimeline(queue.host, timeline) })?;
                queue.timelines.remove(&second);
                Ok(())
            }
            Call::GetCurrentTime => {
                if !writable(memory, third, 64) || fourth != 0 && !writable(memory, fourth, 1) {
                    return Err(BAD_PARAMETER);
                }
                let timeline = if second == 0 {
                    ptr::null_mut()
                } else {
                    *queue.timelines.get(&second).ok_or(BAD_PARAMETER)?
                };
                let mut output = [0u64; 8];
                let mut discontinuity = 0;
                status(unsafe {
                    AudioQueueGetCurrentTime(queue.host, timeline, &mut output, &mut discontinuity)
                })?;
                write_timestamp(memory, third, output)?;
                if fourth != 0 {
                    memory
                        .write8(fourth, discontinuity)
                        .map_err(|_| BAD_PARAMETER)?;
                }
                Ok(())
            }
        }
    }
}

fn supports_imports<'a>(symbols: impl Iterator<Item = &'a [u8]>) -> bool {
    let mut opens_output = false;
    for symbol in symbols {
        let Some(name) = symbol.strip_prefix(b"_AudioQueue") else {
            // AVAudioPlayer opens output queues inside the iOS 6 framework.
            opens_output |= symbol == b"_OBJC_CLASS_$_AVAudioPlayer";
            continue;
        };
        // A guest implementation cannot consume an opaque handle from a host queue.
        if !HOOKS.iter().any(|&(_, _, supported)| name == supported) {
            return false;
        }
        opens_output |= name == b"NewOutput";
    }
    opens_output
}

#[cfg(test)]
mod tests {
    use super::supports_imports;

    #[test]
    fn routes_only_supported_output_queue_imports() {
        let mut symbols = vec![
            b"_AudioQueueNewOutput".as_slice(),
            b"_AudioFileReadPacketData",
            b"_AudioQueueAllocateBuffer",
            b"_AudioQueueAllocateBufferWithPacketDescriptions",
        ];
        assert!(supports_imports(symbols.iter().copied()));
        // FMOD decodes compressed streams with offline rendering.
        symbols.extend([b"_AudioQueueOfflineRender".as_slice(), b"_AudioQueueSetOfflineRenderFormat"]);
        assert!(supports_imports(symbols.iter().copied()));
        symbols.push(b"_AudioQueueNewInput");
        assert!(!supports_imports(symbols.into_iter()));
        assert!(!supports_imports(
            [b"_AudioQueueStart".as_slice()].into_iter()
        ));
    }

    #[test]
    fn routes_queue_playback_through_av_audio_player() {
        let player = b"_OBJC_CLASS_$_AVAudioPlayer".as_slice();
        assert!(supports_imports([player].into_iter()));
        assert!(!supports_imports([player, b"_AudioQueueNewInput"].into_iter()));
        assert!(!supports_imports([b"_OBJC_CLASS_$_AVAudioRecorder".as_slice()].into_iter()));
    }
}

struct Queue {
    host: HostQueue,
    callback: u32,
    context: u32,
    // A separate allocation keeps the callback context stable if its owner moves.
    completed: Box<Completions>,
    running_listeners: Vec<(u32, u32)>,
    pending_listeners: VecDeque<(u32, u32)>,
    buffers: HashMap<u32, Buffer>,
    timelines: HashMap<u32, *mut c_void>,
    next_timeline: u32,
    volume: f32,
    /// 16-bit linear PCM, which the audio tap can look into.
    linear_pcm: bool,
    /// The stream format, as the host lays it out.
    format: offline::Description,
    cookie: Vec<u8>,
    /// Set with an offline render format: buffers are decoded for AudioQueueOfflineRender.
    offline: Option<offline::Offline>,
}

impl Queue {
    fn open(format: &[u8; 40], callback: u32, context: u32, id: u32) -> Result<Self, i32> {
        // 'lpcm' with 16-bit integer samples; the ASBD's words are little-endian.
        let linear_pcm =
            format[8..12] == *b"mcpl" && format[12] & 1 == 0 && format[32..36] == 16u32.to_le_bytes();
        let format = align_record(*format);
        let mut queue = Self {
            host: ptr::null_mut(),
            callback,
            context,
            completed: Box::new(Completions { queue: id, events: Mutex::new(VecDeque::with_capacity(MAX_BUFFERS)) }),
            running_listeners: Vec::new(),
            pending_listeners: VecDeque::new(),
            buffers: HashMap::new(),
            timelines: HashMap::new(),
            next_timeline: 1,
            volume: 1.0,
            linear_pcm,
            format,
            cookie: Vec::new(),
            offline: None,
        };
        let data = (&mut *queue.completed as *mut Completions).cast();
        status(unsafe {
            AudioQueueNewOutput(
                &format,
                completed,
                data,
                ptr::null(),
                ptr::null(),
                0,
                &mut queue.host,
            )
        })?;
        Ok(queue)
    }

    fn add_property_listener(
        &mut self,
        property: u32,
        callback: u32,
        context: u32,
    ) -> Result<(), i32> {
        if property != IS_RUNNING {
            return Err(INVALID_PROPERTY);
        }
        if callback == 0 || self.running_listeners.len() >= MAX_BUFFERS {
            return Err(BAD_PARAMETER);
        }
        if self.running_listeners.is_empty() {
            let data = (&mut *self.completed as *mut Completions).cast();
            status(unsafe {
                AudioQueueAddPropertyListener(self.host, property, running_changed, data)
            })?;
        }
        if !self.running_listeners.contains(&(callback, context)) {
            self.running_listeners.push((callback, context));
        }
        Ok(())
    }

    fn close(&mut self) -> Result<(), i32> {
        if !self.host.is_null() {
            status(unsafe { AudioQueueDispose(self.host, 1) })?;
            self.host = ptr::null_mut();
        }
        Ok(())
    }

    fn allocate(
        &mut self,
        memory: &mut Memory,
        vm: &mut Vm,
        capacity: u32,
        descriptions: u32,
        output: u32,
    ) -> Result<(), i32> {
        if capacity == 0
            || capacity > MAX_BYTES
            || descriptions > MAX_BYTES / PACKET_DESCRIPTION
            || self.buffers.len() >= MAX_BUFFERS
            || !writable(memory, output, 4)
        {
            return Err(BAD_PARAMETER);
        }
        // Packet descriptions follow the audio data, aligned for their 64-bit offsets.
        let descriptions_at = (BUFFER_HEADER + capacity).next_multiple_of(8);
        let length = if descriptions == 0 {
            BUFFER_HEADER + capacity
        } else {
            descriptions_at + descriptions * PACKET_DESCRIPTION
        };
        let address = vm
            .allocate(memory, length, (PROT_R | PROT_W) as u32)
            .map_err(|_| NO_MEMORY)?;
        let mut host = ptr::null_mut();
        let result = status(unsafe { AudioQueueAllocateBuffer(self.host, capacity, &mut host) });
        if let Err(error) = result {
            let _ = vm.deallocate(memory, address, length);
            return Err(error);
        }
        let mut header = [0; BUFFER_HEADER as usize];
        header[..4].copy_from_slice(&capacity.to_le_bytes());
        header[4..8].copy_from_slice(&(address + BUFFER_HEADER).to_le_bytes());
        if descriptions != 0 {
            header[16..20].copy_from_slice(&descriptions.to_le_bytes());
            header[20..24].copy_from_slice(&(address + descriptions_at).to_le_bytes());
        }
        if !memory.write_raw(address, &header) || write_word(memory, output, address).is_err() {
            unsafe { AudioQueueFreeBuffer(self.host, host) };
            let _ = vm.deallocate(memory, address, length);
            return Err(BAD_PARAMETER);
        }
        self.buffers.insert(
            address,
            Buffer {
                host,
                capacity,
                length,
                descriptions,
                queued: false,
            },
        );
        Ok(())
    }

    fn free(&mut self, memory: &mut Memory, vm: &mut Vm, address: u32) -> Result<(), i32> {
        let buffer = self.buffers.get(&address).ok_or(BAD_PARAMETER)?;
        status(unsafe { AudioQueueFreeBuffer(self.host, buffer.host) })?;
        if let Some(offline) = self.offline.as_mut() {
            offline.remove(address);
        }
        let host = buffer.host as usize;
        self.completed
            .lock()
            .unwrap()
            .retain(|event| !matches!(event, Event::Buffer(done) if *done == host));
        let _ = vm.deallocate(memory, address, buffer.length);
        self.buffers.remove(&address);
        Ok(())
    }

    fn enqueue(
        &mut self,
        memory: &mut Memory,
        address: u32,
        mut count: u32,
        mut descriptions: u32,
        options: EnqueueOptions,
    ) -> Result<(), i32> {
        let buffer = self.buffers.get_mut(&address).ok_or(BAD_PARAMETER)?;
        let size = read_word(memory, address + 8)?;
        if count == 0 && buffer.descriptions != 0 {
            // A buffer with its own packet descriptions is enqueued without separate ones.
            descriptions = read_word(memory, address + 20)?;
            count = read_word(memory, address + 24)?;
        }
        if buffer.queued || size > buffer.capacity || count > MAX_BYTES / 16 {
            return Err(BAD_PARAMETER);
        }
        let bytes = read_bytes(memory, address + BUFFER_HEADER, size)?;
        let packets = if count != 0 {
            let bytes = read_bytes(memory, descriptions, count * PACKET_DESCRIPTION)?;
            let packets: Vec<_> = bytes
                .chunks_exact(PACKET_DESCRIPTION as usize)
                .map(|entry| Packet {
                    offset: i64::from_le_bytes(entry[..8].try_into().unwrap()),
                    frames: u32::from_le_bytes(entry[8..12].try_into().unwrap()),
                    bytes: u32::from_le_bytes(entry[12..].try_into().unwrap()),
                })
                .collect();
            if packets.iter().any(|packet| {
                packet.offset < 0
                    || packet.offset as u64 + u64::from(packet.bytes) > u64::from(size)
            }) {
                return Err(BAD_PARAMETER);
            }
            packets
        } else {
            Vec::new()
        };
        if let Some(offline) = self.offline.as_mut() {
            offline.enqueue(offline::Input { address, data: bytes, packets });
            buffer.queued = true;
            if options.timestamp_out != 0 {
                write_timestamp(memory, options.timestamp_out, [0; 8])?;
            }
            return Ok(());
        }
        let mut actual = [0u64; 8];
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), (*buffer.host).data.cast(), bytes.len());
            (*buffer.host).size = size;
            status(AudioQueueEnqueueBufferWithParameters(
                self.host,
                buffer.host,
                count,
                if count == 0 {
                    ptr::null()
                } else {
                    packets.as_ptr()
                },
                options.trim_start,
                options.trim_end,
                0,
                ptr::null(),
                optional_ref(&options.timestamp),
                if options.timestamp_out == 0 {
                    ptr::null_mut()
                } else {
                    &mut actual
                },
            ))?;
        }
        buffer.queued = true;
        if options.timestamp_out != 0 {
            write_timestamp(memory, options.timestamp_out, actual)?;
        }
        Ok(())
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        if self.close().is_err() {
            // The OS may still call our context if synchronous disposal failed.
            let _ = Box::leak(std::mem::take(&mut self.completed));
        }
    }
}

struct Buffer {
    host: HostBuffer,
    capacity: u32,
    /// The guest allocation: header, audio data and packet descriptions.
    length: u32,
    descriptions: u32,
    queued: bool,
}

#[derive(Default)]
struct EnqueueOptions {
    trim_start: u32,
    trim_end: u32,
    timestamp: Option<[u64; 8]>,
    timestamp_out: u32,
}

fn writable(memory: &Memory, address: u32, size: u64) -> bool {
    address != 0 && range_allows(memory, address, size, PROT_W as u32)
}

fn read_word(memory: &mut Memory, address: u32) -> Result<u32, i32> {
    memory.read32(address).map_err(|_| BAD_PARAMETER)
}

fn write_word(memory: &mut Memory, address: u32, value: u32) -> Result<(), i32> {
    memory.write32(address, value).map_err(|_| BAD_PARAMETER)
}

fn read_bytes(memory: &Memory, address: u32, size: u32) -> Result<Vec<u8>, i32> {
    if size > MAX_BYTES
        || size != 0 && !range_allows(memory, address, u64::from(size), PROT_R as u32)
    {
        return Err(BAD_PARAMETER);
    }
    let mut bytes = vec![0; size as usize];
    memory
        .read_raw(address, &mut bytes)
        .then_some(bytes)
        .ok_or(BAD_PARAMETER)
}

fn read_record<const N: usize>(memory: &Memory, address: u32) -> Result<[u8; N], i32> {
    let mut bytes = [0; N];
    (range_allows(memory, address, N as u64, PROT_R as u32) && memory.read_raw(address, &mut bytes))
        .then_some(bytes)
        .ok_or(BAD_PARAMETER)
}

fn align_record<const N: usize, const WORDS: usize>(bytes: [u8; N]) -> [u64; WORDS] {
    std::array::from_fn(|i| u64::from_le_bytes(bytes[i * 8..(i + 1) * 8].try_into().unwrap()))
}

fn timestamp(memory: &Memory, address: u32) -> Result<Option<[u64; 8]>, i32> {
    if address == 0 {
        Ok(None)
    } else {
        Ok(Some(align_record(read_record::<64>(memory, address)?)))
    }
}

fn write_timestamp(memory: &mut Memory, address: u32, value: [u64; 8]) -> Result<(), i32> {
    let mut bytes = [0; 64];
    for (target, word) in bytes.chunks_exact_mut(8).zip(value) {
        target.copy_from_slice(&word.to_le_bytes());
    }
    memory
        .write_raw(address, &bytes)
        .then_some(())
        .ok_or(BAD_PARAMETER)
}

fn optional_ref<T>(value: &Option<T>) -> *const T {
    value.as_ref().map_or(ptr::null(), std::ptr::from_ref)
}

fn status(result: i32) -> Result<(), i32> {
    if result == 0 {
        Ok(())
    } else {
        Err(result)
    }
}

type HostQueue = *mut c_void;
type HostBuffer = *mut NativeBuffer;
type Completion = unsafe extern "C" fn(*mut c_void, HostQueue, HostBuffer);
type PropertyListener = unsafe extern "C" fn(*mut c_void, HostQueue, u32);

enum Event {
    Buffer(usize),
    RunningChanged,
}

/// What the host reported for one queue, for its worker to pass on to the guest.
#[derive(Default)]
struct Completions {
    /// The guest's ID for the queue.
    queue: u32,
    events: Mutex<VecDeque<Event>>,
}

impl std::ops::Deref for Completions {
    type Target = Mutex<VecDeque<Event>>;

    fn deref(&self) -> &Self::Target {
        &self.events
    }
}

unsafe extern "C" fn completed(context: *mut c_void, _: HostQueue, buffer: HostBuffer) {
    let completed = &*context.cast::<Completions>();
    // When the host finished it, which is when a queue the guest refills too late runs dry.
    crate::audio_tap::record(crate::audio_tap::AudioPath::QueueBufferPlayed, completed.queue, 0, false);
    if let Ok(mut queue) = completed.lock() {
        queue.push_back(Event::Buffer(buffer as usize));
    }
}

unsafe extern "C" fn running_changed(context: *mut c_void, _: HostQueue, _: u32) {
    let completed = &*context.cast::<Completions>();
    if let Ok(mut queue) = completed.lock() {
        if !queue
            .iter()
            .any(|event| matches!(event, Event::RunningChanged))
        {
            queue.push_back(Event::RunningChanged);
        }
    }
}

#[repr(C)]
struct NativeBuffer {
    capacity: u32,
    data: *mut c_void,
    size: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Packet {
    offset: i64,
    frames: u32,
    bytes: u32,
}

/// The host's AudioToolbox, or a silent stand-in for a queue it couldn't open: with
/// `PQ_HOST_AUDIO_UNAVAILABLE` set, as on a phone whose audio another app holds, it never opens one.
#[cfg(target_vendor = "apple")]
#[allow(non_snake_case)]
mod host {
    use super::{virtual_queue, Completion, HostBuffer, HostQueue, Packet, PropertyListener};
    use std::ffi::c_void;
    use std::sync::Mutex;

    /// The queues the stand-in keeps.
    static VIRTUAL: Mutex<Vec<usize>> = Mutex::new(Vec::new());

    pub(super) fn is_virtual(queue: HostQueue) -> bool {
        VIRTUAL.lock().unwrap_or_else(|error| error.into_inner()).contains(&(queue as usize))
    }

    pub(super) unsafe fn AudioQueueNewOutput(
        format: *const [u64; 5],
        callback: Completion,
        user_data: *mut c_void,
        run_loop: *const c_void,
        mode: *const c_void,
        flags: u32,
        output: *mut HostQueue,
    ) -> i32 {
        if !crate::openal::host_audio_unavailable()
            && ffi::AudioQueueNewOutput(format, callback, user_data, run_loop, mode, flags, output) == 0
        {
            return 0;
        }
        let result = virtual_queue::AudioQueueNewOutput(format, callback, user_data, run_loop, mode, flags, output);
        if result == 0 {
            VIRTUAL.lock().unwrap_or_else(|error| error.into_inner()).push(*output as usize);
        }
        result
    }

    pub(super) unsafe fn AudioQueueDispose(queue: HostQueue, immediate: u8) -> i32 {
        if !is_virtual(queue) {
            return ffi::AudioQueueDispose(queue, immediate);
        }
        VIRTUAL.lock().unwrap_or_else(|error| error.into_inner()).retain(|&known| known != queue as usize);
        virtual_queue::AudioQueueDispose(queue, immediate)
    }

    macro_rules! dispatch {
        ($(fn $name:ident($queue:ident: HostQueue $(, $argument:ident: $type:ty)*);)+) => {
            $(pub(super) unsafe fn $name($queue: HostQueue $(, $argument: $type)*) -> i32 {
                if is_virtual($queue) {
                    virtual_queue::$name($queue $(, $argument)*)
                } else {
                    ffi::$name($queue $(, $argument)*)
                }
            })+
        };
    }

    dispatch! {
        fn AudioQueueAllocateBuffer(queue: HostQueue, size: u32, output: *mut HostBuffer);
        fn AudioQueueFreeBuffer(queue: HostQueue, buffer: HostBuffer);
        fn AudioQueueEnqueueBufferWithParameters(
            queue: HostQueue,
            buffer: HostBuffer,
            count: u32,
            packets: *const Packet,
            trim_start: u32,
            trim_end: u32,
            parameters: u32,
            events: *const c_void,
            start: *const [u64; 8],
            actual_start: *mut [u64; 8]
        );
        fn AudioQueueStart(queue: HostQueue, timestamp: *const [u64; 8]);
        fn AudioQueuePrime(queue: HostQueue, frames: u32, prepared: *mut u32);
        fn AudioQueueStop(queue: HostQueue, immediate: u8);
        fn AudioQueuePause(queue: HostQueue);
        fn AudioQueueReset(queue: HostQueue);
        fn AudioQueueFlush(queue: HostQueue);
        fn AudioQueueSetParameter(queue: HostQueue, parameter: u32, value: f32);
        fn AudioQueueSetProperty(queue: HostQueue, property: u32, value: *const c_void, size: u32);
        fn AudioQueueCreateTimeline(queue: HostQueue, output: *mut *mut c_void);
        fn AudioQueueGetProperty(queue: HostQueue, property: u32, value: *mut u32, size: *mut u32);
        fn AudioQueueAddPropertyListener(
            queue: HostQueue,
            property: u32,
            listener: PropertyListener,
            context: *mut c_void
        );
        fn AudioQueueDisposeTimeline(queue: HostQueue, timeline: *mut c_void);
        fn AudioQueueGetCurrentTime(
            queue: HostQueue,
            timeline: *mut c_void,
            timestamp: *mut [u64; 8],
            discontinuity: *mut u8
        );
    }

    mod ffi {
        use super::super::{Completion, HostBuffer, HostQueue, Packet, PropertyListener};
        use std::ffi::c_void;

        #[link(name = "AudioToolbox", kind = "framework")]
        extern "C" {
            pub(super) fn AudioQueueNewOutput(
                format: *const [u64; 5],
                callback: Completion,
                user_data: *mut c_void,
                run_loop: *const c_void,
                mode: *const c_void,
                flags: u32,
                output: *mut HostQueue,
            ) -> i32;
            pub(super) fn AudioQueueDispose(queue: HostQueue, immediate: u8) -> i32;
            pub(super) fn AudioQueueAllocateBuffer(queue: HostQueue, size: u32, output: *mut HostBuffer) -> i32;
            pub(super) fn AudioQueueFreeBuffer(queue: HostQueue, buffer: HostBuffer) -> i32;
            pub(super) fn AudioQueueEnqueueBufferWithParameters(
                queue: HostQueue,
                buffer: HostBuffer,
                count: u32,
                packets: *const Packet,
                trim_start: u32,
                trim_end: u32,
                parameters: u32,
                events: *const c_void,
                start: *const [u64; 8],
                actual_start: *mut [u64; 8],
            ) -> i32;
            pub(super) fn AudioQueueStart(queue: HostQueue, timestamp: *const [u64; 8]) -> i32;
            pub(super) fn AudioQueuePrime(queue: HostQueue, frames: u32, prepared: *mut u32) -> i32;
            pub(super) fn AudioQueueStop(queue: HostQueue, immediate: u8) -> i32;
            pub(super) fn AudioQueuePause(queue: HostQueue) -> i32;
            pub(super) fn AudioQueueReset(queue: HostQueue) -> i32;
            pub(super) fn AudioQueueFlush(queue: HostQueue) -> i32;
            pub(super) fn AudioQueueSetParameter(queue: HostQueue, parameter: u32, value: f32) -> i32;
            pub(super) fn AudioQueueSetProperty(
                queue: HostQueue,
                property: u32,
                value: *const c_void,
                size: u32,
            ) -> i32;
            pub(super) fn AudioQueueCreateTimeline(queue: HostQueue, output: *mut *mut c_void) -> i32;
            pub(super) fn AudioQueueGetProperty(
                queue: HostQueue,
                property: u32,
                value: *mut u32,
                size: *mut u32,
            ) -> i32;
            pub(super) fn AudioQueueAddPropertyListener(
                queue: HostQueue,
                property: u32,
                listener: PropertyListener,
                context: *mut c_void,
            ) -> i32;
            pub(super) fn AudioQueueDisposeTimeline(queue: HostQueue, timeline: *mut c_void) -> i32;
            pub(super) fn AudioQueueGetCurrentTime(
                queue: HostQueue,
                timeline: *mut c_void,
                timestamp: *mut [u64; 8],
                discontinuity: *mut u8,
            ) -> i32;
        }
    }
}
