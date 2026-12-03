//! Feed the guest's interleaved PCM to Android's shared output device.

use libloading::Library;
use std::ffi::c_void;
use std::ptr;
use std::time::{Duration, Instant};

const PCM_I16: i32 = 1;
const USAGE_GAME: i32 = 14;
const MAX_PENDING_TIME_MS: usize = 160;

type Handle = *mut c_void;
type BuilderInt = unsafe extern "C" fn(Handle, i32);
type StreamAction = unsafe extern "C" fn(Handle) -> i32;

struct Api {
    _library: Library,
    create_builder: unsafe extern "C" fn(*mut Handle) -> i32,
    delete_builder: StreamAction,
    set_sample_rate: BuilderInt,
    set_channels: BuilderInt,
    set_format: BuilderInt,
    set_capacity: BuilderInt,
    set_usage: Option<BuilderInt>,
    open: unsafe extern "C" fn(Handle, *mut Handle) -> i32,
    start: StreamAction,
    close: StreamAction,
    write: unsafe extern "C" fn(Handle, *const c_void, i32, i64) -> i32,
}

impl Api {
    fn load() -> Option<Self> {
        // AAudio is available from API 26. Older Android versions keep running silently.
        let library = unsafe { Library::new("libaaudio.so") }.ok()?;
        unsafe {
            Some(Self {
                create_builder: *library.get(b"AAudio_createStreamBuilder\0").ok()?,
                delete_builder: *library.get(b"AAudioStreamBuilder_delete\0").ok()?,
                set_sample_rate: *library.get(b"AAudioStreamBuilder_setSampleRate\0").ok()?,
                set_channels: *library.get(b"AAudioStreamBuilder_setChannelCount\0").ok()?,
                set_format: *library.get(b"AAudioStreamBuilder_setFormat\0").ok()?,
                set_capacity: *library
                    .get(b"AAudioStreamBuilder_setBufferCapacityInFrames\0")
                    .ok()?,
                set_usage: library
                    .get::<BuilderInt>(b"AAudioStreamBuilder_setUsage\0")
                    .ok()
                    .map(|symbol| *symbol),
                open: *library.get(b"AAudioStreamBuilder_openStream\0").ok()?,
                start: *library.get(b"AAudioStream_requestStart\0").ok()?,
                close: *library.get(b"AAudioStream_close\0").ok()?,
                write: *library.get(b"AAudioStream_write\0").ok()?,
                _library: library,
            })
        }
    }
}

struct Stream {
    handle: Handle,
    close: StreamAction,
    rate: u32,
    channels: u32,
    pending: Vec<u8>,
}

impl Stream {
    fn open(api: &Api, rate: u32, channels: u32) -> Option<Self> {
        let mut builder = ptr::null_mut();
        let mut handle = ptr::null_mut();
        unsafe {
            if (api.create_builder)(&mut builder) != 0 || builder.is_null() {
                return None;
            }
            (api.set_sample_rate)(builder, rate as i32);
            (api.set_channels)(builder, channels as i32);
            (api.set_format)(builder, PCM_I16);
            (api.set_capacity)(builder, (rate as usize * MAX_PENDING_TIME_MS / 1000) as i32);
            if let Some(set_usage) = api.set_usage {
                set_usage(builder, USAGE_GAME);
            }
            let result = (api.open)(builder, &mut handle);
            (api.delete_builder)(builder);
            if result != 0 || handle.is_null() {
                return None;
            }
            if (api.start)(handle) != 0 {
                (api.close)(handle);
                return None;
            }
        }
        Some(Self {
            handle,
            close: api.close,
            rate,
            channels,
            pending: Vec::new(),
        })
    }

    fn queue(&mut self, api: &Api, samples: &[u8]) -> Result<(), ()> {
        let frame_bytes = self.channels as usize * 2;
        let keep = self.rate as usize * MAX_PENDING_TIME_MS / 1000 * frame_bytes;
        let new = &samples[samples.len().saturating_sub(keep)..];
        let excess = (self.pending.len() + new.len()).saturating_sub(keep);
        self.pending.drain(..excess);
        self.pending.extend_from_slice(new);
        let frames = self.pending.len() / frame_bytes;
        let written = unsafe {
            // The guest's scheduler must never block while the host playback buffer is full.
            (api.write)(self.handle, self.pending.as_ptr().cast(), frames as i32, 0)
        };
        if written < 0 {
            return Err(());
        }
        self.pending
            .drain(..(written as usize).min(frames) * frame_bytes);
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { (self.close)(self.handle) };
    }
}

pub(crate) struct PcmStream {
    // Drop the stream before unloading the library holding its function pointers.
    stream: Option<Stream>,
    api: Option<Api>,
    tried_loading: bool,
    enabled: bool,
    retry_after: Option<Instant>,
}

impl PcmStream {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            stream: None,
            api: None,
            tried_loading: false,
            enabled,
            retry_after: None,
        }
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.stream = None;
            self.retry_after = None;
        }
    }

    pub(crate) fn submit(&mut self, samples: &[u8], rate: u32, channels: u32) -> bool {
        if !self.enabled
            || samples.is_empty()
            || !matches!(channels, 1 | 2)
            || !(8_000..=96_000).contains(&rate)
            || !samples.len().is_multiple_of(channels as usize * 2)
        {
            return false;
        }
        if !self.tried_loading {
            self.tried_loading = true;
            self.api = Api::load();
        }
        let Some(api) = self.api.as_ref() else {
            return false;
        };
        if self
            .stream
            .as_ref()
            .is_some_and(|stream| (stream.rate, stream.channels) != (rate, channels))
        {
            self.stream = None;
            self.retry_after = None;
        }
        if self.stream.is_none() {
            let now = Instant::now();
            if self.retry_after.is_some_and(|retry| retry > now) {
                return false;
            }
            self.retry_after = Some(now + Duration::from_secs(1));
            self.stream = Stream::open(api, rate, channels);
        }
        if let Some(stream) = self.stream.as_mut() {
            if stream.queue(api, samples).is_ok() {
                return true;
            }
            // An audio route change can disconnect a valid AAudio stream. Reopen on demand.
            self.stream = None;
        }
        false
    }
}
