//! Recycle legacy AudioQueue buffers on the clock. On Android this is the queue: it plays their
//! PCM and decodes AAC and MP3. Elsewhere it stands in, silently, when the host can't open an
//! output queue: buffers are still consumed and their callbacks come on time.

#![allow(non_snake_case)]

#[cfg(target_os = "android")]
use super::android_codec::Decoder;
use super::{
    Completion, HostBuffer, HostQueue, NativeBuffer, Packet, PropertyListener, BAD_PARAMETER,
    INVALID_PROPERTY, IS_RUNNING, MAGIC_COOKIE, VOLUME,
};
#[cfg(target_os = "android")]
use crate::android_audio::PcmStream;
#[cfg(not(target_os = "android"))]
use silent::{Decoder, PcmStream};
use std::collections::{HashMap, VecDeque};
use std::ffi::{c_void, CStr};
use std::ptr;
use std::slice;
use std::time::Instant;

const PLAYBACK_LEAD_MS: u32 = 100;
const PCM: u32 = u32::from_be_bytes(*b"lpcm");
const AAC: u32 = u32::from_be_bytes(*b"aac ");
const MP3: u32 = u32::from_be_bytes(*b".mp3");
const MAX_INFERRED_PACKETS: usize = 16_384;

pub(super) struct Format {
    pub(super) rate: u32,
    id: u32,
    flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    pub(super) channels: u32,
    bits: u32,
}

impl Format {
    pub(super) fn read(words: &[u64; 5]) -> Option<Self> {
        let rate = f64::from_bits(words[0]);
        let channels = (words[3] >> 32) as u32;
        if !(8_000.0..=96_000.0).contains(&rate) || !matches!(channels, 1 | 2) {
            return None;
        }
        let id = words[1] as u32;
        let frames_per_packet = (words[2] >> 32) as u32;
        Some(Self {
            rate: rate.round() as u32,
            id,
            flags: (words[1] >> 32) as u32,
            bytes_per_packet: words[2] as u32,
            frames_per_packet: if frames_per_packet != 0 {
                frames_per_packet
            } else if id == AAC {
                1024
            } else if id == MP3 {
                1152
            } else {
                1
            },
            bytes_per_frame: words[3] as u32,
            channels,
            bits: words[4] as u32,
        })
    }

    pub(super) fn mime(&self) -> Option<&'static CStr> {
        match self.id {
            AAC => Some(c"audio/mp4a-latm"),
            MP3 => Some(c"audio/mpeg"),
            _ => None,
        }
    }

    pub(super) fn config(&self, cookie: &[u8]) -> Vec<u8> {
        if self.id != AAC {
            return Vec::new();
        }
        if (2..=8).contains(&cookie.len()) && matches!(cookie[0] >> 3, 1..=4) {
            return cookie.to_vec();
        }
        const RATES: [u32; 13] = [
            96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
        ];
        RATES
            .iter()
            .position(|&value| value == self.rate)
            .map_or_else(Vec::new, |index| {
                // MPEG-4 AudioSpecificConfig, AAC-LC, indexed sample rate and channel config.
                (0x1000u16 | (index as u16) << 7 | (self.channels as u16) << 3)
                    .to_be_bytes()
                    .to_vec()
            })
    }

    fn direct_pcm(&self) -> bool {
        self.id == PCM
            && self.bits == 16
            && self.flags & 1 == 0
            && self.bytes_per_frame == self.channels * 2
    }
}

struct Allocation {
    _header: Box<NativeBuffer>,
    data: Box<[u8]>,
}

struct Pending {
    buffer: HostBuffer,
    start: u64,
    frames: u32,
    trimmed_start: u32,
    end: u64,
    ranges: Vec<InputPacket>,
    next_packet: usize,
    submitted_frames: u32,
}

struct InputPacket {
    offset: usize,
    length: usize,
    frames: u32,
}

struct Queue {
    format: Format,
    cookie: Vec<u8>,
    completion: Completion,
    context: *mut c_void,
    listener: Option<(PropertyListener, *mut c_void)>,
    buffers: HashMap<usize, Allocation>,
    pending: VecDeque<Pending>,
    output: PcmStream,
    decoder: Option<Decoder>,
    tried_decoder: bool,
    started: Option<Instant>,
    elapsed: u64,
    queued_until: u64,
    draining: bool,
    volume: f32,
    scaled: Vec<u8>,
}

impl Queue {
    fn host(&mut self) -> HostQueue {
        ptr::from_mut(self).cast()
    }

    fn frames_now(&self, now: Instant) -> u64 {
        self.elapsed
            + self.started.map_or(0, |start| {
                (now.saturating_duration_since(start).as_micros() * u128::from(self.format.rate)
                    / 1_000_000) as u64
            })
    }

    fn changed(&mut self) {
        if let Some((listener, context)) = self.listener {
            unsafe { listener(context, self.host(), IS_RUNNING) };
        }
    }

    fn complete(&mut self, buffer: HostBuffer) {
        unsafe { (self.completion)(self.context, self.host(), buffer) };
    }

    fn discard_queued(&mut self) {
        while let Some(next) = self.pending.pop_front() {
            self.complete(next.buffer);
        }
        self.decoder = None;
        self.tried_decoder = false;
        self.output.set_enabled(false);
    }

    fn pause(&mut self) {
        if self.started.is_some() {
            self.elapsed = self.frames_now(Instant::now());
            self.started = None;
            self.output.set_enabled(false);
            self.changed();
        }
    }

    fn poll(&mut self) {
        if self.started.is_none() {
            return;
        }
        let now = self.frames_now(Instant::now());
        let lead = u64::from(self.format.rate * PLAYBACK_LEAD_MS / 1000);
        if !self.tried_decoder && self.volume > 0.0 && !self.pending.is_empty() {
            self.tried_decoder = true;
            if let Some(mime) = self.format.mime() {
                self.decoder = Decoder::open(
                    mime,
                    self.format.rate,
                    self.format.channels,
                    &self.format.config(&self.cookie),
                );
            }
        }
        for frame in &mut self.pending {
            if frame.start > now + lead {
                break;
            }
            let Some(buffer) = self.buffers.get(&(frame.buffer as usize)) else {
                continue;
            };
            let due = (now + lead - frame.start).min(u64::from(frame.frames)) as u32;
            if self.volume > 0.0 && self.format.direct_pcm() && due > frame.submitted_frames {
                let frame_bytes = self.format.bytes_per_frame as usize;
                let start = (frame.trimmed_start + frame.submitted_frames) as usize * frame_bytes;
                let end = (frame.trimmed_start + due) as usize * frame_bytes;
                if let Some(chunk) = buffer.data.get(start..end) {
                    write_samples(
                        &mut self.output,
                        &mut self.scaled,
                        chunk,
                        self.format.rate,
                        self.format.channels,
                        self.volume,
                        self.format.flags & 2 != 0,
                    );
                }
                frame.submitted_frames = due;
            }
            if let Some(decoder) = self.decoder.as_mut() {
                let mut submitted = 0;
                while let Some(packet) = frame.ranges.get(frame.next_packet) {
                    if frame.submitted_frames >= due || submitted >= 24 {
                        break;
                    }
                    let packet_data = &buffer.data[packet.offset..packet.offset + packet.length];
                    let timestamp = (frame.start + u64::from(frame.submitted_frames)) * 1_000_000
                        / u64::from(self.format.rate);
                    if !decoder.submit(packet_data, timestamp) {
                        break;
                    }
                    frame.submitted_frames = frame.submitted_frames.saturating_add(packet.frames);
                    frame.next_packet += 1;
                    submitted += 1;
                }
            }
        }
        if let Some(decoder) = self.decoder.as_mut() {
            let output = &mut self.output;
            let scaled = &mut self.scaled;
            let volume = self.volume;
            decoder.drain(|data, rate, channels| {
                if volume > 0.0 {
                    write_samples(output, scaled, data, rate, channels, volume, false);
                }
            });
        }
        while self.pending.front().is_some_and(|frame| frame.end <= now) {
            let frame = self.pending.pop_front().unwrap();
            self.complete(frame.buffer);
        }
        if self.draining && self.pending.is_empty() {
            self.pause();
            self.draining = false;
        }
    }
}

fn write_samples(
    output: &mut PcmStream,
    scratch: &mut Vec<u8>,
    samples: &[u8],
    rate: u32,
    channels: u32,
    volume: f32,
    big_endian: bool,
) {
    if volume == 1.0 && !big_endian {
        output.submit(samples, rate, channels);
        return;
    }
    scratch.clear();
    for bytes in samples.chunks_exact(2) {
        let bytes = [bytes[0], bytes[1]];
        let value = if big_endian {
            i16::from_be_bytes(bytes)
        } else {
            i16::from_le_bytes(bytes)
        };
        let scaled = (f32::from(value) * volume).round() as i16;
        scratch.extend_from_slice(&scaled.to_le_bytes());
    }
    output.submit(scratch, rate, channels);
}

fn timestamp(frames: u64) -> [u64; 8] {
    let mut words = [0; 8];
    words[0] = (frames as f64).to_bits();
    words[7] = 1; // kAudioTimeStampSampleTimeValid.
    words
}

fn packet_ranges(
    format: &Format,
    size: usize,
    descriptions: &[Packet],
) -> Option<Vec<InputPacket>> {
    if !descriptions.is_empty() {
        return Some(
            descriptions
                .iter()
                .map(|packet| InputPacket {
                    offset: packet.offset as usize,
                    length: packet.bytes as usize,
                    frames: if packet.frames == 0 {
                        format.frames_per_packet
                    } else {
                        packet.frames
                    },
                })
                .collect(),
        );
    }
    let packet_size = if format.bytes_per_packet == 0 {
        size
    } else {
        format.bytes_per_packet as usize
    };
    if packet_size == 0 {
        return Some(Vec::new());
    }
    if size.div_ceil(packet_size) > MAX_INFERRED_PACKETS {
        return None;
    }
    Some(
        (0..size)
            .step_by(packet_size)
            .map(|offset| InputPacket {
                offset,
                length: packet_size.min(size - offset),
                frames: format.frames_per_packet,
            })
            .collect(),
    )
}

pub(super) unsafe fn poll(queue: HostQueue) {
    (&mut *queue.cast::<Queue>()).poll();
}

pub(super) unsafe fn AudioQueueNewOutput(
    format: *const [u64; 5],
    completion: Completion,
    context: *mut c_void,
    _: *const c_void,
    _: *const c_void,
    _: u32,
    output: *mut HostQueue,
) -> i32 {
    let Some(format) = Format::read(&*format) else {
        return BAD_PARAMETER;
    };
    *output = Box::into_raw(Box::new(Queue {
        format,
        cookie: Vec::new(),
        completion,
        context,
        listener: None,
        buffers: HashMap::new(),
        pending: VecDeque::new(),
        output: PcmStream::new(true),
        decoder: None,
        tried_decoder: false,
        started: None,
        elapsed: 0,
        queued_until: 0,
        draining: false,
        volume: 1.0,
        scaled: Vec::new(),
    }))
    .cast();
    0
}

pub(super) unsafe fn AudioQueueDispose(queue: HostQueue, _: u8) -> i32 {
    drop(Box::from_raw(queue.cast::<Queue>()));
    0
}

pub(super) unsafe fn AudioQueueAllocateBuffer(
    queue: HostQueue,
    size: u32,
    output: *mut HostBuffer,
) -> i32 {
    let queue = &mut *queue.cast::<Queue>();
    let mut data = vec![0u8; size as usize].into_boxed_slice();
    let mut header = Box::new(NativeBuffer {
        capacity: size,
        data: data.as_mut_ptr().cast(),
        size: 0,
    });
    let native = ptr::from_mut(&mut *header);
    queue.buffers.insert(
        native as usize,
        Allocation {
            _header: header,
            data,
        },
    );
    *output = native;
    0
}

pub(super) unsafe fn AudioQueueFreeBuffer(queue: HostQueue, buffer: HostBuffer) -> i32 {
    let queue = &mut *queue.cast::<Queue>();
    if queue.pending.iter().any(|pending| pending.buffer == buffer) {
        return BAD_PARAMETER;
    }
    queue
        .buffers
        .remove(&(buffer as usize))
        .map_or(BAD_PARAMETER, |_| 0)
}

pub(super) unsafe fn AudioQueueEnqueueBufferWithParameters(
    queue: HostQueue,
    buffer: HostBuffer,
    count: u32,
    packets: *const Packet,
    trim_start: u32,
    trim_end: u32,
    _: u32,
    _: *const c_void,
    _: *const [u64; 8],
    actual: *mut [u64; 8],
) -> i32 {
    let queue = &mut *queue.cast::<Queue>();
    let Some(allocation) = queue.buffers.get(&(buffer as usize)) else {
        return BAD_PARAMETER;
    };
    let size = (*buffer).size as usize;
    if size > allocation.data.len() || queue.draining {
        return BAD_PARAMETER;
    }
    let descriptions = if count == 0 {
        &[]
    } else {
        slice::from_raw_parts(packets, count as usize)
    };
    let (frames, ranges) = if queue.format.direct_pcm() {
        let frames = size / queue.format.bytes_per_frame as usize;
        (frames as u32, Vec::new())
    } else {
        let Some(ranges) = packet_ranges(&queue.format, size, descriptions) else {
            return BAD_PARAMETER;
        };
        let Some(frames) = ranges
            .iter()
            .try_fold(0u32, |total, packet| total.checked_add(packet.frames))
        else {
            return BAD_PARAMETER;
        };
        (frames, ranges)
    };
    let Some(frames) = frames
        .checked_sub(trim_start)
        .and_then(|remaining| remaining.checked_sub(trim_end))
    else {
        return BAD_PARAMETER;
    };
    if frames > queue.format.rate * 120 {
        return BAD_PARAMETER;
    }
    let now = queue.frames_now(Instant::now());
    let start = queue.queued_until.max(now);
    let end = start + u64::from(frames);
    queue.queued_until = end;
    queue.pending.push_back(Pending {
        buffer,
        start,
        frames,
        trimmed_start: trim_start,
        end,
        ranges,
        next_packet: 0,
        submitted_frames: 0,
    });
    if !actual.is_null() {
        *actual = timestamp(start);
    }
    0
}

pub(super) unsafe fn AudioQueueStart(queue: HostQueue, _: *const [u64; 8]) -> i32 {
    let queue = &mut *queue.cast::<Queue>();
    if queue.started.is_none() {
        queue.started = Some(Instant::now());
        queue.output.set_enabled(queue.volume > 0.0);
        queue.changed();
    }
    0
}

pub(super) unsafe fn AudioQueuePrime(queue: HostQueue, frames: u32, prepared: *mut u32) -> i32 {
    let queue = &*queue.cast::<Queue>();
    let ready = queue
        .queued_until
        .saturating_sub(queue.frames_now(Instant::now()));
    if !prepared.is_null() {
        *prepared = if frames == 0 {
            ready.min(u64::from(u32::MAX)) as u32
        } else {
            ready.min(u64::from(frames)) as u32
        };
    }
    0
}

pub(super) unsafe fn AudioQueueStop(queue: HostQueue, immediate: u8) -> i32 {
    let queue = &mut *queue.cast::<Queue>();
    if immediate != 0 {
        queue.pause();
        queue.discard_queued();
        queue.queued_until = queue.elapsed;
        queue.draining = false;
    } else if queue.started.is_some() {
        queue.draining = true;
    }
    0
}

pub(super) unsafe fn AudioQueuePause(queue: HostQueue) -> i32 {
    (&mut *queue.cast::<Queue>()).pause();
    0
}

pub(super) unsafe fn AudioQueueReset(queue: HostQueue) -> i32 {
    let queue = &mut *queue.cast::<Queue>();
    queue.discard_queued();
    queue.elapsed = 0;
    queue.queued_until = 0;
    queue.draining = false;
    if queue.started.is_some() {
        queue.started = Some(Instant::now());
        queue.output.set_enabled(queue.volume > 0.0);
    }
    0
}

pub(super) unsafe fn AudioQueueFlush(_: HostQueue) -> i32 {
    // The decoder is drained by poll(), including output buffered after the last input.
    0
}

pub(super) unsafe fn AudioQueueSetParameter(queue: HostQueue, parameter: u32, value: f32) -> i32 {
    if parameter != VOLUME {
        return INVALID_PROPERTY;
    }
    let queue = &mut *queue.cast::<Queue>();
    queue.volume = value.clamp(0.0, 1.0);
    queue
        .output
        .set_enabled(queue.started.is_some() && queue.volume > 0.0);
    0
}

pub(super) unsafe fn AudioQueueSetProperty(
    queue: HostQueue,
    property: u32,
    data: *const c_void,
    size: u32,
) -> i32 {
    if property != MAGIC_COOKIE || size > 64 * 1024 {
        return INVALID_PROPERTY;
    }
    let queue = &mut *queue.cast::<Queue>();
    queue.cookie = slice::from_raw_parts(data.cast::<u8>(), size as usize).to_vec();
    queue.decoder = None;
    queue.tried_decoder = false;
    0
}

pub(super) unsafe fn AudioQueueGetProperty(
    queue: HostQueue,
    property: u32,
    value: *mut u32,
    size: *mut u32,
) -> i32 {
    if property != IS_RUNNING {
        return INVALID_PROPERTY;
    }
    *value = u32::from((&*queue.cast::<Queue>()).started.is_some());
    *size = 4;
    0
}

pub(super) unsafe fn AudioQueueAddPropertyListener(
    queue: HostQueue,
    property: u32,
    listener: PropertyListener,
    context: *mut c_void,
) -> i32 {
    if property != IS_RUNNING {
        return INVALID_PROPERTY;
    }
    (&mut *queue.cast::<Queue>()).listener = Some((listener, context));
    0
}

pub(super) unsafe fn AudioQueueCreateTimeline(_: HostQueue, output: *mut *mut c_void) -> i32 {
    // Timelines have no separate backend state. The bridge owns their guest handles.
    *output = ptr::dangling_mut::<u8>().cast();
    0
}

pub(super) unsafe fn AudioQueueDisposeTimeline(_: HostQueue, _: *mut c_void) -> i32 {
    0
}

pub(super) unsafe fn AudioQueueGetCurrentTime(
    queue: HostQueue,
    _: *mut c_void,
    time: *mut [u64; 8],
    discontinuity: *mut u8,
) -> i32 {
    *time = timestamp((&*queue.cast::<Queue>()).frames_now(Instant::now()));
    if !discontinuity.is_null() {
        *discontinuity = 0;
    }
    0
}

/// No output and no decoder: the queue keeps time and plays nothing.
#[cfg(not(target_os = "android"))]
mod silent {
    pub(super) struct PcmStream;

    impl PcmStream {
        pub(super) fn new(_: bool) -> Self {
            Self
        }

        pub(super) fn set_enabled(&mut self, _: bool) {}

        pub(super) fn submit(&mut self, _: &[u8], _: u32, _: u32) -> bool {
            false
        }
    }

    pub(super) enum Decoder {}

    impl Decoder {
        pub(super) fn open(_: &std::ffi::CStr, _: u32, _: u32, _: &[u8]) -> Option<Self> {
            None
        }

        pub(super) fn submit(&mut self, _: &[u8], _: u64) -> bool {
            match *self {}
        }

        pub(super) fn drain(&mut self, _: impl FnMut(&[u8], u32, u32)) {
            match *self {}
        }
    }
}
