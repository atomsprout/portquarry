//! The location daemon (`locationd`) Core Location talks to, enough for headings.
//!
//! `CLLocationManager` opens an XPC connection to `com.apple.locationd.registration` and sends
//! one-way dictionaries: `kCLConnectionMessageNameKey` names the message and
//! `kCLConnectionMessageInfoKey` holds a binary property list with its arguments. A client
//! starts headings with `kCLConnectionMessageHeading`, whose info has
//! `kCLConnectionMessageSubscribeKey` and `kCLConnectionMessageHeadingFilterKey` in degrees.
//! The daemon answers with messages of the same name whose info carries
//! `kCLConnectionMessageHeadingDataKey`: Core Location's 84-byte heading record of ten doubles
//! (x, y, z, magnetic heading, true heading, accuracy, timestamp, temperature, magnitude,
//! inclination) and an integer calibration level. A negative accuracy makes Core Location ask
//! for calibration, so the daemon only reports a heading when it has the field.
//!
//! The heading comes from the host's magnetometer and accelerometer, and the host runs the
//! magnetometer only while some client wants headings. Locations aren't offered.

use super::{xpc, Mach, HEADER_SIZE, SEND_INVALID_DATA, SEND_INVALID_DEST, SEND_TIMED_OUT};
use crate::macho::word;
use std::collections::HashMap;
use std::io::Cursor;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SERVICE: &[u8] = b"com.apple.locationd.registration";
const NAME: &[u8] = b"kCLConnectionMessageNameKey";
const INFO: &[u8] = b"kCLConnectionMessageInfoKey";
const HEADING: &[u8] = b"kCLConnectionMessageHeading";
const SUBSCRIBE: &str = "kCLConnectionMessageSubscribeKey";
const HEADING_FILTER: &str = "kCLConnectionMessageHeadingFilterKey";
const HEADING_DATA: &str = "kCLConnectionMessageHeadingDataKey";
const MAX_INFO: usize = 16 * 1024;
/// How often headings are reported, about as often as an iPhone 4 does.
pub(crate) const HEADING_INTERVAL: Duration = Duration::from_millis(50);
/// The accuracy reported, in degrees, for a field the host has measured.
const ACCURACY: f64 = 10.0;
/// Core Location treats a level at or above its threshold, 2 or 4, as calibrated.
const CALIBRATED: i32 = 4;
/// Seconds between 1970 and 2001, where CFAbsoluteTime starts.
const ABSOLUTE_TIME_OFFSET: f64 = 978_307_200.0;

pub(super) struct Locationd {
    service: u32,
    /// Each connection's server port and the client's receive port.
    channels: HashMap<u32, u32>,
    /// Clients wanting headings, by receive port.
    headings: HashMap<u32, Subscription>,
    last: Option<Instant>,
    fed: bool,
}

struct Subscription {
    /// The change in degrees worth reporting; none reports every reading.
    filter: Option<f64>,
    reported: Option<f64>,
}

impl Locationd {
    pub(super) fn owns(&self, port: u32) -> bool {
        port == self.service || self.channels.contains_key(&port)
    }

    pub(super) fn remove_port(&mut self, port: u32) {
        self.channels.retain(|server, client| *server != port && *client != port);
        let channels = &self.channels;
        self.headings.retain(|client, _| channels.values().any(|open| open == client));
    }
}

impl Mach {
    pub(crate) fn install_locationd(&mut self) -> Option<()> {
        if self.services.contains_key(SERVICE) {
            return Some(());
        }
        let service = self.allocate_name()?;
        self.services.insert(SERVICE.to_vec(), service);
        self.locationd = Some(Locationd {
            service,
            channels: HashMap::new(),
            headings: HashMap::new(),
            last: None,
            fed: false,
        });
        Some(())
    }

    /// How often the host should read the magnetometer for headings, if at all.
    pub(crate) fn heading_interval(&self) -> Option<Duration> {
        self.locationd
            .as_ref()
            .filter(|daemon| !daemon.headings.is_empty())
            .map(|_| HEADING_INTERVAL)
    }

    /// When the next heading is due, so the guest wakes for it.
    pub(crate) fn heading_deadline(&self) -> Option<Instant> {
        let daemon = self.locationd.as_ref().filter(|daemon| daemon.fed && !daemon.headings.is_empty())?;
        Some(daemon.last.map_or_else(Instant::now, |last| last + HEADING_INTERVAL))
    }

    pub(super) fn locationd_message(&mut self, destination: u32, request: &[u8]) -> Result<(), u32> {
        if !self.send_rights.contains_key(&destination) {
            return Err(SEND_INVALID_DEST);
        }
        let (bits, local, id) = (word(request, 0), word(request, 12), word(request, 20));
        let body = &request[HEADER_SIZE..];
        let daemon = self.locationd.as_ref().ok_or(SEND_INVALID_DEST)?;
        if destination == daemon.service {
            if (bits, local, id) != (0x80000013, 0, xpc::CONNECT) {
                return Err(SEND_INVALID_DATA);
            }
            let (server, client) = self.open_xpc_channel(body)?;
            self.locationd.as_mut().unwrap().channels.insert(server, client);
            return Ok(());
        }
        let wants_reply = match (bits, local) {
            (0x13, 0) => false,
            (0x1513, port) if port != 0 => true,
            _ => return Err(SEND_INVALID_DATA),
        };
        if id != xpc::MESSAGE {
            return Err(SEND_INVALID_DATA);
        }
        let client = daemon.channels[&destination];
        let fields = xpc::Dictionary::from_message(body)?.fields();
        let name = xpc::text(fields.get(NAME).ok_or(SEND_INVALID_DATA)?)?;
        if wants_reply {
            // Nothing this daemon serves has an answer, so a request gets an empty one.
            let port = self.replies.get(&local).ok_or(SEND_INVALID_DATA)?;
            if port.messages.len() >= port.queue_limit {
                return Err(SEND_TIMED_OUT);
            }
            let reply = message(name, plist::Dictionary::new());
            self.enqueue_guest(local, xpc::packet(local, xpc::REPLY, 18, false, &reply));
        }
        if name == HEADING {
            let info = property_list(fields.get(INFO).ok_or(SEND_INVALID_DATA)?)?;
            let subscribe = info.get(SUBSCRIBE).and_then(plist::Value::as_boolean).ok_or(SEND_INVALID_DATA)?;
            let daemon = self.locationd.as_mut().unwrap();
            if subscribe {
                // kCLHeadingFilterNone is -1.
                let filter = info
                    .get(HEADING_FILTER)
                    .and_then(|value| value.as_real().or_else(|| value.as_signed_integer().map(|n| n as f64)))
                    .filter(|filter| filter.is_finite() && *filter > 0.0);
                daemon.headings.insert(client, Subscription { filter, reported: None });
            } else {
                daemon.headings.remove(&client);
            }
        }
        Ok(())
    }

    /// Reports the heading from the host's latest readings to each client that wants it.
    pub(crate) fn deliver_heading(&mut self, now: Instant, acceleration: Option<[f32; 3]>, field: Option<[f32; 3]>) {
        let Some(daemon) = self.locationd.as_mut() else {
            return;
        };
        daemon.fed = field.is_some();
        let Some(field) = field.filter(|_| !daemon.headings.is_empty()) else {
            return;
        };
        if daemon.last.is_some_and(|last| now < last + HEADING_INTERVAL) {
            return;
        }
        daemon.last = Some(now);
        let Some(reading) = Reading::new(field, acceleration) else {
            return;
        };
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |time| time.as_secs_f64() - ABSOLUTE_TIME_OFFSET);
        let message = heading_message(&reading.record(timestamp));
        let mut due = Vec::new();
        for (&client, subscription) in &daemon.headings {
            let moved = match (subscription.filter, subscription.reported) {
                (Some(filter), Some(reported)) => angle_between(reported, reading.heading) >= filter,
                _ => true,
            };
            // A client still busy with the last heading skips this one rather than fall behind.
            if moved && self.replies.get(&client).is_some_and(|port| port.messages.is_empty()) {
                due.push(client);
            }
        }
        for client in due {
            self.locationd.as_mut().unwrap().headings.get_mut(&client).unwrap().reported = Some(reading.heading);
            self.enqueue_guest(client, xpc::packet(client, xpc::MESSAGE, 17, false, &message));
        }
    }
}

/// A heading worked out from one magnetometer reading.
#[derive(Debug)]
pub(crate) struct Reading {
    field: [f64; 3],
    /// Degrees clockwise from magnetic north, 0 up to 360.
    pub(crate) heading: f64,
    /// Degrees the field points below the horizon.
    inclination: f64,
}

impl Reading {
    /// `field` is in microtesla and `acceleration` in g, both along the guest screen's axes:
    /// x to the right, y to the top and z out of the screen. The heading is where the top of
    /// the device points, or the back of it when it's held upright. Without the accelerometer,
    /// the device is taken to lie face up.
    pub(crate) fn new(field: [f32; 3], acceleration: Option<[f32; 3]>) -> Option<Self> {
        let field = field.map(f64::from);
        // The accelerometer reads gravity's pull as the direction down.
        let down = acceleration
            .map(|axes| axes.map(f64::from))
            .and_then(normalized)
            .unwrap_or([0.0, 0.0, -1.0]);
        let magnitude = length(field);
        // East is across down and the field, and north across east and down.
        let east = normalized(cross(down, field))?;
        let north = cross(east, down);
        let top = [east[1], north[1]];
        let back = [-east[2], -north[2]];
        // Held upright, the top points down or up, so use the back as a compass would.
        let [e, n] = if top[0].hypot(top[1]) >= 0.5 { top } else { back };
        let heading = e.atan2(n).to_degrees().rem_euclid(360.0);
        let inclination = (dot(field, down) / magnitude).clamp(-1.0, 1.0).asin().to_degrees();
        Some(Self { field, heading: if heading >= 360.0 { 0.0 } else { heading }, inclination })
    }

    /// Core Location's heading record. With no location, true north is taken as magnetic north.
    fn record(&self, timestamp: f64) -> Vec<u8> {
        let [x, y, z] = self.field;
        let values = [x, y, z, self.heading, self.heading, ACCURACY, timestamp, 0.0, length(self.field), self.inclination];
        let mut record: Vec<u8> = values.iter().flat_map(|value| value.to_le_bytes()).collect();
        record.extend(CALIBRATED.to_le_bytes());
        record
    }
}

fn heading_message(record: &[u8]) -> Vec<u8> {
    let mut info = plist::Dictionary::new();
    info.insert(HEADING_DATA.to_owned(), plist::Value::Data(record.to_vec()));
    message(HEADING, info)
}

fn message(name: &[u8], info: plist::Dictionary) -> Vec<u8> {
    let mut bytes = Vec::new();
    plist::Value::Dictionary(info)
        .to_writer_binary(&mut bytes)
        .expect("a small dictionary always encodes");
    xpc::message(&[(NAME, &xpc::string(name)), (INFO, &xpc::data(&bytes))])
}

fn property_list(cell: &[u8]) -> Result<plist::Dictionary, u32> {
    if cell.len() < 8 || word(cell, 0) != xpc::DATA {
        return Err(SEND_INVALID_DATA);
    }
    let bytes = cell
        .get(8..8 + word(cell, 4) as usize)
        .filter(|bytes| bytes.len() <= MAX_INFO)
        .ok_or(SEND_INVALID_DATA)?;
    plist::Value::from_reader(Cursor::new(bytes))
        .ok()
        .and_then(plist::Value::into_dictionary)
        .ok_or(SEND_INVALID_DATA)
}

/// The smaller angle in degrees between two headings.
fn angle_between(a: f64, b: f64) -> f64 {
    let difference = (a - b).rem_euclid(360.0);
    difference.min(360.0 - difference)
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

fn normalized(a: [f64; 3]) -> Option<[f64; 3]> {
    let length = length(a);
    (length.is_finite() && length > 1e-6).then(|| a.map(|axis| axis / length))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FACE_UP: Option<[f32; 3]> = Some([0.0, 0.0, -1.0]);

    fn heading(field: [f32; 3], acceleration: Option<[f32; 3]>) -> f64 {
        Reading::new(field, acceleration).unwrap().heading
    }

    fn close(actual: f64, expected: f64) {
        assert!(angle_between(actual, expected) < 0.01, "{actual} is not {expected}");
    }

    #[test]
    fn a_device_lying_face_up_points_its_top() {
        // Northern field: 20 µT north and 40 µT down.
        close(heading([0.0, 20.0, -40.0], FACE_UP), 0.0);
        close(heading([-20.0, 0.0, -40.0], FACE_UP), 90.0);
        close(heading([0.0, -20.0, -40.0], FACE_UP), 180.0);
        close(heading([20.0, 0.0, -40.0], FACE_UP), 270.0);
        close(heading([-20.0, 20.0, -40.0], FACE_UP), 45.0);
        // Without the accelerometer the device is taken to lie face up.
        close(heading([-20.0, 0.0, -40.0], None), 90.0);
    }

    #[test]
    fn tilting_the_device_keeps_the_heading() {
        // The top facing east, tipped 30° toward the user about the x axis.
        let (sin, cos) = 30f32.to_radians().sin_cos();
        let rotate = |[x, y, z]: [f32; 3]| [x, y * cos + z * sin, -y * sin + z * cos];
        let field = rotate([-20.0, 0.0, -40.0]);
        let down = rotate([0.0, 0.0, -1.0]);
        close(heading(field, Some(down)), 90.0);
        // Rolled 40° about the y axis as well, facing north.
        let (sin, cos) = 40f32.to_radians().sin_cos();
        let roll = |[x, y, z]: [f32; 3]| [x * cos - z * sin, y, x * sin + z * cos];
        close(heading(roll([0.0, 20.0, -40.0]), Some(roll([0.0, 0.0, -1.0]))), 0.0);
    }

    #[test]
    fn a_device_held_upright_points_its_back() {
        // Upright in portrait, the back faces north: down is -y and north is -z.
        close(heading([0.0, -40.0, -20.0], Some([0.0, -1.0, 0.0])), 0.0);
        // Turned to face west, north is to the right.
        close(heading([20.0, -40.0, 0.0], Some([0.0, -1.0, 0.0])), 270.0);
    }

    #[test]
    fn a_field_along_gravity_has_no_heading() {
        assert!(Reading::new([0.0, 0.0, -40.0], FACE_UP).is_none());
        assert!(Reading::new([0.0, 0.0, 0.0], FACE_UP).is_none());
    }

    #[test]
    fn the_record_is_core_locations_heading() {
        let reading = Reading::new([-20.0, 0.0, -40.0], FACE_UP).unwrap();
        let record = reading.record(1.5);
        assert_eq!(record.len(), 84);
        let value = |index: usize| f64::from_le_bytes(record[index * 8..index * 8 + 8].try_into().unwrap());
        assert_eq!([value(0), value(1), value(2)], [-20.0, 0.0, -40.0]);
        close(value(3), 90.0);
        close(value(4), 90.0);
        assert!(value(5) >= 0.0);
        assert_eq!(value(6), 1.5);
        assert!((value(8) - 2000f64.sqrt()).abs() < 1e-9);
        assert!((value(9) - (40.0 / 2000f64.sqrt()).asin().to_degrees()).abs() < 1e-9);
        assert_eq!(i32::from_le_bytes(record[80..].try_into().unwrap()), CALIBRATED);
    }

    #[test]
    fn the_filter_compares_across_north() {
        close(angle_between(359.0, 1.0), 2.0);
        close(angle_between(90.0, 270.0), 180.0);
    }
}
