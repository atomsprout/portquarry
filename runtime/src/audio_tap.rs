//! A record of the sound that guests hand to the host's audio output, for checks that run
//! without anyone listening. Off unless a host turns it on with `record_audio`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Instant;

/// Where a sound went on its way to the host's output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioPath {
    /// A system sound: one of iOS's interface sounds or one an app made from its own file.
    SystemSound,
    /// An OpenAL source started playing.
    OpenAlPlay,
    /// An AudioQueue buffer was queued for the host, from AudioQueue itself or AVAudioPlayer.
    QueueBuffer,
    /// The host finished playing an AudioQueue buffer, recorded as it does.
    QueueBufferPlayed,
    /// A RemoteIO audio unit's render callback filled a slice, as 16-bit PCM for the host. The ID
    /// is the unit's handle.
    RemoteIoRender,
    /// AudioQueueOfflineRender gave the guest decoded PCM, as FMOD decodes its compressed music
    /// before mixing it. The ID is the queue.
    QueueOfflineRender,
}

#[derive(Clone, Copy, Debug)]
pub struct AudioEvent {
    pub at: Instant,
    pub path: AudioPath,
    /// The system sound ID, OpenAL source or AudioQueue.
    pub id: u32,
    /// The bytes handed over, or 0 if the call carried none.
    pub bytes: u32,
    /// Whether any sample in those bytes is above silence. True for compressed data.
    pub audible: bool,
}

static RECORDING: AtomicBool = AtomicBool::new(false);
static EVENTS: Mutex<Vec<AudioEvent>> = Mutex::new(Vec::new());

/// Starts or stops recording what guests play.
pub fn record_audio(enabled: bool) {
    RECORDING.store(enabled, Ordering::Relaxed);
}

/// The events recorded since the last call.
pub fn take_audio_events() -> Vec<AudioEvent> {
    std::mem::take(&mut *EVENTS.lock().unwrap_or_else(|error| error.into_inner()))
}

const PATHS: [(AudioPath, &str); 6] = [
    (AudioPath::SystemSound, "system sounds"),
    (AudioPath::OpenAlPlay, "OpenAL plays"),
    (AudioPath::QueueBuffer, "AudioQueue buffers"),
    (AudioPath::QueueBufferPlayed, "AudioQueue buffers played"),
    (AudioPath::RemoteIoRender, "RemoteIO slices"),
    (AudioPath::QueueOfflineRender, "offline renders"),
];
/// For each path, the events and the audible events that `audio_summary` has counted.
static TOTALS: Mutex<[(u64, u64); PATHS.len()]> = Mutex::new([(0, 0); PATHS.len()]);

/// Turns recording on and counts what guests have played since the first call, as
/// "OpenAL plays 12 (12 audible), RemoteIO slices 731 (731 audible)". Paths with nothing are
/// left out. For device checks, which read it once a second; it empties the record.
pub fn audio_summary() -> String {
    record_audio(true);
    let mut totals = TOTALS.lock().unwrap_or_else(|error| error.into_inner());
    for event in take_audio_events() {
        if let Some(index) = PATHS.iter().position(|(path, _)| *path == event.path) {
            totals[index].0 += 1;
            totals[index].1 += u64::from(event.audible);
        }
    }
    PATHS
        .iter()
        .zip(totals.iter())
        .filter(|(_, (events, _))| *events > 0)
        .map(|((_, name), (events, audible))| format!("{name} {events} ({audible} audible)"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn recording() -> bool {
    RECORDING.load(Ordering::Relaxed)
}

pub(crate) fn record(path: AudioPath, id: u32, bytes: u32, audible: bool) {
    if recording() {
        let event = AudioEvent { at: Instant::now(), path, id, bytes, audible };
        EVENTS.lock().unwrap_or_else(|error| error.into_inner()).push(event);
    }
}

/// Whether 16-bit little-endian PCM holds more than near-silence.
pub(crate) fn audible_pcm16(samples: &[u8]) -> bool {
    samples.chunks_exact(2).any(|pair| i16::from_le_bytes([pair[0], pair[1]]).unsigned_abs() > 64)
}
