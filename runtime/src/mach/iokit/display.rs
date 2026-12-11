use super::{status, Method, Surfaces, BAD_ARGUMENT, NOT_SUPPORTED};
use crate::macho::word;
use crate::vm::Vm;
use crate::DisplayFrame;
use pqcpu::mem::Memory;
use std::collections::HashMap;

pub(super) const WIDTH: u32 = 640;
pub(super) const HEIGHT: u32 = 960;
const VSYNC_NS: u64 = 1_000_000_000 / 60;
/// A commit brings the next vsync forward when it is at least this far away...
const EARLY_NS: u64 = 2_000_000;
/// ...and the last one was at least this long ago (`PQ_COMMIT_VSYNC_SPACING_MS`).
fn spacing() -> u64 {
    static SPACING: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *SPACING.get_or_init(|| {
        std::env::var("PQ_COMMIT_VSYNC_SPACING_MS").ok().and_then(|value| value.parse::<u64>().ok()).unwrap_or(8) * 1_000_000
    })
}

#[derive(Default)]
pub(super) struct Display {
    swap_id: u32,
    completed_swap: u32,
    layers: [u32; 3],
    sync: HashMap<u32, Vsync>,
    capture: bool,
    frame: Option<DisplayFrame>,
}

struct Vsync {
    port: u32,
    callback: u32,
    refcon: u32,
    deadline: Option<u64>,
    /// Time and number of the last vsync delivered.
    last: u64,
    frame: u64,
}

impl Display {
    pub(super) fn register(&mut self, connection: u32, port: u32) {
        if port == 0 {
            self.close(connection);
        } else {
            self.sync.insert(
                connection,
                Vsync {
                    port,
                    callback: 0,
                    refcon: 0,
                    deadline: None,
                    last: 0,
                    frame: 0,
                },
            );
        }
    }

    pub(super) fn close(&mut self, connection: u32) {
        self.sync.remove(&connection);
    }

    pub(super) fn remove_destination(&mut self, destination: u32) {
        self.sync.retain(|_, waiter| waiter.port != destination);
    }

    pub(super) fn next_tick(&self) -> Option<u64> {
        self.sync.values().filter_map(|item| item.deadline).min()
    }

    /// A layer tree commit reached the render server: rather than leave it to wait for the next
    /// vsync of a free-running 60 Hz clock, deliver one now, and count the clock from there.
    pub(super) fn commit(&mut self, now: u64) {
        for item in self.sync.values_mut() {
            if let Some(deadline) = item.deadline {
                if deadline > now.saturating_add(EARLY_NS) && now >= item.last.saturating_add(spacing()) {
                    item.deadline = Some(now);
                }
            }
        }
    }

    pub(super) fn refresh(&mut self, now: u64, mut deliver: impl FnMut(u32, &[u8]) -> bool) {
        self.sync.retain(|_, item| {
            let Some(deadline) = item.deadline.filter(|deadline| *deadline <= now) else {
                return true;
            };
            let timestamp = now - (now - deadline) % VSYNC_NS;
            item.deadline = timestamp.checked_add(VSYNC_NS);
            item.last = timestamp;
            item.frame = (timestamp / VSYNC_NS).max(item.frame + 1);
            let mut completion: Vec<_> = [28u32, 150, item.port, item.callback, item.refcon]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
            completion.extend([0; 24]);
            for value in [item.frame, timestamp, VSYNC_NS] {
                completion.extend(value.to_le_bytes());
            }
            deliver(item.port, &completion)
        });
    }

    pub(super) fn capture_frames(&mut self, enabled: bool) {
        self.capture = enabled;
        if !enabled {
            self.frame = None;
        }
    }

    pub(super) fn take_frame(&mut self) -> Option<DisplayFrame> {
        self.frame.take()
    }

    pub(super) fn has_frame(&self) -> bool {
        self.frame.is_some()
    }

    pub(super) fn call(
        &mut self,
        connection: u32,
        method: Method<'_>,
        now: u64,
        surfaces: &mut Surfaces,
        vm: &mut Vm,
        memory: &mut Memory,
    ) -> Vec<u8> {
        match (method.selector, method.scalars.as_slice(), method.data) {
            (3, [], []) if method.scalars_out >= 1 => {
                match surfaces.framebuffer(WIDTH, HEIGHT, vm, memory) {
                    Ok(identifier) => method.reply(&[u64::from(identifier)], &[]),
                    Err(error) => status(error),
                }
            }
            (4, [], []) if method.scalars_out >= 1 => {
                self.swap_id = self.swap_id % u32::MAX + 1;
                method.reply(&[u64::from(self.swap_id)], &[])
            }
            (5, [], data) if data.len() == 0xd8 => {
                if self.submit(data, surfaces, memory) {
                    method.reply(&[], &[])
                } else {
                    status(NOT_SUPPORTED)
                }
            }
            (6, &[swap, _, _], []) if (1..=u64::from(self.completed_swap)).contains(&swap) => {
                method.reply(&[], &[])
            }
            (7, [], []) => method.reply(&[1], &[]),
            (8, [], []) => method.reply(&[u64::from(WIDTH), u64::from(HEIGHT)], &[]),
            (9, &[callback, refcon], []) => {
                if let (Ok(callback), Ok(refcon), Some(vsync)) = (
                    u32::try_from(callback),
                    u32::try_from(refcon),
                    self.sync.get_mut(&connection),
                ) {
                    vsync.callback = callback;
                    vsync.refcon = refcon;
                    vsync.deadline = (callback != 0).then(|| now.saturating_add(VSYNC_NS));
                    method.reply(&[], &[])
                } else {
                    status(BAD_ARGUMENT)
                }
            }
            _ => status(NOT_SUPPORTED),
        }
    }

    fn submit(&mut self, data: &[u8], surfaces: &Surfaces, memory: &Memory) -> bool {
        let swap = word(data, 0);
        let updated = word(data, 0xb8);
        let mut pending = self.layers;
        for (index, slot) in pending.iter_mut().enumerate() {
            if updated & (1 << index) != 0 {
                *slot = word(data, 4 + index * 4);
            }
        }
        let mut layers = pending.into_iter().filter(|&id| id != 0);
        if swap == 0 || swap != self.swap_id || layers.clone().any(|id| !surfaces.contains(id)) {
            return false;
        }
        self.layers = pending;
        self.completed_swap = swap;
        if self.capture {
            if let (Some(surface), None) = (layers.next(), layers.next()) {
                if let Some(frame) = surfaces.read_frame(surface, WIDTH, HEIGHT, memory) {
                    if frame.has_color() {
                        self.frame = Some(frame);
                    }
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The frame number, timestamp and duration of each vsync delivered by `refresh` at `times`.
    fn deliveries(times: &[u64]) -> Vec<(u64, u64, u64)> {
        let mut display = Display::default();
        display.register(1, 0x500);
        let vsync = display.sync.get_mut(&1).unwrap();
        vsync.callback = 0x1234;
        vsync.deadline = Some(VSYNC_NS);
        let mut delivered = Vec::new();
        for &now in times {
            display.refresh(now, |port, completion| {
                assert_eq!(port, 0x500);
                let value = |offset: usize| u64::from_le_bytes(completion[offset..offset + 8].try_into().unwrap());
                delivered.push((value(44), value(52), value(60)));
                true
            });
        }
        delivered
    }

    /// CADisplayLink takes its timestamp and duration from these vsyncs. They must come at
    /// 60 Hz of the guest clock, which is wall time, so a game that steps a fixed amount per
    /// callback or by the timestamp delta moves at its real speed (#66).
    #[test]
    fn vsyncs_tick_at_sixty_hertz_of_the_guest_clock() {
        // A second of refreshes every millisecond: one vsync per 1/60 s, on the 60 Hz grid.
        let delivered = deliveries(&(1..=1000).map(|ms| ms * 1_000_000).collect::<Vec<_>>());
        assert_eq!(delivered.len(), 60);
        for (index, &(frame, timestamp, duration)) in delivered.iter().enumerate() {
            assert_eq!(duration, 1_000_000_000 / 60);
            assert_eq!(timestamp, (index as u64 + 1) * VSYNC_NS);
            assert_eq!(frame, index as u64 + 1);
        }
    }

    /// A guest that was not running when vsyncs passed, as on a slow phone between host
    /// frames, gets one callback for the latest vsync: its timestamp and frame number account
    /// for the time that passed, so timestamp deltas still match the wall clock.
    #[test]
    fn a_late_refresh_reports_the_latest_vsync() {
        let delivered = deliveries(&[VSYNC_NS, VSYNC_NS * 4 + 3_000_000, VSYNC_NS * 5 + 1]);
        assert_eq!(delivered.iter().map(|&(frame, timestamp, _)| (frame, timestamp)).collect::<Vec<_>>(), [
            (1, VSYNC_NS),
            (4, VSYNC_NS * 4),
            (5, VSYNC_NS * 5),
        ]);
    }
}
