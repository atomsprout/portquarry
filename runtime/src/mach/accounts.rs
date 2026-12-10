//! The account store, accountsd, as a device without accounts has it.
//!
//! Accounts.framework calls accountsd through XPCObjects' XPCProxy and waits on a semaphore for
//! each answer. Without a daemon, the connection fails, and Accounts tears the proxy down when
//! it hears that. A reply that arrives after that is dropped without calling back, so the
//! caller waits for ever: Calendar and Reminders, which look up the account of each calendar
//! source, hung at random. This daemon answers every request with no object and no error,
//! which is what a device without accounts answers.

use super::{xpc, Mach, HEADER_SIZE, SEND_INVALID_DATA, SEND_INVALID_DEST, SEND_TIMED_OUT};
use crate::macho::word;
use std::collections::HashMap;

const SERVICE: &[u8] = b"com.apple.accountsd.accountmanager";
const REPLY_OBJECT: &[u8] = b"XPCReplyObjectKey";
const REPLY_ERROR: &[u8] = b"XPCReplyErrorKey";

pub(super) struct Accounts {
    service: u32,
    /// Each connection's server port and the client's receive port.
    channels: HashMap<u32, u32>,
}

impl Accounts {
    pub(super) fn owns(&self, port: u32) -> bool {
        port == self.service || self.channels.contains_key(&port)
    }

    pub(super) fn remove_port(&mut self, port: u32) {
        self.channels.retain(|server, client| *server != port && *client != port);
    }
}

impl Mach {
    pub(crate) fn install_accounts(&mut self) -> Option<()> {
        if self.services.contains_key(SERVICE) {
            return Some(());
        }
        let service = self.allocate_name()?;
        self.services.insert(SERVICE.to_vec(), service);
        self.accounts = Some(Accounts { service, channels: HashMap::new() });
        Some(())
    }

    pub(super) fn accounts_message(&mut self, destination: u32, request: &[u8]) -> Result<(), u32> {
        if !self.send_rights.contains_key(&destination) {
            return Err(SEND_INVALID_DEST);
        }
        let (bits, local, id) = (word(request, 0), word(request, 12), word(request, 20));
        let body = &request[HEADER_SIZE..];
        let daemon = self.accounts.as_ref().ok_or(SEND_INVALID_DEST)?;
        if destination == daemon.service {
            if (bits, local, id) != (0x80000013, 0, xpc::CONNECT) {
                return Err(SEND_INVALID_DATA);
            }
            let (server, client) = self.open_xpc_channel(body)?;
            self.accounts.as_mut().unwrap().channels.insert(server, client);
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
        xpc::Dictionary::from_message(body)?;
        if wants_reply {
            let port = self.replies.get(&local).ok_or(SEND_INVALID_DATA)?;
            if port.messages.len() >= port.queue_limit {
                return Err(SEND_TIMED_OUT);
            }
            let none = xpc::data(&archived_nil());
            let reply = xpc::message(&[(REPLY_OBJECT, &none), (REPLY_ERROR, &none)]);
            self.enqueue_guest(local, xpc::packet(local, xpc::REPLY, 18, false, &reply));
        }
        Ok(())
    }
}

/// What NSKeyedArchiver writes for a nil root object, which XPCProxy's traditional decoder
/// reads back as nil.
fn archived_nil() -> Vec<u8> {
    let mut top = plist::Dictionary::new();
    top.insert("root".to_owned(), plist::Value::Uid(plist::Uid::new(0)));
    let mut archive = plist::Dictionary::new();
    archive.insert("$archiver".to_owned(), "NSKeyedArchiver".into());
    archive.insert("$version".to_owned(), 100_000.into());
    archive.insert("$objects".to_owned(), vec![plist::Value::from("$null")].into());
    archive.insert("$top".to_owned(), top.into());
    let mut bytes = Vec::new();
    plist::Value::Dictionary(archive)
        .to_writer_binary(&mut bytes)
        .expect("a small archive always encodes");
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_archive_holds_only_nil() {
        let archive = plist::Value::from_reader(std::io::Cursor::new(archived_nil())).unwrap();
        let archive = archive.as_dictionary().unwrap();
        assert_eq!(archive["$objects"].as_array().unwrap(), &[plist::Value::from("$null")]);
        assert_eq!(
            archive["$top"].as_dictionary().unwrap()["root"],
            plist::Value::Uid(plist::Uid::new(0))
        );
    }
}
