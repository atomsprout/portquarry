//! Touches and motion handed over by the host's UI thread while the guest runs on its own thread.

use crate::battery::HostBattery;
use crate::input::TouchPhase;
use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct HostTouch {
    /// The host's id for the finger.
    pub(crate) finger: u32,
    pub(crate) phase: TouchPhase,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) time: Instant,
}

/// The device's latest motion, as the host last saw it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct HostMotion {
    pub(crate) acceleration: Option<[f32; 3]>,
    /// A gyroscope reading in radians a second about the guest screen's axes.
    pub(crate) rotation: Option<[f32; 3]>,
    /// A magnetometer reading in microtesla along the guest screen's axes.
    pub(crate) magnetic_field: Option<[f32; 3]>,
    /// The same field with the device's own magnetism taken out, for headings.
    pub(crate) calibrated_field: Option<[f32; 3]>,
    /// A UIDeviceOrientation, or 0 before the host knows.
    pub(crate) orientation: u32,
    /// The host's battery, once the host has reported it.
    pub(crate) battery: Option<HostBattery>,
}

#[derive(Default)]
pub struct TouchInbox {
    touches: Mutex<VecDeque<HostTouch>>,
    arrived: Condvar,
    motion: Mutex<(HostMotion, Wanted)>,
}

/// How often the guest in front wants each sensor read, if at all.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Wanted {
    pub(crate) accelerometer: Option<Duration>,
    pub(crate) gyro: Option<Duration>,
    pub(crate) magnetometer: Option<Duration>,
    /// Headings from Core Location, which want the calibrated field.
    pub(crate) heading: Option<Duration>,
    /// Whether the guest in front turned off its idle timer.
    pub(crate) screen_on: bool,
}

impl TouchInbox {
    /// `age` is how long ago the host sampled the finger. `finger` is the host's id for it.
    pub fn post(&self, finger: u32, phase: TouchPhase, x: f32, y: f32, age: Duration) {
        let now = Instant::now();
        let touch = HostTouch { finger, phase, x, y, time: now.checked_sub(age).unwrap_or(now) };
        let mut touches = self.lock();
        match touches.iter_mut().rev().find(|last| last.finger == finger) {
            // The guest only needs the finger's latest position.
            Some(last) if phase == TouchPhase::Move && last.phase == phase => *last = touch,
            _ => touches.push_back(touch),
        }
        drop(touches);
        self.arrived.notify_one();
    }

    /// An accelerometer reading in g along the guest screen's axes (see `Process::set_acceleration`).
    pub fn post_acceleration(&self, acceleration: [f32; 3]) {
        self.motion_lock().0.acceleration = Some(acceleration);
    }

    /// A gyroscope reading in radians a second about the guest screen's axes: x to the right,
    /// y to the top and z out of the screen, counterclockwise positive, as iOS reports it.
    pub fn post_rotation(&self, rotation: [f32; 3]) {
        self.motion_lock().0.rotation = Some(rotation);
    }

    /// A magnetometer reading in microtesla along the guest screen's axes, as iOS reports it.
    pub fn post_magnetic_field(&self, field: [f32; 3]) {
        self.motion_lock().0.magnetic_field = Some(field);
    }

    /// A magnetometer reading in microtesla along the guest screen's axes, with the device's own
    /// magnetism taken out, as a compass needs it. Headings fall back to the raw reading.
    pub fn post_calibrated_magnetic_field(&self, field: [f32; 3]) {
        self.motion_lock().0.calibrated_field = Some(field);
    }

    /// The device's orientation as a UIDeviceOrientation, relative to the guest screen. A change
    /// wakes the guest, which tells the app at once.
    pub fn post_orientation(&self, orientation: u32) {
        let mut motion = self.motion_lock();
        if motion.0.orientation == orientation {
            return;
        }
        motion.0.orientation = orientation;
        drop(motion);
        let _touches = self.lock();
        self.arrived.notify_one();
    }

    /// The host's battery level and power source. A change wakes the guest, which updates the
    /// status bar at once.
    pub fn post_battery(&self, battery: HostBattery) {
        let mut motion = self.motion_lock();
        if motion.0.battery == Some(battery) {
            return;
        }
        motion.0.battery = Some(battery);
        drop(motion);
        let _touches = self.lock();
        self.arrived.notify_one();
    }

    /// How often the guest in front wants accelerometer readings, so the host runs the sensor
    /// only while one is listening.
    pub fn accelerometer_interval(&self) -> Option<Duration> {
        self.motion_lock().1.accelerometer
    }

    /// How often the guest in front wants gyroscope readings, if at all.
    pub fn gyro_interval(&self) -> Option<Duration> {
        self.motion_lock().1.gyro
    }

    /// How often the guest in front wants magnetometer readings, if at all.
    pub fn magnetometer_interval(&self) -> Option<Duration> {
        self.motion_lock().1.magnetometer
    }

    /// How often the guest in front wants headings, for which the host can post the calibrated
    /// field, if at all.
    pub fn heading_interval(&self) -> Option<Duration> {
        self.motion_lock().1.heading
    }

    /// Whether the guest in front turned off its idle timer, so the host keeps its screen on.
    pub fn wants_screen_on(&self) -> bool {
        self.motion_lock().1.screen_on
    }

    /// Takes the latest motion and records how often the guest wants readings.
    pub(crate) fn exchange_motion(&self, wanted: Wanted) -> HostMotion {
        let mut motion = self.motion_lock();
        motion.1 = wanted;
        motion.0
    }

    fn motion_lock(&self) -> MutexGuard<'_, (HostMotion, Wanted)> {
        self.motion.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn take(&self) -> VecDeque<HostTouch> {
        std::mem::take(&mut *self.lock())
    }

    /// Sleeps until the timeout or the next touch, whichever is first.
    pub(crate) fn wait(&self, timeout: Duration) {
        let touches = self.lock();
        if touches.is_empty() {
            drop(self.arrived.wait_timeout(touches, timeout));
        }
    }

    fn lock(&self) -> MutexGuard<'_, VecDeque<HostTouch>> {
        self.touches.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn consecutive_moves_keep_the_latest_position_and_every_press_and_release() {
        let inbox = TouchInbox::default();
        for (phase, x) in [
            (TouchPhase::Down, 1.0), (TouchPhase::Move, 2.0), (TouchPhase::Move, 3.5),
            (TouchPhase::Up, 4.0), (TouchPhase::Down, 5.0), (TouchPhase::Move, 6.0),
        ] {
            inbox.post(0, phase, x, 10.0, Duration::ZERO);
        }
        let taken: Vec<_> = inbox.take().into_iter().map(|touch| (touch.phase as u32, touch.x)).collect();
        assert_eq!(taken, [(1, 1.0), (2, 3.5), (6, 4.0), (1, 5.0), (2, 6.0)]);
        assert!(inbox.take().is_empty());
    }

    #[test]
    fn each_finger_keeps_its_own_latest_position() {
        let inbox = TouchInbox::default();
        inbox.post(1, TouchPhase::Move, 1.0, 10.0, Duration::ZERO);
        inbox.post(2, TouchPhase::Move, 2.0, 10.0, Duration::ZERO);
        inbox.post(1, TouchPhase::Move, 3.0, 10.0, Duration::ZERO);
        let taken: Vec<_> = inbox.take().into_iter().map(|touch| (touch.finger, touch.x)).collect();
        assert_eq!(taken, [(1, 3.0), (2, 2.0)]);
    }

    #[test]
    fn a_touch_wakes_an_idle_guest() {
        let inbox = Arc::new(TouchInbox::default());
        let host = Arc::clone(&inbox);
        let start = Instant::now();
        let poster = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            host.post(0, TouchPhase::Down, 1.0, 1.0, Duration::ZERO);
        });
        while inbox.take().is_empty() {
            inbox.wait(Duration::from_secs(10));
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        poster.join().unwrap();
    }
}
