use crate::mach::NDR;
use crate::macho::word;
use pqcpu::mem::Memory;
use std::collections::BTreeMap;

pub(crate) const SERVICE: &[u8] = b"com.apple.system.notification_center";
const BASE: u32 = 78_945_668;
const INVALID_NAME: u32 = 1;
const INVALID_TOKEN: u32 = 2;
const INVALID_PORT: u32 = 3;

struct Subscription {
    name: Vec<u8>,
    port: u32,
    token: u32,
    changed: bool,
}

/// Posts that the whole system hears on a phone, where one notifyd serves every process. Here
/// each process has its own notification center, so the session carries these to SpringBoard.
/// Preferences posts the first one when the user picks another language, and SpringBoard
/// answers it by relaunching itself in that language. It posts the date, time and number ones
/// when the user picks another region format or the 24-hour clock, and CoreFoundation in every
/// process that hears them reloads the current locale, which redraws dates and times.
pub(crate) const SYSTEM_WIDE: &[&[u8]] = &[
    b"AppleLanguagePreferencesChangedNotification",
    b"com.apple.language.changed",
    b"AppleDatePreferencesChangedNotification",
    b"AppleTimePreferencesChangedNotification",
    b"AppleNumberPreferencesChangedNotification",
];

pub(crate) struct Notify {
    next: u32,
    subscriptions: BTreeMap<u32, Subscription>,
    states: BTreeMap<Vec<u8>, u64>,
    /// System-wide posts by this process that its peers have not heard yet.
    outgoing: Vec<Vec<u8>>,
}

pub(crate) struct Reply {
    pub(crate) body: Vec<u8>,
    pub(crate) posts: Vec<(u32, u32)>,
}

impl Notify {
    pub(crate) fn new() -> Self {
        Self {
            next: 1,
            subscriptions: BTreeMap::new(),
            states: BTreeMap::new(),
            outgoing: Vec::new(),
        }
    }

    pub(crate) fn take_outgoing(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.outgoing)
    }

    pub(crate) fn remove_port(&mut self, port: u32) {
        self.subscriptions.retain(|_, item| item.port != port);
    }

    /// Sets the value `notify_get_state` returns for `name`, as the daemon that owns it would.
    pub(crate) fn set_state(&mut self, name: &[u8], value: u64) {
        self.states.insert(name.to_vec(), value);
    }

    pub(crate) fn publish(&mut self, name: &[u8]) -> Vec<(u32, u32)> {
        let mut posts = Vec::new();
        for item in self.subscriptions.values_mut().filter(|item| item.name == name) {
            item.changed = true;
            if item.port != 0 {
                posts.push((item.port, item.token));
            }
        }
        posts
    }

    pub(crate) fn request(
        &mut self,
        id: u32,
        body: &[u8],
        memory: &Memory,
        has_port: impl Fn(u32) -> bool,
    ) -> Option<Reply> {
        let mut reply = Reply {
            body: NDR.to_vec(),
            posts: Vec::new(),
        };
        let operation = id.wrapping_sub(BASE);
        match operation {
            0 | 1 | 2 | 5 => self.named_request(operation, body, memory, has_port, &mut reply)?,
            11..=14 => {
                if body.len() != if operation == 14 { 20 } else { 12 } || body[..8] != NDR {
                    return None;
                }
                let client = word(body, 8);
                let item = self.subscriptions.get_mut(&client);
                let status = if item.is_some() { 0 } else { INVALID_TOKEN };
                reply.body.extend(0u32.to_le_bytes());
                match operation {
                    11 => {
                        self.subscriptions.remove(&client);
                    }
                    12 => {
                        let changed =
                            item.is_some_and(|item| std::mem::replace(&mut item.changed, false));
                        reply.body.extend(u32::from(changed).to_le_bytes());
                    }
                    13 => {
                        let value = item
                            .and_then(|item| self.states.get(&item.name))
                            .copied()
                            .unwrap_or_default();
                        reply.body.extend(value.to_le_bytes());
                    }
                    14 => {
                        if let Some(item) = item {
                            self.states.insert(
                                item.name.clone(),
                                u64::from_le_bytes(body[12..20].try_into().unwrap()),
                            );
                        }
                    }
                    _ => unreachable!(),
                }
                reply.body.extend(status.to_le_bytes());
            }
            _ => reply.body.extend((-303i32).to_le_bytes()), // MIG_BAD_ID.
        }
        Some(reply)
    }

    fn named_request(
        &mut self,
        operation: u32,
        body: &[u8],
        memory: &Memory,
        has_port: impl Fn(u32) -> bool,
        reply: &mut Reply,
    ) -> Option<()> {
        let with_port = operation == 5;
        let ndr = if with_port { 28 } else { 16 };
        if body.len() != if with_port { 44 } else { 28 } || body[ndr..ndr + 8] != NDR {
            return None;
        }
        if word(body, 0) != 1 + u32::from(with_port) || body[15] != 1 {
            return None;
        }
        let length = word(body, 8);
        let mut name = Vec::new();
        if (1..=512).contains(&length) && length == word(body, ndr + 8) {
            name.resize(length as usize, 0);
            if !memory.read_raw(word(body, 4), &mut name) {
                return None;
            }
            if let Some(end) = name.iter().position(|&byte| byte == 0) {
                name.truncate(end);
            }
        }
        let (port, token) = if with_port {
            (word(body, 16), word(body, ndr + 12))
        } else {
            (0, 0)
        };
        let status = if name.is_empty() {
            INVALID_NAME
        } else if with_port && !has_port(port) {
            INVALID_PORT
        } else {
            0
        };
        reply.body.extend(0u32.to_le_bytes());
        if operation == 0 {
            if status == 0 {
                if SYSTEM_WIDE.contains(&name.as_slice()) && !self.outgoing.contains(&name) {
                    self.outgoing.push(name.clone());
                }
                reply.posts = self.publish(&name);
            }
        } else {
            let client = if status == 0 {
                let id = self.next;
                self.next = id.checked_add(1)?;
                self.subscriptions.insert(
                    id,
                    Subscription {
                        name,
                        port,
                        token,
                        changed: true,
                    },
                );
                id
            } else {
                0
            };
            if operation == 2 {
                reply.body.extend((-1i32).to_le_bytes());
                reply.body.extend((-1i32).to_le_bytes());
            }
            reply.body.extend(client.to_le_bytes());
        }
        reply.body.extend(status.to_le_bytes());
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: u32 = 0x1000;

    /// A `notify_post` (operation 0) or `notify_register_mach_port` (5) request for `name`.
    fn request(notify: &mut Notify, memory: &mut Memory, operation: u32, name: &[u8]) -> Reply {
        assert!(memory.write_raw(NAME, name));
        let length = name.len() as u32;
        let with_port = operation == 5;
        let mut body = Vec::new();
        body.extend((1 + u32::from(with_port)).to_le_bytes());
        body.extend(NAME.to_le_bytes());
        body.extend(length.to_le_bytes());
        body.extend([0, 0, 0, 1]);
        if with_port {
            body.extend(0x55u32.to_le_bytes());
            body.extend([0; 8]);
        }
        body.extend(NDR);
        body.extend(length.to_le_bytes());
        if with_port {
            body.extend(7u32.to_le_bytes());
        }
        notify
            .request(BASE + operation, &body, memory, |port| port == 0x55)
            .unwrap()
    }

    #[test]
    fn a_region_format_change_is_carried_to_the_other_processes() {
        let mut memory = Memory::new();
        assert!(memory.map(0, 0x2000, 3));
        let mut preferences = Notify::new();
        let mut springboard = Notify::new();
        request(&mut springboard, &mut memory, 5, b"AppleTimePreferencesChangedNotification");

        // What Preferences posts when the user picks another region format.
        for name in [
            b"AppleDatePreferencesChangedNotification".as_slice(),
            b"AppleTimePreferencesChangedNotification",
            b"AppleNumberPreferencesChangedNotification",
        ] {
            request(&mut preferences, &mut memory, 0, name);
        }
        let outgoing = preferences.take_outgoing();
        assert_eq!(outgoing.len(), 3);
        let posts: Vec<_> = outgoing.iter().flat_map(|name| springboard.publish(name)).collect();
        assert_eq!(posts, [(0x55, 7)]);
    }

    #[test]
    fn a_language_change_is_carried_to_the_other_processes() {
        let mut memory = Memory::new();
        assert!(memory.map(0, 0x2000, 3));
        let mut preferences = Notify::new();
        let mut springboard = Notify::new();
        request(&mut springboard, &mut memory, 5, b"com.apple.language.changed");

        request(&mut preferences, &mut memory, 0, b"AppleKeyboardsPreferencesChangedNotification");
        request(&mut preferences, &mut memory, 0, b"AppleLanguagePreferencesChangedNotification");
        request(&mut preferences, &mut memory, 0, b"com.apple.language.changed");
        request(&mut preferences, &mut memory, 0, b"com.apple.language.changed");
        let outgoing = preferences.take_outgoing();
        assert_eq!(
            outgoing,
            [
                b"AppleLanguagePreferencesChangedNotification".to_vec(),
                b"com.apple.language.changed".to_vec(),
            ]
        );
        assert!(preferences.take_outgoing().is_empty());

        let posts: Vec<_> = outgoing.iter().flat_map(|name| springboard.publish(name)).collect();
        assert_eq!(posts, [(0x55, 7)]);
    }
}
