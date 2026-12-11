//! A silent OpenAL device for when the host has none to give: on an iPhone host another audio
//! session or a lost route can leave the host's alcOpenDevice failing, where a real iPhone 4's
//! never does. Games treat a missing device as fatal (Flappy Bird's ObjectAL inserts the nil
//! device into an array and aborts), so the guest gets a device and context that keep the books
//! of every buffer and source: states, queues, and buffers that finish playing in real time, so a
//! game that streams keeps refilling.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

const INVALID_NAME: i32 = 0xa001;
const INVALID_ENUM: i32 = 0xa002;
const INVALID_VALUE: i32 = 0xa003;
const INVALID_OPERATION: i32 = 0xa004;

const BUFFER: i32 = 0x1009;
const LOOPING: i32 = 0x1007;
const SOURCE_STATE: i32 = 0x1010;
const INITIAL: i32 = 0x1011;
const PLAYING: i32 = 0x1012;
const PAUSED: i32 = 0x1013;
const STOPPED: i32 = 0x1014;
const BUFFERS_QUEUED: i32 = 0x1015;
const BUFFERS_PROCESSED: i32 = 0x1016;
const SOURCE_TYPE: i32 = 0x1027;
const STATIC: i32 = 0x1028;
const STREAMING: i32 = 0x1029;
const UNDETERMINED: i32 = 0x1030;
const SOURCE_RELATIVE: i32 = 0x202;

/// Buffer and source names start apart, as hosts' do, so a mixed-up name is an error.
const FIRST_BUFFER: u32 = 0x1001;
const FIRST_SOURCE: u32 = 0x8001;

#[derive(Default)]
struct Source {
    state: i32,
    looping: bool,
    relative: bool,
    kind: i32,
    /// Queued buffers, the first playing.
    queue: VecDeque<u32>,
    /// How many of `queue` have finished.
    processed: usize,
    /// When the first unfinished buffer started, while playing; how far into it, while paused.
    started: Option<Instant>,
    into: Duration,
}

#[derive(Default)]
pub(crate) struct Virtual {
    /// The length of each buffer's data.
    buffers: HashMap<u32, Duration>,
    sources: HashMap<u32, Source>,
    next_buffer: u32,
    next_source: u32,
}

impl Virtual {
    pub(crate) fn new() -> Self {
        Self { next_buffer: FIRST_BUFFER, next_source: FIRST_SOURCE, ..Self::default() }
    }

    pub(crate) fn gen_buffers(&mut self, count: usize) -> Vec<u32> {
        (0..count)
            .map(|_| {
                let id = self.next_buffer;
                self.next_buffer += 1;
                self.buffers.insert(id, Duration::ZERO);
                id
            })
            .collect()
    }

    pub(crate) fn gen_sources(&mut self, count: usize) -> Vec<u32> {
        (0..count)
            .map(|_| {
                let id = self.next_source;
                self.next_source += 1;
                self.sources.insert(id, Source { state: INITIAL, kind: UNDETERMINED, ..Source::default() });
                id
            })
            .collect()
    }

    pub(crate) fn delete_buffers(&mut self, ids: &[u32]) -> Result<(), i32> {
        if ids.iter().any(|id| *id != 0 && !self.buffers.contains_key(id)) {
            return Err(INVALID_NAME);
        }
        if ids.iter().any(|id| self.sources.values().any(|source| source.queue.contains(id))) {
            return Err(INVALID_OPERATION);
        }
        for id in ids {
            self.buffers.remove(id);
        }
        Ok(())
    }

    pub(crate) fn delete_sources(&mut self, ids: &[u32]) -> Result<(), i32> {
        if ids.iter().any(|id| !self.sources.contains_key(id)) {
            return Err(INVALID_NAME);
        }
        for id in ids {
            self.sources.remove(id);
        }
        Ok(())
    }

    pub(crate) fn is_buffer(&self, id: u32) -> bool {
        id == 0 || self.buffers.contains_key(&id)
    }

    pub(crate) fn is_source(&self, id: u32) -> bool {
        self.sources.contains_key(&id)
    }

    /// Takes `bytes` of data, `frame_bytes` a frame, at `rate` frames a second into a buffer.
    pub(crate) fn buffer_data(&mut self, id: u32, frame_bytes: usize, bytes: usize, rate: u32) -> Result<(), i32> {
        if self.sources.values().any(|source| source.queue.contains(&id)) {
            return Err(INVALID_OPERATION);
        }
        let length = self.buffers.get_mut(&id).ok_or(INVALID_NAME)?;
        *length = Duration::from_secs_f64((bytes / frame_bytes) as f64 / f64::from(rate));
        Ok(())
    }

    fn source(&mut self, id: u32) -> Result<&mut Source, i32> {
        let now = Instant::now();
        let source = self.sources.get_mut(&id).ok_or(INVALID_NAME)?;
        source.advance(&self.buffers, now);
        Ok(source)
    }

    pub(crate) fn get(&mut self, id: u32, parameter: i32) -> Result<i32, i32> {
        let source = self.source(id)?;
        Ok(match parameter {
            SOURCE_STATE => source.state,
            BUFFERS_QUEUED => source.queue.len() as i32,
            BUFFERS_PROCESSED if source.kind == STATIC => 0,
            BUFFERS_PROCESSED => source.processed as i32,
            BUFFER => source.queue.back().copied().unwrap_or(0) as i32,
            LOOPING => i32::from(source.looping),
            SOURCE_TYPE => source.kind,
            SOURCE_RELATIVE => i32::from(source.relative),
            _ => 0,
        })
    }

    pub(crate) fn set(&mut self, id: u32, parameter: i32, value: i32) -> Result<(), i32> {
        let buffers = self.buffers.keys().copied().collect::<Vec<_>>();
        let source = self.source(id)?;
        match parameter {
            BUFFER => {
                if !matches!(source.state, INITIAL | STOPPED) {
                    return Err(INVALID_OPERATION);
                }
                let buffer = value as u32;
                if buffer != 0 && !buffers.contains(&buffer) {
                    return Err(INVALID_VALUE);
                }
                source.queue.clear();
                source.processed = 0;
                if buffer == 0 {
                    source.kind = UNDETERMINED;
                } else {
                    source.queue.push_back(buffer);
                    source.kind = STATIC;
                }
            }
            LOOPING => source.looping = value != 0,
            SOURCE_RELATIVE => source.relative = value != 0,
            _ => (),
        }
        Ok(())
    }

    pub(crate) fn play(&mut self, id: u32) -> Result<(), i32> {
        let source = self.source(id)?;
        // A paused source goes on; otherwise it plays from the beginning.
        let into = if source.state == PAUSED {
            source.into
        } else {
            source.processed = 0;
            Duration::ZERO
        };
        source.state = PLAYING;
        source.started = Some(Instant::now() - into);
        source.into = Duration::ZERO;
        Ok(())
    }

    pub(crate) fn pause(&mut self, id: u32) -> Result<(), i32> {
        let source = self.source(id)?;
        if source.state == PLAYING {
            source.into = source.started.take().map_or(Duration::ZERO, |started| started.elapsed());
            source.state = PAUSED;
        }
        Ok(())
    }

    pub(crate) fn stop(&mut self, id: u32) -> Result<(), i32> {
        let source = self.source(id)?;
        if source.state != INITIAL {
            source.stop();
        }
        Ok(())
    }

    pub(crate) fn rewind(&mut self, id: u32) -> Result<(), i32> {
        let source = self.source(id)?;
        source.state = INITIAL;
        source.started = None;
        source.into = Duration::ZERO;
        source.processed = 0;
        Ok(())
    }

    pub(crate) fn queue(&mut self, id: u32, ids: &[u32]) -> Result<(), i32> {
        if ids.iter().any(|buffer| *buffer != 0 && !self.buffers.contains_key(buffer)) {
            return Err(INVALID_NAME);
        }
        let source = self.source(id)?;
        if source.kind == STATIC {
            return Err(INVALID_OPERATION);
        }
        source.kind = STREAMING;
        source.queue.extend(ids.iter().filter(|buffer| **buffer != 0));
        Ok(())
    }

    pub(crate) fn unqueue(&mut self, id: u32, count: usize) -> Result<Vec<u32>, i32> {
        let source = self.source(id)?;
        if source.kind != STREAMING || count > source.processed {
            return Err(INVALID_VALUE);
        }
        source.processed -= count;
        Ok(source.queue.drain(..count).collect())
    }

    /// Whether a playing stream has at most `buffers` left to play.
    pub(crate) fn needs_refill(&mut self, id: u32, buffers: usize) -> bool {
        self.source(id).is_ok_and(|source| {
            source.state == PLAYING && source.queue.len() - source.processed <= buffers
        })
    }

    /// Reports a call this device has no state for as an unknown parameter, as hosts do.
    pub(crate) fn unsupported() -> i32 {
        INVALID_ENUM
    }
}

impl Source {
    /// Moves time on: buffers that have played to their end are processed; a source that runs out
    /// stops, unless it loops.
    fn advance(&mut self, buffers: &HashMap<u32, Duration>, now: Instant) {
        if self.state != PLAYING {
            return;
        }
        let Some(mut started) = self.started else {
            return;
        };
        loop {
            if self.processed >= self.queue.len() {
                if self.looping && !self.queue.is_empty() && self.queue.iter().any(|id| buffers.get(id).is_some_and(|length| !length.is_zero())) {
                    self.processed = 0;
                    continue;
                }
                self.stop();
                return;
            }
            let length = buffers.get(&self.queue[self.processed]).copied().unwrap_or_default();
            if now < started + length {
                break;
            }
            started += length;
            self.processed += 1;
        }
        self.started = Some(started);
    }

    fn stop(&mut self) {
        self.state = STOPPED;
        self.started = None;
        self.into = Duration::ZERO;
        self.processed = self.queue.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_buffers_that_finish_in_real_time() {
        let mut al = Virtual::new();
        let buffers = al.gen_buffers(2);
        let [source] = al.gen_sources(1)[..] else { panic!() };
        for buffer in &buffers {
            // 20 ms of mono 16-bit at 10 kHz.
            al.buffer_data(*buffer, 2, 400, 10_000).unwrap();
        }
        al.queue(source, &buffers).unwrap();
        assert_eq!(al.get(source, SOURCE_STATE), Ok(INITIAL));
        al.play(source).unwrap();
        assert_eq!(al.get(source, BUFFERS_QUEUED), Ok(2));
        assert_eq!(al.get(source, BUFFERS_PROCESSED), Ok(0));
        assert!(al.needs_refill(source, 3));
        std::thread::sleep(Duration::from_millis(25));
        assert_eq!(al.get(source, BUFFERS_PROCESSED), Ok(1));
        assert_eq!(al.unqueue(source, 1), Ok(vec![buffers[0]]));
        al.queue(source, &buffers[..1]).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(al.get(source, SOURCE_STATE), Ok(STOPPED));
        assert_eq!(al.get(source, BUFFERS_PROCESSED), Ok(2));
        assert_eq!(al.unqueue(source, 3), Err(INVALID_VALUE));
    }

    #[test]
    fn plays_a_static_buffer_once_or_looping() {
        let mut al = Virtual::new();
        let [buffer] = al.gen_buffers(1)[..] else { panic!() };
        let [source] = al.gen_sources(1)[..] else { panic!() };
        al.buffer_data(buffer, 2, 200, 10_000).unwrap();
        al.set(source, BUFFER, buffer as i32).unwrap();
        assert_eq!(al.get(source, SOURCE_TYPE), Ok(STATIC));
        assert_eq!(al.delete_buffers(&[buffer]), Err(INVALID_OPERATION));
        al.play(source).unwrap();
        assert_eq!(al.get(source, SOURCE_STATE), Ok(PLAYING));
        std::thread::sleep(Duration::from_millis(15));
        assert_eq!(al.get(source, SOURCE_STATE), Ok(STOPPED));
        al.set(source, LOOPING, 1).unwrap();
        al.play(source).unwrap();
        std::thread::sleep(Duration::from_millis(25));
        assert_eq!(al.get(source, SOURCE_STATE), Ok(PLAYING));
        al.pause(source).unwrap();
        assert_eq!(al.get(source, SOURCE_STATE), Ok(PAUSED));
        al.stop(source).unwrap();
        assert_eq!(al.get(source, SOURCE_STATE), Ok(STOPPED));
        assert_eq!(al.get(0x9999, SOURCE_STATE), Err(INVALID_NAME));
    }
}
