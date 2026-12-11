//! Feed the guest's interleaved PCM to Android's shared output device.

mod pcm;

use libloading::Library;
use pcm::PcmBuffer;
use std::ffi::c_void;
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PCM_I16: i32 = 1;
const USAGE_GAME: i32 = 14;
const PERFORMANCE_LOW_LATENCY: i32 = 12;

type Handle = *mut c_void;
type BuilderInt = unsafe extern "C" fn(Handle, i32);
type StreamAction = unsafe extern "C" fn(Handle) -> i32;
type DataCallback = unsafe extern "C" fn(Handle, *mut c_void, *mut c_void, i32) -> i32;
type ErrorCallback = unsafe extern "C" fn(Handle, *mut c_void, i32);

struct Api {
    _library: Library,
    create_builder: unsafe extern "C" fn(*mut Handle) -> i32,
    delete_builder: StreamAction,
    set_sample_rate: BuilderInt,
    set_channels: BuilderInt,
    set_format: BuilderInt,
    set_performance_mode: BuilderInt,
    set_usage: Option<BuilderInt>,
    set_data_callback: unsafe extern "C" fn(Handle, DataCallback, *mut c_void),
    set_error_callback: unsafe extern "C" fn(Handle, ErrorCallback, *mut c_void),
    open: unsafe extern "C" fn(Handle, *mut Handle) -> i32,
    rate: StreamAction,
    channels: StreamAction,
    format: StreamAction,
    start: StreamAction,
    close: StreamAction,
}

impl Api {
    fn load() -> Option<Self> {
        // AAudio is available from API 26. Older Android versions keep running silently.
        if crate::openal::host_audio_unavailable() {
            return None;
        }
        let library = unsafe { Library::new("libaaudio.so") }.ok()?;
        unsafe {
            Some(Self {
                create_builder: *library.get(b"AAudio_createStreamBuilder\0").ok()?,
                delete_builder: *library.get(b"AAudioStreamBuilder_delete\0").ok()?,
                set_sample_rate: *library.get(b"AAudioStreamBuilder_setSampleRate\0").ok()?,
                set_channels: *library.get(b"AAudioStreamBuilder_setChannelCount\0").ok()?,
                set_format: *library.get(b"AAudioStreamBuilder_setFormat\0").ok()?,
                set_performance_mode: *library
                    .get(b"AAudioStreamBuilder_setPerformanceMode\0")
                    .ok()?,
                set_usage: library
                    .get::<BuilderInt>(b"AAudioStreamBuilder_setUsage\0")
                    .ok()
                    .map(|symbol| *symbol),
                set_data_callback: *library.get(b"AAudioStreamBuilder_setDataCallback\0").ok()?,
                set_error_callback: *library
                    .get(b"AAudioStreamBuilder_setErrorCallback\0")
                    .ok()?,
                open: *library.get(b"AAudioStreamBuilder_openStream\0").ok()?,
                rate: *library.get(b"AAudioStream_getSampleRate\0").ok()?,
                channels: *library.get(b"AAudioStream_getChannelCount\0").ok()?,
                format: *library.get(b"AAudioStream_getFormat\0").ok()?,
                start: *library.get(b"AAudioStream_requestStart\0").ok()?,
                close: *library.get(b"AAudioStream_close\0").ok()?,
                _library: library,
            })
        }
    }
}

struct CallbackState {
    pcm: PcmBuffer,
    disconnected: AtomicBool,
}

unsafe extern "C" fn play_audio(
    _: Handle,
    context: *mut c_void,
    output: *mut c_void,
    frames: i32,
) -> i32 {
    let state = unsafe { &*context.cast::<CallbackState>() };
    if frames > 0 {
        // The stream is opened with exactly this channel count and PCM16 format.
        let samples = unsafe {
            slice::from_raw_parts_mut(output.cast::<i16>(), frames as usize * state.pcm.channels())
        };
        state.pcm.render(samples);
    }
    0 // AAUDIO_CALLBACK_RESULT_CONTINUE
}

unsafe extern "C" fn disconnect(_: Handle, context: *mut c_void, _: i32) {
    let state = unsafe { &*context.cast::<CallbackState>() };
    // AAudio requires closing the stream outside the callback.
    state.disconnected.store(true, Ordering::Release);
}

struct Stream {
    handle: Handle,
    close: StreamAction,
    rate: u32,
    channels: u32,
    callback: Arc<CallbackState>,
}

impl Stream {
    fn open(api: &Api, rate: u32, channels: u32) -> Option<Self> {
        let mut builder = ptr::null_mut();
        let mut handle = ptr::null_mut();
        let callback = Arc::new(CallbackState {
            pcm: PcmBuffer::new(rate, channels),
            disconnected: AtomicBool::new(false),
        });
        let context = Arc::as_ptr(&callback).cast_mut().cast();
        unsafe {
            if (api.create_builder)(&mut builder) != 0 || builder.is_null() {
                return None;
            }
            (api.set_sample_rate)(builder, rate as i32);
            (api.set_channels)(builder, channels as i32);
            (api.set_format)(builder, PCM_I16);
            (api.set_performance_mode)(builder, PERFORMANCE_LOW_LATENCY);
            if let Some(set_usage) = api.set_usage {
                set_usage(builder, USAGE_GAME);
            }
            (api.set_data_callback)(builder, play_audio, context);
            (api.set_error_callback)(builder, disconnect, context);
            let result = (api.open)(builder, &mut handle);
            (api.delete_builder)(builder);
            if result != 0 || handle.is_null() {
                return None;
            }
            if (api.rate)(handle) != rate as i32
                || (api.channels)(handle) != channels as i32
                || (api.format)(handle) != PCM_I16
                || (api.start)(handle) != 0
            {
                (api.close)(handle);
                return None;
            }
        }
        Some(Self {
            handle,
            close: api.close,
            rate,
            channels,
            callback,
        })
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // Close the stream before releasing the callback context it owns.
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

    /// The stream plays whatever has been pushed, so there's nothing to start.
    pub(crate) fn start(&mut self) {}

    pub(crate) fn needs_samples(&self) -> bool {
        self.stream.as_ref().is_some_and(|stream| {
            stream.callback.pcm.buffered_frames() < stream.rate as usize * 80 / 1000
        })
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
        if self.stream.as_ref().is_some_and(|stream| {
            (stream.rate, stream.channels) != (rate, channels)
                || stream.callback.disconnected.load(Ordering::Acquire)
        }) {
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
        if let Some(stream) = self.stream.as_ref() {
            stream.callback.pcm.push(samples);
            return true;
        }
        false
    }
}
