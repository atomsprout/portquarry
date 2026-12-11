//! Android's synchronous audio decoder. All calls use a zero timeout on the guest thread.

use std::ffi::{c_char, c_void, CStr};
use std::ptr;
use std::slice;

type Handle = *mut c_void;

/// AMEDIACODEC_BUFFER_FLAG_END_OF_STREAM.
const END_OF_STREAM: u32 = 4;

#[repr(C)]
#[derive(Default)]
struct BufferInfo {
    offset: i32,
    size: i32,
    presentation_time_us: i64,
    flags: u32,
}

pub(super) struct Decoder {
    codec: Handle,
    rate: u32,
    channels: u32,
    pcm16: bool,
}

impl Decoder {
    pub(super) fn open(mime: &CStr, rate: u32, channels: u32, config: &[u8]) -> Option<Self> {
        let codec = unsafe { AMediaCodec_createDecoderByType(mime.as_ptr()) };
        if codec.is_null() {
            return None;
        }
        let format = unsafe { AMediaFormat_new() };
        if format.is_null() {
            unsafe { AMediaCodec_delete(codec) };
            return None;
        }
        let configured = unsafe {
            AMediaFormat_setString(format, c"mime".as_ptr(), mime.as_ptr());
            AMediaFormat_setInt32(format, c"sample-rate".as_ptr(), rate as i32);
            AMediaFormat_setInt32(format, c"channel-count".as_ptr(), channels as i32);
            if !config.is_empty() {
                AMediaFormat_setBuffer(
                    format,
                    c"csd-0".as_ptr(),
                    config.as_ptr().cast(),
                    config.len(),
                );
            }
            let result = AMediaCodec_configure(codec, format, ptr::null_mut(), ptr::null_mut(), 0);
            AMediaFormat_delete(format);
            result == 0 && AMediaCodec_start(codec) == 0
        };
        if !configured {
            unsafe { AMediaCodec_delete(codec) };
            return None;
        }
        Some(Self {
            codec,
            rate,
            channels,
            pcm16: true,
        })
    }

    pub(super) fn submit(&mut self, data: &[u8], time_us: u64) -> bool {
        self.submit_waiting(data, time_us, false, 0)
    }

    /// Queues one packet, waiting up to `wait_us` for an input buffer; with `end`, the end of
    /// the stream.
    pub(super) fn submit_waiting(&mut self, data: &[u8], time_us: u64, end: bool, wait_us: i64) -> bool {
        let input = unsafe { AMediaCodec_dequeueInputBuffer(self.codec, wait_us) };
        if input < 0 {
            return false;
        }
        unsafe {
            let mut capacity = 0;
            let target = AMediaCodec_getInputBuffer(self.codec, input as usize, &mut capacity);
            let length = if target.is_null() || data.len() > capacity {
                0
            } else {
                ptr::copy_nonoverlapping(data.as_ptr(), target, data.len());
                data.len()
            };
            let flags = if end { END_OF_STREAM } else { 0 };
            AMediaCodec_queueInputBuffer(self.codec, input as usize, 0, length, time_us, flags) == 0
        }
    }

    pub(super) fn drain(&mut self, write: impl FnMut(&[u8], u32, u32)) {
        self.drain_waiting(0, write);
    }

    /// Passes on up to 16 decoded buffers, waiting up to `wait_us` for the first.
    pub(super) fn drain_waiting(&mut self, wait_us: i64, mut write: impl FnMut(&[u8], u32, u32)) {
        let mut wait = wait_us;
        for _ in 0..16 {
            let mut info = BufferInfo::default();
            let output = unsafe { AMediaCodec_dequeueOutputBuffer(self.codec, &mut info, wait) };
            if output == -2 {
                self.update_output_format();
                continue;
            }
            if output < 0 {
                break;
            }
            wait = 0;
            unsafe {
                let mut capacity = 0;
                let data = AMediaCodec_getOutputBuffer(self.codec, output as usize, &mut capacity);
                // Before API 35 the reported capacity can be invalid. The buffer info
                // carries the valid region filled by the codec.
                if self.pcm16
                    && !data.is_null()
                    && (0..=1_048_576).contains(&info.offset)
                    && (1..=262_144).contains(&info.size)
                    && info.flags & 2 == 0
                {
                    let decoded =
                        slice::from_raw_parts(data.add(info.offset as usize), info.size as usize);
                    write(decoded, self.rate, self.channels);
                }
                AMediaCodec_releaseOutputBuffer(self.codec, output as usize, false);
            }
        }
    }

    fn update_output_format(&mut self) {
        unsafe {
            let format = AMediaCodec_getOutputFormat(self.codec);
            if format.is_null() {
                return;
            }
            let mut rate = self.rate as i32;
            let mut channels = self.channels as i32;
            let mut encoding = 2;
            AMediaFormat_getInt32(format, c"sample-rate".as_ptr(), &mut rate);
            AMediaFormat_getInt32(format, c"channel-count".as_ptr(), &mut channels);
            AMediaFormat_getInt32(format, c"pcm-encoding".as_ptr(), &mut encoding);
            AMediaFormat_delete(format);
            self.rate = rate as u32;
            self.channels = channels as u32;
            self.pcm16 = encoding == 2;
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe {
            AMediaCodec_stop(self.codec);
            AMediaCodec_delete(self.codec);
        }
    }
}

#[link(name = "mediandk")]
extern "C" {
    fn AMediaCodec_createDecoderByType(mime: *const c_char) -> Handle;
    fn AMediaCodec_configure(
        codec: Handle,
        format: Handle,
        surface: Handle,
        crypto: Handle,
        flags: u32,
    ) -> i32;
    fn AMediaCodec_start(codec: Handle) -> i32;
    fn AMediaCodec_stop(codec: Handle) -> i32;
    fn AMediaCodec_delete(codec: Handle) -> i32;
    fn AMediaCodec_dequeueInputBuffer(codec: Handle, timeout_us: i64) -> isize;
    fn AMediaCodec_getInputBuffer(codec: Handle, index: usize, size: *mut usize) -> *mut u8;
    fn AMediaCodec_queueInputBuffer(
        codec: Handle,
        index: usize,
        offset: libc::off_t,
        size: usize,
        timestamp_us: u64,
        flags: u32,
    ) -> i32;
    fn AMediaCodec_dequeueOutputBuffer(
        codec: Handle,
        info: *mut BufferInfo,
        timeout_us: i64,
    ) -> isize;
    fn AMediaCodec_getOutputBuffer(codec: Handle, index: usize, size: *mut usize) -> *mut u8;
    fn AMediaCodec_releaseOutputBuffer(codec: Handle, index: usize, render: bool) -> i32;
    fn AMediaCodec_getOutputFormat(codec: Handle) -> Handle;
    fn AMediaFormat_new() -> Handle;
    fn AMediaFormat_delete(format: Handle);
    fn AMediaFormat_setString(format: Handle, key: *const c_char, value: *const c_char);
    fn AMediaFormat_setInt32(format: Handle, key: *const c_char, value: i32);
    fn AMediaFormat_setBuffer(
        format: Handle,
        key: *const c_char,
        buffer: *const c_void,
        size: usize,
    );
    fn AMediaFormat_getInt32(format: Handle, key: *const c_char, value: *mut i32) -> bool;
}
