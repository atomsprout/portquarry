use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

const CAPACITY_MS: usize = 200;
const PREFILL_MS: usize = 60;

/// Single-producer, single-consumer PCM queue. Only the guest publishes write
/// positions and only AAudio publishes read positions. A callback never allocates.
pub(super) struct PcmBuffer {
    frames: Box<[AtomicU32]>,
    capacity: usize,
    written: AtomicUsize,
    read: AtomicUsize,
    channels: usize,
    prefill: usize,
    buffering: AtomicBool,
    waited: AtomicUsize,
}

impl PcmBuffer {
    pub(super) fn new(rate: u32, channels: u32) -> Self {
        let capacity = rate as usize * CAPACITY_MS / 1000;
        Self {
            frames: (0..capacity.next_power_of_two())
                .map(|_| AtomicU32::new(0))
                .collect(),
            capacity,
            written: AtomicUsize::new(0),
            read: AtomicUsize::new(0),
            channels: channels as usize,
            prefill: rate as usize * PREFILL_MS / 1000,
            buffering: AtomicBool::new(true),
            waited: AtomicUsize::new(0),
        }
    }

    pub(super) fn channels(&self) -> usize {
        self.channels
    }

    pub(super) fn buffered_frames(&self) -> usize {
        self.written
            .load(Ordering::Relaxed)
            .wrapping_sub(self.read.load(Ordering::Acquire))
    }

    pub(super) fn push(&self, pcm: &[u8]) {
        let written = self.written.load(Ordering::Relaxed);
        let occupied = written.wrapping_sub(self.read.load(Ordering::Acquire));
        let mut count = 0;
        for bytes in pcm
            .chunks_exact(self.channels * 2)
            .take(self.capacity - occupied)
        {
            let value = if self.channels == 2 {
                u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
            } else {
                u32::from(u16::from_le_bytes([bytes[0], bytes[1]]))
            };
            let index = written.wrapping_add(count) & (self.frames.len() - 1);
            self.frames[index].store(value, Ordering::Relaxed);
            count += 1;
        }
        self.written
            .store(written.wrapping_add(count), Ordering::Release);
    }

    pub(super) fn render(&self, output: &mut [i16]) {
        let read = self.read.load(Ordering::Relaxed);
        let available = self.written.load(Ordering::Acquire).wrapping_sub(read);
        let requested = output.len() / self.channels;
        if self.buffering.load(Ordering::Relaxed) && available < self.prefill {
            let waited = self.waited.load(Ordering::Relaxed);
            if available == 0 || waited < self.prefill {
                // A short sound effect may never reach the prefill size. Play it
                // after waiting one prefill interval for a following packet.
                self.waited.store(
                    if available == 0 {
                        0
                    } else {
                        waited + requested
                    },
                    Ordering::Relaxed,
                );
                output.fill(0);
                return;
            }
        }
        let count = available.min(requested);
        for (index, frame) in output
            .chunks_exact_mut(self.channels)
            .take(count)
            .enumerate()
        {
            let index = read.wrapping_add(index) & (self.frames.len() - 1);
            let value = self.frames[index].load(Ordering::Relaxed);
            frame[0] = value as i16;
            if self.channels == 2 {
                frame[1] = (value >> 16) as i16;
            }
        }
        output[count * self.channels..].fill(0);
        self.read.store(read.wrapping_add(count), Ordering::Release);
        self.buffering.store(count < requested, Ordering::Relaxed);
        self.waited.store(0, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::PcmBuffer;

    #[test]
    fn stereo_bursts_are_buffered_and_an_underrun_recovers() {
        let pcm = PcmBuffer::new(100, 2);
        let mut output = [9; 6];
        let stereo_frame = [0xfe, 0xff, 0x00, 0x01];
        assert_eq!(pcm.channels(), 2);
        pcm.push(&stereo_frame.repeat(3));
        assert_eq!(pcm.buffered_frames(), 3);
        pcm.render(&mut output);
        assert_eq!(output, [0; 6]);
        pcm.push(&stereo_frame.repeat(3));
        for _ in 0..2 {
            pcm.render(&mut output);
            assert_eq!(output, [-2, 256, -2, 256, -2, 256]);
        }
        assert_eq!(pcm.buffered_frames(), 0);
        pcm.render(&mut output);
        assert_eq!(output, [0; 6]);
        pcm.push(&stereo_frame.repeat(6));
        pcm.render(&mut output);
        assert_eq!(output, [-2, 256, -2, 256, -2, 256]);
    }

    #[test]
    fn a_short_effect_is_played_after_the_prefill_timeout() {
        let pcm = PcmBuffer::new(100, 1);
        let mut output = [9; 3];
        pcm.push(&[3, 0, 7, 0]);
        for _ in 0..2 {
            pcm.render(&mut output);
            assert_eq!(output, [0; 3]);
        }
        pcm.render(&mut output);
        assert_eq!(output, [3, 7, 0]);
    }

    #[test]
    fn a_full_ring_keeps_unread_frames_intact_across_wraparound() {
        let pcm = PcmBuffer::new(160, 1);
        let mut output = [0; 16];
        pcm.push(&[1, 0].repeat(32));
        pcm.push(&[2, 0].repeat(16));
        pcm.render(&mut output);
        assert_eq!(output, [1; 16]);
        pcm.push(&[3, 0].repeat(16));
        pcm.render(&mut output);
        assert_eq!(output, [1; 16]);
        pcm.render(&mut output);
        assert_eq!(output, [3; 16]);
    }
}
