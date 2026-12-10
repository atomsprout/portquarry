use super::{Mach, HEADER_SIZE, SEND_INVALID_DATA};
use crate::macho::word;
use std::collections::BTreeMap;

pub(super) const CONNECT: u32 = 0x77303074;
pub(super) const MESSAGE: u32 = 0x10000000;
pub(super) const REPLY: u32 = 0x20000000;
pub(super) const MAGIC: u32 = 0x58504321;
pub(super) const VERSION: u32 = 3;
pub(super) const DICTIONARY: u32 = 0xf000;
pub(super) const ARRAY: u32 = 0xe000;
pub(super) const NULL: u32 = 0x1000;
pub(super) const BOOL: u32 = 0x2000;
pub(super) const INTEGER: u32 = 0x3000;
pub(super) const UNSIGNED: u32 = 0x4000;
pub(super) const DATA: u32 = 0x8000;
pub(super) const STRING: u32 = 0x9000;
pub(super) const SHARED_MEMORY: u32 = 0xc000;
pub(super) const MACH_SEND_RIGHT: u32 = 0xd000;

pub(super) struct Dictionary<'a>(BTreeMap<&'a [u8], &'a [u8]>);

impl<'a> Dictionary<'a> {
    pub(super) fn from_message(bytes: &'a [u8]) -> Result<Self, u32> {
        if !(20..=65536).contains(&bytes.len())
            || word(bytes, 0) != MAGIC
            || word(bytes, 4) != VERSION
        {
            return Err(SEND_INVALID_DATA);
        }
        Self::from_cell(&bytes[8..])
    }

    pub(super) fn from_cell(bytes: &'a [u8]) -> Result<Self, u32> {
        if bytes.len() < 12
            || !bytes.len().is_multiple_of(4)
            || word(bytes, 0) != DICTIONARY
            || word(bytes, 4) as usize != bytes.len() - 8
            || word(bytes, 8) > 128
        {
            return Err(SEND_INVALID_DATA);
        }
        let mut fields = BTreeMap::new();
        let mut remaining = &bytes[12..];
        for _ in 0..word(bytes, 8) {
            let key_end = remaining
                .iter()
                .take(256)
                .position(|&byte| byte == 0)
                .filter(|&end| end > 0 && remaining[..end].is_ascii())
                .ok_or(SEND_INVALID_DATA)?;
            let key = &remaining[..key_end];
            remaining = remaining
                .get((key_end + 1).next_multiple_of(4)..)
                .ok_or(SEND_INVALID_DATA)?;
            let length = cell_length(remaining).ok_or(SEND_INVALID_DATA)?;
            let (cell, rest) = remaining
                .split_at_checked(length)
                .ok_or(SEND_INVALID_DATA)?;
            if fields.insert(key, cell).is_some() {
                return Err(SEND_INVALID_DATA);
            }
            remaining = rest;
        }
        if !remaining.is_empty() {
            return Err(SEND_INVALID_DATA);
        }
        Ok(Self(fields))
    }

    pub(super) fn fields(self) -> BTreeMap<&'a [u8], &'a [u8]> {
        self.0
    }
}

fn cell_length(bytes: &[u8]) -> Option<usize> {
    let kind = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?);
    Some(match kind {
        NULL | MACH_SEND_RIGHT => 4,
        BOOL => 8,
        INTEGER | UNSIGNED | 0x5000 | 0x6000 | SHARED_MEMORY => 12,
        0xa000 => 20,
        DATA | STRING | ARRAY | DICTIONARY => {
            let length = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
            length.checked_next_multiple_of(4)?.checked_add(8)?
        }
        _ => return None,
    })
}

pub(super) fn text(cell: &[u8]) -> Result<&[u8], u32> {
    if cell.len() < 12 || word(cell, 0) != STRING {
        return Err(SEND_INVALID_DATA);
    }
    cell.get(8..)
        .and_then(|bytes| bytes.get(..word(cell, 4) as usize))
        .and_then(|bytes| bytes.strip_suffix(&[0]))
        .filter(|bytes| !bytes.contains(&0))
        .ok_or(SEND_INVALID_DATA)
}

/// The cells of an array.
pub(super) fn items(cell: &[u8]) -> Result<Vec<&[u8]>, u32> {
    if cell.len() < 12 || word(cell, 0) != ARRAY || word(cell, 4) as usize != cell.len() - 8 || word(cell, 8) > 128 {
        return Err(SEND_INVALID_DATA);
    }
    let mut remaining = &cell[12..];
    let mut items = Vec::new();
    for _ in 0..word(cell, 8) {
        let length = cell_length(remaining).ok_or(SEND_INVALID_DATA)?;
        let (item, rest) = remaining.split_at_checked(length).ok_or(SEND_INVALID_DATA)?;
        items.push(item);
        remaining = rest;
    }
    if !remaining.is_empty() {
        return Err(SEND_INVALID_DATA);
    }
    Ok(items)
}

pub(super) fn boolean(value: bool) -> [u8; 8] {
    let mut cell = [0; 8];
    cell[..4].copy_from_slice(&BOOL.to_le_bytes());
    cell[4..].copy_from_slice(&u32::from(value).to_le_bytes());
    cell
}

pub(super) fn message(fields: &[(&[u8], &[u8])]) -> Vec<u8> {
    let mut body = Vec::from(MAGIC.to_le_bytes());
    body.extend(VERSION.to_le_bytes());
    body.extend(dictionary(fields));
    body
}

pub(super) fn dictionary(fields: &[(&[u8], &[u8])]) -> Vec<u8> {
    let mut body: Vec<_> = [DICTIONARY, 0, fields.len() as u32]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    for &(key, cell) in fields {
        body.extend(key);
        body.resize((body.len() + 1).next_multiple_of(4), 0);
        body.extend(cell);
    }
    let dictionary_size = body.len() as u32 - 8;
    body[4..8].copy_from_slice(&dictionary_size.to_le_bytes());
    body
}

pub(super) fn integer(value: i64) -> [u8; 12] {
    let mut cell = [0; 12];
    cell[..4].copy_from_slice(&INTEGER.to_le_bytes());
    cell[4..].copy_from_slice(&value.to_le_bytes());
    cell
}

pub(super) fn array(cells: &[&[u8]]) -> Vec<u8> {
    let size = 4 + cells.iter().map(|cell| cell.len() as u32).sum::<u32>();
    let mut body: Vec<_> = [ARRAY, size, cells.len() as u32]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    for cell in cells {
        body.extend_from_slice(cell);
    }
    body
}

pub(super) fn data(value: &[u8]) -> Vec<u8> {
    let mut cell = Vec::from(DATA.to_le_bytes());
    cell.extend((value.len() as u32).to_le_bytes());
    cell.extend(value);
    cell.resize(cell.len().next_multiple_of(4), 0);
    cell
}

pub(super) fn string(value: &[u8]) -> Vec<u8> {
    let mut cell = Vec::from(STRING.to_le_bytes());
    cell.extend((value.len() as u32 + 1).to_le_bytes());
    cell.extend(value);
    cell.resize((cell.len() + 1).next_multiple_of(4), 0);
    cell
}

impl Mach {
    pub(super) fn open_xpc_channel(&mut self, data: &[u8]) -> Result<(u32, u32), u32> {
        if data.len() != 28
            || word(data, 0) != 2
            || data[14..16] != [16, 0]
            || data[26..28] != [20, 0]
        {
            return Err(SEND_INVALID_DATA);
        }
        let (server, receiver) = (word(data, 4), word(data, 16));
        if server == receiver
            || !self.send_rights.contains_key(&server)
            || !self.replies.contains_key(&server)
            || !self.replies.contains_key(&receiver)
            || [server, receiver].iter().any(|&port| {
                self.installation
                    .as_ref()
                    .is_some_and(|service| service.owns(port))
                    || self
                        .privacy
                        .as_ref()
                        .is_some_and(|service| service.owns(port))
                    || self.web_bookmarks.as_ref().is_some_and(|service| service.owns(port))
                    || self.search.as_ref().is_some_and(|service| service.owns(port))
                    || self.distnote.as_ref().is_some_and(|service| service.owns(port))
                    || self.locationd.as_ref().is_some_and(|service| service.owns(port))
                    || self.accounts.as_ref().is_some_and(|service| service.owns(port))
                    || self
                        .workspace
                        .as_ref()
                        .is_some_and(|service| service.owns(port))
                    || self
                        .photo_proxy
                        .as_ref()
                        .is_some_and(|service| service.owns(port))
            })
        {
            return Err(SEND_INVALID_DATA);
        }
        self.move_member(server, 0);
        let port = self.replies.get_mut(&receiver).unwrap();
        port.made_sends = port.made_sends.saturating_add(1);
        Ok((server, receiver))
    }
}

pub(super) fn packet(
    receiver: u32,
    id: u32,
    disposition: u32,
    complex: bool,
    body: &[u8],
) -> Vec<u8> {
    let bits = disposition << 8 | if complex { 0x80000000 } else { 0 };
    let mut packet: Vec<_> = [bits, (HEADER_SIZE + body.len()) as u32, 0, receiver, 0, id]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    packet.extend(body);
    packet
}
