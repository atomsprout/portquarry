//! The Spotlight search daemon SpringBoard's search page talks to.
//!
//! Search.framework sends XPC messages named by `kDKMessageNameKey`, with a binary property
//! list under `kDKMessageInfoKey`. A query is `OpenQuery` with its ID (`QID`) and text (`QS`).
//! The daemon answers on the same connection with `SearchResults`, whose results are
//! protocol-buffer sections in shared memory, and then `SearchComplete`. This daemon searches
//! the applications SpringBoard shows by name.
//!
//! SPSearchAgent keeps the last query's sections on screen while the next one runs: each
//! `SearchResults` replaces the sections the same message of the last query brought, and its
//! Search Web/Search Wikipedia section follows them after `SearchComplete`. So every query
//! gets exactly one `SearchResults`, without shared memory when nothing matches, which
//! clears the last query's apps and leaves that section where the last query had it.

use super::memory_entry::MemoryEntry;
use super::{
    append_port, xpc, Mach, HEADER_SIZE, SEND_INVALID_DATA, SEND_INVALID_DEST, SEND_TIMED_OUT,
};
use crate::macho::word;
use std::collections::HashMap;
use std::io::Cursor;

const SERVICE: &[u8] = b"com.apple.searchd";
const NAME: &[u8] = b"kDKMessageNameKey";
const INFO: &[u8] = b"kDKMessageInfoKey";
const SHARED_MEMORY: &[u8] = b"kDKMessageShMemKey";
const SHARED_MEMORY_LENGTH: &[u8] = b"kDKMessageShMemLenKey";
/// SpringBoard launches a result in this domain by the section's display identifier.
const APPLICATION_DOMAIN: u64 = 4;
const MAX_QUERY: usize = 256;
const MAX_INFO: usize = 16 * 1024;

pub(super) struct Search {
    service: u32,
    channels: HashMap<u32, u32>,
    /// Display identifiers and names, sorted by name.
    applications: Vec<(String, String)>,
}

impl Search {
    pub(super) fn owns(&self, port: u32) -> bool {
        port == self.service || self.channels.contains_key(&port)
    }

    pub(super) fn remove_port(&mut self, port: u32) {
        self.channels
            .retain(|server, client| *server != port && *client != port);
    }

    fn matches(&self, query: &str) -> Vec<&(String, String)> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        self.applications
            .iter()
            .filter(|(_, name)| {
                let name = name.to_lowercase();
                // Like Spotlight, the text matches the start of the name or of any word in it.
                name.starts_with(&query)
                    || name.match_indices(|c: char| !c.is_alphanumeric()).any(
                        |(index, separator)| name[index + separator.len()..].starts_with(&query),
                    )
            })
            .collect()
    }
}

impl Mach {
    pub(crate) fn install_search(&mut self, applications: Vec<(String, String)>) -> Option<()> {
        if self.services.contains_key(SERVICE) {
            return Some(());
        }
        let service = self.allocate_name()?;
        self.services.insert(SERVICE.to_vec(), service);
        self.search = Some(Search {
            service,
            channels: HashMap::new(),
            applications,
        });
        Some(())
    }

    pub(crate) fn set_search_applications(&mut self, applications: Vec<(String, String)>) {
        if let Some(search) = &mut self.search {
            search.applications = applications;
        }
    }

    pub(super) fn search_message(&mut self, destination: u32, request: &[u8]) -> Result<(), u32> {
        if !self.send_rights.contains_key(&destination) {
            return Err(SEND_INVALID_DEST);
        }
        let (bits, local, id) = (word(request, 0), word(request, 12), word(request, 20));
        let body = &request[HEADER_SIZE..];
        let search = self.search.as_ref().unwrap();
        if destination == search.service {
            if (bits, local, id) != (0x80000013, 0, xpc::CONNECT) {
                return Err(SEND_INVALID_DATA);
            }
            let (server, client) = self.open_xpc_channel(body)?;
            self.search
                .as_mut()
                .unwrap()
                .channels
                .insert(server, client);
            return Ok(());
        }
        let client = search.channels[&destination];
        let wants_reply = match (bits, local) {
            (0x13, 0) => false,
            (0x1513, port) if port != 0 => true,
            _ => return Err(SEND_INVALID_DATA),
        };
        if id != xpc::MESSAGE {
            return Err(SEND_INVALID_DATA);
        }
        let fields = xpc::Dictionary::from_message(body)?.fields();
        let name = xpc::text(fields.get(NAME).ok_or(SEND_INVALID_DATA)?)?;
        let info = match fields.get(INFO) {
            Some(cell) => Some(property_list(cell)?),
            None => None,
        };
        if wants_reply {
            // No request SpringBoard waits on has anything for this daemon to report.
            let port = self.replies.get(&local).ok_or(SEND_INVALID_DATA)?;
            if port.messages.len() >= port.queue_limit {
                return Err(SEND_TIMED_OUT);
            }
            let reply = xpc::message(&[(NAME, &xpc::string(name))]);
            self.enqueue_guest(local, xpc::packet(local, xpc::REPLY, 18, false, &reply));
        }
        if name == b"OpenQuery" {
            let info = info.ok_or(SEND_INVALID_DATA)?;
            let query = info
                .get("QID")
                .and_then(plist::Value::as_unsigned_integer)
                .and_then(|id| u32::try_from(id).ok())
                .zip(info.get("QS").and_then(plist::Value::as_string))
                .filter(|(_, text)| text.len() <= MAX_QUERY)
                .ok_or(SEND_INVALID_DATA)?;
            self.answer_query(client, query.0, query.1);
        }
        Ok(())
    }

    fn answer_query(&mut self, client: u32, id: u32, text: &str) {
        let results = results(&self.search.as_ref().unwrap().matches(text));
        let Some(queue) = self.replies.get(&client) else {
            return;
        };
        if queue.messages.len() + 2 > queue.queue_limit {
            return;
        }
        let info = query_info(id);
        let found = if results.is_empty() {
            let message = xpc::message(&[
                (NAME, &xpc::string(b"SearchResults")),
                (INFO, &xpc::data(&info)),
            ]);
            xpc::packet(client, xpc::MESSAGE, 17, false, &message)
        } else {
            let Ok(entry) = MemoryEntry::with_contents(&results) else {
                return;
            };
            let Ok(region) = self.register_memory_entry(entry) else {
                return;
            };
            let mut body = Vec::new();
            append_port(&mut body, region, 17);
            body.extend(xpc::message(&[
                (NAME, &xpc::string(b"SearchResults")),
                (INFO, &xpc::data(&info)),
                (SHARED_MEMORY, &shared_memory(results.len() as u64)),
                (SHARED_MEMORY_LENGTH, &unsigned(results.len() as u64)),
            ]));
            xpc::packet(client, xpc::MESSAGE, 17, true, &body)
        };
        self.enqueue_guest(client, found);
        let complete = xpc::message(&[
            (NAME, &xpc::string(b"SearchComplete")),
            (INFO, &xpc::data(&info)),
        ]);
        self.enqueue_guest(
            client,
            xpc::packet(client, xpc::MESSAGE, 17, false, &complete),
        );
    }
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

fn query_info(id: u32) -> Vec<u8> {
    let mut info = plist::Dictionary::new();
    info.insert("QID".to_owned(), plist::Value::Integer(id.into()));
    let mut bytes = Vec::new();
    plist::Value::Dictionary(info)
        .to_writer_binary(&mut bytes)
        .expect("a small dictionary always encodes");
    bytes
}

fn shared_memory(length: u64) -> [u8; 12] {
    let mut cell = [0; 12];
    cell[..4].copy_from_slice(&xpc::SHARED_MEMORY.to_le_bytes());
    cell[4..].copy_from_slice(&length.to_le_bytes());
    cell
}

fn unsigned(value: u64) -> [u8; 12] {
    let mut cell = [0; 12];
    cell[..4].copy_from_slice(&xpc::UNSIGNED.to_le_bytes());
    cell[4..].copy_from_slice(&value.to_le_bytes());
    cell
}

/// The results as SPSearchResultSerializer writes them: each section's fields, then an
/// end-group tag. Each application is a section of its own, so it shows its own icon.
fn results(applications: &[&(String, String)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for (identifier, name) in applications {
        let mut result = Vec::new();
        field(&mut result, 1, name.as_bytes());
        let mut section = Vec::new();
        varint_field(&mut section, 1, APPLICATION_DOMAIN);
        field(&mut section, 3, identifier.as_bytes());
        field(&mut section, 7, &result);
        bytes.extend(section);
        bytes.push(4);
    }
    bytes
}

fn varint(bytes: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        bytes.push(value as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

fn varint_field(bytes: &mut Vec<u8>, tag: u64, value: u64) {
    varint(bytes, tag << 3);
    varint(bytes, value);
}

fn field(bytes: &mut Vec<u8>, tag: u64, value: &[u8]) {
    varint(bytes, tag << 3 | 2);
    varint(bytes, value.len() as u64);
    bytes.extend(value);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn search() -> Search {
        Search {
            service: 1,
            channels: HashMap::new(),
            applications: [
                ("com.apple.AppStore", "App Store"),
                ("com.apple.mobilenotes", "Notes"),
                ("com.apple.VoiceMemos", "Voice Memos"),
            ]
            .map(|(id, name)| (id.to_owned(), name.to_owned()))
            .to_vec(),
        }
    }

    fn names(search: &Search, query: &str) -> Vec<String> {
        search
            .matches(query)
            .into_iter()
            .map(|(_, name)| name.clone())
            .collect()
    }

    #[test]
    fn matches_the_start_of_any_word() {
        let search = search();
        assert_eq!(names(&search, "no"), ["Notes"]);
        assert_eq!(names(&search, "ST"), ["App Store"]);
        assert_eq!(names(&search, " mem"), ["Voice Memos"]);
        assert!(names(&search, "otes").is_empty());
        assert!(names(&search, "  ").is_empty());
    }

    #[test]
    fn writes_one_section_per_application() {
        let notes = ("com.apple.mobilenotes".to_owned(), "Notes".to_owned());
        let mut expected = vec![0x08, 4, 0x1a, 21];
        expected.extend(b"com.apple.mobilenotes");
        expected.extend([0x3a, 7, 0x0a, 5]);
        expected.extend(b"Notes");
        expected.push(4);
        assert_eq!(results(&[&notes]), expected);
    }
}
