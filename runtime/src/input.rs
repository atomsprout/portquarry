use crate::mach::Mach;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchPhase {
    Down = 1,
    Move = 2,
    Up = 6,
    Cancel = 8,
}

/// The original digitizer reports a moving finger about 60 times a second.
const MOVE_SPACING: Duration = Duration::from_millis(14);
/// A finger is down for at least one report of that digitizer, however short the host's tap.
const SHORTEST_PRESS: Duration = Duration::from_micros(16_667);
/// How long a busy guest may take to draw a move before it gets the next one anyway.
const MOVE_TIMEOUT: Duration = Duration::from_millis(100);

/// iOS 6 tracks up to five fingers on an iPhone.
const MAX_FINGERS: usize = 5;
/// Touch identities go from 1 to this and start again.
const MAX_IDENTITY: u8 = 31;

/// GraphicsServices events SpringBoard sends the frontmost app about the device's motion.
const ACCELERATE: u32 = 23;
const DEVICE_ORIENTATION_CHANGED: u32 = 50;
/// notify(3) states backboardd keeps with the device's orientation. UIDevice reads them when an
/// app starts asking; the unambiguous one ignores lying face up or down.
const ORIENTATION_STATE: &[u8] = b"com.apple.backboardd.orientation";
const UNAMBIGUOUS_ORIENTATION_STATE: &[u8] = b"com.apple.backboardd.unambiguousOrientation";

/// A GraphicsServices event with `info` after the 52-byte record: the accelerometer's three axes
/// or the orientation, which UIKit reads at offset 0x3c of the event object, 8 bytes in.
fn motion_event(kind: u32, info: &[u8], tick: u64) -> Vec<u8> {
    let mut data = vec![0; 52];
    data[..4].copy_from_slice(&kind.to_le_bytes());
    data[28..36].copy_from_slice(&tick.to_le_bytes());
    data.extend(info);
    let size = (data.len() - 52) as u32;
    data[48..52].copy_from_slice(&size.to_le_bytes());
    data
}

#[derive(Clone, Copy)]
struct Touch {
    phase: TouchPhase,
    x: f32,
    y: f32,
    /// UIKit keys each UITouch by its path index, so every finger down at once has its own.
    index: u8,
    identity: u8,
    proximity: u8,
    time: Option<Instant>,
}

impl Touch {
    /// A GraphicsServices hand event with one path for each touch. UIKit starts a UITouch for a
    /// touching path with a new index, moves the ones it knows, and ends one whose path is no
    /// longer touching. It also ends the touches an event has no path for, so every event lists
    /// every finger that is down, as the digitizer's reports do.
    fn data(touches: &[Touch], tick: u64, wide: bool) -> Vec<u8> {
        let first = touches[0];
        let path = if wide { 28 } else { 24 };
        let mut data = vec![0; 52 + 36 + path * touches.len()];
        data[..4].copy_from_slice(&3001u32.to_le_bytes());
        data[16..20].copy_from_slice(&first.x.to_le_bytes());
        data[20..24].copy_from_slice(&first.y.to_le_bytes());
        data[28..36].copy_from_slice(&tick.to_le_bytes());
        let payload = (data.len() - 52) as u32;
        data[48..52].copy_from_slice(&payload.to_le_bytes());
        // Type 6 lifts the whole hand, ending every touch. When one finger lands or lifts while
        // others stay down, the digitizer reports type 5, a change in the fingers.
        let kind = match first.phase {
            TouchPhase::Down | TouchPhase::Up if touches.len() > 1 => 5,
            phase => phase as u32,
        };
        data[52..56].copy_from_slice(&kind.to_le_bytes());
        data[86..88].copy_from_slice(&(touches.len() as u16).to_le_bytes());
        for (number, touch) in touches.iter().enumerate() {
            let start = 88 + path * number;
            data[start..start + 4].copy_from_slice(&[touch.index, touch.identity, touch.proximity, 0]);
            data[start + 12..start + 16].copy_from_slice(&touch.x.to_le_bytes());
            data[start + 16..start + 20].copy_from_slice(&touch.y.to_le_bytes());
        }
        data
    }
}

#[derive(Clone, Copy)]
struct Finger {
    /// The host's id for the finger.
    host: u32,
    index: u8,
    identity: u8,
    position: (f32, f32),
}

#[derive(Default)]
pub(crate) struct Input {
    pending: VecDeque<Touch>,
    fingers: Vec<Finger>,
    /// The fingers the guest has been told are down, where it was last told they are.
    touching: Vec<Touch>,
    identity: u8,
    down_delivered: bool,
    down_taken: Option<Instant>,
    down_tick: u64,
    last_posted: Option<TouchPhase>,
    last_move: Option<Instant>,
    /// Finger indices in the last move awaiting presentation (one bit per path).
    drawing_moves: u8,
    frame_paced_moves: bool,
    wake: Option<Instant>,
    home_button: Option<Option<Instant>>,
    pending_url: Option<Vec<u8>>,
    /// The latest accelerometer reading from the host, in g along the guest screen's axes.
    acceleration: Option<[f32; 3]>,
    /// The latest gyroscope reading from the host, in radians a second about the same axes.
    rotation: Option<[f32; 3]>,
    /// The latest magnetometer reading from the host, in microtesla along the same axes.
    magnetic_field: Option<[f32; 3]>,
    /// The same with the device's own magnetism taken out, when the host can tell.
    calibrated_field: Option<[f32; 3]>,
    next_reading: Option<Instant>,
    /// A UIDeviceOrientation from the host: 1 to 4 upright and turned, 5 and 6 lying flat.
    orientation: u32,
    orientation_published: u32,
    orientation_sent: u32,
}

impl Input {
    pub(crate) fn for_application(identifier: Option<&str>) -> Self {
        Self {
            frame_paced_moves: identifier == Some("com.mojang.minecraftpe"),
            ..Self::default()
        }
    }

    pub(crate) fn set_frame_pacing(&mut self, enabled: bool) {
        self.frame_paced_moves = enabled;
    }

    pub(crate) fn open_url(&mut self, url: &str) -> bool {
        let target = url
            .strip_prefix("http://")
            .or_else(|| url.strip_prefix("https://"));
        let host = target
            .and_then(|rest| rest.split(['/', '?', '#']).next())
            .and_then(|authority| authority.rsplit('@').next());
        if !host.is_some_and(|host| !host.is_empty() && !host.starts_with(':'))
            || url.len() > 4096
            || !url.bytes().all(|byte| (33..=126).contains(&byte))
        {
            return false;
        }
        // GraphicsServices adds two unused words before the NUL-terminated URL.
        let mut event = vec![0; 52 + 8];
        event[..4].copy_from_slice(&2006u32.to_le_bytes());
        event[48..52].copy_from_slice(&(url.len() as u32 + 9).to_le_bytes());
        event.extend(url.as_bytes());
        event.push(0);
        self.pending_url = Some(event);
        true
    }

    pub(crate) fn set_acceleration(&mut self, acceleration: [f32; 3]) {
        self.acceleration = acceleration.iter().all(|axis| axis.is_finite()).then_some(acceleration);
    }

    pub(crate) fn set_rotation(&mut self, rotation: [f32; 3]) {
        self.rotation = rotation.iter().all(|axis| axis.is_finite()).then_some(rotation);
    }

    pub(crate) fn set_magnetic_field(&mut self, field: [f32; 3]) {
        self.magnetic_field = field.iter().all(|axis| axis.is_finite()).then_some(field);
    }

    pub(crate) fn set_calibrated_field(&mut self, field: [f32; 3]) {
        self.calibrated_field = field.iter().all(|axis| axis.is_finite()).then_some(field);
    }

    pub(crate) fn set_orientation(&mut self, orientation: u32) {
        if (1..=6).contains(&orientation) {
            self.orientation = orientation;
        }
    }

    /// Sends what SpringBoard would: the device's orientation when it changes, and the
    /// accelerometer at the rate the app asked for.
    fn deliver_motion(&mut self, mach: &mut Mach, now: Instant) {
        let orientation = self.orientation;
        if orientation != self.orientation_published {
            mach.publish_state(ORIENTATION_STATE, orientation.into());
            if orientation <= 4 {
                mach.publish_state(UNAMBIGUOUS_ORIENTATION_STATE, orientation.into());
            }
            self.orientation_published = orientation;
        }
        if mach.wants_orientation_events()
            && orientation != self.orientation_sent
            && mach.post_input(&motion_event(DEVICE_ORIENTATION_CHANGED, &orientation.to_le_bytes(), mach.monotonic_ticks()))
        {
            self.orientation_sent = orientation;
        }
        // Core Motion reads both sensors from the HID event system.
        mach.deliver_hid_motion(now, self.acceleration, self.rotation, self.magnetic_field);
        // Core Location's headings come from locationd.
        mach.deliver_heading(now, self.acceleration, self.calibrated_field.or(self.magnetic_field));
        let (Some(interval), Some([x, y, z])) = (mach.accelerometer_interval(), self.acceleration) else {
            self.next_reading = None;
            return;
        };
        if self.next_reading.is_some_and(|next| now < next) {
            return;
        }
        // A guest still busy with the last reading skips this one rather than fall behind.
        if mach.input_queue_empty() {
            let axes: Vec<u8> = [x, y, z].iter().flat_map(|axis| axis.to_le_bytes()).collect();
            mach.post_input(&motion_event(ACCELERATE, &axes, mach.monotonic_ticks()));
        }
        self.next_reading = Some(now + interval);
    }

    pub(crate) fn press_home(&mut self) {
        if self.home_button.is_none() {
            self.home_button = Some(None);
        }
    }

    /// One finger's touch, for hosts and checks that track a single finger.
    pub(crate) fn touch(
        &mut self,
        phase: TouchPhase,
        x: f32,
        y: f32,
        time: Option<Instant>,
    ) -> bool {
        self.finger_touch(0, phase, x, y, time)
    }

    pub(crate) fn finger_touch(
        &mut self,
        finger: u32,
        phase: TouchPhase,
        x: f32,
        y: f32,
        time: Option<Instant>,
    ) -> bool {
        let held = self.fingers.iter().position(|held| held.host == finger);
        if !(0.0..320.0).contains(&x)
            || !(0.0..480.0).contains(&y)
            // Reserve room for the end of an active gesture even if moves fill the queue.
            || (self.pending.len() >= 255 && matches!(phase, TouchPhase::Down | TouchPhase::Move))
            || (phase == TouchPhase::Down) == held.is_some()
            || (phase == TouchPhase::Down && self.fingers.len() >= MAX_FINGERS)
        {
            return false;
        }
        if phase == TouchPhase::Cancel {
            // Type 8 cancels every touch in UIKit, so it ends all the fingers at once.
            self.fingers.clear();
        }
        let finger = match held {
            Some(held) if phase != TouchPhase::Cancel => &mut self.fingers[held],
            Some(_) => {
                self.pending.push_back(Touch { phase, x, y, index: 1, identity: self.identity, proximity: 0, time });
                return true;
            }
            None => {
                let index = (1..).find(|index| self.fingers.iter().all(|held| held.index != *index)).unwrap();
                // A new touch gets another identity than the last one, from a small range like
                // the phone's own. Zombies 1.4.0 ignores touches whose identity is 64 or more.
                loop {
                    self.identity = self.identity % MAX_IDENTITY + 1;
                    if self.fingers.iter().all(|held| held.identity != self.identity) {
                        break;
                    }
                }
                self.fingers.push(Finger { host: finger, index, identity: self.identity, position: (x, y) });
                self.fingers.last_mut().unwrap()
            }
        };
        // The guest has two pixels per point. Keep the same pixel grid for
        // Minecraft's press, drag and release, including slow subpixel drags.
        let (x, y) = if self.frame_paced_moves && time.is_some() {
            ((x * 2.0).floor() * 0.5, (y * 2.0).floor() * 0.5)
        } else {
            (x, y)
        };
        // Android reports the position of every pointer when just one moves. A
        // stationary D-pad finger already travels with the moving finger in hand().
        if phase == TouchPhase::Move && time.is_some() && finger.position == (x, y) {
            return true;
        }
        finger.position = (x, y);
        let touch = Touch {
            phase,
            x,
            y,
            index: finger.index,
            identity: finger.identity,
            proximity: if phase == TouchPhase::Up { 0 } else { 3 },
            time,
        };
        if phase == TouchPhase::Up {
            let index = finger.index;
            self.fingers.retain(|held| held.index != index);
        }
        if let Some(last) = self.pending.iter_mut().rev()
            .take_while(|last| last.phase == TouchPhase::Move)
            .find(|last| last.index == touch.index)
            .filter(|last| phase == TouchPhase::Move && last.time.is_some() && time.is_some())
        {
            // A slow guest continues from where the finger is now, not through a backlog.
            (last.x, last.y, last.time) = (x, y, time);
            return true;
        }
        self.pending.push_back(touch);
        true
    }

    pub(crate) fn deliver(&mut self, mach: &mut Mach) {
        self.deliver_at(mach, Instant::now());
    }

    pub(crate) fn deliver_at(&mut self, mach: &mut Mach, now: Instant) {
        self.wake = None;
        self.deliver_motion(mach, now);
        if self.down_delivered && self.down_taken.is_none() && mach.input_queue_empty() {
            // The guest can consume the press while the user is still holding it.
            // Start the spacing at that point, before a release enters the queue.
            self.down_taken = Some(now);
        }
        if let Some(event) = &mut self.pending_url {
            event[28..36].copy_from_slice(&mach.monotonic_ticks().to_le_bytes());
            if !mach.post_input(event) {
                self.wake = Some(now + Duration::from_millis(2));
                return;
            }
            self.pending_url = None;
        }
        if let Some(release) = self.home_button {
            if let Some(release_at) = release.filter(|&release_at| now < release_at) {
                self.wake = Some(release_at);
                return;
            }
            let mut event = [0; 52];
            event[..4].copy_from_slice(&(1000u32 + u32::from(release.is_some())).to_le_bytes());
            event[28..36].copy_from_slice(&mach.monotonic_ticks().to_le_bytes());
            if !mach.post_input(&event) {
                self.wake = Some(now + Duration::from_millis(2));
                return;
            }
            if release.is_none() {
                let time = now + Duration::from_millis(100);
                self.home_button = Some(Some(time));
                self.wake = Some(time);
                return;
            }
            self.home_button = None;
        }
        while let Some(&touch) = self.pending.front() {
            if self.down_delivered && touch.phase != TouchPhase::Down {
                if !mach.input_queue_empty() {
                    self.wake = Some(now + Duration::from_millis(2));
                    return;
                }
                if touch.phase == TouchPhase::Up || touch.time.is_none() {
                    let ready = *self.down_taken.get_or_insert(now) + Duration::from_millis(50);
                    if now < ready {
                        self.wake = Some(ready);
                        return;
                    }
                }
                self.down_delivered = false;
            }
            if touch.phase == TouchPhase::Move && touch.time.is_some() {
                // Each move makes the guest lay out and draw again. Keep the next one here, where
                // a later position can replace it, until the guest has drawn the last.
                // Minecraft polls camera deltas each frame. A second wall-clock gate after
                // presentation can miss a whole frame when the renderer runs slightly early.
                let spacing = match (self.frame_paced_moves, self.drawing_moves != 0) {
                    (true, false) => Duration::ZERO,
                    (true, true) => Duration::from_millis(33),
                    (false, false) => MOVE_SPACING,
                    (false, true) => MOVE_TIMEOUT,
                };
                let ready = self.last_move.map_or(now, |last| last + spacing);
                if now < ready {
                    self.wake = Some(ready);
                    return;
                }
                if !mach.input_queue_empty() {
                    self.wake = Some(now + Duration::from_millis(2));
                    return;
                }
            }
            let now_tick = mach.monotonic_ticks();
            let elapsed = touch
                .time
                .map_or(0, |time| time.elapsed().as_nanos() as u64);
            let mut tick = now_tick.saturating_sub(elapsed);
            if touch.phase != TouchPhase::Down {
                // The host's clock can give a quick tap one time for both ends, or the wrong order.
                tick = tick.max((self.down_tick + SHORTEST_PRESS.as_nanos() as u64).min(now_tick));
            }
            // Moves of other fingers right behind this one go in the same event.
            let mut count = 1;
            while touch.phase == TouchPhase::Move
                && self.pending.get(count).is_some_and(|next| {
                    next.phase == TouchPhase::Move
                        && next.time.is_some() == touch.time.is_some()
                        && self.pending.iter().take(count).all(|taken| taken.index != next.index)
                })
            {
                count += 1;
            }
            if !mach.post_input(&Touch::data(&self.hand(count), tick, mach.uses_ios6_input())) {
                self.wake = Some(now + Duration::from_millis(2));
                return;
            }
            if touch.phase == TouchPhase::Move {
                self.last_move = Some(now);
                self.drawing_moves = self.pending.iter().take(count)
                    .fold(0, |mask, path| mask | (1 << path.index));
            } else if self.frame_paced_moves {
                // A camera drag can end while the movement pad stays held. Do not
                // throttle the next drag on a frame owed to a finger that lifted.
                match touch.phase {
                    TouchPhase::Up => self.drawing_moves &= !(1 << touch.index),
                    TouchPhase::Cancel => self.drawing_moves = 0,
                    _ => (),
                }
            }
            self.sent(count);
            self.last_posted = Some(touch.phase);
            if touch.phase == TouchPhase::Down {
                self.down_delivered = true;
                self.down_tick = tick;
                self.down_taken = None;
            }
        }
    }

    /// The paths of the next event: the first `count` waiting touches, then every other finger the
    /// guest knows is down, where it last saw it.
    fn hand(&self, count: usize) -> Vec<Touch> {
        let mut touches: Vec<Touch> = self.pending.iter().take(count).copied().collect();
        if touches[0].phase != TouchPhase::Cancel {
            let still: Vec<Touch> = self
                .touching
                .iter()
                .filter(|held| touches.iter().all(|touch| touch.index != held.index))
                .copied()
                .collect();
            touches.extend(still);
        }
        touches
    }

    /// The first `count` waiting touches reached the guest.
    fn sent(&mut self, count: usize) {
        for sent in self.pending.drain(..count) {
            match sent.phase {
                TouchPhase::Cancel => self.touching.clear(),
                TouchPhase::Up => self.touching.retain(|held| held.index != sent.index),
                _ => match self.touching.iter_mut().find(|held| held.index == sent.index) {
                    Some(held) => *held = sent,
                    None => self.touching.push(sent),
                },
            }
        }
    }

    pub(crate) fn drained(&self, mach: &Mach) -> bool {
        self.pending.is_empty()
            && self.home_button.is_none()
            && self.pending_url.is_none()
            && mach.input_queue_idle()
    }

    /// An idle game may still be waiting for the next display tick. Keep coalescing
    /// samples until presentation or a missed frame.
    pub(crate) fn finish_idle_move(&mut self) -> bool {
        !self.frame_paced_moves && self.finish_move()
    }

    /// The guest presented a frame and can take the finger's next position.
    pub(crate) fn finish_move(&mut self) -> bool {
        std::mem::take(&mut self.drawing_moves) != 0
    }

    /// Whether the only outstanding input is the movement of a finger the guest already follows.
    pub(crate) fn only_moving(&self) -> bool {
        self.home_button.is_none()
            && self.pending_url.is_none()
            && self.last_posted == Some(TouchPhase::Move)
            && self.pending.iter().all(|touch| touch.phase == TouchPhase::Move)
    }

    /// Ends the touches that the guest would otherwise wait for forever.
    pub(crate) fn cancel(&mut self) {
        if let Some(&Finger { host, position: (x, y), .. }) = self.fingers.last() {
            self.finger_touch(host, TouchPhase::Cancel, x, y, Some(Instant::now()));
        }
    }

    #[cfg(target_os = "android")]
    pub(crate) fn home_button_released(&self) -> bool {
        self.home_button.is_none()
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.wake.into_iter().chain(self.next_reading).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macho::word;

    #[test]
    fn touch_identities_stay_small_and_differ_from_tap_to_tap() {
        let mut input = Input::default();
        let mut last = 0;
        for _ in 0..300 {
            assert!(input.touch(TouchPhase::Down, 10.0, 10.0, None));
            assert!(input.touch(TouchPhase::Up, 10.0, 10.0, None));
            let identity = input.pending.back().unwrap().identity;
            assert!((1..=MAX_IDENTITY).contains(&identity));
            assert_ne!(identity, last);
            last = identity;
            input.pending.clear();
        }
    }

    #[test]
    fn a_tap_has_one_touch_identity_and_a_proximity_change() {
        let mut input = Input::default();
        assert!(!input.touch(TouchPhase::Up, 118.0, 363.0, None));
        assert!(input.touch(TouchPhase::Down, 118.0, 363.0, None));
        assert!(!input.touch(TouchPhase::Down, 118.0, 363.0, None));
        assert!(input.touch(TouchPhase::Up, 118.0, 363.0, None));
        let down = Touch::data(&[input.pending[0]], 1, true);
        let up = Touch::data(&[input.pending[1]], 2, true);
        assert_eq!(word(&down, 0), 3001);
        assert_eq!(word(&down, 48), 64);
        assert_eq!(word(&up, 48), 64);
        assert_eq!((word(&down, 52), word(&up, 52)), (1, 6));
        assert_eq!(down[89], up[89]);
        assert_eq!((down[90], up[90]), (3, 0));
        assert_eq!(
            (word(&down, 16), word(&down, 20)),
            (118f32.to_bits(), 363f32.to_bits())
        );
    }

    #[test]
    fn a_slow_guest_gets_the_latest_position_of_a_moving_finger() {
        let now = Some(Instant::now());
        let mut input = Input::default();
        assert!(input.touch(TouchPhase::Down, 40.0, 180.0, now));
        for index in 1..200 {
            assert!(input.touch(TouchPhase::Move, 40.0 + index as f32 / 2.0, 180.0, now));
        }
        assert!(input.touch(TouchPhase::Up, 139.5, 180.0, now));
        assert_eq!(input.pending.len(), 3);
        assert_eq!((input.pending[1].phase, input.pending[1].x), (TouchPhase::Move, 139.5));
    }

    #[test]
    fn leaving_an_app_ends_its_touch_once() {
        let now = Some(Instant::now());
        let mut input = Input::default();
        input.cancel();
        assert!(input.pending.is_empty());
        assert!(input.touch(TouchPhase::Down, 40.0, 180.0, now));
        input.cancel();
        input.cancel();
        assert_eq!(input.pending.len(), 2);
        assert_eq!(input.pending[1].phase, TouchPhase::Cancel);
        assert!(input.touch(TouchPhase::Down, 41.0, 180.0, now));
    }

    #[test]
    fn a_full_move_queue_cannot_drop_a_release() {
        let mut input = Input::default();
        assert!(input.touch(TouchPhase::Down, 40.0, 180.0, None));
        for index in 1..255 {
            assert!(input.touch(TouchPhase::Move, 40.0 + index as f32, 180.0, None));
        }
        assert!(!input.touch(TouchPhase::Move, 295.0, 180.0, None));
        assert!(input.touch(TouchPhase::Up, 295.0, 180.0, None));
        assert_eq!(input.pending.len(), 256);
        assert!(input.fingers.is_empty());
    }

    #[test]
    fn minecraft_coalesces_subpixel_samples_but_keeps_the_release() {
        let now = Some(Instant::now());
        let mut input = Input::for_application(Some("com.mojang.minecraftpe"));
        assert!(input.touch(TouchPhase::Down, 100.1, 240.1, now));
        assert!(input.touch(TouchPhase::Move, 100.4, 240.4, now));
        assert!(input.touch(TouchPhase::Move, 100.6, 240.4, now));
        assert!(input.touch(TouchPhase::Up, 100.6, 240.4, now));
        let positions: Vec<_> = input.pending.iter().map(|t| (t.phase, t.x)).collect();
        assert_eq!(positions, [
            (TouchPhase::Down, 100.0),
            (TouchPhase::Move, 100.5),
            (TouchPhase::Up, 100.5),
        ]);
        let mut regular = Input::default();
        assert!(regular.touch(TouchPhase::Down, 100.1, 240.1, now));
        assert!(regular.touch(TouchPhase::Move, 100.4, 240.4, now));
        assert_eq!(regular.pending[1].x, 100.4);
    }

    #[test]
    fn a_stationary_finger_does_not_consume_the_other_fingers_move() {
        let now = Some(Instant::now());
        let mut input = Input::default();
        assert!(input.finger_touch(0, TouchPhase::Down, 40.0, 100.0, now));
        input.sent(1);
        assert!(input.finger_touch(1, TouchPhase::Down, 120.0, 200.0, now));
        input.sent(1);
        assert!(input.finger_touch(0, TouchPhase::Move, 40.0, 100.0, now));
        assert!(input.finger_touch(1, TouchPhase::Move, 150.0, 200.0, now));
        assert_eq!(input.pending.len(), 1);
        let paths = input.hand(1);
        assert_eq!((paths[0].index, paths[0].x), (2, 150.0));
        assert_eq!((paths[1].index, paths[1].x), (1, 40.0));
        assert!(input.finger_touch(0, TouchPhase::Up, 40.0, 100.0, now));
        assert!(input.finger_touch(1, TouchPhase::Move, 160.0, 200.0, now));
        assert_eq!(input.pending.len(), 3);
        assert_eq!(input.pending[0].x, 150.0);
    }

    #[test]
    fn two_fingers_have_their_own_paths_and_move_in_one_event() {
        let now = Some(Instant::now());
        let mut input = Input::default();
        assert!(input.finger_touch(7, TouchPhase::Down, 40.0, 400.0, now));
        assert!(input.finger_touch(9, TouchPhase::Down, 200.0, 100.0, now));
        assert!(!input.finger_touch(9, TouchPhase::Down, 200.0, 100.0, now));
        assert!(input.finger_touch(7, TouchPhase::Move, 42.0, 400.0, now));
        assert!(input.finger_touch(9, TouchPhase::Move, 210.0, 100.0, now));
        // A later position of the first finger replaces its waiting move.
        assert!(input.finger_touch(7, TouchPhase::Move, 44.0, 400.0, now));
        assert!(input.finger_touch(9, TouchPhase::Up, 210.0, 100.0, now));
        let phases: Vec<_> = input.pending.iter().map(|touch| (touch.phase as u32, touch.index)).collect();
        assert_eq!(phases, [(1, 1), (1, 2), (2, 1), (2, 2), (6, 2)]);
        assert_eq!(input.pending[2].x, 44.0);

        let moves = [input.pending[2], input.pending[3]];
        let event = Touch::data(&moves, 1, true);
        assert_eq!(event.len(), 52 + 36 + 2 * 28);
        assert_eq!(word(&event, 48), 36 + 2 * 28);
        assert_eq!(u16::from_le_bytes([event[86], event[87]]), 2);
        assert_eq!((event[88], event[90]), (1, 3));
        assert_eq!((event[116], event[118]), (2, 3));
        assert_eq!(word(&event, 116 + 12), 210f32.to_bits());
        let up = Touch::data(&[input.pending[4]], 2, true);
        assert_eq!((word(&up, 52), up[88], up[90]), (6, 2, 0));

        // The first finger is still down, and a new finger takes the free path index.
        assert!(input.finger_touch(3, TouchPhase::Down, 100.0, 100.0, now));
        assert_eq!(input.pending.back().unwrap().index, 2);
    }

    #[test]
    fn every_event_lists_every_finger_that_is_down() {
        let now = Some(Instant::now());
        let mut input = Input::default();
        let paths = |touches: Vec<Touch>| touches.iter().map(|touch| (touch.index, touch.proximity, touch.x)).collect::<Vec<_>>();
        // Finger 1 holds the D-pad.
        assert!(input.finger_touch(1, TouchPhase::Down, 80.0, 30.0, now));
        assert_eq!(paths(input.hand(1)), [(1, 3, 80.0)]);
        input.sent(1);
        // Finger 2 comes down and drags while finger 1 stays where it is.
        assert!(input.finger_touch(2, TouchPhase::Down, 130.0, 300.0, now));
        assert!(input.finger_touch(2, TouchPhase::Move, 150.0, 300.0, now));
        // A finger that has not reached the guest yet is not listed in earlier events.
        assert!(input.finger_touch(3, TouchPhase::Down, 200.0, 200.0, now));
        assert_eq!(paths(input.hand(1)), [(2, 3, 130.0), (1, 3, 80.0)]);
        input.sent(1);
        assert_eq!(paths(input.hand(1)), [(2, 3, 150.0), (1, 3, 80.0)]);
        input.sent(1);
        assert_eq!(paths(input.hand(1)), [(3, 3, 200.0), (1, 3, 80.0), (2, 3, 150.0)]);
        input.sent(1);
        // Lifting finger 2 keeps the other fingers in the event, or UIKit would end them.
        assert!(input.finger_touch(2, TouchPhase::Up, 150.0, 300.0, now));
        let up = input.hand(1);
        assert_eq!((up[0].phase, paths(up.clone())), (TouchPhase::Up, vec![(2, 0, 150.0), (1, 3, 80.0), (3, 3, 200.0)]));
        // While other fingers stay down, a finger lifting is a change (5), not the hand lifting (6).
        assert_eq!(word(&Touch::data(&up, 1, true), 52), 5);
        input.sent(1);
        assert!(input.finger_touch(3, TouchPhase::Up, 200.0, 200.0, now));
        input.sent(1);
        assert_eq!(paths(input.touching.clone()), [(1, 3, 80.0)]);
        // The last finger lifting lifts the hand.
        assert!(input.finger_touch(1, TouchPhase::Up, 80.0, 30.0, now));
        assert_eq!(word(&Touch::data(&input.hand(1), 1, true), 52), 6);
        input.sent(1);
        assert!(input.touching.is_empty());
        // A cancel ends every finger and lists only its own path.
        assert!(input.finger_touch(1, TouchPhase::Down, 80.0, 30.0, now));
        assert!(input.finger_touch(2, TouchPhase::Down, 90.0, 30.0, now));
        input.sent(2);
        input.cancel();
        assert_eq!(input.hand(1).len(), 1);
        input.sent(1);
        assert!(input.touching.is_empty());
    }

    #[test]
    fn motion_events_carry_their_values_right_after_the_record() {
        let axes: Vec<u8> = [0.5f32, -0.25, -1.0].iter().flat_map(|axis| axis.to_le_bytes()).collect();
        let event = motion_event(ACCELERATE, &axes, 7);
        assert_eq!((word(&event, 0), word(&event, 48), event.len()), (23, 12, 64));
        assert_eq!((word(&event, 52), word(&event, 60)), (0.5f32.to_bits(), (-1.0f32).to_bits()));
        let event = motion_event(DEVICE_ORIENTATION_CHANGED, &3u32.to_le_bytes(), 7);
        assert_eq!((word(&event, 0), word(&event, 48), word(&event, 52)), (50, 4, 3));
        // Only UIDeviceOrientation values reach the guest.
        let mut input = Input::default();
        input.set_orientation(7);
        input.set_orientation(0);
        assert_eq!(input.orientation, 0);
        input.set_orientation(4);
        assert_eq!(input.orientation, 4);
        input.set_acceleration([f32::NAN, 0.0, 0.0]);
        assert_eq!(input.acceleration, None);
    }

    #[test]
    fn a_cancel_ends_every_finger() {
        let now = Some(Instant::now());
        let mut input = Input::default();
        assert!(input.finger_touch(1, TouchPhase::Down, 40.0, 400.0, now));
        assert!(input.finger_touch(2, TouchPhase::Down, 200.0, 100.0, now));
        input.cancel();
        assert!(input.fingers.is_empty());
        assert_eq!(input.pending.back().unwrap().phase, TouchPhase::Cancel);
        assert!(!input.finger_touch(1, TouchPhase::Move, 41.0, 400.0, now));
        assert!(input.finger_touch(1, TouchPhase::Down, 41.0, 400.0, now));
    }

    #[test]
    fn at_most_five_fingers_are_down() {
        let mut input = Input::default();
        for finger in 0..5 {
            assert!(input.finger_touch(finger, TouchPhase::Down, 10.0, 10.0, None));
        }
        assert!(!input.finger_touch(5, TouchPhase::Down, 10.0, 10.0, None));
    }
}
