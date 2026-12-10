//! Reads the uncompressed and IMA ADPCM sound files that iOS plays as system sounds: CAF, WAV
//! and AIFF, as games ship them. Compressed formats such as AAC and MP3 are not read here.

/// Decoded sound: frames of left and right samples at `rate`.
pub(crate) struct Sound {
    pub(crate) rate: f64,
    pub(crate) frames: Vec<[i16; 2]>,
}

impl Sound {
    /// Little-endian 16-bit stereo at `rate`, at most `longest` frames.
    pub(crate) fn resample(&self, rate: u32, longest: usize) -> Vec<u8> {
        let count = ((self.frames.len() as f64 * f64::from(rate) / self.rate) as usize).clamp(1, longest);
        let step = self.rate / f64::from(rate);
        let last = self.frames.len() - 1;
        let mut output = Vec::with_capacity(count * 4);
        for index in 0..count {
            let position = index as f64 * step;
            let before = (position as usize).min(last);
            let after = (before + 1).min(last);
            let weight = position - before as f64;
            for channel in 0..2 {
                let value = f64::from(self.frames[before][channel]) * (1.0 - weight)
                    + f64::from(self.frames[after][channel]) * weight;
                output.extend((value.round() as i16).to_le_bytes());
            }
        }
        output
    }
}

/// How samples are stored.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Encoding {
    /// Signed integers of this many bytes; 8-bit WAV samples are unsigned.
    Integer { bytes: usize, big_endian: bool, unsigned: bool },
    Float { bytes: usize, big_endian: bool },
    /// Apple's IMA4: 34-byte packets of 64 frames per channel.
    AppleIma4,
    /// Microsoft IMA ADPCM in blocks of this many bytes.
    WaveIma { block: usize },
}

struct Format {
    rate: f64,
    channels: usize,
    encoding: Encoding,
    /// The frames a CAF file's packet table says are real; the last packet may be padded.
    valid_frames: Option<usize>,
}

const MAX_CHANNELS: usize = 8;

pub(crate) fn decode(bytes: &[u8]) -> Option<Sound> {
    let (format, data) = match bytes.get(..4)? {
        b"caff" => caf(bytes)?,
        b"RIFF" if bytes.get(8..12)? == b"WAVE" => wav(bytes)?,
        b"FORM" if matches!(bytes.get(8..12)?, b"AIFF" | b"AIFC") => aiff(bytes)?,
        _ => return None,
    };
    if !(1..=MAX_CHANNELS).contains(&format.channels) || !(4_000.0..=192_000.0).contains(&format.rate) {
        return None;
    }
    let mut frames = samples(&format, data)?;
    if let Some(valid) = format.valid_frames.filter(|&valid| valid > 0) {
        frames.truncate(valid);
    }
    (!frames.is_empty()).then_some(Sound { rate: format.rate, frames })
}

fn caf(bytes: &[u8]) -> Option<(Format, &[u8])> {
    let mut format = None;
    let mut valid_frames = None;
    let mut data = None;
    let mut offset = 8;
    while offset + 12 <= bytes.len() {
        let kind = &bytes[offset..offset + 4];
        let size = i64::from_be_bytes(bytes[offset + 4..offset + 12].try_into().ok()?);
        let start = offset + 12;
        // A data chunk of size -1 runs to the end of the file.
        let end = if size < 0 { bytes.len() } else { start.checked_add(usize::try_from(size).ok()?)? };
        let chunk = bytes.get(start..end.min(bytes.len()))?;
        match kind {
            b"desc" if chunk.len() >= 32 => {
                let word = |at: usize| u32::from_be_bytes(chunk[at..at + 4].try_into().unwrap());
                let rate = f64::from_be_bytes(chunk[0..8].try_into().ok()?);
                let flags = word(12);
                let channels = word(24) as usize;
                let bits = word(28) as usize;
                let encoding = match &chunk[8..12] {
                    b"lpcm" if flags & 1 != 0 => Encoding::Float { bytes: bits / 8, big_endian: flags & 2 == 0 },
                    b"lpcm" => Encoding::Integer { bytes: bits.div_ceil(8), big_endian: flags & 2 == 0, unsigned: false },
                    b"ima4" => Encoding::AppleIma4,
                    _ => return None,
                };
                format = Some(Format { rate, channels, encoding, valid_frames: None });
            }
            // The data chunk starts with an edit count.
            b"data" if chunk.len() >= 4 => data = Some(&chunk[4..]),
            b"pakt" if chunk.len() >= 16 => {
                valid_frames = usize::try_from(i64::from_be_bytes(chunk[8..16].try_into().ok()?)).ok();
            }
            _ => (),
        }
        offset = end;
    }
    let mut format: Format = format?;
    format.valid_frames = valid_frames;
    Some((format, data?))
}

fn wav(bytes: &[u8]) -> Option<(Format, &[u8])> {
    let mut format = None;
    let mut data = None;
    for (kind, chunk) in riff_chunks(bytes, 12, u32::from_le_bytes) {
        match kind {
            b"fmt " if chunk.len() >= 16 => {
                let half = |at: usize| u16::from_le_bytes([chunk[at], chunk[at + 1]]);
                let mut tag = half(0);
                if tag == 0xfffe && chunk.len() >= 26 {
                    tag = half(24); // WAVE_FORMAT_EXTENSIBLE: the subformat's first two bytes.
                }
                let channels = usize::from(half(2));
                let rate = f64::from(u32::from_le_bytes(chunk[4..8].try_into().ok()?));
                let block = usize::from(half(12));
                let bits = usize::from(half(14));
                let encoding = match tag {
                    1 => Encoding::Integer { bytes: bits.div_ceil(8), big_endian: false, unsigned: bits <= 8 },
                    3 => Encoding::Float { bytes: bits / 8, big_endian: false },
                    0x11 => Encoding::WaveIma { block },
                    _ => return None,
                };
                format = Some(Format { rate, channels, encoding, valid_frames: None });
            }
            b"data" => data = Some(chunk),
            _ => (),
        }
    }
    Some((format?, data?))
}

fn aiff(bytes: &[u8]) -> Option<(Format, &[u8])> {
    let compressed = &bytes[8..12] == b"AIFC";
    let mut format = None;
    let mut data = None;
    for (kind, chunk) in riff_chunks(bytes, 12, u32::from_be_bytes) {
        match kind {
            b"COMM" if chunk.len() >= 18 => {
                let channels = usize::from(u16::from_be_bytes([chunk[0], chunk[1]]));
                let bits = usize::from(u16::from_be_bytes([chunk[6], chunk[7]]));
                let rate = extended(chunk[8..18].try_into().ok()?);
                let kind = if compressed { chunk.get(18..22)? } else { b"NONE" };
                let encoding = match kind {
                    b"NONE" | b"twos" => Encoding::Integer { bytes: bits.div_ceil(8), big_endian: true, unsigned: false },
                    b"sowt" => Encoding::Integer { bytes: bits.div_ceil(8), big_endian: false, unsigned: false },
                    b"fl32" | b"FL32" => Encoding::Float { bytes: 4, big_endian: true },
                    b"ima4" => Encoding::AppleIma4,
                    _ => return None,
                };
                format = Some(Format { rate, channels, encoding, valid_frames: None });
            }
            b"SSND" if chunk.len() >= 8 => {
                let offset = u32::from_be_bytes(chunk[0..4].try_into().ok()?) as usize;
                data = chunk.get(8usize.checked_add(offset)?..);
            }
            _ => (),
        }
    }
    Some((format?, data?))
}

/// The chunks of a RIFF or IFF file from `offset`: four-character kind, size, padded to even.
fn riff_chunks(
    bytes: &[u8],
    mut offset: usize,
    size: fn([u8; 4]) -> u32,
) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        let kind = bytes.get(offset..offset + 4)?;
        let length = size(bytes.get(offset + 4..offset + 8)?.try_into().ok()?) as usize;
        let start = offset + 8;
        let end = start.saturating_add(length).min(bytes.len());
        offset = start.saturating_add(length).saturating_add(length & 1);
        Some((kind, &bytes[start..end]))
    })
}

/// An 80-bit IEEE 754 extended-precision number, as AIFF stores its sample rate.
fn extended(bytes: [u8; 10]) -> f64 {
    let exponent = i32::from(u16::from_be_bytes([bytes[0], bytes[1]]) & 0x7fff);
    let mantissa = u64::from_be_bytes(bytes[2..10].try_into().unwrap());
    if exponent == 0 && mantissa == 0 {
        return 0.0;
    }
    mantissa as f64 * 2f64.powi(exponent - 16383 - 63)
}

/// The frames in `data`, as left and right; mono goes to both, other layouts keep the first two.
fn samples(format: &Format, data: &[u8]) -> Option<Vec<[i16; 2]>> {
    let channels = format.channels;
    let stereo = |frame: &[i16]| [frame[0], frame[channels.min(2) - 1]];
    Some(match format.encoding {
        Encoding::Integer { bytes, big_endian, unsigned } => {
            if !(1..=4).contains(&bytes) {
                return None;
            }
            let mut frame = vec![0; channels];
            data.chunks_exact(bytes * channels)
                .map(|samples| {
                    for (slot, sample) in frame.iter_mut().zip(samples.chunks_exact(bytes)) {
                        // The two most significant bytes.
                        let (high, low) = if big_endian {
                            (sample[0], sample.get(1).copied().unwrap_or(0))
                        } else {
                            (sample[bytes - 1], if bytes > 1 { sample[bytes - 2] } else { 0 })
                        };
                        let high = if unsigned { high ^ 0x80 } else { high };
                        *slot = i16::from_be_bytes([high, low]);
                    }
                    stereo(&frame)
                })
                .collect()
        }
        Encoding::Float { bytes, big_endian } => {
            if !matches!(bytes, 4 | 8) {
                return None;
            }
            let mut frame = vec![0; channels];
            data.chunks_exact(bytes * channels)
                .map(|samples| {
                    for (slot, sample) in frame.iter_mut().zip(samples.chunks_exact(bytes)) {
                        let value = match (bytes, big_endian) {
                            (4, true) => f64::from(f32::from_be_bytes(sample.try_into().unwrap())),
                            (4, false) => f64::from(f32::from_le_bytes(sample.try_into().unwrap())),
                            (_, true) => f64::from_be_bytes(sample.try_into().unwrap()),
                            (_, false) => f64::from_le_bytes(sample.try_into().unwrap()),
                        };
                        *slot = (value.clamp(-1.0, 1.0) * 32767.0) as i16;
                    }
                    stereo(&frame)
                })
                .collect()
        }
        Encoding::AppleIma4 => {
            const PACKET: usize = 34;
            let mut output = Vec::new();
            let mut decoded = vec![[0i16; 64]; channels];
            let mut states: Vec<Ima> = (0..channels).map(|_| Ima { predictor: 0, index: 0 }).collect();
            for packet in data.chunks_exact(PACKET * channels) {
                for (channel, block) in packet.chunks_exact(PACKET).enumerate() {
                    let header = u16::from_be_bytes([block[0], block[1]]);
                    let (predictor, index) = (i32::from((header & 0xff80) as i16), usize::from(header as u8 & 0x7f).min(88));
                    let state = &mut states[channel];
                    // The header keeps only the top nine bits of the predictor. Within those, the
                    // last packet's full value carries on, as Apple's decoder does.
                    if state.index != index || (state.predictor - predictor).abs() > 0x7f {
                        *state = Ima { predictor, index };
                    }
                    for (pair, &byte) in block[2..].iter().enumerate() {
                        decoded[channel][2 * pair] = state.next(byte & 15);
                        decoded[channel][2 * pair + 1] = state.next(byte >> 4);
                    }
                }
                output.extend((0..64).map(|index| {
                    let frame: Vec<i16> = decoded.iter().map(|samples| samples[index]).collect();
                    stereo(&frame)
                }));
            }
            output
        }
        Encoding::WaveIma { block } => {
            if block < 4 * channels + 4 * channels || block % (4 * channels) != 0 {
                return None;
            }
            let per_block = (block - 4 * channels) * 2 / channels + 1;
            let mut output = Vec::new();
            let mut decoded = vec![vec![0i16; per_block]; channels];
            for chunk in data.chunks_exact(block) {
                let mut states: Vec<Ima> = (0..channels)
                    .map(|channel| {
                        let header = &chunk[4 * channel..4 * channel + 4];
                        let sample = i16::from_le_bytes([header[0], header[1]]);
                        decoded[channel][0] = sample;
                        Ima { predictor: i32::from(sample), index: usize::from(header[2]).min(88) }
                    })
                    .collect();
                // Then four bytes, eight samples, of each channel in turn.
                for (group, words) in chunk[4 * channels..].chunks_exact(4 * channels).enumerate() {
                    for (channel, word) in words.chunks_exact(4).enumerate() {
                        for (pair, &byte) in word.iter().enumerate() {
                            let at = 1 + group * 8 + pair * 2;
                            decoded[channel][at] = states[channel].next(byte & 15);
                            decoded[channel][at + 1] = states[channel].next(byte >> 4);
                        }
                    }
                }
                output.extend((0..per_block).map(|index| {
                    let frame: Vec<i16> = decoded.iter().map(|samples| samples[index]).collect();
                    stereo(&frame)
                }));
            }
            output
        }
    })
}

struct Ima {
    predictor: i32,
    index: usize,
}

impl Ima {
    const STEPS: [i32; 89] = [
        7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
        73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408,
        449, 494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066,
        2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630,
        9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794,
        32767,
    ];
    const INDEX: [i32; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];

    fn next(&mut self, nibble: u8) -> i16 {
        let step = Self::STEPS[self.index];
        let mut difference = step >> 3;
        if nibble & 1 != 0 {
            difference += step >> 2;
        }
        if nibble & 2 != 0 {
            difference += step >> 1;
        }
        if nibble & 4 != 0 {
            difference += step;
        }
        if nibble & 8 != 0 {
            difference = -difference;
        }
        self.predictor = (self.predictor + difference).clamp(-32768, 32767);
        self.index = (self.index as i32 + Self::INDEX[usize::from(nibble & 7)]).clamp(0, 88) as usize;
        self.predictor as i16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(tag: u16, channels: u16, rate: u32, block: u16, bits: u16, data: &[u8]) -> Vec<u8> {
        let mut bytes = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        bytes.extend(16u32.to_le_bytes());
        bytes.extend(tag.to_le_bytes());
        bytes.extend(channels.to_le_bytes());
        bytes.extend(rate.to_le_bytes());
        bytes.extend((rate * u32::from(block)).to_le_bytes());
        bytes.extend(block.to_le_bytes());
        bytes.extend(bits.to_le_bytes());
        // An odd-sized chunk before the data is padded.
        bytes.extend(b"LIST\x03\0\0\0abc\0");
        bytes.extend(b"data");
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend(data);
        bytes
    }

    #[test]
    fn reads_wav_pcm_in_8_and_16_bits() {
        let sound = decode(&wav(1, 2, 22_050, 4, 16, &[0x10, 0x00, 0xf0, 0xff])).unwrap();
        assert_eq!(sound.rate, 22_050.0);
        assert_eq!(sound.frames, [[16, -16]]);
        let sound = decode(&wav(1, 1, 8_000, 1, 8, &[0x80, 0xff, 0x00])).unwrap();
        assert_eq!(sound.frames, [[0, 0], [0x7f00, 0x7f00], [-0x8000, -0x8000]]);
        // Twice the rate doubles the frames; the output is little-endian stereo.
        assert_eq!(sound.resample(16_000, 100).len(), 6 * 4);
    }

    #[test]
    fn reads_aiff_with_its_extended_rate() {
        let mut bytes = b"FORM\0\0\0\0AIFFCOMM".to_vec();
        bytes.extend(18u32.to_be_bytes());
        bytes.extend(1u16.to_be_bytes());
        bytes.extend(2u32.to_be_bytes());
        bytes.extend(16u16.to_be_bytes());
        bytes.extend([0x40, 0x0e, 0xac, 0x44, 0, 0, 0, 0, 0, 0]); // 44100
        bytes.extend(b"SSND");
        bytes.extend(12u32.to_be_bytes());
        bytes.extend([0; 8]);
        bytes.extend([0x01, 0x00, 0xff, 0x00]);
        let sound = decode(&bytes).unwrap();
        assert_eq!(sound.rate, 44_100.0);
        assert_eq!(sound.frames, [[256, 256], [-256, -256]]);
    }

    #[test]
    fn decodes_ima_adpcm_from_wav_and_apple_packets() {
        // One mono block: a header sample of 100, index 0, then eight nibbles of 7 (up).
        let sound = decode(&wav(0x11, 1, 16_000, 8, 4, &[100, 0, 0, 0, 0x77, 0x77, 0x77, 0x77])).unwrap();
        assert_eq!(sound.frames.len(), 9);
        assert_eq!(sound.frames[0], [100, 100]);
        assert!(sound.frames.windows(2).all(|pair| pair[1][0] > pair[0][0]));

        let mut packet = vec![0x00, 0x00];
        packet.extend([0xff; 32]); // Down from 0, faster and faster.
        let mut bytes = b"caff\0\x01\0\0desc".to_vec();
        bytes.extend(32i64.to_be_bytes());
        bytes.extend(44_100f64.to_be_bytes());
        bytes.extend(b"ima4");
        bytes.extend([0, 0, 0, 0, 0, 0, 0, 34, 0, 0, 0, 64, 0, 0, 0, 1, 0, 0, 0, 0]);
        bytes.extend(b"data");
        bytes.extend((packet.len() as i64 + 4).to_be_bytes());
        bytes.extend([0; 4]);
        bytes.extend(&packet);
        let sound = decode(&bytes).unwrap();
        assert_eq!(sound.frames.len(), 64);
        assert!(sound.frames[63][0] < -1000);
    }

    #[test]
    fn rejects_compressed_and_unknown_files() {
        assert!(decode(&wav(0x55, 1, 44_100, 1, 0, &[0; 8])).is_none());
        assert!(decode(b"ID3\x03 not a sound file").is_none());
    }
}
