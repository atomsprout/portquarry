use super::{append_port, ool_body, ool_plist, Mach, HEADER_SIZE, NDR, SEND_INVALID_DATA, SEND_TIMED_OUT};
use crate::macho::word;
use crate::vm::Vm;
use plist::{Dictionary, Value};
use pqcpu::mem::Memory;
use std::collections::{BTreeMap, BTreeSet};

const SERVICE: &[u8] = b"com.apple.SystemConfiguration.configd";
const OPEN: u32 = 20000;
const CLOSE: u32 = 20001;
const GET: u32 = 20010;
const GET_MULTIPLE: u32 = 20018;
const NOTIFY_CHANGES: u32 = 20020;
const NOTIFY_VIA_PORT: u32 = 20021;
const NOTIFY_CANCEL: u32 = 20024;
const NOTIFY_SET: u32 = 20025;
/// kSCStatusNoKey.
const NO_KEY: u32 = 1004;

/// The service the virtual Wi-Fi network stands for, and its addresses. They match the `en0`
/// that `getifaddrs` and routing lookups describe.
const SERVICE_ID: &str = "PortQuarry";
const INTERFACE: &str = "en0";
const ADDRESS: &str = "192.0.2.2";
const ROUTER: &str = "192.0.2.1";
const ROUTER_HARDWARE: &str = "02:50:51:00:00:01";
const GLOBAL_IPV4: &str = "State:/Network/Global/IPv4";
const INTERFACE_IPV4: &str = "State:/Network/Interface/en0/IPv4";
const AIRPORT: &str = "State:/Network/Interface/en0/AirPort";
const SERVICE_IPV4: &str = "State:/Network/Service/PortQuarry/IPv4";
const INTERFACES: &str = "State:/Network/Interface";
/// The keys whose values change when the guest goes on or off line.
const NETWORK_KEYS: [&str; 4] = [GLOBAL_IPV4, INTERFACE_IPV4, AIRPORT, SERVICE_IPV4];

#[derive(Default)]
pub(super) struct Configd {
    server: Option<u32>,
    sessions: BTreeMap<u32, Session>,
    /// Whether the store describes a joined Wi-Fi network with a route, or no network at all.
    online: bool,
}

#[derive(Default)]
struct Session {
    keys: Vec<String>,
    patterns: Vec<String>,
    /// The port and message id SystemConfiguration waits on for changes.
    notify: Option<(u32, u32)>,
    changed: BTreeSet<String>,
    /// A change message is waiting to be read.
    queued: bool,
}

impl Session {
    /// Whether the session watches a key. Some clients pass a pattern as a key, which the
    /// original configd then matched as a pattern too.
    fn watches(&self, key: &str) -> bool {
        self.keys
            .iter()
            .any(|watched| watched == key || watched.contains("[^/]") && pattern_matches(watched, key))
            || self.patterns.iter().any(|pattern| pattern_matches(pattern, key))
    }
}

impl Configd {
    pub(super) fn owns(&self, port: u32) -> bool {
        self.server == Some(port) || self.sessions.contains_key(&port)
    }

    pub(super) fn release(&mut self, port: u32) {
        self.sessions.remove(&port);
    }

    pub(super) fn expects_complex(&self, port: u32, id: u32) -> bool {
        self.server == Some(port) && id == OPEN
            || self.sessions.contains_key(&port)
                && matches!(id, GET | GET_MULTIPLE | NOTIFY_VIA_PORT | NOTIFY_SET)
    }

    /// The store's value for a key, as a phone joined to the virtual Wi-Fi network has it.
    fn value(&self, key: &str) -> Option<Value> {
        let dictionary = |entries: &[(&str, Value)]| {
            Value::Dictionary(
                entries
                    .iter()
                    .map(|(key, value)| ((*key).to_owned(), value.clone()))
                    .collect::<Dictionary>(),
            )
        };
        let text = |value: &str| Value::String(value.to_owned());
        let list = |value: &str| Value::Array(vec![text(value)]);
        if key == INTERFACES {
            return Some(dictionary(&[(
                "Interfaces",
                Value::Array(vec![text("lo0"), text(INTERFACE)]),
            )]));
        }
        if !self.online {
            return None;
        }
        let ipv4 = || {
            dictionary(&[
                ("Addresses", list(ADDRESS)),
                ("SubnetMasks", list("255.255.255.0")),
                ("Router", text(ROUTER)),
                ("InterfaceName", text(INTERFACE)),
                ("ARPResolvedHardwareAddress", text(ROUTER_HARDWARE)),
                ("ARPResolvedIPAddress", text(ROUTER)),
            ])
        };
        match key {
            GLOBAL_IPV4 => Some(dictionary(&[
                ("PrimaryInterface", text(INTERFACE)),
                ("PrimaryService", text(SERVICE_ID)),
                ("Router", text(ROUTER)),
            ])),
            INTERFACE_IPV4 | SERVICE_IPV4 => Some(ipv4()),
            AIRPORT => Some(dictionary(&[
                // Settings reads the power, one number for each radio, and the network name.
                ("POWER", Value::Array(vec![Value::Integer(1.into())])),
                ("SSID_STR", text(super::wifi::NETWORK_NAME)),
                ("SSID", Value::Data(super::wifi::NETWORK_NAME.as_bytes().to_vec())),
                ("BSSID", text(ROUTER_HARDWARE)),
            ])),
            _ => None,
        }
    }
}

impl Mach {
    pub(crate) fn install_configd(&mut self, online: bool) -> Option<()> {
        let server = self.allocate_name()?;
        self.configd.server = Some(server);
        self.configd.online = online;
        self.services.insert(SERVICE.to_vec(), server);
        Some(())
    }

    /// Goes on or off line, and tells the sessions that watch the network keys.
    pub(crate) fn set_configd_online(&mut self, online: bool) {
        if self.configd.online == online {
            return;
        }
        self.configd.online = online;
        let sessions: Vec<_> = self.configd.sessions.keys().copied().collect();
        for session in sessions {
            self.network_keys_changed(session, true);
        }
    }

    /// Records that the network keys a session watches changed, if they did, and wakes the
    /// session if it waits and has changes to read.
    fn network_keys_changed(&mut self, port: u32, changed: bool) {
        let Some(session) = self.configd.sessions.get_mut(&port) else {
            return;
        };
        if changed {
            for key in NETWORK_KEYS {
                if session.watches(key) {
                    session.changed.insert(key.to_owned());
                }
            }
        }
        let Some((port, id)) = session
            .notify
            .filter(|_| !session.changed.is_empty() && !session.queued)
        else {
            return;
        };
        if self
            .replies
            .get(&port)
            .is_some_and(|queue| queue.messages.len() < queue.queue_limit)
        {
            session.queued = true;
            let mut message = vec![0; HEADER_SIZE];
            message[..4].copy_from_slice(&0x1100u32.to_le_bytes());
            message[4..8].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
            message[12..16].copy_from_slice(&port.to_le_bytes());
            message[20..24].copy_from_slice(&id.to_le_bytes());
            self.enqueue(port, message);
        }
    }

    // The store has the keys a phone joined to the virtual Wi-Fi network has while the guest is
    // online, and none of them while it is offline.
    pub(super) fn configd_request(
        &mut self,
        port: u32,
        id: u32,
        body: &[u8],
        memory: &mut Memory,
        vm: &mut Vm,
    ) -> Result<(bool, Vec<u8>), u32> {
        if self.configd.server == Some(port) {
            if id != OPEN {
                return Ok(bad_id());
            }
            let name = ool_data::<2>(body, memory)?;
            if name[0].is_empty() || name[0].len() > 512 {
                return Err(SEND_INVALID_DATA);
            }
            let session = self.allocate_name().ok_or(SEND_TIMED_OUT)?;
            self.configd.sessions.insert(session, Session::default());
            let mut reply = Vec::new();
            append_port(&mut reply, self.issue_send(session), 17);
            reply.extend(NDR);
            reply.extend(0u32.to_le_bytes());
            return Ok((true, reply));
        }

        match id {
            CLOSE | NOTIFY_CANCEL if body.is_empty() => {
                if id == CLOSE {
                    self.configd.release(port);
                } else if let Some(session) = self.configd.sessions.get_mut(&port) {
                    session.notify = None;
                    session.queued = false;
                }
                Ok(success())
            }
            NOTIFY_VIA_PORT
                if body.len() == 28
                    && word(body, 0) == 1
                    && body[15] == 0
                    && matches!(body[14], 17 | 19 | 20)
                    && body[16..24] == NDR
                    && self.replies.contains_key(&word(body, 4)) =>
            {
                let notify = (word(body, 4), word(body, 24));
                let session = self.configd.sessions.get_mut(&port).ok_or(SEND_INVALID_DATA)?;
                session.notify = Some(notify);
                session.queued = false;
                self.network_keys_changed(port, false);
                Ok(success())
            }
            NOTIFY_SET | GET_MULTIPLE => {
                let groups = ool_data::<2>(body, memory)?;
                let mut lists = [Vec::new(), Vec::new()];
                for (group, list) in groups.iter().zip(&mut lists) {
                    if group.is_empty() {
                        continue;
                    }
                    let value = Value::from_reader(std::io::Cursor::new(group))
                        .map_err(|_| SEND_INVALID_DATA)?;
                    let keys = value.as_array().ok_or(SEND_INVALID_DATA)?;
                    for key in keys {
                        list.push(key.as_string().ok_or(SEND_INVALID_DATA)?.to_owned());
                    }
                }
                let [keys, patterns] = lists;
                if id == NOTIFY_SET {
                    let session = self.configd.sessions.get_mut(&port).ok_or(SEND_INVALID_DATA)?;
                    let before: Vec<_> =
                        NETWORK_KEYS.iter().filter(|key| session.watches(key)).collect();
                    session.keys = keys;
                    session.patterns = patterns;
                    session.changed.clear();
                    // A new watcher hears of the network that is already there, as it would of
                    // one that appeared just after it started to watch.
                    if self.configd.online {
                        for key in NETWORK_KEYS {
                            if session.watches(key) && !before.contains(&&key) {
                                session.changed.insert(key.to_owned());
                            }
                        }
                        self.network_keys_changed(port, false);
                    }
                    return Ok(success());
                }
                let mut values = Dictionary::new();
                let candidates = NETWORK_KEYS.iter().copied().chain([INTERFACES]);
                for key in candidates {
                    let wanted = keys.iter().any(|wanted| wanted == key)
                        || patterns.iter().any(|pattern| pattern_matches(pattern, key));
                    if let Some(value) = wanted.then(|| self.configd.value(key)).flatten() {
                        values.insert(key.to_owned(), Value::Data(serialize(&value)?));
                    }
                }
                store_reply(Value::Dictionary(values), memory, vm)
            }
            NOTIFY_CHANGES if body.is_empty() => {
                let changed = match self.configd.sessions.get_mut(&port) {
                    Some(session) => {
                        session.queued = false;
                        std::mem::take(&mut session.changed)
                    }
                    None => BTreeSet::new(),
                };
                let changed = changed.into_iter().map(Value::String).collect();
                store_reply(Value::Array(changed), memory, vm)
            }
            GET => {
                let [key] = ool_data::<1>(body, memory)?;
                let value = std::str::from_utf8(&key)
                    .ok()
                    .and_then(|key| self.configd.value(key));
                let Some(value) = value else {
                    let mut reply = ool_body(0, 0);
                    reply.extend(0u32.to_le_bytes()); // Instance number.
                    reply.extend(NO_KEY.to_le_bytes());
                    return Ok((true, reply));
                };
                let bytes = serialize(&value)?;
                let mut reply = ool_plist_bytes(bytes, memory, vm)?;
                reply.extend(0u32.to_le_bytes()); // Instance number.
                reply.extend(0u32.to_le_bytes());
                Ok((true, reply))
            }
            _ => Ok(bad_id()),
        }
    }
}

fn serialize(value: &Value) -> Result<Vec<u8>, u32> {
    let mut bytes = Vec::new();
    value
        .to_writer_binary(&mut bytes)
        .map_err(|_| SEND_INVALID_DATA)?;
    Ok(bytes)
}

fn ool_plist_bytes(bytes: Vec<u8>, memory: &mut Memory, vm: &mut Vm) -> Result<Vec<u8>, u32> {
    let length = bytes.len() as u32;
    let address = vm.allocate(memory, length, 3).map_err(|_| SEND_TIMED_OUT)?;
    if !memory.write_raw(address, &bytes) {
        let _ = vm.deallocate(memory, address, length);
        return Err(SEND_INVALID_DATA);
    }
    Ok(ool_body(address, length))
}

/// Whether a SystemConfiguration key pattern, a POSIX extended regular expression, matches a
/// key. Only the forms the iOS 6 frameworks use are understood: literal text, `.`, `[^/]`,
/// `\.`, the `*` and `+` repetitions, and the `^` and `$` anchors. Anything else matches, so
/// a client is told of a change it may not care about rather than miss one.
fn pattern_matches(pattern: &str, key: &str) -> bool {
    #[derive(Clone, Copy)]
    enum Atom {
        Char(u8),
        Any,
        NotSlash,
    }
    let bytes = pattern.as_bytes();
    let mut atoms = Vec::new();
    let mut index = 0;
    let anchored_start = bytes.first() == Some(&b'^');
    if anchored_start {
        index = 1;
    }
    let mut anchored_end = false;
    while index < bytes.len() {
        let atom = match bytes[index] {
            b'$' if index + 1 == bytes.len() => {
                anchored_end = true;
                index += 1;
                continue;
            }
            b'.' => Atom::Any,
            b'\\' if index + 1 < bytes.len() => {
                index += 1;
                Atom::Char(bytes[index])
            }
            b'[' if bytes[index..].starts_with(b"[^/]") => {
                index += 3;
                Atom::NotSlash
            }
            b'[' | b'(' | b')' | b'|' | b'?' | b'{' | b'\\' | b'*' | b'+' => return true,
            byte => Atom::Char(byte),
        };
        index += 1;
        let repeat = match bytes.get(index) {
            Some(b'*') => Some(0),
            Some(b'+') => Some(1),
            _ => None,
        };
        if repeat.is_some() {
            index += 1;
        }
        atoms.push((atom, repeat));
    }
    fn accepts(atom: Atom, byte: u8) -> bool {
        match atom {
            Atom::Char(wanted) => wanted == byte,
            Atom::Any => true,
            Atom::NotSlash => byte != b'/',
        }
    }
    fn here(atoms: &[(Atom, Option<usize>)], key: &[u8], end: bool) -> bool {
        let Some((&(atom, repeat), rest)) = atoms.split_first() else {
            return !end || key.is_empty();
        };
        match repeat {
            None => key.first().is_some_and(|&byte| accepts(atom, byte)) && here(rest, &key[1..], end),
            Some(minimum) => {
                let run = key.iter().take_while(|&&byte| accepts(atom, byte)).count();
                (minimum..=run).rev().any(|taken| here(rest, &key[taken..], end))
            }
        }
    }
    let key = key.as_bytes();
    if anchored_start {
        here(&atoms, key, anchored_end)
    } else {
        (0..=key.len()).any(|start| here(&atoms, &key[start..], anchored_end))
    }
}

pub(super) fn ool_data<const COUNT: usize>(
    body: &[u8],
    memory: &Memory,
) -> Result<[Vec<u8>; COUNT], u32> {
    let ndr_offset = 4 + 12 * COUNT;
    if body.len() != ndr_offset + 8 + 4 * COUNT
        || word(body, 0) != COUNT as u32
        || body[ndr_offset..ndr_offset + 8] != NDR
    {
        return Err(SEND_INVALID_DATA);
    }
    let mut values = std::array::from_fn(|_| Vec::new());
    for (index, value) in values.iter_mut().enumerate() {
        let descriptor = 4 + 12 * index;
        let size = word(body, descriptor + 4);
        if size > 64 * 1024
            || size != word(body, ndr_offset + 8 + 4 * index)
            || body[descriptor + 8] > 1
            || body[descriptor + 9] != 1
            || body[descriptor + 11] != 1
        {
            return Err(SEND_INVALID_DATA);
        }
        value.resize(size as usize, 0);
        if size != 0 && !memory.read_raw(word(body, descriptor), value) {
            return Err(SEND_INVALID_DATA);
        }
    }
    Ok(values)
}

fn store_reply(value: Value, memory: &mut Memory, vm: &mut Vm) -> Result<(bool, Vec<u8>), u32> {
    let mut reply = ool_plist(value, memory, vm)?;
    reply.extend(0u32.to_le_bytes());
    Ok((true, reply))
}

fn success() -> (bool, Vec<u8>) {
    let mut reply = NDR.to_vec();
    reply.extend([0; 8]); // MIG result and store status.
    (false, reply)
}

fn bad_id() -> (bool, Vec<u8>) {
    let mut reply = NDR.to_vec();
    reply.extend((-303i32).to_le_bytes());
    (false, reply)
}

#[cfg(test)]
mod tests {
    use super::pattern_matches;

    #[test]
    fn key_patterns_match_like_regular_expressions() {
        assert!(pattern_matches(
            "State:/Network/Interface/[^/]+/AirPort",
            "State:/Network/Interface/en0/AirPort"
        ));
        assert!(!pattern_matches(
            "^State:/Network/Interface/[^/]+/AirPort$",
            "State:/Network/Interface/en0/IPv4"
        ));
        assert!(pattern_matches("^State:/Network/Service/[^/]+/IPv4", "State:/Network/Service/PortQuarry/IPv4"));
        assert!(!pattern_matches("^State:/Network/Service/[^/]+/IPv6", "State:/Network/Service/PortQuarry/IPv4"));
        assert!(pattern_matches("Global/IPv4", "State:/Network/Global/IPv4"));
        assert!(pattern_matches("^Setup:/(a|b)", "State:/Network/Global/IPv4"));
    }
}
