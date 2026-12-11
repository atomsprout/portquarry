//! iOS 6's interface sounds: the lock and unlock clicks, the keyboard's tock, the camera shutter
//! and the rest that SpringBoard and the system apps play with `AudioServicesPlaySystemSound`.
//! On a phone, the system sound server plays them from /System/Library/Audio/UISounds; here the
//! runtime reads the same files from the firmware and sends them to the host's audio output.

use std::collections::HashMap;

#[cfg(target_os = "android")]
use crate::android_audio::PcmStream;
#[cfg(target_vendor = "apple")]
use crate::openal::PcmStream;

/// One sample rate and layout for every sound, so the host stream never has to reopen.
pub(crate) const RATE: u32 = 44_100;
pub(crate) const CHANNELS: u32 = 2;
/// The longest sound worth playing: ringtones and alarms loop on a phone and are not wanted here.
const LONGEST_SECONDS: usize = 4;
/// iOS plays system sounds that apps create for up to 30 seconds.
const LONGEST_CREATED_SECONDS: usize = 30;
/// The first ID iOS gives a sound an app creates.
const FIRST_CREATED: u32 = 4096;
/// Decoded sounds one app may hold, in bytes.
const MAX_CREATED_BYTES: usize = 64 * 1024 * 1024;
/// AudioServicesCreateSystemSoundID's error for a file it cannot use.
pub(crate) const UNSPECIFIED_ERROR: i32 = -1500;

/// The sound file for one of iOS 6's predefined system sound IDs.
pub(crate) fn file(id: u32) -> Option<&'static str> {
    Some(match id {
        1000 => "new-mail.caf",
        1001 => "mail-sent.caf",
        1002 | 1015 => "Voicemail.caf",
        1003 => "ReceivedMessage.caf",
        1004 => "SentMessage.caf",
        1006 => "low_power.caf",
        1007 | 1012 => "sms-received1.caf",
        1008 => "sms-received2.caf",
        1009 => "sms-received3.caf",
        1010 => "sms-received4.caf",
        1013 => "sms-received5.caf",
        1014 => "sms-received6.caf",
        1057 | 1103 => "Tink.caf",
        1100 => "lock.caf",
        1101 => "unlock.caf",
        1104 | 1105 | 1306 => "Tock.caf",
        1106 => "beep-beep.caf",
        1107 => "RingerChanged.caf",
        1108 => "photoShutter.caf",
        1109 => "shake.caf",
        1110 => "jbl_begin.caf",
        1111 => "jbl_confirm.caf",
        1112 => "jbl_cancel.caf",
        1113 => "begin_record.caf",
        1114 => "end_record.caf",
        1115 => "jbl_ambiguous.caf",
        1116 => "jbl_no_match.caf",
        1117 => "begin_video_record.caf",
        1118 => "end_video_record.caf",
        1200 => "dtmf-0.caf",
        1201 => "dtmf-1.caf",
        1202 => "dtmf-2.caf",
        1203 => "dtmf-3.caf",
        1204 => "dtmf-4.caf",
        1205 => "dtmf-5.caf",
        1206 => "dtmf-6.caf",
        1207 => "dtmf-7.caf",
        1208 => "dtmf-8.caf",
        1209 => "dtmf-9.caf",
        1210 => "dtmf-star.caf",
        1211 => "dtmf-pound.caf",
        1254 => "long_low_short_high.caf",
        1255 => "short_double_high.caf",
        1256 => "short_low_high.caf",
        1257 | 1258 => "short_double_low.caf",
        1259 => "middle_9_short_double_low.caf",
        _ => return None,
    })
}

/// Reads a sound file as little-endian samples at `RATE` in `CHANNELS`, at most `seconds` long.
pub(crate) fn decode(bytes: &[u8], seconds: usize) -> Option<Vec<u8>> {
    Some(crate::sound_file::decode(bytes)?.resample(RATE, RATE as usize * seconds))
}

/// Plays interface sounds on the host, each file decoded once.
pub(crate) struct UiSounds {
    decoded: HashMap<&'static str, Option<Vec<u8>>>,
    /// The sounds the app made from its own files, by the IDs it was given.
    created: HashMap<u32, Vec<u8>>,
    next_created: u32,
    enabled: bool,
    #[cfg(any(target_vendor = "apple", target_os = "android"))]
    output: Option<PcmStream>,
}

impl UiSounds {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            decoded: HashMap::new(),
            created: HashMap::new(),
            next_created: FIRST_CREATED,
            enabled,
            #[cfg(any(target_vendor = "apple", target_os = "android"))]
            output: None,
        }
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        #[cfg(any(target_vendor = "apple", target_os = "android"))]
        if let Some(output) = &mut self.output {
            output.set_enabled(enabled);
        }
    }

    /// Makes a system sound of a sound file the app gave, as AudioServicesCreateSystemSoundID
    /// does. Returns its new ID, or `None` if the file isn't a sound this can play.
    pub(crate) fn create(&mut self, file: &[u8]) -> Option<u32> {
        let samples = decode(file, LONGEST_CREATED_SECONDS)?;
        let held: usize = self.created.values().map(Vec::len).sum();
        if held + samples.len() > MAX_CREATED_BYTES {
            return None;
        }
        let id = self.next_created;
        self.next_created = self.next_created.checked_add(1)?;
        self.created.insert(id, samples);
        Some(id)
    }

    /// Forgets a sound the app created. Returns whether it had.
    pub(crate) fn dispose(&mut self, id: u32) -> bool {
        self.created.remove(&id).is_some()
    }

    /// How long a sound `play` took lasts.
    pub(crate) fn length(&self, id: u32) -> Option<std::time::Duration> {
        let samples = self.created.get(&id).or_else(|| self.decoded.get(file(id)?)?.as_ref())?;
        let frames = samples.len() / (2 * CHANNELS as usize);
        Some(std::time::Duration::from_secs_f64(frames as f64 / f64::from(RATE)))
    }

    /// Plays a system sound: one the app created, or a predefined one read from the firmware
    /// through `read`. Returns whether the host took it.
    pub(crate) fn play(&mut self, id: u32, read: impl FnOnce(&str) -> Option<Vec<u8>>) -> bool {
        if !self.enabled {
            return false;
        }
        let samples = if let Some(samples) = self.created.get(&id) {
            samples
        } else {
            let Some(name) = file(id) else {
                return false;
            };
            let Some(samples) = self
                .decoded
                .entry(name)
                .or_insert_with(|| {
                    read(&format!("/System/Library/Audio/UISounds/{name}"))
                        .and_then(|bytes| decode(&bytes, LONGEST_SECONDS))
                })
                .as_deref()
            else {
                return false;
            };
            samples
        };
        crate::audio_tap::record(
            crate::audio_tap::AudioPath::SystemSound,
            id,
            samples.len() as u32,
            crate::audio_tap::audible_pcm16(samples),
        );
        #[cfg(any(target_vendor = "apple", target_os = "android"))]
        {
            let output = self.output.get_or_insert_with(|| PcmStream::new(true));
            let played = output.submit(samples, RATE, CHANNELS);
            output.start();
            played
        }
        #[cfg(not(any(target_vendor = "apple", target_os = "android")))]
        {
            let _ = samples;
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caf(rate: f64, channels: u32, flags: u32, samples: &[u8]) -> Vec<u8> {
        let mut bytes = b"caff\0\x01\0\0".to_vec();
        bytes.extend(b"desc");
        bytes.extend(32i64.to_be_bytes());
        bytes.extend(rate.to_be_bytes());
        bytes.extend(b"lpcm");
        bytes.extend(flags.to_be_bytes());
        bytes.extend((2 * channels).to_be_bytes());
        bytes.extend(1u32.to_be_bytes());
        bytes.extend(channels.to_be_bytes());
        bytes.extend(16u32.to_be_bytes());
        bytes.extend(b"data");
        bytes.extend((samples.len() as i64 + 4).to_be_bytes());
        bytes.extend([0; 4]);
        bytes.extend(samples);
        bytes
    }

    #[test]
    fn decodes_both_byte_orders_into_stereo_at_the_output_rate() {
        // Little-endian stereo at the output rate passes through unchanged.
        let stereo: Vec<u8> = [100i16, -100, 200, -200].iter().flat_map(|s| s.to_le_bytes()).collect();
        assert_eq!(decode(&caf(44_100.0, 2, 2, &stereo), 4).unwrap(), stereo);
        // Big-endian mono is copied to both channels.
        let mono: Vec<u8> = [300i16, -300].iter().flat_map(|s| s.to_be_bytes()).collect();
        let expected: Vec<u8> = [300i16, 300, -300, -300].iter().flat_map(|s| s.to_le_bytes()).collect();
        assert_eq!(decode(&caf(44_100.0, 1, 0, &mono), 4).unwrap(), expected);
        // Half the rate gives twice the frames.
        assert_eq!(decode(&caf(22_050.0, 1, 0, &mono), 4).unwrap().len(), 4 * 4);
    }

    #[test]
    fn plays_sounds_the_app_created_until_it_disposes_them() {
        let mono: Vec<u8> = [3000i16, -3000].iter().flat_map(|s| s.to_be_bytes()).collect();
        let mut sounds = UiSounds::new(true);
        let first = sounds.create(&caf(44_100.0, 1, 0, &mono)).unwrap();
        let second = sounds.create(&caf(22_050.0, 2, 2, &[0; 8])).unwrap();
        assert_eq!((first, second), (FIRST_CREATED, FIRST_CREATED + 1));
        assert!(sounds.create(b"not a sound").is_none());
        crate::audio_tap::record_audio(true);
        sounds.play(first, |_| None);
        let events = crate::audio_tap::take_audio_events();
        assert!(events.iter().any(|event| event.id == first && event.audible));
        assert!(sounds.dispose(first));
        assert!(!sounds.dispose(first));
    }
}
