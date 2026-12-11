//! AudioQueue offline rendering: a queue given an offline render format no longer plays. Its
//! enqueued buffers are decoded on the host, on the calling thread, into the PCM that
//! AudioQueueOfflineRender hands back. FMOD's AudioQueue codec decodes MP3 music this way.
//!
//! Apple hosts decode with AudioConverter, which also converts to any PCM format. Android decodes
//! AAC and MP3 with MediaCodec, into 16-bit PCM at the stream's own rate. Either way, linear PCM
//! already in the render format is copied as it is.

use super::{Packet, BAD_PARAMETER};
use std::collections::VecDeque;

const PCM: u32 = u32::from_be_bytes(*b"lpcm");
/// kAudioQueueErr_CodecNotFound.
const CODEC_NOT_FOUND: i32 = -66673;
const NON_INTERLEAVED: u32 = 1 << 5;
/// The decoded PCM a queue keeps ahead of its renders, at most: some seconds of stereo 44.1 kHz.
const MAX_DECODED: usize = 8 * 1024 * 1024;

/// An AudioStreamBasicDescription, as the host lays it out.
pub(super) type Description = [u64; 5];

fn format_id(format: &Description) -> u32 {
    format[1] as u32
}

fn flags(format: &Description) -> u32 {
    (format[1] >> 32) as u32
}

fn bytes_per_packet(format: &Description) -> u32 {
    format[2] as u32
}

pub(super) fn bytes_per_frame(format: &Description) -> u32 {
    format[3] as u32
}

fn channels(format: &Description) -> u32 {
    (format[3] >> 32) as u32
}

fn bits(format: &Description) -> u32 {
    format[4] as u32
}

fn rate(format: &Description) -> f64 {
    f64::from_bits(format[0])
}

/// A buffer the guest enqueued on an offline queue.
pub(super) struct Input {
    /// The guest's AudioQueueBuffer.
    pub(super) address: u32,
    pub(super) data: Vec<u8>,
    pub(super) packets: Vec<Packet>,
}

impl Input {
    /// The packets, described even for constant-size ones the guest didn't describe.
    fn described(&self, format: &Description) -> Vec<Packet> {
        if !self.packets.is_empty() {
            return self.packets.clone();
        }
        let size = bytes_per_packet(format).max(1) as usize;
        (0..self.data.len() / size)
            .map(|index| Packet { offset: (index * size) as i64, frames: 0, bytes: size as u32 })
            .collect()
    }
}

pub(super) struct Offline {
    input: Description,
    output: Description,
    cookie: Vec<u8>,
    codec: Codec,
    inputs: VecDeque<Input>,
    /// Decoded PCM not rendered yet.
    decoded: VecDeque<u8>,
    /// The guest flushed the queue: once its buffers are decoded, so is what the codec holds.
    flushed: bool,
    drained: bool,
}

impl Offline {
    pub(super) fn new(input: Description, cookie: &[u8], output: Description) -> Result<Self, i32> {
        let frame = bytes_per_frame(&output);
        if format_id(&output) != PCM
            || flags(&output) & NON_INTERLEAVED != 0
            || !(1..=8).contains(&channels(&output))
            || !matches!(bits(&output), 8 | 16 | 24 | 32)
            || frame == 0
            || frame != bytes_per_packet(&output)
            || !(8_000.0..=192_000.0).contains(&rate(&output))
        {
            return Err(BAD_PARAMETER);
        }
        let codec = Codec::open(&input, cookie, &output).ok_or(CODEC_NOT_FOUND)?;
        Ok(Self {
            input,
            output,
            cookie: cookie.to_vec(),
            codec,
            inputs: VecDeque::new(),
            decoded: VecDeque::new(),
            flushed: false,
            drained: false,
        })
    }

    pub(super) fn bytes_per_frame(&self) -> u32 {
        bytes_per_frame(&self.output)
    }

    /// Whether renders give 16-bit little-endian integer samples, which the audio tap reads.
    pub(super) fn is_pcm16(&self) -> bool {
        bits(&self.output) == 16 && flags(&self.output) & 0b111 == 0b100
    }

    pub(super) fn set_cookie(&mut self, cookie: &[u8]) -> Result<(), i32> {
        if cookie != self.cookie {
            *self = Self::new(self.input, cookie, self.output)?;
        }
        Ok(())
    }

    pub(super) fn enqueue(&mut self, input: Input) {
        if self.drained {
            // The codec saw the end of the stream; this starts another.
            self.codec.reset();
        }
        self.inputs.push_back(input);
        self.flushed = false;
        self.drained = false;
    }

    pub(super) fn flush(&mut self) {
        self.flushed = true;
    }

    pub(super) fn remove(&mut self, address: u32) {
        self.inputs.retain(|input| input.address != address);
    }

    /// Drops the enqueued buffers, without callbacks, and what was decoded, as Stop and Reset do.
    pub(super) fn reset(&mut self) {
        self.inputs.clear();
        self.decoded.clear();
        self.flushed = false;
        self.drained = false;
        self.codec.reset();
    }

    /// Up to `frames` frames of rendered PCM, and the buffers used up making them, in the order
    /// they were enqueued: the guest gets their callbacks before the render returns.
    pub(super) fn render(&mut self, frames: u32) -> (Vec<u8>, Vec<u32>) {
        let wanted = frames as usize * self.bytes_per_frame() as usize;
        let mut used = Vec::new();
        while self.decoded.len() < wanted {
            if let Some(input) = self.inputs.pop_front() {
                let packets = input.described(&self.input);
                let mut decoded = Vec::new();
                self.codec.decode(&input.data, &packets, &mut decoded);
                self.keep(decoded);
                used.push(input.address);
            } else if self.flushed && !self.drained {
                let mut decoded = Vec::new();
                self.codec.finish(&mut decoded);
                self.keep(decoded);
                self.drained = true;
            } else {
                break;
            }
        }
        let length = wanted.min(self.decoded.len());
        let mut pcm: Vec<u8> = self.decoded.drain(..length).collect();
        if self.drained && self.inputs.is_empty() {
            // Past the end of a flushed stream the queue keeps running and renders silence, as a
            // starved output queue plays it. FMOD reads up to the length the file gave, which
            // can count frames the decoder's delay keeps back.
            pcm.resize(wanted, 0);
        }
        (pcm, used)
    }

    fn keep(&mut self, decoded: Vec<u8>) {
        let room = MAX_DECODED.saturating_sub(self.decoded.len());
        self.decoded.extend(&decoded[..decoded.len().min(room)]);
    }
}

/// The decoder for one queue's stream.
enum Codec {
    /// Linear PCM already in the render format.
    Copy,
    #[cfg(target_vendor = "apple")]
    Converter(converter::Converter),
    #[cfg(target_os = "android")]
    MediaCodec(media_codec::Decoder),
}

impl Codec {
    fn open(input: &Description, cookie: &[u8], output: &Description) -> Option<Self> {
        if input == output {
            return Some(Self::Copy);
        }
        #[cfg(target_vendor = "apple")]
        {
            converter::Converter::open(input, cookie, output).map(Self::Converter)
        }
        #[cfg(target_os = "android")]
        {
            media_codec::Decoder::open(input, cookie, output).map(Self::MediaCodec)
        }
        #[cfg(not(any(target_vendor = "apple", target_os = "android")))]
        {
            let _ = cookie;
            None
        }
    }

    fn decode(&mut self, data: &[u8], packets: &[Packet], output: &mut Vec<u8>) {
        match self {
            Self::Copy => {
                for packet in packets {
                    let start = packet.offset as usize;
                    output.extend_from_slice(&data[start..start + packet.bytes as usize]);
                }
            }
            #[cfg(target_vendor = "apple")]
            Self::Converter(converter) => converter.decode(data, packets, false, output),
            #[cfg(target_os = "android")]
            Self::MediaCodec(decoder) => decoder.decode(data, packets, output),
        }
    }

    fn finish(&mut self, output: &mut Vec<u8>) {
        match self {
            Self::Copy => (),
            #[cfg(target_vendor = "apple")]
            Self::Converter(converter) => converter.decode(&[], &[], true, output),
            #[cfg(target_os = "android")]
            Self::MediaCodec(decoder) => decoder.finish(output),
        }
    }

    fn reset(&mut self) {
        match self {
            Self::Copy => (),
            #[cfg(target_vendor = "apple")]
            Self::Converter(converter) => converter.reset(),
            #[cfg(target_os = "android")]
            Self::MediaCodec(decoder) => decoder.reset(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Description, Input, Offline, PCM};

    /// Packed signed 16-bit integer PCM.
    fn pcm16(rate: f64, channels: u64) -> Description {
        let frame = channels * 2;
        [rate.to_bits(), u64::from(PCM) | 12 << 32, frame | 1 << 32, frame | channels << 32, 16]
    }

    fn samples(values: &[i16]) -> Vec<u8> {
        values.iter().flat_map(|value| value.to_le_bytes()).collect()
    }

    fn input(address: u32, values: &[i16]) -> Input {
        Input { address, data: samples(values), packets: Vec::new() }
    }

    #[test]
    fn renders_enqueued_buffers_and_hands_them_back_once_used() {
        let format = pcm16(44_100.0, 1);
        let mut offline = Offline::new(format, &[], format).unwrap();
        assert_eq!(offline.render(0), (Vec::new(), Vec::new()));
        offline.enqueue(input(0x1000, &[1, 2, 3]));
        offline.enqueue(input(0x2000, &[4, 5, 6]));
        // Only the buffers a render needs are used, and each is handed back once.
        assert_eq!(offline.render(2), (samples(&[1, 2]), vec![0x1000]));
        assert_eq!(offline.render(2), (samples(&[3, 4]), vec![0x2000]));
        // Starved before a flush, a render gives what there is.
        assert_eq!(offline.render(4), (samples(&[5, 6]), Vec::new()));
        offline.enqueue(input(0x1000, &[7]));
        offline.flush();
        // Past the end of a flushed stream comes silence.
        assert_eq!(offline.render(3), (samples(&[7, 0, 0]), vec![0x1000]));
    }

    #[test]
    fn stopping_drops_buffers_without_handing_them_back() {
        let format = pcm16(22_050.0, 2);
        let mut offline = Offline::new(format, &[], format).unwrap();
        offline.enqueue(input(0x1000, &[1, 2, 3, 4]));
        offline.reset();
        assert_eq!(offline.render(2), (Vec::new(), Vec::new()));
        offline.enqueue(input(0x1000, &[5, 6]));
        assert_eq!(offline.render(1), (samples(&[5, 6]), vec![0x1000]));
    }

    #[test]
    fn renders_only_interleaved_linear_pcm() {
        let format = pcm16(44_100.0, 2);
        let mut planar = format;
        planar[1] |= 1 << 37;
        assert!(Offline::new(format, &[], planar).is_err());
        let mut compressed = format;
        compressed[1] = u64::from(u32::from_be_bytes(*b".mp3"));
        assert!(Offline::new(format, &[], compressed).is_err());
    }

    /// The host's AudioConverter turns mono into the stereo the render format asks for.
    #[cfg(target_vendor = "apple")]
    #[test]
    fn converts_on_apple_hosts() {
        let mut offline = Offline::new(pcm16(44_100.0, 1), &[], pcm16(44_100.0, 2)).unwrap();
        offline.enqueue(input(0x1000, &[1000; 512]));
        offline.flush();
        let (pcm, used) = offline.render(512);
        assert_eq!(used, vec![0x1000]);
        assert_eq!(pcm.len(), 512 * 4);
        assert!(pcm.chunks_exact(2).all(|sample| i16::from_le_bytes([sample[0], sample[1]]) != 0));
    }
}

#[cfg(target_vendor = "apple")]
mod converter {
    use super::{bytes_per_frame, bytes_per_packet, channels, Description, Packet};
    use std::ffi::c_void;
    use std::ptr;

    /// What the input callback returns when the buffers given so far are used up.
    const NEEDS_INPUT: i32 = i32::from_be_bytes(*b"pqin");
    const DECOMPRESSION_MAGIC_COOKIE: u32 = u32::from_be_bytes(*b"dmgc");
    const CHUNK_FRAMES: u32 = 4096;

    #[repr(C)]
    struct AudioBuffer {
        channels: u32,
        size: u32,
        data: *mut c_void,
    }

    #[repr(C)]
    struct AudioBufferList {
        count: u32,
        buffers: [AudioBuffer; 1],
    }

    type InputProc =
        unsafe extern "C" fn(*mut c_void, *mut u32, *mut AudioBufferList, *mut *mut Packet, *mut c_void) -> i32;

    /// The packets of one decode call, for the converter to take.
    struct Feed<'a> {
        data: &'a [u8],
        packets: &'a [Packet],
        next: usize,
        end: bool,
        /// Constant-size packets, as linear PCM has, go over together.
        constant: bool,
        current: Packet,
    }

    pub(super) struct Converter {
        converter: *mut c_void,
        frame: usize,
        channels: u32,
        constant: bool,
    }

    // The converter is only used by the queue that owns it, on the thread that renders.
    unsafe impl Send for Converter {}

    impl Converter {
        pub(super) fn open(input: &Description, cookie: &[u8], output: &Description) -> Option<Self> {
            let mut converter = ptr::null_mut();
            if unsafe { AudioConverterNew(input, output, &mut converter) } != 0 || converter.is_null() {
                return None;
            }
            if !cookie.is_empty() {
                unsafe {
                    AudioConverterSetProperty(
                        converter,
                        DECOMPRESSION_MAGIC_COOKIE,
                        cookie.len() as u32,
                        cookie.as_ptr().cast(),
                    )
                };
            }
            Some(Self {
                converter,
                frame: bytes_per_frame(output) as usize,
                channels: channels(output),
                constant: bytes_per_packet(input) != 0,
            })
        }

        /// Decodes the packets, or with `end` what the converter still holds.
        pub(super) fn decode(&mut self, data: &[u8], packets: &[Packet], end: bool, output: &mut Vec<u8>) {
            let current = Packet { offset: 0, frames: 0, bytes: 0 };
            let mut feed = Feed { data, packets, next: 0, end, constant: self.constant, current };
            let mut chunk = vec![0u8; CHUNK_FRAMES as usize * self.frame];
            loop {
                let mut frames = CHUNK_FRAMES;
                let mut list = AudioBufferList {
                    count: 1,
                    buffers: [AudioBuffer { channels: self.channels, size: chunk.len() as u32, data: chunk.as_mut_ptr().cast() }],
                };
                let status = unsafe {
                    AudioConverterFillComplexBuffer(
                        self.converter,
                        supply,
                        ptr::from_mut(&mut feed).cast(),
                        &mut frames,
                        &mut list,
                        ptr::null_mut(),
                    )
                };
                let size = (frames as usize * self.frame).min(list.buffers[0].size as usize).min(chunk.len());
                output.extend_from_slice(&chunk[..size]);
                if status != 0 || frames == 0 {
                    break;
                }
            }
        }

        pub(super) fn reset(&mut self) {
            unsafe { AudioConverterReset(self.converter) };
        }
    }

    impl Drop for Converter {
        fn drop(&mut self) {
            unsafe { AudioConverterDispose(self.converter) };
        }
    }

    unsafe extern "C" fn supply(
        _: *mut c_void,
        count: *mut u32,
        data: *mut AudioBufferList,
        descriptions: *mut *mut Packet,
        context: *mut c_void,
    ) -> i32 {
        let feed = &mut *context.cast::<Feed>();
        let buffer = &mut (*data).buffers[0];
        let Some(&first) = feed.packets.get(feed.next) else {
            *count = 0;
            buffer.size = 0;
            buffer.data = ptr::null_mut();
            return if feed.end { 0 } else { NEEDS_INPUT };
        };
        let remaining = feed.packets.len() - feed.next;
        let taken = if feed.constant { (*count as usize).clamp(1, remaining) } else { 1 };
        let last = feed.packets[feed.next + taken - 1];
        feed.next += taken;
        buffer.data = feed.data.as_ptr().add(first.offset as usize).cast_mut().cast();
        buffer.size = (last.offset + i64::from(last.bytes) - first.offset) as u32;
        *count = taken as u32;
        if !descriptions.is_null() {
            // Variable-size packets go one at a time, described relative to the data handed over.
            feed.current = Packet { offset: 0, frames: first.frames, bytes: first.bytes };
            *descriptions = &mut feed.current;
        }
        0
    }

    #[link(name = "AudioToolbox", kind = "framework")]
    extern "C" {
        fn AudioConverterNew(from: *const Description, to: *const Description, output: *mut *mut c_void) -> i32;
        fn AudioConverterDispose(converter: *mut c_void) -> i32;
        fn AudioConverterReset(converter: *mut c_void) -> i32;
        fn AudioConverterSetProperty(converter: *mut c_void, property: u32, size: u32, data: *const c_void) -> i32;
        fn AudioConverterFillComplexBuffer(
            converter: *mut c_void,
            input: InputProc,
            context: *mut c_void,
            frames: *mut u32,
            output: *mut AudioBufferList,
            descriptions: *mut Packet,
        ) -> i32;
    }
}

#[cfg(target_os = "android")]
mod media_codec {
    use super::super::android_codec;
    use super::super::virtual_queue::Format;
    use super::{bits, channels, flags, rate, Description, Packet};

    /// How long one wait for the codec may take. The codec runs on its own threads.
    const WAIT_US: i64 = 5_000;
    /// How many waits in a row may come back empty before a decode gives up on more output.
    const MOST_EMPTY_WAITS: u32 = 8;

    /// MediaCodec decoding AAC or MP3 into 16-bit stereo or mono PCM at the stream's rate.
    pub(super) struct Decoder {
        decoder: Option<android_codec::Decoder>,
        mime: &'static std::ffi::CStr,
        rate: u32,
        channels: u32,
        config: Vec<u8>,
        output_channels: u32,
        /// Packets submitted whose output hasn't come back yet.
        outstanding: u32,
        time: u64,
    }

    impl Decoder {
        pub(super) fn open(input: &Description, cookie: &[u8], output: &Description) -> Option<Self> {
            let format = Format::read(input)?;
            let mime = format.mime()?;
            // 16-bit signed native-endian integers at the stream's own rate.
            if bits(output) != 16
                || flags(output) & 0b110 != 0b100
                || rate(output).round() as u32 != format.rate
                || !matches!(channels(output), 1 | 2)
            {
                return None;
            }
            let mut decoder = Self {
                decoder: None,
                mime,
                rate: format.rate,
                channels: format.channels,
                config: format.config(cookie),
                output_channels: channels(output),
                outstanding: 0,
                time: 0,
            };
            decoder.reset();
            decoder.decoder.is_some().then_some(decoder)
        }

        pub(super) fn reset(&mut self) {
            self.decoder = None;
            self.decoder = android_codec::Decoder::open(self.mime, self.rate, self.channels, &self.config);
            self.outstanding = 0;
            self.time = 0;
        }

        pub(super) fn decode(&mut self, data: &[u8], packets: &[Packet], output: &mut Vec<u8>) {
            for packet in packets {
                let start = packet.offset as usize;
                let bytes = &data[start..start + packet.bytes as usize];
                let mut empty = 0;
                loop {
                    let Some(decoder) = self.decoder.as_mut() else { return };
                    if decoder.submit_waiting(bytes, self.time, false, WAIT_US) {
                        self.outstanding += 1;
                        self.time += 1;
                        break;
                    }
                    // No input buffer free: take output to free one.
                    if self.drain(output, WAIT_US) == 0 {
                        empty += 1;
                        if empty >= MOST_EMPTY_WAITS {
                            return;
                        }
                    }
                }
                self.drain(output, 0);
            }
            // The codec runs behind: wait for the output of what it was given.
            let mut empty = 0;
            while self.outstanding > 2 && empty < MOST_EMPTY_WAITS {
                if self.drain(output, WAIT_US) == 0 {
                    empty += 1;
                }
            }
        }

        pub(super) fn finish(&mut self, output: &mut Vec<u8>) {
            let Some(decoder) = self.decoder.as_mut() else { return };
            if !decoder.submit_waiting(&[], self.time, true, WAIT_US * 4) {
                return;
            }
            let mut empty = 0;
            while self.outstanding > 0 && empty < MOST_EMPTY_WAITS {
                if self.drain(output, WAIT_US) == 0 {
                    empty += 1;
                }
            }
        }

        /// Takes what the codec has decoded, as the render format's channels. Returns how many
        /// output buffers came.
        fn drain(&mut self, output: &mut Vec<u8>, wait_us: i64) -> usize {
            let Some(decoder) = self.decoder.as_mut() else { return 0 };
            let wanted = self.output_channels;
            let mut count = 0;
            decoder.drain_waiting(wait_us, |data, _, channels| {
                count += 1;
                convert(data, channels, wanted, output);
            });
            self.outstanding = self.outstanding.saturating_sub(count as u32);
            count
        }
    }

    fn convert(data: &[u8], channels: u32, wanted: u32, output: &mut Vec<u8>) {
        match (channels, wanted) {
            (0, _) => (),
            (from, to) if from == to => output.extend_from_slice(data),
            (1, 2) => {
                for sample in data.chunks_exact(2) {
                    output.extend_from_slice(sample);
                    output.extend_from_slice(sample);
                }
            }
            (from, 1) => {
                for frame in data.chunks_exact(from as usize * 2) {
                    let left = i32::from(i16::from_le_bytes([frame[0], frame[1]]));
                    let right = i32::from(i16::from_le_bytes([frame[2], frame[3]]));
                    output.extend_from_slice(&(((left + right) / 2) as i16).to_le_bytes());
                }
            }
            (from, 2) => {
                for frame in data.chunks_exact(from as usize * 2) {
                    output.extend_from_slice(&frame[..4]);
                }
            }
            _ => (),
        }
    }
}
