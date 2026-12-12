//! The RemoteIO output audio unit. On a phone it belongs to mediaserverd, which doesn't run here,
//! so AudioToolbox's component and audio unit calls stop for the runtime when they name RemoteIO
//! (or Voice-Processing IO): the runtime keeps the unit's properties, and while it runs, a guest
//! worker thread calls the app's render callback on the clock, a slice at a time, and plays what
//! it renders on the host. Without a host output the slices are still rendered on time and
//! dropped, so apps that pace themselves by their render callback keep running.
//!
//! Calls for every other component (converters, mixers) go on to the firmware. A RemoteIO input
//! connected to another unit (`kAudioUnitProperty_MakeConnection`, as AUGraph connects nodes)
//! pulls from it with `AudioUnitRender`.

#[cfg(target_os = "android")]
use crate::android_audio::PcmStream;
#[cfg(target_vendor = "apple")]
use crate::openal::PcmStream;
use crate::guest_call::GuestStack;
use crate::macho::Image;
use crate::vm::{range_allows, Vm};
use pqcpu::cpu::Cpu;
use pqcpu::mem::{Memory, PAGE_SIZE, PROT_R, PROT_W};
use pqcpu::{state_reg_write, REG_PC_INTERWORK};
use std::collections::HashMap;
use std::time::{Duration, Instant};

// AudioToolbox exports in the verified iPhone3,1 10A403 shared cache (Thumb; the low bit clear).
const FIND_NEXT: u32 = 0x376a6b38;
const GET_DESCRIPTION: u32 = 0x3767ea70;
const INSTANCE_NEW: u32 = 0x3767ead8;
const INSTANCE_DISPOSE: u32 = 0x376934a8;
const INSTANCE_GET_COMPONENT: u32 = 0x3767f66c;
const INSTANCE_CAN_DO: u32 = 0x376808bc;
const INITIALIZE: u32 = 0x37682188;
const UNINITIALIZE: u32 = 0x37683e4c;
const SET_PROPERTY: u32 = 0x376809d8;
const GET_PROPERTY: u32 = 0x376812e8;
/// kAudioUnitProperty_ClassInfo.
const CLASS_INFO: u32 = 0;
/// Where in the page `class_info_code` is.
const CLASS_INFO_CODE: u32 = 16;

/// Thumb code that stores a new empty CFMutableDictionary at the address in r0 and returns 0:
/// `*r0 = CFDictionaryCreateMutable(NULL, 0, &kCFTypeDictionaryKeyCallBacks,
/// &kCFTypeDictionaryValueCallBacks)`, with the addresses of the 10A403 CoreFoundation.
fn class_info_code() -> Vec<u8> {
    let code: [u16; 12] = [
        0xb510, // push {r4, lr}
        0x4604, // mov r4, r0
        0x2000, // movs r0, #0
        0x2100, // movs r1, #0
        0x4a03, // ldr r2, [pc, #12]
        0x4b04, // ldr r3, [pc, #16]
        0xf8df, 0xc010, // ldr.w r12, [pc, #16]
        0x47e0, // blx r12
        0x6020, // str r0, [r4]
        0x2000, // movs r0, #0
        0xbd10, // pop {r4, pc}
    ];
    code.iter()
        .flat_map(|half| half.to_le_bytes())
        .chain([0x3997c8d8u32, 0x3997c908, 0x321971d8 | 1].iter().flat_map(|word| word.to_le_bytes()))
        .collect()
}
const GET_PROPERTY_INFO: u32 = 0x3779efc0;
const ADD_PROPERTY_LISTENER: u32 = 0x3779f01c;
const REMOVE_PROPERTY_LISTENER: u32 = 0x3779f078;
const ADD_RENDER_NOTIFY: u32 = 0x3779f0d4;
const REMOVE_RENDER_NOTIFY: u32 = 0x3779f11c;
const SET_PARAMETER: u32 = 0x37681e10;
const GET_PARAMETER: u32 = 0x3779f164;
const RENDER: u32 = 0x376b8efc;
const RESET: u32 = 0x376c6138;
const OUTPUT_START: u32 = 0x3779f26c;
const OUTPUT_STOP: u32 = 0x3779f2ac;
const HOOKS: [u32; 21] = [
    FIND_NEXT,
    GET_DESCRIPTION,
    INSTANCE_NEW,
    INSTANCE_DISPOSE,
    INSTANCE_GET_COMPONENT,
    INSTANCE_CAN_DO,
    INITIALIZE,
    UNINITIALIZE,
    SET_PROPERTY,
    GET_PROPERTY,
    GET_PROPERTY_INFO,
    ADD_PROPERTY_LISTENER,
    REMOVE_PROPERTY_LISTENER,
    ADD_RENDER_NOTIFY,
    REMOVE_RENDER_NOTIFY,
    SET_PARAMETER,
    GET_PARAMETER,
    RENDER,
    RESET,
    OUTPUT_START,
    OUTPUT_STOP,
];

const fn code(name: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*name)
}

const OUTPUT_TYPE: u32 = code(b"auou");
const REMOTE_IO: u32 = code(b"rioc");
const VOICE_PROCESSING_IO: u32 = code(b"vpio");
const APPLE: u32 = code(b"appl");
const LINEAR_PCM: u32 = code(b"lpcm");

// Audio unit properties.
const MAKE_CONNECTION: u32 = 1;
const SAMPLE_RATE: u32 = 2;
const STREAM_FORMAT: u32 = 8;
const ELEMENT_COUNT: u32 = 11;
const LATENCY: u32 = 12;
const MAXIMUM_FRAMES_PER_SLICE: u32 = 14;
const SET_RENDER_CALLBACK: u32 = 23;
const SHOULD_ALLOCATE_BUFFER: u32 = 51;
const IS_RUNNING: u32 = 2001;
const ENABLE_IO: u32 = 2003;

const INPUT_SCOPE: u32 = 1;
const OUTPUT_SCOPE: u32 = 2;

const BAD_PARAMETER: i32 = -50;
const NO_MEMORY: i32 = -108;
const INVALID_PROPERTY: i32 = -10879;
const INVALID_ELEMENT: i32 = -10877;
const FORMAT_NOT_SUPPORTED: i32 = -10868;
const INVALID_PROPERTY_VALUE: i32 = -10851;
/// kAudioUnitRenderAction_OutputIsSilence.
const OUTPUT_IS_SILENCE: u32 = 1 << 4;

/// What iOS 6's RemoteIO renders at by default: 1,024 frames, 23 ms at 44.1 kHz.
const SLICE_FRAMES: u32 = 1024;
const DEFAULT_MAXIMUM_FRAMES: u32 = 4096;
const SAMPLE_RATE_DEFAULT: f64 = 44_100.0;
/// How far ahead of the host's clock the slices are rendered.
const LEAD: Duration = Duration::from_millis(70);
/// A unit further behind than this, because the guest ran slowly, skips ahead instead.
const MAX_BEHIND: Duration = Duration::from_millis(250);
const MAX_UNITS: usize = 16;
const MAX_PROPERTY: u32 = 256;
/// The guest memory of a running unit: its action flags, time stamp and buffer list, then the
/// samples the callback renders into.
const BLOCK_SIZE: u32 = 64 * 1024;
const FLAGS_AT: u32 = 0;
const TIME_STAMP_AT: u32 = 0x10;
const BUFFER_LIST_AT: u32 = 0x60;
const SAMPLES_AT: u32 = 0x200;
const MAX_CHANNELS: u32 = 8;

// The runtime's page: the worker thread's entry and the breakpoint the callbacks return to,
// then the handles it gives the guest.
const WORKER: u32 = 0;
const RENDERED: u32 = 2;
const COMPONENTS: u32 = 0x100;
const INSTANCES: u32 = 0x200;

/// What the process does after a RemoteIO breakpoint.
pub(crate) enum Stop {
    /// Return this from the call.
    Return(u32),
    /// Run the firmware's own function: the call is for another component.
    PassThrough,
    /// The registers are set; carry on.
    Continue,
    /// The worker has nothing to render before then.
    Sleep(Instant),
}

pub(crate) struct RemoteIo {
    page: u32,
    units: HashMap<u32, Unit>,
    enabled: bool,
    pub(crate) worker_thread: Option<u32>,
    rendering: Option<Render>,
}

struct Unit {
    subtype: u32,
    formats: HashMap<(u32, u32), [u8; 40]>,
    callback: Option<(u32, u32)>,
    connection: Option<(u32, u32)>,
    maximum_frames: u32,
    properties: HashMap<(u32, u32, u32), Vec<u8>>,
    running: Option<Clock>,
    block: u32,
    sample_time: f64,
    stream: PcmStream,
}

struct Clock {
    started: Instant,
    frames: u64,
}

struct Render {
    unit: u32,
    stack: u32,
    frames: u32,
    format: Format,
    block: u32,
}

#[derive(Clone, Copy)]
struct Format {
    rate: f64,
    float: bool,
    big_endian: bool,
    non_interleaved: bool,
    bits: u32,
    fraction: u32,
    channels: u32,
    bytes_per_frame: u32,
}

impl Format {
    fn read(bytes: &[u8; 40]) -> Option<Self> {
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let rate = f64::from_le_bytes(bytes[..8].try_into().unwrap());
        let flags = word(12);
        let (bytes_per_frame, channels, bits) = (word(24), word(28), word(32));
        let non_interleaved = flags & 0x20 != 0;
        let float = flags & 1 != 0;
        let format = Self {
            rate,
            float,
            big_endian: flags & 2 != 0,
            non_interleaved,
            bits,
            fraction: (flags >> 7) & 0x3f,
            channels,
            bytes_per_frame,
        };
        let sample_bytes = bits / 8;
        let valid = word(8) == LINEAR_PCM
            && (8_000.0..=192_000.0).contains(&rate)
            && (1..=MAX_CHANNELS).contains(&channels)
            && if float { bits == 32 } else { matches!(bits, 16 | 32) }
            && bytes_per_frame == if non_interleaved { sample_bytes } else { sample_bytes * channels };
        valid.then_some(format)
    }

    /// iOS 6's audio unit canonical format: 8.24 fixed point, one buffer per channel.
    fn canonical(rate: f64, channels: u32) -> [u8; 40] {
        let mut bytes = [0; 40];
        bytes[..8].copy_from_slice(&rate.to_le_bytes());
        let words = [LINEAR_PCM, 0x4 | 0x8 | 0x20 | (24 << 7), 4, 1, 4, channels, 32, 0];
        for (index, word) in words.into_iter().enumerate() {
            bytes[8 + index * 4..12 + index * 4].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    }

    fn sample(&self, bytes: &[u8]) -> i16 {
        let word = |bytes: [u8; 4]| if self.big_endian { u32::from_be_bytes(bytes) } else { u32::from_le_bytes(bytes) };
        if self.float {
            let value = f32::from_bits(word(bytes[..4].try_into().unwrap()));
            return if value.is_finite() { (value.clamp(-1.0, 1.0) * 32767.0) as i16 } else { 0 };
        }
        if self.bits == 16 {
            let bytes = [bytes[0], bytes[1]];
            return if self.big_endian { i16::from_be_bytes(bytes) } else { i16::from_le_bytes(bytes) };
        }
        let value = i64::from(word(bytes[..4].try_into().unwrap()) as i32);
        // Fixed point with `fraction` bits after the point, or a plain 32-bit integer.
        let value = if self.fraction == 0 { value >> 16 } else { value >> self.fraction.saturating_sub(15).min(31) };
        value.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16
    }
}

impl RemoteIo {
    /// Whether the app opens audio units itself; FMOD and the like link these directly.
    pub(crate) fn supports(image: &Image) -> bool {
        image.imported_symbols().any(|symbol| {
            matches!(symbol, b"_AudioComponentInstanceNew" | b"_AudioOutputUnitStart" | b"_NewAUGraph")
        })
    }

    pub(crate) fn install(cpu: &mut Cpu, vm: &mut Vm, enabled: bool) -> Option<Self> {
        let page = vm.allocate(&mut cpu.mem, PAGE_SIZE, (PROT_R | PROT_W) as u32).ok()?;
        // Two Thumb NOPs: the worker's entry and where the callbacks return to.
        if !cpu.mem.write_raw(page, &[0, 0xbf, 0, 0xbf])
            || !cpu.mem.write_raw(page + CLASS_INFO_CODE, &class_info_code())
            || !cpu.mem.protect(page, u64::from(PAGE_SIZE), 5) {
            let _ = vm.deallocate(&mut cpu.mem, page, PAGE_SIZE);
            return None;
        }
        for address in HOOKS.into_iter().chain([page + WORKER, page + RENDERED]) {
            cpu.breaks.insert(address);
            cpu.mark(address);
        }
        Some(Self { page, units: HashMap::new(), enabled, worker_thread: None, rendering: None })
    }

    /// The worker thread's entry, a Thumb address.
    pub(crate) fn worker_entry(&self) -> u32 {
        (self.page + WORKER) | 1
    }

    /// Whether this call starts a unit, which needs the worker thread.
    pub(crate) fn needs_worker(&self, cpu: &Cpu, address: u32) -> bool {
        address == OUTPUT_START && self.worker_thread.is_none() && self.units.contains_key(&cpu.st.r[0])
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        for unit in self.units.values_mut() {
            unit.stream.set_enabled(enabled);
        }
    }

    /// The worker, if a slice is due and it should run now.
    pub(crate) fn thread_to_schedule(&self) -> Option<u32> {
        let now = Instant::now();
        let due = self.rendering.is_some()
            || self.units.values().any(|unit| unit.next_due().is_some_and(|due| due <= now));
        if due { self.worker_thread } else { None }
    }

    pub(crate) fn on_break(&mut self, cpu: &mut Cpu, vm: &mut Vm, address: u32, host_time: u64) -> Option<Stop> {
        if address == self.page + WORKER {
            return Some(self.next_render(cpu, host_time));
        }
        if address == self.page + RENDERED {
            self.rendered(cpu, vm);
            state_reg_write(&mut cpu.st, REG_PC_INTERWORK, u64::from(self.worker_entry()));
            return Some(Stop::Continue);
        }
        if !HOOKS.contains(&address) {
            return None;
        }
        let [first, second, third, fourth, ..] = cpu.st.r;
        let stack = cpu.st.r[13];
        let ours = self.units.contains_key(&first);
        let result = match address {
            FIND_NEXT => {
                let Some(subtype) = read_bytes::<20>(&cpu.mem, second).and_then(|description| {
                    let word = |at: usize| u32::from_le_bytes(description[at..at + 4].try_into().unwrap());
                    (word(0) == OUTPUT_TYPE
                        && matches!(word(4), REMOTE_IO | VOICE_PROCESSING_IO)
                        && matches!(word(8), 0 | APPLE))
                    .then(|| word(4))
                }) else {
                    return Some(Stop::PassThrough);
                };
                if first == 0 {
                    self.component(subtype)
                } else if self.is_component(first) {
                    0
                } else {
                    return Some(Stop::PassThrough);
                }
            }
            GET_DESCRIPTION if self.is_component(first) => {
                let subtype = if first == self.component(REMOTE_IO) { REMOTE_IO } else { VOICE_PROCESSING_IO };
                status(write_words(&mut cpu.mem, second, &[OUTPUT_TYPE, subtype, APPLE, 0, 0]))
            }
            INSTANCE_NEW if self.is_component(first) => {
                let subtype = if first == self.component(REMOTE_IO) { REMOTE_IO } else { VOICE_PROCESSING_IO };
                self.instance_new(&mut cpu.mem, subtype, second)
            }
            INSTANCE_GET_COMPONENT if ours => self.component(self.units[&first].subtype),
            INSTANCE_CAN_DO if ours => 0,
            INSTANCE_DISPOSE if ours => {
                let unit = self.units.remove(&first).unwrap();
                if unit.block != 0 && self.rendering.as_ref().is_none_or(|render| render.block != unit.block) {
                    let _ = vm.deallocate(&mut cpu.mem, unit.block, BLOCK_SIZE);
                }
                0
            }
            INITIALIZE | UNINITIALIZE | RESET if ours => 0,
            ADD_PROPERTY_LISTENER | REMOVE_PROPERTY_LISTENER | ADD_RENDER_NOTIFY | REMOVE_RENDER_NOTIFY
                if ours => 0,
            SET_PARAMETER if ours => 0,
            GET_PARAMETER if ours => {
                // AudioUnitGetParameter(unit, id, scope, element, &value): RemoteIO has none set.
                let value = read_word(&cpu.mem, stack);
                status(value.is_some_and(|value| write_words(&mut cpu.mem, value, &[0])))
            }
            SET_PROPERTY if ours => {
                let (data, size) = (read_word(&cpu.mem, stack), read_word(&cpu.mem, stack + 4));
                let (Some(data), Some(size)) = (data, size) else {
                    return Some(Stop::Return(BAD_PARAMETER as u32));
                };
                let unit = self.units.get_mut(&first).unwrap();
                unit.set_property(&cpu.mem, second, third, fourth, data, size) as u32
            }
            GET_PROPERTY if ours => {
                let (data, size) = (read_word(&cpu.mem, stack), read_word(&cpu.mem, stack + 4));
                let (Some(data), Some(size_at)) = (data, size) else {
                    return Some(Stop::Return(BAD_PARAMETER as u32));
                };
                if second == CLASS_INFO {
                    // kAudioUnitProperty_ClassInfo is a dictionary the caller releases, so
                    // the guest makes one: an empty one, RemoteIO has no state to save.
                    if read_word(&cpu.mem, size_at).is_none_or(|room| room < 4)
                        || !write_words(&mut cpu.mem, size_at, &[4])
                    {
                        return Some(Stop::Return(BAD_PARAMETER as u32));
                    }
                    cpu.st.r[0] = data;
                    state_reg_write(
                        &mut cpu.st,
                        REG_PC_INTERWORK,
                        u64::from((self.page + CLASS_INFO_CODE) | 1),
                    );
                    return Some(Stop::Continue);
                }
                let value = match self.units[&first].property(second, third, fourth) {
                    Ok(value) => value,
                    Err(error) => return Some(Stop::Return(error as u32)),
                };
                let Some(room) = read_word(&cpu.mem, size_at) else {
                    return Some(Stop::Return(BAD_PARAMETER as u32));
                };
                let length = (value.len() as u32).min(room);
                let written = writable(&cpu.mem, data, length)
                    && cpu.mem.write_raw(data, &value[..length as usize])
                    && write_words(&mut cpu.mem, size_at, &[length]);
                status(written)
            }
            GET_PROPERTY_INFO if ours => {
                // AudioUnitGetPropertyInfo(unit, id, scope, element, &size, &writable).
                let value = match self.units[&first].property(second, third, fourth) {
                    Ok(value) => value,
                    Err(error) => return Some(Stop::Return(error as u32)),
                };
                let (size_at, writable_at) = (read_word(&cpu.mem, stack), read_word(&cpu.mem, stack + 4));
                let mut written = true;
                if let Some(at) = size_at.filter(|&at| at != 0) {
                    written &= write_words(&mut cpu.mem, at, &[value.len() as u32]);
                }
                if let Some(at) = writable_at.filter(|&at| at != 0) {
                    written &= cpu.mem.write8(at, u8::from(second != IS_RUNNING)).is_ok();
                }
                status(written)
            }
            RENDER if ours => {
                // A pull from RemoteIO itself, as for its microphone input: silence.
                let Some(list) = read_word(&cpu.mem, stack + 4) else {
                    return Some(Stop::Return(BAD_PARAMETER as u32));
                };
                status(fill_silence(&mut cpu.mem, list))
            }
            OUTPUT_START if ours => self.start(cpu, vm, first),
            OUTPUT_STOP if ours => {
                self.units.get_mut(&first).unwrap().running = None;
                0
            }
            _ => return Some(Stop::PassThrough),
        };
        Some(Stop::Return(result))
    }

    fn component(&self, subtype: u32) -> u32 {
        self.page + COMPONENTS + if subtype == REMOTE_IO { 0 } else { 0x10 }
    }

    fn is_component(&self, handle: u32) -> bool {
        handle == self.component(REMOTE_IO) || handle == self.component(VOICE_PROCESSING_IO)
    }

    fn instance_new(&mut self, memory: &mut Memory, subtype: u32, output: u32) -> u32 {
        if self.units.len() >= MAX_UNITS {
            return NO_MEMORY as u32;
        }
        let Some(handle) = (0..MAX_UNITS as u32)
            .map(|slot| self.page + INSTANCES + slot * 0x10)
            .find(|handle| !self.units.contains_key(handle))
        else {
            return NO_MEMORY as u32;
        };
        if !writable(memory, output, 4) || !write_words(memory, output, &[handle]) {
            return BAD_PARAMETER as u32;
        }
        self.units.insert(
            handle,
            Unit {
                subtype,
                formats: HashMap::new(),
                callback: None,
                connection: None,
                maximum_frames: DEFAULT_MAXIMUM_FRAMES,
                properties: HashMap::new(),
                running: None,
                block: 0,
                sample_time: 0.0,
                stream: PcmStream::new(self.enabled),
            },
        );
        0
    }

    fn start(&mut self, cpu: &mut Cpu, vm: &mut Vm, handle: u32) -> u32 {
        let unit = self.units.get_mut(&handle).unwrap();
        if unit.running.is_some() {
            return 0;
        }
        if unit.block == 0 {
            match vm.allocate(&mut cpu.mem, BLOCK_SIZE, (PROT_R | PROT_W) as u32) {
                Ok(block) => unit.block = block,
                Err(_) => return NO_MEMORY as u32,
            }
        }
        unit.running = Some(Clock { started: Instant::now(), frames: 0 });
        0
    }

    fn next_render(&mut self, cpu: &mut Cpu, host_time: u64) -> Stop {
        let now = Instant::now();
        let due = self
            .units
            .iter()
            .filter(|(_, unit)| unit.next_due().is_some_and(|due| due <= now))
            .map(|(&handle, _)| handle)
            .min();
        let Some(handle) = due else {
            let next = self.units.values().filter_map(Unit::next_due).min();
            let wake = next.map_or(now + Duration::from_millis(100), |next| {
                next.clamp(now + Duration::from_millis(1), now + Duration::from_millis(50))
            });
            return Stop::Sleep(wake);
        };
        if self.call_render(cpu, handle, host_time).is_some() {
            return Stop::Continue;
        }
        // The unit can't render this slice: skip it so the clock moves on.
        let unit = self.units.get_mut(&handle).unwrap();
        if let Some(format) = Format::read(&unit.output_format()) {
            let frames = unit.slice_frames();
            unit.advance(frames, &format);
        }
        Stop::Sleep(now + Duration::from_millis(1))
    }

    fn call_render(&mut self, cpu: &mut Cpu, handle: u32, host_time: u64) -> Option<()> {
        let unit = self.units.get_mut(&handle).unwrap();
        let format = Format::read(&unit.output_format())?;
        let (function, refcon, bus) = match (unit.callback, unit.connection) {
            (Some((function, refcon)), _) => (function, refcon, 0),
            (None, Some((source, bus))) => (RENDER | 1, source, bus),
            (None, None) => return None,
        };
        let frames = unit.slice_frames();
        let block = unit.block;
        let buffer_bytes = frames * format.bytes_per_frame;
        let buffers = if format.non_interleaved { format.channels } else { 1 };
        if block == 0 || SAMPLES_AT + buffer_bytes * buffers > BLOCK_SIZE {
            return None;
        }
        // Zeroed buffers, in case the callback leaves some untouched.
        let zeros = vec![0; (buffer_bytes * buffers) as usize];
        let mut list = vec![buffers];
        for index in 0..buffers {
            let channels = if format.non_interleaved { 1 } else { format.channels };
            list.extend([channels, buffer_bytes, block + SAMPLES_AT + index * buffer_bytes]);
        }
        let mut stamp = [0u8; 64];
        stamp[..8].copy_from_slice(&unit.sample_time.to_le_bytes());
        stamp[8..16].copy_from_slice(&host_time.to_le_bytes());
        stamp[16..24].copy_from_slice(&1.0f64.to_le_bytes());
        stamp[56..60].copy_from_slice(&7u32.to_le_bytes()); // Sample, host time and rate valid.
        let ready = cpu.mem.write_raw(block + SAMPLES_AT, &zeros)
            && write_words(&mut cpu.mem, block + FLAGS_AT, &[0])
            && cpu.mem.write_raw(block + TIME_STAMP_AT, &stamp)
            && write_words(&mut cpu.mem, block + BUFFER_LIST_AT, &list);
        if !ready {
            return None;
        }
        let stack = cpu.st.r[13];
        let arguments = [refcon, block + FLAGS_AT, block + TIME_STAMP_AT, bus, frames, block + BUFFER_LIST_AT];
        GuestStack::from_cpu(cpu).ok()?.call(cpu, function, &arguments, self.page + RENDERED).ok()?;
        self.rendering = Some(Render { unit: handle, stack, frames, format, block });
        Some(())
    }

    fn rendered(&mut self, cpu: &mut Cpu, vm: &mut Vm) {
        let Some(render) = self.rendering.take() else {
            return;
        };
        cpu.st.r[13] = render.stack;
        let status = cpu.st.r[0];
        let Some(unit) = self.units.get_mut(&render.unit).filter(|unit| unit.block == render.block) else {
            // The unit was disposed of while it rendered.
            if !self.units.values().any(|unit| unit.block == render.block) {
                let _ = vm.deallocate(&mut cpu.mem, render.block, BLOCK_SIZE);
            }
            return;
        };
        let silent = status != 0
            || read_word(&cpu.mem, render.block + FLAGS_AT).is_none_or(|flags| flags & OUTPUT_IS_SILENCE != 0);
        let samples = if silent {
            None
        } else {
            interleave(&cpu.mem, render.block + BUFFER_LIST_AT, &render.format, render.frames)
        };
        let channels = render.format.channels.min(2);
        let samples = samples.unwrap_or_else(|| vec![0; (render.frames * channels * 2) as usize]);
        let audible = crate::audio_tap::audible_pcm16(&samples);
        crate::audio_tap::record(crate::audio_tap::AudioPath::RemoteIoRender, render.unit, samples.len() as u32, audible);
        if unit.running.is_some() {
            let rate = render.format.rate.round() as u32;
            unit.stream.submit(&samples, rate, channels);
        }
        unit.advance(render.frames, &render.format);
    }
}

impl Unit {
    fn output_format(&self) -> [u8; 40] {
        self.formats
            .get(&(INPUT_SCOPE, 0))
            .copied()
            .unwrap_or_else(|| Format::canonical(SAMPLE_RATE_DEFAULT, 2))
    }

    fn slice_frames(&self) -> u32 {
        SLICE_FRAMES.min(self.maximum_frames).max(1)
    }

    fn next_due(&self) -> Option<Instant> {
        let clock = self.running.as_ref()?;
        if self.callback.is_none() && self.connection.is_none() {
            return None;
        }
        let rate = Format::read(&self.output_format())?.rate;
        let ahead = Duration::from_secs_f64(clock.frames as f64 / rate);
        Some((clock.started + ahead).checked_sub(LEAD).unwrap_or(clock.started))
    }

    fn advance(&mut self, frames: u32, format: &Format) {
        self.sample_time += f64::from(frames);
        let Some(clock) = &mut self.running else {
            return;
        };
        clock.frames += u64::from(frames);
        let elapsed = clock.started.elapsed();
        let rendered = Duration::from_secs_f64(clock.frames as f64 / format.rate);
        if rendered + MAX_BEHIND < elapsed {
            // The guest fell behind; keep time with the host instead of catching up in a burst.
            clock.frames = (elapsed.as_secs_f64() * format.rate) as u64;
        }
    }

    fn set_property(&mut self, memory: &Memory, id: u32, scope: u32, element: u32, data: u32, size: u32) -> i32 {
        if size > MAX_PROPERTY || (size != 0 && data == 0) {
            return BAD_PARAMETER;
        }
        let mut value = vec![0; size as usize];
        if size != 0 && !(range_allows(memory, data, u64::from(size), PROT_R as u32) && memory.read_raw(data, &mut value)) {
            return BAD_PARAMETER;
        }
        let word = |at: usize| value.get(at..at + 4).map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()));
        match id {
            STREAM_FORMAT => {
                if element > 1 {
                    return INVALID_ELEMENT;
                }
                let Ok(format) = <[u8; 40]>::try_from(value.as_slice()) else {
                    return BAD_PARAMETER;
                };
                if Format::read(&format).is_none() {
                    return FORMAT_NOT_SUPPORTED;
                }
                self.formats.insert((scope, element), format);
            }
            SET_RENDER_CALLBACK => {
                let (Some(function), Some(refcon)) = (word(0), word(4)) else {
                    return BAD_PARAMETER;
                };
                self.callback = (function != 0).then_some((function, refcon));
            }
            MAKE_CONNECTION => {
                let (Some(source), Some(bus)) = (word(0), word(4)) else {
                    return BAD_PARAMETER;
                };
                self.connection = (source != 0).then_some((source, bus));
            }
            MAXIMUM_FRAMES_PER_SLICE => {
                let Some(frames) = word(0).filter(|frames| (1..=SAMPLES_LIMIT).contains(frames)) else {
                    return INVALID_PROPERTY_VALUE;
                };
                self.maximum_frames = frames;
            }
            IS_RUNNING => return INVALID_PROPERTY,
            _ => {
                self.properties.insert((id, scope, element), value);
            }
        }
        0
    }

    fn property(&self, id: u32, scope: u32, element: u32) -> Result<Vec<u8>, i32> {
        let word = |value: u32| Ok(value.to_le_bytes().to_vec());
        match id {
            STREAM_FORMAT => {
                if element > 1 {
                    return Err(INVALID_ELEMENT);
                }
                let format = self.formats.get(&(scope, element)).copied().unwrap_or_else(|| {
                    // The hardware side: the speaker in stereo, the microphone in mono.
                    let channels = if (scope, element) == (OUTPUT_SCOPE, 1) { 1 } else { 2 };
                    Format::canonical(SAMPLE_RATE_DEFAULT, channels)
                });
                Ok(format.to_vec())
            }
            SAMPLE_RATE => {
                let rate = self
                    .formats
                    .get(&(scope, element))
                    .and_then(Format::read)
                    .map_or(SAMPLE_RATE_DEFAULT, |format| format.rate);
                Ok(rate.to_le_bytes().to_vec())
            }
            LATENCY => Ok(0f64.to_le_bytes().to_vec()),
            ELEMENT_COUNT => word(2),
            MAXIMUM_FRAMES_PER_SLICE => word(self.maximum_frames),
            IS_RUNNING => word(u32::from(self.running.is_some())),
            SET_RENDER_CALLBACK => {
                let (function, refcon) = self.callback.unwrap_or_default();
                Ok([function, refcon].iter().flat_map(|word| word.to_le_bytes()).collect())
            }
            SHOULD_ALLOCATE_BUFFER => {
                self.properties.get(&(id, scope, element)).cloned().map_or_else(|| word(1), Ok)
            }
            ENABLE_IO => self
                .properties
                .get(&(id, scope, element))
                .cloned()
                .map_or_else(|| word(u32::from(element == 0)), Ok),
            _ => self.properties.get(&(id, scope, element)).cloned().ok_or(INVALID_PROPERTY),
        }
    }
}

/// The most frames an app may set as its largest slice.
const SAMPLES_LIMIT: u32 = 16384;

/// The rendered buffers of `list` as interleaved 16-bit PCM, in mono or stereo.
fn interleave(memory: &Memory, list: u32, format: &Format, frames: u32) -> Option<Vec<u8>> {
    let count = read_word(memory, list)?;
    let expected = if format.non_interleaved { format.channels } else { 1 };
    if count != expected {
        return None;
    }
    let sample_bytes = (format.bits / 8) as usize;
    let mut buffers = Vec::new();
    for index in 0..count {
        let entry = list + 4 + index * 16;
        let (size, data) = (read_word(memory, entry + 4)?, read_word(memory, entry + 8)?);
        let size = size.min(frames * format.bytes_per_frame);
        let mut bytes = vec![0; size as usize];
        if size != 0 && !(range_allows(memory, data, u64::from(size), PROT_R as u32) && memory.read_raw(data, &mut bytes)) {
            return None;
        }
        buffers.push(bytes);
    }
    let channels = format.channels.min(2) as usize;
    let mut output = Vec::with_capacity(frames as usize * channels * 2);
    for frame in 0..frames as usize {
        for channel in 0..channels {
            let (buffer, at) = if format.non_interleaved {
                (&buffers[channel], frame * sample_bytes)
            } else {
                (&buffers[0], frame * format.bytes_per_frame as usize + channel * sample_bytes)
            };
            let value = buffer.get(at..at + sample_bytes).map_or(0, |bytes| format.sample(bytes));
            output.extend_from_slice(&value.to_le_bytes());
        }
    }
    Some(output)
}

fn fill_silence(memory: &mut Memory, list: u32) -> bool {
    let Some(count) = read_word(memory, list).filter(|&count| count <= MAX_CHANNELS) else {
        return false;
    };
    (0..count).all(|index| {
        let entry = list + 4 + index * 16;
        let (Some(size), Some(data)) = (read_word(memory, entry + 4), read_word(memory, entry + 8)) else {
            return false;
        };
        size <= BLOCK_SIZE && writable(memory, data, size) && memory.write_raw(data, &vec![0; size as usize])
    })
}

fn status(succeeded: bool) -> u32 {
    if succeeded { 0 } else { BAD_PARAMETER as u32 }
}

fn writable(memory: &Memory, address: u32, size: u32) -> bool {
    address != 0 && (size == 0 || range_allows(memory, address, u64::from(size), PROT_W as u32))
}

fn read_word(memory: &Memory, address: u32) -> Option<u32> {
    let mut bytes = [0; 4];
    (address != 0 && range_allows(memory, address, 4, PROT_R as u32) && memory.read_raw(address, &mut bytes))
        .then(|| u32::from_le_bytes(bytes))
}

fn read_bytes<const N: usize>(memory: &Memory, address: u32) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    (address != 0 && range_allows(memory, address, N as u64, PROT_R as u32) && memory.read_raw(address, &mut bytes))
        .then_some(bytes)
}

fn write_words(memory: &mut Memory, address: u32, words: &[u32]) -> bool {
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    writable(memory, address, bytes.len() as u32) && memory.write_raw(address, &bytes)
}

#[cfg(test)]
mod tests {
    use super::Format;

    fn format(flags: u32, bits: u32, channels: u32, bytes_per_frame: u32) -> [u8; 40] {
        let mut bytes = [0; 40];
        bytes[..8].copy_from_slice(&44_100f64.to_le_bytes());
        for (index, word) in [super::LINEAR_PCM, flags, bytes_per_frame, 1, bytes_per_frame, channels, bits, 0]
            .into_iter()
            .enumerate()
        {
            bytes[8 + index * 4..12 + index * 4].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn reads_the_formats_apps_render() {
        let int16 = Format::read(&format(0xc, 16, 2, 4)).unwrap();
        assert_eq!(int16.sample(&(-1234i16).to_le_bytes()), -1234);
        let canonical = Format::read(&Format::canonical(44_100.0, 2)).unwrap();
        assert!(canonical.non_interleaved);
        // 0.5 in 8.24 fixed point.
        assert_eq!(canonical.sample(&(1i32 << 23).to_le_bytes()), 16384);
        let float = Format::read(&format(0x29, 32, 2, 4)).unwrap();
        assert_eq!(float.sample(&(-0.5f32).to_le_bytes()), -16383);
        assert_eq!(float.sample(&4.0f32.to_le_bytes()), 32767);
        // Interleaved frames must hold every channel.
        assert!(Format::read(&format(0xc, 16, 2, 2)).is_none());
    }
}
