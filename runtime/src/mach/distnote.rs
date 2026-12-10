//! The distributed notification server (`distnoted`) CoreFoundation's distributed center talks to.
//!
//! A client opens an XPC connection to `com.apple.distributed_notifications@1v3` and sends one-way
//! dictionaries keyed by `method`. `register` carries the observer's `token`, the notification
//! `name`, an optional `object` and `options`; `unregister` carries `tokens`; `post` carries `name`,
//! `object` and `userinfo` (a binary property list). The server delivers a notification as
//! `post_token` with `version` 1, the observer's `token`, `name`, `object` and `userinfo`.
//! SpringBoard learns about installed and removed applications this way.

use super::{xpc, Mach, HEADER_SIZE, SEND_INVALID_DATA, SEND_INVALID_DEST, SEND_TIMED_OUT};
use crate::macho::word;
use std::collections::HashMap;

const SERVICE: &[u8] = b"com.apple.distributed_notifications@1v3";
const MAX_OBSERVERS: usize = 1024;
const MAX_NAME: usize = 1024;
const MAX_USER_INFO: usize = 60 * 1024;

pub(crate) const APPLICATION_REGISTERED: &[u8] = b"com.apple.LaunchServices.applicationRegistered";
pub(crate) const APPLICATION_UNREGISTERED: &[u8] =
    b"com.apple.LaunchServices.applicationUnregistered";

struct Observer {
    client: u32,
    token: u64,
    /// None observes every name.
    name: Option<Vec<u8>>,
    /// None observes every object.
    object: Option<Vec<u8>>,
}

pub(super) struct Distnote {
    service: u32,
    channels: HashMap<u32, u32>,
    observers: Vec<Observer>,
}

impl Distnote {
    pub(super) fn owns(&self, port: u32) -> bool {
        port == self.service || self.channels.contains_key(&port)
    }

    pub(super) fn remove_port(&mut self, port: u32) {
        self.channels
            .retain(|server, client| *server != port && *client != port);
        self.observers.retain(|observer| observer.client != port);
    }
}

impl Mach {
    pub(crate) fn install_distributed_notifications(&mut self) -> Option<()> {
        if self.services.contains_key(SERVICE) {
            return Some(());
        }
        let service = self.allocate_name()?;
        self.services.insert(SERVICE.to_vec(), service);
        self.distnote = Some(Distnote {
            service,
            channels: HashMap::new(),
            observers: Vec::new(),
        });
        Some(())
    }

    /// Delivers a notification from the host to every observer of `name`.
    pub(crate) fn post_distributed_notification(&mut self, name: &[u8], user_info: Option<&[u8]>) {
        self.deliver_distributed(name, None, user_info);
    }

    pub(super) fn distnote_message(&mut self, destination: u32, request: &[u8]) -> Result<(), u32> {
        if !self.send_rights.contains_key(&destination) {
            return Err(SEND_INVALID_DEST);
        }
        let (bits, local, id) = (word(request, 0), word(request, 12), word(request, 20));
        let body = &request[HEADER_SIZE..];
        let service = self.distnote.as_ref().ok_or(SEND_INVALID_DEST)?;
        if destination == service.service {
            if (bits, local, id) != (0x80000013, 0, xpc::CONNECT) {
                return Err(SEND_INVALID_DATA);
            }
            let (server, client) = self.open_xpc_channel(body)?;
            self.distnote.as_mut().unwrap().channels.insert(server, client);
            return Ok(());
        }
        let client = service.channels[&destination];
        let wants_reply = match (bits, local) {
            (0x13, 0) => false,
            (0x1513, port) if port != 0 => true,
            _ => return Err(SEND_INVALID_DATA),
        };
        if id != xpc::MESSAGE {
            return Err(SEND_INVALID_DATA);
        }
        let fields = xpc::Dictionary::from_message(body)?.fields();
        let string = |key: &[u8]| fields.get(key).map(|cell| xpc::text(cell)).transpose();
        let method = string(b"method")?.ok_or(SEND_INVALID_DATA)?;
        if wants_reply {
            let port = self.replies.get(&local).ok_or(SEND_INVALID_DATA)?;
            if port.messages.len() >= port.queue_limit {
                return Err(SEND_TIMED_OUT);
            }
            let reply = xpc::message(&[]);
            self.enqueue_guest(local, xpc::packet(local, xpc::REPLY, 18, false, &reply));
        }
        match method {
            b"register" => {
                let token = fields
                    .get(&b"token"[..])
                    .and_then(|cell| unsigned_value(cell))
                    .ok_or(SEND_INVALID_DATA)?;
                let name = string(b"name")?.filter(|name| *name != b"kCFNotificationAnyName");
                let object = string(b"object")?.filter(|object| *object != b"kCFNotificationAnyObject");
                if name.is_some_and(|name| name.len() > MAX_NAME)
                    || object.is_some_and(|object| object.len() > MAX_NAME)
                {
                    return Err(SEND_INVALID_DATA);
                }
                let service = self.distnote.as_mut().unwrap();
                service
                    .observers
                    .retain(|observer| observer.client != client || observer.token != token);
                if service.observers.len() >= MAX_OBSERVERS {
                    return Err(SEND_INVALID_DATA);
                }
                service.observers.push(Observer {
                    client,
                    token,
                    name: name.map(<[u8]>::to_vec),
                    object: object.map(<[u8]>::to_vec),
                });
            }
            b"unregister" => {
                let mut tokens = Vec::new();
                if let Some(cell) = fields.get(&b"tokens"[..]) {
                    tokens = unsigned_array(cell).ok_or(SEND_INVALID_DATA)?;
                }
                if let Some(token) = fields.get(&b"token"[..]).and_then(|cell| unsigned_value(cell)) {
                    tokens.push(token);
                }
                self.distnote
                    .as_mut()
                    .unwrap()
                    .observers
                    .retain(|observer| observer.client != client || !tokens.contains(&observer.token));
            }
            b"post" => {
                let name = string(b"name")?.ok_or(SEND_INVALID_DATA)?.to_vec();
                let object = string(b"object")?.map(<[u8]>::to_vec);
                let user_info = match fields.get(&b"userinfo"[..]) {
                    Some(cell) => Some(data_value(cell).ok_or(SEND_INVALID_DATA)?.to_vec()),
                    None => None,
                };
                self.deliver_distributed(&name, object.as_deref(), user_info.as_deref());
            }
            // Suspension only delays delivery for an app in the background; deliver at once.
            _ => (),
        }
        Ok(())
    }

    fn deliver_distributed(&mut self, name: &[u8], object: Option<&[u8]>, user_info: Option<&[u8]>) {
        let Some(service) = &self.distnote else {
            return;
        };
        if user_info.is_some_and(|info| info.len() > MAX_USER_INFO) {
            return;
        }
        let deliveries: Vec<_> = service
            .observers
            .iter()
            .filter(|observer| {
                observer.name.as_deref().is_none_or(|wanted| wanted == name)
                    && observer
                        .object
                        .as_deref()
                        .is_none_or(|wanted| object == Some(wanted))
            })
            .map(|observer| (observer.client, observer.token))
            .collect();
        for (client, token) in deliveries {
            let Some(queue) = self.replies.get(&client) else {
                continue;
            };
            if queue.messages.len() >= queue.queue_limit {
                continue;
            }
            let (method, version, token) =
                (xpc::string(b"post_token"), unsigned(1), unsigned(token));
            let name = xpc::string(name);
            let mut fields: Vec<(&[u8], &[u8])> = vec![
                (b"method", &method),
                (b"version", &version),
                (b"token", &token),
                (b"name", &name),
            ];
            let object = object.map(xpc::string);
            if let Some(object) = &object {
                fields.push((b"object", object));
            }
            let user_info = user_info.map(xpc::data);
            if let Some(user_info) = &user_info {
                fields.push((b"userinfo", user_info));
            }
            let body = xpc::message(&fields);
            self.enqueue_guest(client, xpc::packet(client, xpc::MESSAGE, 17, false, &body));
        }
    }
}

fn unsigned(value: u64) -> [u8; 12] {
    let mut cell = [0; 12];
    cell[..4].copy_from_slice(&xpc::UNSIGNED.to_le_bytes());
    cell[4..].copy_from_slice(&value.to_le_bytes());
    cell
}

fn unsigned_value(cell: &[u8]) -> Option<u64> {
    (cell.len() == 12 && word(cell, 0) == xpc::UNSIGNED)
        .then(|| u64::from_le_bytes(cell[4..12].try_into().unwrap()))
}

fn data_value(cell: &[u8]) -> Option<&[u8]> {
    if cell.len() < 8 || word(cell, 0) != xpc::DATA {
        return None;
    }
    cell.get(8..8 + word(cell, 4) as usize)
        .filter(|bytes| bytes.len() <= MAX_USER_INFO)
}

fn unsigned_array(cell: &[u8]) -> Option<Vec<u64>> {
    if cell.len() < 12 || word(cell, 0) != xpc::ARRAY || word(cell, 4) as usize != cell.len() - 8 {
        return None;
    }
    let count = word(cell, 8) as usize;
    let items = &cell[12..];
    if count > MAX_OBSERVERS || items.len() != count * 12 {
        return None;
    }
    items.chunks_exact(12).map(unsigned_value).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsigned_arrays_round_trip() {
        let (a, b) = (unsigned(7), unsigned(9));
        let cell = xpc::array(&[&a, &b]);
        assert_eq!(unsigned_array(&cell), Some(vec![7, 9]));
        assert_eq!(unsigned_array(&xpc::array(&[&xpc::integer(1)])), None);
    }
}
