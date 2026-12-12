use crate::openal_virtual::Virtual;
use crate::vm::range_allows;
use libloading::Library;
use pqcpu::cpu::Cpu;
use pqcpu::mem::{PROT_R, PROT_W};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_void};
#[cfg(target_os = "ios")]
use std::fs::{File, OpenOptions};
use std::io;
#[cfg(target_os = "ios")]
use std::io::Write;
use std::ptr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const DEVICE: u32 = 1;
const CONTEXT: u32 = 2;
const INVALID_NAME: i32 = 0xa001;
const INVALID_VALUE: i32 = 0xa003;
const INVALID_OPERATION: i32 = 0xa004;
const OUT_OF_MEMORY: i32 = 0xa005;
const SOURCE_GAIN: i32 = 0x100a;
const SOURCE_MIN_GAIN: i32 = 0x100d;
const MAX_OBJECTS: usize = 1024;
const MAX_CONTEXT_ATTRIBUTES: u32 = 64;
const MAX_BUFFER_BYTES: usize = 16 * 1024 * 1024;
const MAX_AUDIO_BYTES: usize = 64 * 1024 * 1024;
const BUFFER_DATA_STATIC: u32 = 0x3443f628;
const SOURCE_BUFFER: u32 = 0x1009;
const BUFFERS_QUEUED: i32 = 0x1015;
const BUFFERS_PROCESSED: i32 = 0x1016;
#[cfg(target_os = "ios")]
const SOURCE_STATE: i32 = 0x1010;
#[cfg(target_os = "ios")]
const SOURCE_STOPPED: i32 = 0x1014;
const STREAM_POLL_INTERVAL: Duration = Duration::from_millis(4);
const STREAM_REFILL_SLICE: Duration = Duration::from_millis(8);
const STREAM_REFILL_BUFFERS: i32 = 3;

// Verified iPhone3,1 10A403 shared-cache addresses. The process validates the image before installing.
const HOOKS: &[(u32, Call)] = &[
    (0x344346b4, Call::Open),
    (0x34434988, Call::Close),
    (0x34434c3c, Call::CreateContext),
    (0x34435120, Call::DestroyContext),
    (0x3443398c, Call::MakeCurrent),
    (0x34435548, Call::GetProc),
    (0x34434fb4, Call::CurrentContext),
    (0x34434fe8, Call::ContextDevice),
    (0x34437750, Call::GetError),
    (BUFFER_DATA_STATIC, Call::BufferData),
    (0x344383f4, Call::BufferData),
    (0x3443c548, Call::GetSource),
    (0x344381f4, Call::IsBuffer),
    (0x3443a2f8, Call::IsSource),
    (0x3443cab4, Call::Play),
    (0x3443a368, Call::SetSourceFloat),
    (0x3443cba0, Call::Pause),
    (0x3443cc8c, Call::Rewind),
    (0x3443a20c, Call::Stop),
    (0x3443afa0, Call::SetSourceInt),
    (0x34437794, Call::GenBuffers),
    (0x34439fec, Call::GenSources),
    (0x34437dd0, Call::DeleteBuffers),
    (0x3443a108, Call::DeleteSources),
    (0x3443ce78, Call::QueueBuffers),
    (0x3443d2a0, Call::UnqueueBuffers),
];

#[derive(Clone, Copy)]
enum Call {
    Open,
    Close,
    CreateContext,
    DestroyContext,
    MakeCurrent,
    GetProc,
    CurrentContext,
    ContextDevice,
    GetError,
    BufferData,
    GetSource,
    IsBuffer,
    IsSource,
    Play,
    SetSourceFloat,
    Pause,
    Rewind,
    Stop,
    SetSourceInt,
    GenBuffers,
    GenSources,
    DeleteBuffers,
    DeleteSources,
    QueueBuffers,
    UnqueueBuffers,
}

pub(crate) struct OpenAl {
    host: Option<Host>,
    /// The guest's device is open but the host gave none: its context is `silent`.
    virtual_device: bool,
    silent: Option<Virtual>,
    buffers: HashMap<u32, usize>,
    sources: HashSet<u32>,
    streams: Vec<Stream>,
    next_poll: Instant,
    refill: Option<(u32, Instant)>,
    selected: bool,
    enabled: bool,
    error: i32,
    #[cfg(target_os = "ios")]
    benchmark: Option<File>,
}

struct Stream {
    source: u32,
    thread: u32,
    playing: bool,
}

impl OpenAl {
    pub(crate) fn install(cpu: &mut Cpu, enabled: bool) -> Option<Self> {
        if !cfg!(any(target_vendor = "apple", target_os = "android")) {
            return None;
        }
        for &(address, _) in HOOKS {
            cpu.breaks.insert(address);
            cpu.mark(address);
        }
        Some(Self {
            host: None,
            virtual_device: false,
            silent: None,
            buffers: HashMap::new(),
            sources: HashSet::new(),
            streams: Vec::new(),
            next_poll: Instant::now(),
            refill: None,
            selected: false,
            enabled,
            error: 0,
            #[cfg(target_os = "ios")]
            benchmark: std::env::var_os("PQ_OPENAL_BENCHMARK")
                .and_then(|path| OpenOptions::new().create(true).append(true).open(path).ok()),
        })
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        if std::mem::replace(&mut self.enabled, enabled) != enabled {
            if let Some(host) = &self.host {
                if let Some(_active) = host.activate() {
                    host.set_enabled(enabled);
                }
            }
        }
    }

    pub(crate) fn poll_output(&mut self) -> Option<u32> {
        if !self.enabled || !self.selected || self.streams.is_empty() {
            return None;
        }
        let now = Instant::now();
        if let Some((thread, end)) = self.refill {
            if now < end {
                return Some(thread);
            }
            // Keep regular scheduling available between decoder slices, even if
            // the last guest quantum ran past the end of the refill slice.
            self.refill = None;
            self.next_poll = now + STREAM_POLL_INTERVAL;
            return None;
        }
        if now < self.next_poll || !self.streams.iter().any(|stream| stream.playing) {
            return None;
        }
        self.next_poll = now + STREAM_POLL_INTERVAL;
        // Rotate among streams with short queues so one producer cannot monopolize refills.
        let index = if let Some(silent) = &mut self.silent {
            self.streams.iter().position(|stream| {
                stream.playing && silent.needs_refill(stream.source, STREAM_REFILL_BUFFERS as usize)
            })?
        } else {
            let host = self.host.as_ref()?;
            let _active = host.activate()?;
            self.streams.iter().position(|stream| {
                stream.playing && host.needs_stream_refill(stream.source)
            })?
        };
        let thread = self.streams[index].thread;
        self.streams.rotate_left(index + 1);
        self.refill = Some((thread, now + STREAM_REFILL_SLICE));
        Some(thread)
    }

    pub(crate) fn invoke(&mut self, cpu: &mut Cpu, thread: u32) -> Option<u32> {
        let &(_, call) = HOOKS
            .iter()
            .find(|&&(address, _)| address == cpu.st.r[15])?;
        let [first, second, ..] = cpu.st.r;
        let result = match call {
            Call::Open => {
                if self.host.is_none()
                    && !self.virtual_device
                    && (first == 0 || matches!(cpu.mem.read8(first), Ok(0)))
                {
                    // An iPhone 4 always has its output device: without the host's, it's silent.
                    self.host = Host::open().ok();
                    self.virtual_device = self.host.is_none();
                    DEVICE
                } else {
                    0
                }
            }
            Call::Close => {
                if self.virtual_device {
                    if first == DEVICE && self.silent.is_none() {
                        self.virtual_device = false;
                        return Some(1);
                    }
                } else if let Some(host) = &mut self.host {
                    if first == DEVICE && host.close() {
                        self.host = None;
                        return Some(1);
                    }
                }
                0
            }
            Call::CreateContext => {
                let open = self.host.is_some() || self.virtual_device;
                if first != DEVICE || !open || !context_attributes_valid(cpu, second) {
                    return Some(0);
                }
                if self.host.as_ref().is_some_and(Host::has_context) || self.silent.is_some() {
                    return Some(0);
                }
                // A device that was silent tries the host again.
                if self.virtual_device {
                    self.host = Host::open().ok();
                }
                if let Some(host) = &mut self.host {
                    if host.create() {
                        self.virtual_device = false;
                        if let Some(_active) = host.activate() {
                            host.set_enabled(self.enabled);
                        }
                        return Some(CONTEXT);
                    }
                }
                self.host = None;
                self.virtual_device = true;
                self.silent = Some(Virtual::new());
                CONTEXT
            }
            Call::DestroyContext => {
                if first == CONTEXT && self.silent.take().is_some() {
                    self.selected = false;
                    self.streams.clear();
                    self.refill = None;
                } else if let Some(host) = &mut self.host {
                    if first == CONTEXT {
                        host.destroy();
                        self.selected = false;
                        self.buffers.clear();
                        self.sources.clear();
                        self.streams.clear();
                        self.refill = None;
                    }
                }
                0
            }
            Call::MakeCurrent => {
                if first == 0 {
                    // Guest selection is virtual; clearing the shared host context stops other output.
                    self.selected = false;
                    1
                } else if first == CONTEXT
                    && (self.silent.is_some()
                        || self
                            .host
                            .as_ref()
                            .is_some_and(|host| host.activate().is_some()))
                {
                    self.selected = true;
                    1
                } else {
                    0
                }
            }
            Call::GetProc => {
                let mut name = [0; c"alBufferDataStatic".to_bytes_with_nul().len()];
                if (first == 0 || first == DEVICE && (self.host.is_some() || self.virtual_device))
                    && second != 0
                    && range_allows(&cpu.mem, second, name.len() as u64, PROT_R as u32)
                    && cpu.mem.read_raw(second, &mut name)
                    && name == c"alBufferDataStatic".to_bytes_with_nul()
                {
                    BUFFER_DATA_STATIC
                } else {
                    0
                }
            }
            Call::CurrentContext => {
                if self.selected {
                    CONTEXT
                } else {
                    0
                }
            }
            Call::ContextDevice => {
                if first == CONTEXT && (self.silent.is_some() || self.host.as_ref().is_some_and(Host::has_context)) {
                    DEVICE
                } else {
                    0
                }
            }
            Call::GetError => std::mem::take(&mut self.error) as u32,
            _ if self.silent.is_some() => {
                if !self.selected {
                    if self.error == 0 {
                        self.error = INVALID_OPERATION;
                    }
                    return Some(0);
                }
                let silent = self.silent.as_mut().unwrap();
                match invoke_silent(silent, call, cpu, &mut self.buffers, &mut self.sources) {
                    Ok(value) => {
                        if matches!(call, Call::Play) {
                            crate::audio_tap::record(crate::audio_tap::AudioPath::OpenAlPlay, first, 0, false);
                        }
                        self.update_stream(call, first, second, thread);
                        return Some(value);
                    }
                    Err(error) if self.error == 0 => self.error = error,
                    Err(_) => (),
                }
                0
            }
            _ => {
                let host = self.host.as_ref().filter(|_| self.selected);
                if let Some((host, _active)) = host.and_then(|host| Some((host, host.activate()?)))
                {
                    #[cfg(target_os = "ios")]
                    let restarting_stream = self.benchmark.is_some()
                        && matches!(call, Call::Play)
                        && self.streams.iter().any(|stream| stream.source == first && stream.playing)
                        && host.stream_stopped(first);
                    match invoke_al(host, call, cpu, &mut self.buffers, &mut self.sources) {
                        Ok(value) => {
                            #[cfg(target_os = "ios")]
                            if let Some(log) = &mut self.benchmark {
                                let event = match call {
                                    Call::QueueBuffers if second != 0 => Some("queue"),
                                    Call::Play if restarting_stream => Some("restart"),
                                    _ => None,
                                };
                                if let Some(event) = event {
                                    let time = std::time::SystemTime::now()
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .unwrap_or_default();
                                    let _ = writeln!(log, "{:.6},{event},{first}", time.as_secs_f64());
                                }
                            }
                            if matches!(call, Call::Play) {
                                crate::audio_tap::record(crate::audio_tap::AudioPath::OpenAlPlay, first, 0, true);
                            }
                            self.update_stream(call, first, second, thread);
                            return Some(value);
                        }
                        Err(error) if self.error == 0 => self.error = error,
                        Err(_) => (),
                    }
                } else if self.error == 0 {
                    self.error = INVALID_OPERATION;
                }
                0
            }
        };
        Some(result)
    }

    fn update_stream(&mut self, call: Call, source: u32, parameter: u32, thread: u32) {
        match call {
            Call::QueueBuffers if parameter != 0 => {
                if let Some(stream) = self.streams.iter_mut().find(|stream| stream.source == source) {
                    stream.thread = thread;
                } else {
                    self.streams.push(Stream { source, thread, playing: false });
                }
            }
            Call::Play | Call::Pause | Call::Rewind | Call::Stop => {
                if let Some(stream) = self.streams.iter_mut().find(|stream| stream.source == source) {
                    stream.playing = matches!(call, Call::Play);
                    if !stream.playing && self.refill.is_some_and(|(port, _)| port == stream.thread) {
                        self.refill = None;
                    }
                }
            }
            Call::SetSourceInt if parameter == SOURCE_BUFFER => {
                self.streams.retain(|stream| stream.source != source);
            }
            Call::DeleteSources => self.streams.retain(|stream| self.sources.contains(&stream.source)),
            _ => (),
        }
    }
}

/// Whether a context attribute list is readable and ends within a sane length. Games ask for
/// a mixing rate (SPY mouse: `ALC_FREQUENCY` 22050) or source counts. The host's own defaults
/// serve them as well, so the context is created without them.
fn context_attributes_valid(cpu: &mut Cpu, attributes: u32) -> bool {
    if attributes == 0 {
        return true;
    }
    for pair in 0..MAX_CONTEXT_ATTRIBUTES {
        let address = attributes.wrapping_add(pair * 8);
        match cpu.mem.read32(address) {
            Ok(0) => return true,
            Ok(_) if cpu.mem.read32(address.wrapping_add(4)).is_ok() => (),
            _ => return false,
        }
    }
    false
}

fn invoke_al(
    host: &Host,
    call: Call,
    cpu: &mut Cpu,
    buffers: &mut HashMap<u32, usize>,
    sources: &mut HashSet<u32>,
) -> Result<u32, i32> {
    let [first, second, third, fourth, ..] = cpu.st.r;
    if matches!(call, Call::GetSource | Call::Play | Call::Pause | Call::Rewind | Call::Stop
        | Call::SetSourceInt | Call::SetSourceFloat | Call::QueueBuffers | Call::UnqueueBuffers)
        && !sources.contains(&first)
    {
        return Err(INVALID_NAME);
    }
    if matches!(call, Call::SetSourceInt) && second == SOURCE_BUFFER
        && third != 0 && !buffers.contains_key(&third)
    {
        return Err(INVALID_VALUE);
    }
    let value = unsafe {
        match call {
            Call::BufferData => {
                let frame_bytes = match second {
                    0x1100 => 1,
                    0x1101 | 0x1102 => 2,
                    0x1103 => 4,
                    _ => return Err(INVALID_VALUE),
                };
                let size = fourth as usize;
                let rate = cpu.mem.read32(cpu.st.r[13]).map_err(|_| INVALID_VALUE)?;
                if size > MAX_BUFFER_BYTES
                    || size % frame_bytes != 0
                    || !(8000..=96000).contains(&rate)
                    || (size != 0 && !range_allows(&cpu.mem, third, size as u64, PROT_R as u32))
                {
                    return Err(INVALID_VALUE);
                }
                let old_size = *buffers.get(&first).ok_or(INVALID_NAME)?;
                if buffers.values().sum::<usize>() - old_size + size > MAX_AUDIO_BYTES {
                    return Err(OUT_OF_MEMORY);
                }
                let mut samples = vec![0; size];
                if !cpu.mem.read_raw(third, &mut samples) {
                    return Err(INVALID_VALUE);
                }
                // The host copies the data. The legacy Apple extension retains the caller's pointer.
                (host.alBufferData)(
                    first,
                    second as i32,
                    samples.as_ptr().cast(),
                    size as i32,
                    rate as i32,
                );
                host.error()?;
                buffers.insert(first, size);
                return Ok(0);
            }
            Call::GetSource => {
                if !range_allows(&cpu.mem, third, 4, PROT_W as u32) {
                    return Err(INVALID_VALUE);
                }
                let mut result = 0;
                (host.alGetSourcei)(first, second as i32, &mut result);
                host.error()?;
                cpu.mem.write_raw(third, &result.to_le_bytes());
                return Ok(0);
            }
            Call::IsBuffer => return Ok(u32::from(buffers.contains_key(&first) && (host.alIsBuffer)(first) != 0)),
            Call::IsSource => return Ok(u32::from(sources.contains(&first) && (host.alIsSource)(first) != 0)),
            Call::Play => (host.alSourcePlay)(first),
            Call::Pause => (host.alSourcePause)(first),
            Call::Rewind => (host.alSourceRewind)(first),
            Call::Stop => (host.alSourceStop)(first),
            Call::SetSourceInt => (host.alSourcei)(first, second as i32, third as i32),
            Call::SetSourceFloat => host.source_float(first, second as i32, f32::from_bits(third))?,
            Call::GenBuffers
            | Call::GenSources
            | Call::DeleteBuffers
            | Call::DeleteSources
            | Call::QueueBuffers
            | Call::UnqueueBuffers => {
                return objects(host, call, cpu, buffers, sources);
            }
            _ => unreachable!(),
        }
        0
    };
    host.error()?;
    Ok(value)
}

/// The AL calls of a silent context, checked as the host's are.
fn invoke_silent(
    al: &mut Virtual,
    call: Call,
    cpu: &mut Cpu,
    buffers: &mut HashMap<u32, usize>,
    sources: &mut HashSet<u32>,
) -> Result<u32, i32> {
    let [first, second, third, fourth, ..] = cpu.st.r;
    match call {
        Call::BufferData => {
            let frame_bytes = match second {
                0x1100 => 1,
                0x1101 | 0x1102 => 2,
                0x1103 => 4,
                _ => return Err(INVALID_VALUE),
            };
            let size = fourth as usize;
            let rate = cpu.mem.read32(cpu.st.r[13]).map_err(|_| INVALID_VALUE)?;
            if size > MAX_BUFFER_BYTES
                || size % frame_bytes != 0
                || !(8000..=96000).contains(&rate)
                || (size != 0 && !range_allows(&cpu.mem, third, size as u64, PROT_R as u32))
            {
                return Err(INVALID_VALUE);
            }
            al.buffer_data(first, frame_bytes, size, rate)?;
            buffers.insert(first, size);
        }
        Call::GetSource => {
            if !range_allows(&cpu.mem, third, 4, PROT_W as u32) {
                return Err(INVALID_VALUE);
            }
            let value = al.get(first, second as i32)?;
            cpu.mem.write_raw(third, &value.to_le_bytes());
        }
        Call::IsBuffer => return Ok(u32::from(al.is_buffer(first))),
        Call::IsSource => return Ok(u32::from(al.is_source(first))),
        Call::Play => al.play(first)?,
        Call::Pause => al.pause(first)?,
        Call::Rewind => al.rewind(first)?,
        Call::Stop => al.stop(first)?,
        Call::SetSourceInt => al.set(first, second as i32, third as i32)?,
        Call::SetSourceFloat => {
            al.get(first, 0)?;
        }
        Call::GenBuffers | Call::GenSources | Call::DeleteBuffers | Call::DeleteSources | Call::QueueBuffers | Call::UnqueueBuffers => {
            let (count, address) = if matches!(call, Call::QueueBuffers | Call::UnqueueBuffers) {
                (second as usize, third)
            } else {
                (first as usize, second)
            };
            if count == 0 {
                return Ok(0);
            }
            let writes = matches!(call, Call::GenBuffers | Call::GenSources | Call::UnqueueBuffers);
            if count > MAX_OBJECTS
                || !range_allows(&cpu.mem, address, (count * 4) as u64, if writes { PROT_W } else { PROT_R } as u32)
            {
                return Err(INVALID_VALUE);
            }
            let mut bytes = vec![0; count * 4];
            if !writes && !cpu.mem.read_raw(address, &mut bytes) {
                return Err(INVALID_VALUE);
            }
            let ids: Vec<u32> = bytes.chunks_exact(4).map(|word| u32::from_le_bytes(word.try_into().unwrap())).collect();
            let made = match call {
                Call::GenBuffers if buffers.len() + count > MAX_OBJECTS => return Err(OUT_OF_MEMORY),
                Call::GenSources if sources.len() + count > MAX_OBJECTS => return Err(OUT_OF_MEMORY),
                Call::GenBuffers => {
                    let made = al.gen_buffers(count);
                    buffers.extend(made.iter().map(|id| (*id, 0)));
                    made
                }
                Call::GenSources => {
                    let made = al.gen_sources(count);
                    sources.extend(made.iter().copied());
                    made
                }
                Call::DeleteBuffers => {
                    al.delete_buffers(&ids)?;
                    for id in &ids {
                        buffers.remove(id);
                    }
                    return Ok(0);
                }
                Call::DeleteSources => {
                    al.delete_sources(&ids)?;
                    for id in &ids {
                        sources.remove(id);
                    }
                    return Ok(0);
                }
                Call::QueueBuffers => {
                    al.queue(first, &ids)?;
                    return Ok(0);
                }
                _ => al.unqueue(first, count)?,
            };
            let bytes: Vec<_> = made.iter().flat_map(|id| id.to_le_bytes()).collect();
            cpu.mem.write_raw(address, &bytes);
        }
        _ => return Err(Virtual::unsupported()),
    }
    Ok(0)
}

fn objects(
    host: &Host,
    call: Call,
    cpu: &mut Cpu,
    buffers: &mut HashMap<u32, usize>,
    sources: &mut HashSet<u32>,
) -> Result<u32, i32> {
    let [first, second, third, ..] = cpu.st.r;
    let (count, address) = if matches!(call, Call::QueueBuffers | Call::UnqueueBuffers) {
        (second as usize, third)
    } else {
        (first as usize, second)
    };
    if count == 0 {
        return Ok(0);
    }
    let writes = matches!(
        call,
        Call::GenBuffers | Call::GenSources | Call::UnqueueBuffers
    );
    if count > MAX_OBJECTS
        || !range_allows(
            &cpu.mem,
            address,
            (count * 4) as u64,
            if writes { PROT_W } else { PROT_R } as u32,
        )
    {
        return Err(INVALID_VALUE);
    }
    if matches!(call, Call::GenBuffers) && buffers.len() + count > MAX_OBJECTS
        || matches!(call, Call::GenSources) && sources.len() + count > MAX_OBJECTS
    {
        return Err(OUT_OF_MEMORY);
    }
    let mut ids = vec![0; count];
    if !writes {
        let mut bytes = vec![0; count * 4];
        if !cpu.mem.read_raw(address, &mut bytes) {
            return Err(INVALID_VALUE);
        }
        for (id, word) in ids.iter_mut().zip(bytes.chunks_exact(4)) {
            *id = u32::from_le_bytes(word.try_into().expect("one word"));
        }
    }
    let output = ids.as_mut_ptr();
    let input = ids.as_ptr();
    if matches!(call, Call::DeleteSources) && ids.iter().any(|id| !sources.contains(id))
        || matches!(call, Call::DeleteBuffers | Call::QueueBuffers)
            && ids.iter().any(|id| *id != 0 && !buffers.contains_key(id))
    {
        return Err(INVALID_NAME);
    }
    let count = count as i32;
    unsafe {
        match call {
            Call::GenBuffers => (host.alGenBuffers)(count, output),
            Call::GenSources => (host.alGenSources)(count, output),
            Call::DeleteBuffers => (host.alDeleteBuffers)(count, input),
            Call::DeleteSources => (host.alDeleteSources)(count, input),
            Call::QueueBuffers => (host.alSourceQueueBuffers)(first, count, input),
            Call::UnqueueBuffers => (host.alSourceUnqueueBuffers)(first, count, output),
            _ => unreachable!(),
        }
    }
    host.error()?;
    match call {
        Call::GenSources => host.remember_sources(&ids),
        Call::GenBuffers => host.owned_buffers.borrow_mut().extend(ids.iter().copied()),
        Call::DeleteSources => { for id in &ids { host.gains.borrow_mut().remove(id); } },
        Call::DeleteBuffers => { for id in &ids { host.owned_buffers.borrow_mut().remove(id); } },
        _ => (),
    }
    if writes {
        let bytes: Vec<_> = ids.iter().flat_map(|id| id.to_le_bytes()).collect();
        cpu.mem.write_raw(address, &bytes);
    }
    match call {
        Call::GenBuffers => buffers.extend(ids.into_iter().map(|id| (id, 0))),
        Call::GenSources => sources.extend(ids),
        Call::DeleteBuffers => {
            for id in ids {
                buffers.remove(&id);
            }
        }
        Call::DeleteSources => {
            for id in ids {
                sources.remove(&id);
            }
        }
        _ => (),
    }
    Ok(0)
}

type Handle = *mut c_void;
type SetContext = unsafe extern "C" fn(Handle) -> c_char;
static CURRENT_CONTEXT: Mutex<()> = Mutex::new(());
struct SharedContext {
    users: usize,
    handle: usize,
    pending_sources: Vec<u32>,
    pending_buffers: Vec<u32>,
}

// Concurrent outputs share one playback clock. Failed cleanup is retried on activation.
static SHARED_CONTEXT: Mutex<SharedContext> = Mutex::new(SharedContext {
    users: 0,
    handle: 0,
    pending_sources: Vec::new(),
    pending_buffers: Vec::new(),
});
/// Device reference count and handle.
static SHARED_DEVICE: Mutex<(usize, usize)> = Mutex::new((0, 0));
/// Set, the host's OpenAL device never opens, as on an iPhone whose audio session is taken: checks
/// use it to see that guests keep working without it.
pub const HOST_UNAVAILABLE: &str = "PQ_HOST_OPENAL_UNAVAILABLE";
/// Set, no host audio output opens at all: neither the OpenAL device, nor AudioQueues, nor the
/// PCM streams RemoteIO and FMOD play through. Guests must keep running, silently.
pub const HOST_AUDIO_UNAVAILABLE: &str = "PQ_HOST_AUDIO_UNAVAILABLE";

pub(crate) fn host_audio_unavailable() -> bool {
    std::env::var_os(HOST_AUDIO_UNAVAILABLE).is_some()
}

#[derive(Clone, Copy)]
struct SourceGains {
    gain: f32,
    minimum: f32,
}

macro_rules! host_api {
    ($($symbol:ident: $ty:ty),+ $(,)?) => {
        #[allow(non_snake_case)]
        struct Host {
            _library: Library,
            device: Handle,
            context: Handle,
            gains: RefCell<HashMap<u32, SourceGains>>,
            owned_buffers: RefCell<HashSet<u32>>,
            enabled: Cell<bool>,
            $($symbol: $ty,)+
        }

        impl Host {
            fn open() -> io::Result<Self> {
                #[cfg(target_os = "android")]
                let name = "libopenal.so";
                #[cfg(not(target_os = "android"))]
                let name = "/System/Library/Frameworks/OpenAL.framework/OpenAL";
                if std::env::var_os(HOST_UNAVAILABLE).is_some() || host_audio_unavailable() {
                    return Err(io::Error::other("the host OpenAL device is unavailable"));
                }
                let library = unsafe { Library::new(name) }
                    .map_err(io::Error::other)?;
                let mut host = Self {
                    $($symbol: *unsafe { library.get(concat!(stringify!($symbol), "\0").as_bytes()) }
                        .map_err(io::Error::other)?,)+
                    _library: library,
                    device: ptr::null_mut(),
                    context: ptr::null_mut(),
                    gains: RefCell::new(HashMap::new()),
                    owned_buffers: RefCell::new(HashSet::new()),
                    enabled: Cell::new(true),
                };
                // One host device serves every guest process and the runtime's own output.
                let mut shared = SHARED_DEVICE.lock().unwrap_or_else(|error| error.into_inner());
                if shared.0 == 0 {
                    let device = unsafe { (host.alcOpenDevice)(ptr::null()) };
                    if device.is_null() {
                        return Err(io::Error::other("could not open the OpenAL output device"));
                    }
                    shared.1 = device as usize;
                }
                shared.0 += 1;
                host.device = shared.1 as Handle;
                Ok(host)
            }
        }
    };
}

host_api! {
    alcOpenDevice: unsafe extern "C" fn(*const c_char) -> Handle,
    alcCloseDevice: unsafe extern "C" fn(Handle) -> c_char,
    alcCreateContext: unsafe extern "C" fn(Handle, *const i32) -> Handle,
    alcDestroyContext: unsafe extern "C" fn(Handle),
    alcGetCurrentContext: unsafe extern "C" fn() -> Handle,
    alcMakeContextCurrent: SetContext,
    alGetError: unsafe extern "C" fn() -> i32,
    alBufferData: unsafe extern "C" fn(u32, i32, *const c_void, i32, i32),
    alGetSourcei: unsafe extern "C" fn(u32, i32, *mut i32),
    alIsBuffer: unsafe extern "C" fn(u32) -> c_char,
    alIsSource: unsafe extern "C" fn(u32) -> c_char,
    alSourcePlay: unsafe extern "C" fn(u32),
    alSourcePause: unsafe extern "C" fn(u32),
    alSourceRewind: unsafe extern "C" fn(u32),
    alSourceStop: unsafe extern "C" fn(u32),
    alSourcei: unsafe extern "C" fn(u32, i32, i32),
    alSourcef: unsafe extern "C" fn(u32, i32, f32),
    alGenBuffers: unsafe extern "C" fn(i32, *mut u32),
    alGenSources: unsafe extern "C" fn(i32, *mut u32),
    alDeleteBuffers: unsafe extern "C" fn(i32, *const u32),
    alDeleteSources: unsafe extern "C" fn(i32, *const u32),
    alSourceQueueBuffers: unsafe extern "C" fn(u32, i32, *const u32),
    alSourceUnqueueBuffers: unsafe extern "C" fn(u32, i32, *mut u32),
}

impl Host {
    #[cfg(target_os = "ios")]
    fn stream_stopped(&self, source: u32) -> bool {
        let mut state = 0;
        unsafe { (self.alGetSourcei)(source, SOURCE_STATE, &mut state) };
        self.error().is_ok() && state == SOURCE_STOPPED
    }

    fn needs_stream_refill(&self, source: u32) -> bool {
        let mut queued = 0;
        let mut processed = 0;
        unsafe {
            (self.alGetSourcei)(source, BUFFERS_QUEUED, &mut queued);
            (self.alGetSourcei)(source, BUFFERS_PROCESSED, &mut processed);
        }
        self.error().is_ok() && queued - processed <= STREAM_REFILL_BUFFERS
    }

    fn has_context(&self) -> bool {
        !self.context.is_null()
    }

    fn create(&mut self) -> bool {
        if self.has_context() {
            return false;
        }
        let _lock = CURRENT_CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
        let mut shared = SHARED_CONTEXT.lock().unwrap_or_else(|e| e.into_inner());
        if shared.users == 0 {
            let context = unsafe { (self.alcCreateContext)(self.device, ptr::null()) };
            if context.is_null() {
                return false;
            }
            shared.handle = context as usize;
        }
        shared.users += 1;
        self.context = shared.handle as Handle;
        true
    }

    fn close(&mut self) -> bool {
        if self.has_context() || self.device.is_null() {
            return false;
        }
        let mut shared = SHARED_DEVICE
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if shared.0 == 1 && unsafe { (self.alcCloseDevice)(self.device) } == 0 {
            return false;
        }
        shared.0 -= 1;
        self.device = ptr::null_mut();
        true
    }

    fn destroy(&mut self) {
        if !self.has_context() {
            return;
        }
        let _lock = CURRENT_CONTEXT
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let active = unsafe {
            (self.alcGetCurrentContext)() == self.context
                || (self.alcMakeContextCurrent)(self.context) != 0
        };
        let mut shared = SHARED_CONTEXT
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        shared
            .pending_sources
            .extend(self.gains.borrow_mut().drain().map(|(id, _)| id));
        shared
            .pending_buffers
            .extend(self.owned_buffers.borrow_mut().drain());
        if active {
            self.clean_pending_objects(&mut shared);
        }
        // Release ownership even if activation failed; the next activation retries object cleanup.
        shared.users -= 1;
        if shared.users == 0 {
            unsafe {
                if (self.alcGetCurrentContext)() == self.context {
                    (self.alcMakeContextCurrent)(ptr::null_mut());
                }
                (self.alcDestroyContext)(self.context);
            }
            shared.handle = 0;
            shared.pending_sources.clear();
            shared.pending_buffers.clear();
        }
        self.context = ptr::null_mut();
    }

    // Called only with CURRENT_CONTEXT locked and this context selected.
    fn clean_pending_objects(&self, shared: &mut SharedContext) {
        unsafe {
            if !shared.pending_sources.is_empty() {
                (self.alDeleteSources)(
                    shared.pending_sources.len() as i32,
                    shared.pending_sources.as_ptr(),
                );
                shared.pending_sources.clear();
            }
            if !shared.pending_buffers.is_empty() {
                (self.alDeleteBuffers)(
                    shared.pending_buffers.len() as i32,
                    shared.pending_buffers.as_ptr(),
                );
                shared.pending_buffers.clear();
            }
        }
    }

    fn activate(&self) -> Option<std::sync::MutexGuard<'static, ()>> {
        if !self.has_context() {
            return None;
        }
        let lock = CURRENT_CONTEXT
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        // Keep the context selected between calls. On iOS, clearing it also stops its playback clock.
        if unsafe { (self.alcGetCurrentContext)() } != self.context
            && unsafe { (self.alcMakeContextCurrent)(self.context) } == 0
        {
            return None;
        }
        let mut shared = SHARED_CONTEXT.lock().unwrap_or_else(|error| error.into_inner());
        self.clean_pending_objects(&mut shared);
        Some(lock)
    }

    fn set_enabled(&self, enabled: bool) {
        self.enabled.set(enabled);
        for (&source, gains) in self.gains.borrow().iter() {
            unsafe {
                // OpenAL clamps source gain to MIN_GAIN before applying listener gain.
                (self.alSourcef)(
                    source,
                    SOURCE_MIN_GAIN,
                    if enabled { gains.minimum } else { 0.0 },
                );
                (self.alSourcef)(source, SOURCE_GAIN, if enabled { gains.gain } else { 0.0 });
            }
        }
        let _ = self.error();
    }

    fn remember_sources(&self, ids: &[u32]) {
        self.gains.borrow_mut().extend(ids.iter().map(|&id| {
            (
                id,
                SourceGains {
                    gain: 1.0,
                    minimum: 0.0,
                },
            )
        }));
        if !self.enabled.get() {
            for &id in ids {
                unsafe { (self.alSourcef)(id, SOURCE_GAIN, 0.0) };
            }
        }
    }

    fn source_float(&self, source: u32, parameter: i32, value: f32) -> Result<(), i32> {
        if !self.gains.borrow().contains_key(&source) {
            return Err(INVALID_NAME);
        }
        if matches!(parameter, SOURCE_GAIN | SOURCE_MIN_GAIN) {
            if !value.is_finite() || value < 0.0 || parameter == SOURCE_MIN_GAIN && value > 1.0 {
                return Err(INVALID_VALUE);
            }
            unsafe {
                (self.alSourcef)(
                    source,
                    parameter,
                    if self.enabled.get() { value } else { 0.0 },
                )
            };
            self.error()?;
            let mut gains = self.gains.borrow_mut();
            let gains = gains.get_mut(&source).unwrap();
            if parameter == SOURCE_GAIN {
                gains.gain = value;
            } else {
                gains.minimum = value;
            }
        } else {
            unsafe { (self.alSourcef)(source, parameter, value) };
            self.error()?;
        }
        Ok(())
    }

    fn error(&self) -> Result<(), i32> {
        let error = unsafe { (self.alGetError)() };
        if error == 0 {
            Ok(())
        } else {
            Err(error)
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.destroy();
        if !self.device.is_null() {
            self.close();
        }
    }
}

#[cfg(target_vendor = "apple")]
pub(crate) struct PcmStream {
    enabled: bool,
    tried_open: bool,
    output: Option<PcmOutput>,
}

#[cfg(target_vendor = "apple")]
impl PcmStream {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            tried_open: false,
            output: None,
        }
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if let Some(output) = &self.output {
            if let Some(_active) = output.host.activate() {
                output.host.set_enabled(enabled);
            }
        }
    }

    pub(crate) fn submit(&mut self, samples: &[u8], sample_rate: u32, channels: u32) -> bool {
        if !matches!(channels, 1 | 2)
            || !(8_000..=96_000).contains(&sample_rate)
            || samples.is_empty()
            || samples.len() > MAX_BUFFER_BYTES
            || !samples.len().is_multiple_of(channels as usize * 2)
        {
            return false;
        }
        if let Some(output) = &self.output {
            if output.sample_rate != sample_rate || output.channels != channels {
                self.output = None;
                self.tried_open = false;
            }
        }
        if !self.tried_open {
            self.tried_open = true;
            self.output = PcmOutput::open(self.enabled, sample_rate, channels);
        }
        self.output
            .as_mut()
            .is_some_and(|output| output.queue(samples))
    }

    /// Starts playing what is queued, also when it's less than the headroom a stream keeps.
    pub(crate) fn start(&mut self) {
        if let Some(output) = &self.output {
            output.start();
        }
    }
}

#[cfg(target_vendor = "apple")]
struct PcmOutput {
    host: Host,
    source: u32,
    available: Vec<u32>,
    sample_rate: u32,
    channels: u32,
}

#[cfg(target_vendor = "apple")]
impl PcmOutput {
    const BUFFER_COUNT: usize = 8;
    const SOURCE_STATE: i32 = 0x1010;
    const PLAYING: i32 = 0x1012;
    const BUFFERS_PROCESSED: i32 = 0x1016;

    fn open(enabled: bool, sample_rate: u32, channels: u32) -> Option<Self> {
        let mut host = Host::open().ok()?;
        if !host.create() {
            return None;
        }
        let mut source = 0;
        let mut available = vec![0; Self::BUFFER_COUNT];
        {
            let _active = host.activate()?;
            unsafe {
                (host.alGenSources)(1, &mut source);
            }
            host.error().ok()?;
            host.remember_sources(&[source]);
            unsafe { (host.alGenBuffers)(available.len() as i32, available.as_mut_ptr()); }
            host.error().ok()?;
            host.owned_buffers.borrow_mut().extend(available.iter().copied());
            host.set_enabled(enabled);
        }
        Some(Self {
            host,
            source,
            available,
            sample_rate,
            channels,
        })
    }

    fn start(&self) {
        let Some(_active) = self.host.activate() else {
            return;
        };
        let mut state = 0;
        unsafe {
            (self.host.alGetSourcei)(self.source, Self::SOURCE_STATE, &mut state);
            if state != Self::PLAYING {
                (self.host.alSourcePlay)(self.source);
            }
        }
    }

    fn queue(&mut self, samples: &[u8]) -> bool {
        let Some(_active) = self.host.activate() else {
            return false;
        };
        let host = &self.host;
        let mut processed = 0;
        let mut reclaimed = [0; Self::BUFFER_COUNT];
        unsafe {
            (host.alGetSourcei)(self.source, Self::BUFFERS_PROCESSED, &mut processed);
            if (1..=Self::BUFFER_COUNT as i32).contains(&processed) {
                (host.alSourceUnqueueBuffers)(self.source, processed, reclaimed.as_mut_ptr());
                if host.error().is_err() {
                    return false;
                }
                self.available
                    .extend_from_slice(&reclaimed[..processed as usize]);
                if self.available.len() == Self::BUFFER_COUNT {
                    // A stopped source counts newly queued buffers as processed too.
                    // Return the empty source to INITIAL so two fresh slices can accumulate.
                    (host.alSourceRewind)(self.source);
                    if host.error().is_err() {
                        return false;
                    }
                }
            }
            let Some(buffer) = self.available.pop() else {
                return false;
            };
            let format = if self.channels == 1 { 0x1101 } else { 0x1103 };
            (host.alBufferData)(
                buffer,
                format,
                samples.as_ptr().cast(),
                samples.len() as i32,
                self.sample_rate as i32,
            );
            if host.error().is_err() {
                self.available.push(buffer);
                return false;
            }
            (host.alSourceQueueBuffers)(self.source, 1, &buffer);
            if host.error().is_err() {
                self.available.push(buffer);
                return false;
            }
            // Preserve a small amount of headroom before restarting a starved stream.
            if self.available.len() <= Self::BUFFER_COUNT - 2 {
                let mut state = 0;
                (host.alGetSourcei)(self.source, Self::SOURCE_STATE, &mut state);
                if state != Self::PLAYING {
                    (host.alSourcePlay)(self.source);
                }
            }
        }
        host.error().is_ok()
    }
}

#[cfg(all(test, target_vendor = "apple"))]
mod shared_context_tests {
    use super::*;

    #[test]
    #[ignore = "requires a working host OpenAL output device"]
    fn pcm_restarts_after_underrun() {
        fn queue_two_slices(stream: &mut PcmStream) {
            const STEREO_FRAME_BYTES: usize = 2 * std::mem::size_of::<i16>();
            let slice = [0; 1024 * STEREO_FRAME_BYTES];
            for _ in 0..2 {
                assert!(stream.submit(&slice, 24_000, 2));
            }
        }

        let mut stream = PcmStream::new(true);
        queue_two_slices(&mut stream);
        // Model a launch transition long enough to drain the queue, without a timed sleep.
        {
            let output = stream.output.as_ref().unwrap();
            let _active = output.host.activate().unwrap();
            unsafe { (output.host.alSourceStop)(output.source) };
            assert_eq!(output.host.error(), Ok(()));
        }
        queue_two_slices(&mut stream);
        let output = stream.output.as_ref().unwrap();
        let _active = output.host.activate().unwrap();
        let mut state = 0;
        unsafe {
            (output.host.alGetSourcei)(output.source, PcmOutput::SOURCE_STATE, &mut state);
        }
        assert_eq!(output.host.error(), Ok(()));
        assert_eq!(state, PcmOutput::PLAYING);
    }

    #[test]
    #[ignore = "requires a working host OpenAL output device"]
    fn independent_output_gain_and_lifetime() {
        fn source(host: &Host) -> u32 {
            let _active = host.activate().unwrap();
            let (mut buffer, mut source) = (0, 0);
            let pcm = vec![0i16; 44100];
            unsafe {
                (host.alGenBuffers)(1, &mut buffer);
                (host.alGenSources)(1, &mut source);
                (host.alBufferData)(buffer, 0x1101, pcm.as_ptr().cast(), 88200, 44100);
                (host.alSourcei)(source, SOURCE_BUFFER as i32, buffer as i32);
                (host.alSourcei)(source, 0x1007, 1);
                (host.alSourcePlay)(source);
            }
            assert_eq!(host.error(), Ok(()));
            host.remember_sources(&[source]);
            host.owned_buffers.borrow_mut().insert(buffer);
            source
        }
        fn gain(host: &Host, source: u32, parameter: i32) -> f32 {
            let _active = host.activate().unwrap();
            let mut value = -1.0;
            unsafe {
                let get = host
                    ._library
                    .get::<unsafe extern "C" fn(u32, i32, *mut f32)>(b"alGetSourcef\0")
                    .unwrap();
                get(source, parameter, &mut value);
            }
            assert_eq!(host.error(), Ok(()));
            value
        }
        let mut a = Host::open().unwrap();
        assert!(a.create());
        let sa = source(&a);
        let mut b = Host::open().unwrap();
        assert!(b.create());
        let sb = source(&b);
        assert_eq!(a.context, b.context);
        {
            let _active = b.activate().unwrap();
            a.source_float(sa, SOURCE_GAIN, 0.25).unwrap();
            b.source_float(sb, SOURCE_GAIN, 0.75).unwrap();
            a.source_float(sa, SOURCE_MIN_GAIN, 0.2).unwrap();
            a.set_enabled(false);
        }
        assert_eq!(gain(&a, sa, SOURCE_GAIN), 0.0);
        assert_eq!(gain(&a, sa, SOURCE_MIN_GAIN), 0.0);
        assert_eq!(gain(&b, sb, SOURCE_GAIN), 0.75);
        {
            let _active = b.activate().unwrap();
            a.source_float(sa, SOURCE_GAIN, 0.5).unwrap();
            a.source_float(sa, SOURCE_MIN_GAIN, 0.3).unwrap();
            assert_eq!(a.source_float(sa, SOURCE_MIN_GAIN, 1.1), Err(INVALID_VALUE));
            a.set_enabled(true);
        }
        assert_eq!(gain(&a, sa, SOURCE_GAIN), 0.5);
        assert_eq!(gain(&a, sa, SOURCE_MIN_GAIN), 0.3);
        assert_eq!(gain(&b, sb, SOURCE_GAIN), 0.75);
        drop(a);
        // A failed context switch during teardown must still release the owner's reference.
        let mut c = Host::open().unwrap();
        assert!(c.create());
        let sc = source(&c);
        let bc = *c.owned_buffers.borrow().iter().next().unwrap();
        unsafe extern "C" fn no_current_context() -> Handle {
            ptr::null_mut()
        }
        unsafe extern "C" fn reject_context(_: Handle) -> c_char {
            0
        }
        c.alcGetCurrentContext = no_current_context;
        c.alcMakeContextCurrent = reject_context;
        let references = SHARED_CONTEXT.lock().unwrap().users;
        c.destroy();
        assert!(!c.has_context());
        assert_eq!(SHARED_CONTEXT.lock().unwrap().users, references - 1);
        drop(c);
        std::thread::sleep(Duration::from_millis(100));
        let _active = b.activate().unwrap();
        assert_eq!(b.error(), Ok(()));
        assert_eq!(unsafe { (b.alIsSource)(sc) }, 0);
        assert_eq!(unsafe { (b.alIsBuffer)(bc) }, 0);
        assert_ne!(unsafe { (b.alIsSource)(sb) }, 0);
        // Apple's implementation can set INVALID_NAME when querying a deleted object.
        let _ = b.error();
        let mut offset = 0;
        unsafe {
            (b.alGetSourcei)(sb, 0x1025, &mut offset);
        }
        assert_eq!(b.error(), Ok(()));
        assert!(offset > 0, "surviving output clock must advance");
    }
}
