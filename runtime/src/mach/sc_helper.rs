//! The SystemConfiguration helper's session, which SCPreferences uses to lock the network
//! preferences for a client with an authorization. The iOS 6 Wi-Fi settings lock them before
//! they look up the Wi-Fi service, and read the preferences file themselves. Locks always
//! succeed, as this guest has no other writer; writes are refused.

use super::{append_port, Mach, NDR, SEND_INVALID_DATA, SEND_TIMED_OUT};
use crate::macho::word;
use pqcpu::mem::Memory;
use std::collections::HashMap;

const SERVICE: &[u8] = b"com.apple.SystemConfiguration.helper";
const INIT: u32 = 22000;
const EXEC: u32 = 22001;
// SCHelper_client.h in Apple's configd-395.11.
const AUTHORIZE: u32 = 1;
const PREFS_OPEN: u32 = 100;
const PREFS_LOCK: u32 = 102;
const PREFS_LOCKWAIT: u32 = 103;
const PREFS_APPLY: u32 = 105;
const PREFS_UNLOCK: u32 = 106;
const PREFS_CLOSE: u32 = 107;
const PREFS_SYNCHRONIZE: u32 = 108;
const EXIT: u32 = 9999;

#[derive(Default)]
pub(super) struct ScHelper {
    server: Option<u32>,
    sessions: HashMap<u32, Session>,
}

#[derive(Default)]
struct Session {
    authorized: bool,
    opened: bool,
    locked: bool,
}

impl ScHelper {
    pub(super) fn owns(&self, port: u32) -> bool {
        self.server == Some(port) || self.sessions.contains_key(&port)
    }

    pub(super) fn release(&mut self, port: u32) {
        self.sessions.remove(&port);
    }

    pub(super) fn expects_complex(&self, port: u32, id: u32) -> bool {
        self.sessions.contains_key(&port) && id == EXEC
    }
}

impl Mach {
    pub(crate) fn install_sc_helper(&mut self) -> Option<()> {
        let server = self.allocate_name()?;
        self.sc_helper.server = Some(server);
        self.services.insert(SERVICE.to_vec(), server);
        Some(())
    }

    pub(super) fn sc_helper_request(&mut self, port: u32, id: u32, body: &[u8], memory: &Memory) -> Result<Vec<u8>, u32> {
        if self.sc_helper.server == Some(port) {
            if id != INIT || !body.is_empty() {
                return Err(SEND_INVALID_DATA);
            }
            let session = self.allocate_name().ok_or(SEND_TIMED_OUT)?;
            self.sc_helper.sessions.insert(session, Session::default());
            let mut reply = Vec::new();
            append_port(&mut reply, self.issue_send(session), 17);
            reply.extend(NDR);
            reply.extend(0u32.to_le_bytes());
            return Ok(reply);
        }
        if id != EXEC {
            return Err(SEND_INVALID_DATA);
        }
        // The command's data out of line, then on iOS 6 an empty second payload.
        let (command, size) = match (body.len(), word(body, 0)) {
            (48, 2)
                if body[16..28] == [0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1]
                    && body[28..36] == NDR
                    && word(body, 44) == 0 =>
            {
                (word(body, 36), word(body, 40))
            }
            (32, 1) if body[16..24] == NDR => (word(body, 24), word(body, 28)),
            _ => return Err(SEND_INVALID_DATA),
        };
        let address = word(body, 4);
        if word(body, 8) != size || size > 64 * 1024 || body[12] > 1 || body[13] != 1 || body[15] != 1 {
            return Err(SEND_INVALID_DATA);
        }
        let mut payload = vec![0; size as usize];
        if size != 0 && !memory.read_raw(address, &mut payload) {
            return Err(SEND_INVALID_DATA);
        }
        let session = self.sc_helper.sessions.get_mut(&port).ok_or(SEND_INVALID_DATA)?;
        match command {
            AUTHORIZE if !payload.is_empty() => session.authorized = true,
            _ if !session.authorized => return Err(SEND_INVALID_DATA),
            PREFS_OPEN => {
                let named = plist::Value::from_reader(std::io::Cursor::new(&payload))
                    .ok()
                    .and_then(plist::Value::into_dictionary)
                    .is_some_and(|info| info.get("name").and_then(plist::Value::as_string).is_some());
                if !named {
                    return Err(SEND_INVALID_DATA);
                }
                session.opened = true;
            }
            PREFS_LOCK | PREFS_LOCKWAIT if session.opened => session.locked = true,
            PREFS_UNLOCK if session.locked => session.locked = false,
            PREFS_SYNCHRONIZE | PREFS_APPLY if session.opened => (),
            PREFS_CLOSE if session.opened => {
                session.opened = false;
                session.locked = false;
            }
            EXIT => {
                self.sc_helper.sessions.remove(&port);
            }
            // Access and writes would need the full preferences semantics.
            _ => return Err(SEND_INVALID_DATA),
        }
        let mut reply = 1u32.to_le_bytes().to_vec();
        reply.extend([0; 8]); // No reply data out of line.
        reply.extend([1, 1, 0, 1]);
        reply.extend(NDR);
        reply.extend([0; 8]); // The status and the reply data's size.
        Ok(reply)
    }
}
