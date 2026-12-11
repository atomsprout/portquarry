use super::{Mach, HEADER_SIZE, NDR};
use crate::battery::{BatteryState, HostBattery};
use crate::vm::Vm;
use pqcpu::mem::Memory;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SERVICE: &[u8] = b"com.apple.UIKit.statusbarserver";

/// The MIG message carrying a status bar record, both from SpringBoard to the server and
/// from the server to every app.
pub(super) const POST_DATA: u32 = 33001;
/// UIStatusBarData's time string is a 64-byte C string.
const CLOCK_LENGTH: usize = 64;

/// The time string SpringBoard last posted to its status bar server. SpringBoard formats it
/// the way iOS 6 does, for the region format and the 24-Hour Time setting, and posts it again
/// whenever the minute, the locale or the setting changes. The status bar this runtime draws
/// for apps shows the same string, so both clocks always agree.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Clock {
    text: Vec<u8>,
    /// The wall-clock minute the string was posted in.
    minute: u64,
}

#[derive(Default)]
pub(super) struct StatusBar {
    port: Option<u32>,
    deadline: Option<Instant>,
}

impl Mach {
    pub(crate) fn enable_status_bar(&mut self) {
        self.status_bar = Some(StatusBar::default());
    }

    /// Shows the host's battery: the status bar this runtime serves changes at once, and
    /// SpringBoard, which reads the battery through IOKit, is told it changed.
    pub(crate) fn set_battery(&mut self, battery: HostBattery, memory: &mut Memory, vm: &mut Vm) {
        if self.battery == battery {
            return;
        }
        self.battery = battery;
        self.notify_battery_changed();
        if let Some(bar) = self.status_bar.as_mut().filter(|bar| bar.port.is_some()) {
            bar.deadline = Some(Instant::now());
            self.refresh_status_bar(memory, vm);
        }
    }

    /// Draws the status bar this runtime serves again at once.
    pub(super) fn status_bar_changed(&mut self) {
        if let Some(bar) = self.status_bar.as_mut().filter(|bar| bar.port.is_some()) {
            bar.deadline = Some(Instant::now());
        }
    }

    pub(crate) fn status_bar_deadline(&self) -> Option<Instant> {
        self.status_bar.as_ref()?.deadline
    }

    pub(crate) fn refresh_status_bar(&mut self, memory: &mut Memory, vm: &mut Vm) {
        let now = Instant::now();
        let Some(bar) = self
            .status_bar
            .as_ref()
            .filter(|bar| bar.deadline.is_some_and(|deadline| deadline <= now))
        else {
            return;
        };
        if let Some(port) = bar
            .port
            .filter(|port| Some(port) == self.services.get(SERVICE))
        {
            if self
                .replies
                .get(&port)
                .is_some_and(|queue| queue.messages.len() < queue.queue_limit)
                && self.publish_status_bar(port, memory, vm)
            {
                return;
            }
        } else {
            self.status_bar = Some(StatusBar::default());
            return;
        }
        self.status_bar.as_mut().unwrap().deadline = Some(now + Duration::from_millis(250));
    }

    /// Remembers the time string of a record SpringBoard posted to its own status bar server.
    pub(super) fn note_status_bar_post(&mut self, bytes: &[u8]) {
        let offset = match bytes.len() {
            1964 => 0x18,
            2064 => 0x17,
            _ => return,
        };
        let field = &bytes[offset..offset + CLOCK_LENGTH];
        let text = &field[..field.iter().position(|&byte| byte == 0).unwrap_or(0)];
        if bytes[0] != 0 && !text.is_empty() {
            self.clock = Clock {
                text: text.to_vec(),
                minute: wall_clock().as_secs() / 60,
            };
        }
    }

    pub(crate) fn status_clock(&self) -> &Clock {
        &self.clock
    }

    /// Shows SpringBoard's time string in the status bar this runtime serves to an app.
    pub(crate) fn set_status_clock(&mut self, clock: &Clock) {
        if clock.text.is_empty() || self.clock == *clock {
            return;
        }
        let changed = self.clock.text != clock.text;
        self.clock = clock.clone();
        if let Some(bar) = self.status_bar.as_mut().filter(|bar| bar.port.is_some() && changed) {
            bar.deadline = Some(Instant::now());
        }
    }

    pub(super) fn seed_status_bar(&mut self, port: u32, memory: &mut Memory, vm: &mut Vm) {
        if self
            .status_bar
            .as_ref()
            .is_some_and(|bar| bar.port != Some(port))
            && self.services.get(SERVICE) == Some(&port)
            && self.replies[&port].messages.len() + 1 < self.replies[&port].queue_limit
        {
            self.publish_status_bar(port, memory, vm);
        }
    }

    fn publish_status_bar(&mut self, port: u32, memory: &mut Memory, vm: &mut Vm) -> bool {
        let wall = wall_clock();
        let clock = clock_text(&self.clock, wall.as_secs());
        let record = record(self.wide_context, &clock, self.battery, self.wifi_online());
        let length = record.len() as u32;
        let Ok(address) = vm.allocate(memory, length, 3) else {
            return false;
        };
        if !memory.write_raw(address, &record) {
            let _ = vm.deallocate(memory, address, length);
            return false;
        }
        let size = HEADER_SIZE as u32 + 32;
        let mut message: Vec<_> = [0x80001100u32, size, 0, port, 0, 33001, 1, address, length]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        message.extend([1, 1, 0, 1]); // UIKit takes ownership of this out-of-line allocation.
        message.extend(NDR);
        message.extend(length.to_le_bytes());
        message.extend([0; 4]);
        self.enqueue_guest(port, message);
        *self.status_bar.as_mut().unwrap() = StatusBar {
            port: Some(port),
            deadline: Instant::now().checked_add(
                Duration::from_secs(60) - Duration::new(wall.as_secs() % 60, wall.subsec_nanos()),
            ),
        };
        true
    }
}

/// UIStatusBarComposedData's item for the battery percentage, next to the battery item (6).
const BATTERY_PERCENT_ITEM: usize = 7;

fn wall_clock() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// SpringBoard's time string while it is current. It may lag a minute behind, while
/// SpringBoard's own minute timer has yet to fire; an older one means SpringBoard has stopped
/// posting, or there is none, as for an app run on its own. Then the clock shows the time the
/// way the default United States region format does.
fn clock_text(clock: &Clock, seconds: u64) -> Vec<u8> {
    let minute = seconds / 60;
    if !clock.text.is_empty() && (clock.minute == minute || clock.minute + 1 == minute) {
        return clock.text.clone();
    }
    let seconds = seconds as libc::time_t;
    let mut local = std::mem::MaybeUninit::<libc::tm>::uninit();
    if unsafe { libc::localtime_r(&seconds, local.as_mut_ptr()) }.is_null() {
        return Vec::new();
    }
    let local = unsafe { local.assume_init() };
    let hour = (local.tm_hour + 11) % 12 + 1;
    let half = if local.tm_hour < 12 { "AM" } else { "PM" };
    format!("{hour}:{:02} {half}", local.tm_min).into_bytes()
}

/// UIStatusBarComposedData's item for the data network: Wi-Fi bars, or a cellular network type.
const DATA_NETWORK_ITEM: usize = 5;
/// The data network type for Wi-Fi, and the most Wi-Fi bars.
const WIFI_NETWORK: u32 = 5;
const WIFI_BARS: u32 = 3;

fn record(wide: bool, clock: &[u8], battery: HostBattery, wifi: bool) -> Vec<u8> {
    let (size, clock_offset, battery_offset) = if wide {
        (1964, 0x18, 0x600)
    } else {
        (2064, 0x17, 0x664)
    };
    let mut data = vec![0; size];
    if !clock.is_empty() {
        let clock = &clock[..clock.len().min(CLOCK_LENGTH - 1)];
        data[0] = 1;
        data[clock_offset..clock_offset + clock.len()].copy_from_slice(clock);
    }
    data[6] = 1;
    data[BATTERY_PERCENT_ITEM] = 1;
    if wifi {
        // The Wi-Fi signal's bars and the data network type come right before the battery.
        data[DATA_NETWORK_ITEM] = 1;
        data[battery_offset - 8..battery_offset - 4].copy_from_slice(&WIFI_BARS.to_le_bytes());
        data[battery_offset - 4..battery_offset].copy_from_slice(&WIFI_NETWORK.to_le_bytes());
    }
    // The capacity, the state (unplugged, charging or charged) and the percentage shown beside it.
    let state = match battery.state {
        BatteryState::Unplugged => 0u32,
        BatteryState::Charging => 1,
        BatteryState::Full => 2,
    };
    data[battery_offset..battery_offset + 4].copy_from_slice(&u32::from(battery.level).to_le_bytes());
    data[battery_offset + 4..battery_offset + 8].copy_from_slice(&state.to_le_bytes());
    let percent = format!("{}%", battery.level);
    data[battery_offset + 8..battery_offset + 8 + percent.len()].copy_from_slice(percent.as_bytes());
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apps_show_the_time_string_springboard_posted() {
        let mut springboard = Mach::new(true);
        let mut posted = vec![0; 1964];
        posted[0] = 1;
        posted[0x18..0x18 + 10].copy_from_slice("下午1:52".as_bytes());
        springboard.note_status_bar_post(&posted);
        let mut app = Mach::new(false);
        app.set_status_clock(springboard.status_clock());

        let now = wall_clock().as_secs();
        let clock = clock_text(&app.clock, now);
        assert_eq!(clock, "下午1:52".as_bytes());
        // Until SpringBoard's own minute timer posts the next minute.
        assert_eq!(clock_text(&app.clock, now + 60), clock);
        let record = record(false, &clock, HostBattery::default(), false);
        assert_eq!(&record[0x17..0x17 + 11], "下午1:52\0".as_bytes());
    }

    #[test]
    fn without_springboard_the_clock_has_am_or_pm() {
        let now = wall_clock().as_secs();
        let clock = clock_text(&Clock::default(), now);
        assert!(clock.ends_with(b" AM") || clock.ends_with(b" PM"));
        let stale = Clock {
            text: b"13:52".to_vec(),
            minute: now / 60 - 2,
        };
        assert_eq!(clock_text(&stale, now), clock);
    }
}
