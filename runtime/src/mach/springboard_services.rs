//! The part of SpringBoard's `com.apple.springboard.services` an app uses to ask for the device's
//! motion. On a phone, UIKit's UIAccelerometer and UIDevice ask SpringBoard to send the frontmost
//! app GraphicsServices events with the accelerometer's readings and the device's orientation.
//! Each app here has its own namespace without SpringBoard, so the runtime answers in its place
//! and the app's input sends the events (`Input::deliver_motion`).
//!
//! `-[UIApplication setIdleTimerDisabled:]` keeps its flag and sends SpringBoard
//! SBSetApplicationIdleTimerDisabled; MediaPlayer's video views use the ...ForReason variant.
//! SpringBoard then keeps the screen on while that app is in front. The runtime keeps the app's
//! wish here and the host keeps its own screen on while the app is in front (`Process::wants_screen_on`).

use super::{Mach, HEADER_SIZE, NDR, SEND_INVALID_DATA, SEND_INVALID_DEST};
use crate::macho::word;
use std::collections::BTreeSet;
use std::time::Duration;

const SERVICE: &[u8] = b"com.apple.springboard.services";
/// SBSetAccelerometerDeviceOrientationChangedEventsEnabled(port, enabled).
const ORIENTATION_EVENTS: u32 = 2_000_043;
/// SBSetAccelerometerRawEventsInterval(port, seconds); zero stops the readings.
const ACCELEROMETER_INTERVAL: u32 = 2_000_044;
/// SBSetApplicationIdleTimerDisabled(port, disabled), from UIApplication.
const IDLE_TIMER_DISABLED: u32 = 2_000_081;
/// SBSetApplicationIdleTimerDisabledForReason(port, disabled, reason), from MediaPlayer.
const IDLE_TIMER_DISABLED_FOR_REASON: u32 = 2_000_082;
/// UIAccelerometer allows 10 to 100 readings a second.
const FASTEST: Duration = Duration::from_millis(10);
const SLOWEST: Duration = Duration::from_secs(1);

pub(super) struct SpringBoardServices {
    port: u32,
    accelerometer: Option<Duration>,
    orientation_events: bool,
    idle_timer_disabled: bool,
    /// The reasons given with SBSetApplicationIdleTimerDisabledForReason that still hold.
    idle_timer_reasons: BTreeSet<Vec<u8>>,
}

impl SpringBoardServices {
    pub(super) fn owns(&self, port: u32) -> bool {
        port == self.port
    }
}

impl Mach {
    pub(crate) fn install_springboard_services(&mut self) -> Option<()> {
        if self.services.contains_key(SERVICE) {
            return Some(());
        }
        let port = self.allocate_name()?;
        self.services.insert(SERVICE.to_vec(), port);
        self.springboard_services = Some(SpringBoardServices {
            port,
            accelerometer: None,
            orientation_events: false,
            idle_timer_disabled: false,
            idle_timer_reasons: BTreeSet::new(),
        });
        Some(())
    }

    /// How often the app wants the accelerometer's readings, if at all.
    pub(crate) fn accelerometer_interval(&self) -> Option<Duration> {
        self.springboard_services.as_ref()?.accelerometer
    }

    pub(crate) fn wants_orientation_events(&self) -> bool {
        self.springboard_services.as_ref().is_some_and(|services| services.orientation_events)
    }

    /// Whether the app turned off the idle timer, so the screen should stay on while it is in front.
    pub(crate) fn idle_timer_disabled(&self) -> bool {
        self.springboard_services
            .as_ref()
            .is_some_and(|services| services.idle_timer_disabled || !services.idle_timer_reasons.is_empty())
    }

    /// The requests are one-way; anything else fails as it would without SpringBoard.
    pub(super) fn springboard_services_message(&mut self, destination: u32, request: &[u8]) -> Result<(), u32> {
        if !self.send_rights.contains_key(&destination) {
            return Err(SEND_INVALID_DEST);
        }
        let body = &request[HEADER_SIZE..];
        if word(request, 0) != 0x13 || word(request, 12) != 0 || body.len() < 8 || body[..8] != NDR {
            return Err(SEND_INVALID_DATA);
        }
        let services = self.springboard_services.as_mut().unwrap();
        match (word(request, 20), body.len()) {
            (ORIENTATION_EVENTS, 12) => services.orientation_events = word(body, 8) != 0,
            (ACCELEROMETER_INTERVAL, 16) => {
                let seconds = f64::from_le_bytes(body[8..16].try_into().unwrap());
                services.accelerometer = (seconds > 0.0 && seconds.is_finite())
                    .then(|| Duration::from_secs_f64(seconds).clamp(FASTEST, SLOWEST));
            }
            // The Boolean is one byte; MIG leaves the rest of its word as it found it.
            (IDLE_TIMER_DISABLED, 12) => services.idle_timer_disabled = body[8] != 0,
            (IDLE_TIMER_DISABLED_FOR_REASON, length) if length >= 20 => {
                // The reason is a MIG string: offset, count with the terminating zero, then the bytes.
                let count = word(body, 16) as usize;
                let reason = body.get(20..20 + count).ok_or(SEND_INVALID_DATA)?;
                let reason = reason.split(|&byte| byte == 0).next().unwrap_or_default().to_vec();
                if body[8] != 0 {
                    services.idle_timer_reasons.insert(reason);
                } else {
                    services.idle_timer_reasons.remove(&reason);
                }
            }
            _ => return Err(SEND_INVALID_DATA),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: u32, body: &[u8], port: u32) -> Vec<u8> {
        let mut message: Vec<u8> = [0x13, (HEADER_SIZE + 8 + body.len()) as u32, port, 0, 0, id]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        message.extend(NDR);
        message.extend(body);
        message
    }

    #[test]
    fn an_app_turns_the_accelerometer_and_orientation_events_on_and_off() {
        let mut mach = Mach::new(true);
        mach.install_springboard_services().unwrap();
        let port = mach.springboard_services.as_ref().unwrap().port;
        mach.issue_send(port);
        assert_eq!(mach.accelerometer_interval(), None);
        let interval = |seconds: f64| message(ACCELEROMETER_INTERVAL, &seconds.to_le_bytes(), port);
        mach.springboard_services_message(port, &interval(1.0 / 60.0)).unwrap();
        assert_eq!(mach.accelerometer_interval(), Some(Duration::from_secs_f64(1.0 / 60.0)));
        mach.springboard_services_message(port, &interval(0.001)).unwrap();
        assert_eq!(mach.accelerometer_interval(), Some(FASTEST));
        mach.springboard_services_message(port, &interval(0.0)).unwrap();
        assert_eq!(mach.accelerometer_interval(), None);
        mach.springboard_services_message(port, &message(ORIENTATION_EVENTS, &1u32.to_le_bytes(), port)).unwrap();
        assert!(mach.wants_orientation_events());
        // Other SpringBoard requests fail as they did without the service.
        assert_eq!(mach.springboard_services_message(port, &message(2_000_000, &[], port)), Err(SEND_INVALID_DATA));
    }

    #[test]
    fn an_app_turns_the_idle_timer_off_and_on_again() {
        let mut mach = Mach::new(true);
        mach.install_springboard_services().unwrap();
        let port = mach.springboard_services.as_ref().unwrap().port;
        mach.issue_send(port);
        assert!(!mach.idle_timer_disabled());
        // UIKit's Boolean is a byte; the rest of its word is whatever was on the stack.
        let disabled = |value: u8| message(IDLE_TIMER_DISABLED, &[value, 0xef, 0xb2, 0xf5], port);
        mach.springboard_services_message(port, &disabled(1)).unwrap();
        assert!(mach.idle_timer_disabled());
        mach.springboard_services_message(port, &disabled(0)).unwrap();
        assert!(!mach.idle_timer_disabled());

        let for_reason = |value: u8, reason: &[u8]| {
            let mut body = vec![value, 0, 0, 0, 0, 0, 0, 0];
            body.extend((reason.len() as u32 + 1).to_le_bytes());
            body.extend(reason);
            body.push(0);
            body.resize(body.len().next_multiple_of(4), 0);
            message(IDLE_TIMER_DISABLED_FOR_REASON, &body, port)
        };
        mach.springboard_services_message(port, &for_reason(1, b"video")).unwrap();
        mach.springboard_services_message(port, &disabled(1)).unwrap();
        mach.springboard_services_message(port, &disabled(0)).unwrap();
        // The video still holds the screen on.
        assert!(mach.idle_timer_disabled());
        mach.springboard_services_message(port, &for_reason(0, b"video")).unwrap();
        assert!(!mach.idle_timer_disabled());
    }
}
