use super::{status_bar, Mach, HEADER_SIZE, SEND_INVALID_DATA, SEND_INVALID_DEST, SEND_TIMED_OUT};
use crate::macho::word;
use crate::vm::Vm;
use pqcpu::mem::Memory;
use std::collections::{HashMap, HashSet};

const INVALID_REPLY: u32 = 0x10000009;
const INVALID_MEMORY: u32 = 0x1000000c;
const NO_BUFFER: u32 = 0x1000000d;
const COMPLEX: u32 = 0x80000000;
const DESCRIPTOR_SIZE: usize = 12;
const MAX_DESCRIPTORS: usize = 64;
const MAX_OUT_OF_LINE: usize = 64 * 1024 * 1024;

enum Descriptor {
    Port {
        name: u32,
        disposition: u8,
    },
    Memory {
        source: u32,
        bytes: Vec<u8>,
        deallocate: bool,
        copy: u8,
        kind: u8,
    },
}

impl Mach {
    pub(super) fn send_local(
        &mut self,
        request: &[u8],
        memory: &mut Memory,
        vm: &mut Vm,
    ) -> Result<(), u32> {
        let bits = word(request, 0);
        if bits & !(COMPLEX | 0xffff) != 0 {
            return Err(SEND_INVALID_DATA);
        }
        let remote = word(request, 8);
        let local = word(request, 12);
        let destination_type = bits as u8;
        let reply_type = (bits >> 8) as u8;
        let (destination, received_type) = match destination_type {
            18 => (
                *self.send_once.get(&remote).ok_or(SEND_INVALID_DEST)?,
                18u32,
            ),
            17 | 19 if self.send_rights.contains_key(&remote) => (remote, 17),
            _ => return Err(SEND_INVALID_DEST),
        };
        let port = self.replies.get(&destination).ok_or(SEND_INVALID_DEST)?;
        if destination_type != 18 && port.messages.len() >= port.queue_limit {
            return Err(SEND_TIMED_OUT);
        }
        if !(reply_type == 0 || (17..=21).contains(&reply_type))
            || local != 0 && (reply_type != 21 || !self.replies.contains_key(&local))
        {
            return Err(INVALID_REPLY);
        }
        let complex = bits & COMPLEX;
        let mut received = request.to_vec();
        let mut descriptors = Vec::new();
        if complex != 0 {
            descriptors = self.read_descriptors(
                &request[HEADER_SIZE..],
                destination,
                destination_type,
                remote,
                memory,
            )?;
        }
        let aliases = u32::from(local != 0) + descriptors.iter().filter(|descriptor| {
            matches!(descriptor, Descriptor::Port { name, disposition: 21 } if *name != 0)
        }).count() as u32;
        self.next_port.checked_add(aliases * 4).ok_or(NO_BUFFER)?;
        if word(request, 20) == status_bar::POST_DATA {
            if let Some(Descriptor::Memory { bytes, .. }) = descriptors.first() {
                self.note_status_bar_post(bytes);
            }
        }
        // Stage every out-of-line copy before consuming any sender rights or mappings.
        Self::copy_regions(&descriptors, &mut received[HEADER_SIZE..], memory, vm)?;
        let alias = if local == 0 {
            0
        } else {
            self.make_send_once(local)
        };
        let slots = received[HEADER_SIZE..]
            .get_mut(4..)
            .unwrap_or_default()
            .as_chunks_mut::<DESCRIPTOR_SIZE>()
            .0;
        for (descriptor, slot) in descriptors.into_iter().zip(slots) {
            match descriptor {
                Descriptor::Port {
                    mut name,
                    disposition,
                } => {
                    if name != 0 {
                        match disposition {
                            16 => {
                                self.move_member(name, 0);
                            }
                            19 => {
                                self.issue_send(name);
                            }
                            20 => self.make_send(name),
                            21 => name = self.make_send_once(name),
                            _ => {}
                        }
                    }
                    slot.fill(0);
                    slot[..4].copy_from_slice(&name.to_le_bytes());
                    slot[10] = received_disposition(disposition);
                }
                Descriptor::Memory {
                    source,
                    bytes,
                    deallocate: true,
                    ..
                } if !bytes.is_empty() => {
                    vm.mach_deallocate(memory, u64::from(source), bytes.len() as u64);
                }
                _ => {}
            }
        }
        match destination_type {
            17 => {
                self.deallocate_send(super::TASK_PORT, remote);
            }
            18 => {
                self.send_once.remove(&remote);
            }
            _ => {}
        }
        let header = [
            complex | (received_type << 8) | u32::from(received_disposition(reply_type)),
            request.len() as u32,
            alias,
            destination,
            0,
            word(request, 20),
        ];
        for (field, slot) in header
            .into_iter()
            .zip(received[..HEADER_SIZE].as_chunks_mut::<4>().0)
        {
            *slot = field.to_le_bytes();
        }
        if word(request, 20) == 33011 && bits == 0x1513 && request.len() == HEADER_SIZE {
            self.seed_status_bar(destination, memory, vm);
        }
        self.enqueue_guest(destination, received);
        Ok(())
    }

    fn read_descriptors(
        &self,
        body: &[u8],
        destination: u32,
        destination_type: u8,
        remote: u32,
        memory: &Memory,
    ) -> Result<Vec<Descriptor>, u32> {
        if body.len() < 4 {
            return Err(SEND_INVALID_DATA);
        }
        let count = word(body, 0) as usize;
        if count > MAX_DESCRIPTORS || 4 + count * DESCRIPTOR_SIZE > body.len() {
            return Err(SEND_INVALID_DATA);
        }
        let mut move_receive = HashSet::new();
        let mut move_send = HashMap::new();
        let mut move_once = HashSet::new();
        if destination_type == 17 {
            move_send.insert(remote, 1);
        }
        if destination_type == 18 {
            move_once.insert(remote);
        }
        let mut total = 0;
        let mut descriptors = Vec::with_capacity(count);
        for raw in body[4..4 + count * DESCRIPTOR_SIZE]
            .as_chunks::<DESCRIPTOR_SIZE>()
            .0
        {
            let name = word(raw, 0);
            let kind = raw[11];
            if kind == 0 {
                let disposition = raw[10];
                if !(16..=21).contains(&disposition) {
                    return Err(SEND_INVALID_DATA);
                }
                if name != 0 {
                    let valid = match disposition {
                        16 => {
                            name != destination
                                && self.replies.contains_key(&name)
                                && move_receive.insert(name)
                        }
                        17 | 19 => {
                            let used = move_send.entry(name).or_default();
                            let valid = self
                                .send_rights
                                .get(&name)
                                .is_some_and(|rights| *used < *rights);
                            *used += u32::from(disposition == 17);
                            valid
                        }
                        18 => self.send_once.contains_key(&name) && move_once.insert(name),
                        20 | 21 => self.replies.contains_key(&name),
                        _ => unreachable!(),
                    };
                    if !valid {
                        return Err(SEND_INVALID_DATA);
                    }
                }
                descriptors.push(Descriptor::Port { name, disposition });
            } else {
                let (deallocate, copy) = (raw[8], raw[9]);
                if !matches!(kind, 1 | 3) || deallocate > 1 || copy > 1 {
                    return Err(SEND_INVALID_DATA);
                }
                let length = word(raw, 4) as usize;
                total += length;
                if total > MAX_OUT_OF_LINE {
                    return Err(INVALID_MEMORY);
                }
                let mut bytes = vec![0; length];
                if !memory.read_raw(name, &mut bytes) {
                    return Err(INVALID_MEMORY);
                }
                descriptors.push(Descriptor::Memory {
                    source: name,
                    bytes,
                    deallocate: deallocate != 0,
                    copy,
                    kind,
                });
            }
        }
        Ok(descriptors)
    }

    fn copy_regions(
        descriptors: &[Descriptor],
        body: &mut [u8],
        memory: &mut Memory,
        vm: &mut Vm,
    ) -> Result<(), u32> {
        if descriptors.is_empty() {
            return Ok(());
        }
        let mut allocations = Vec::new();
        for (descriptor, slot) in descriptors
            .iter()
            .zip(body[4..].as_chunks_mut::<DESCRIPTOR_SIZE>().0)
        {
            let Descriptor::Memory {
                bytes, copy, kind, ..
            } = descriptor
            else {
                continue;
            };
            let length = bytes.len() as u32;
            let target = if length == 0 {
                0
            } else {
                let allocated = vm.allocate(memory, length, 3).map(|address| {
                    allocations.push((address, length));
                    (address, memory.write_raw(address, bytes))
                });
                match allocated {
                    Ok((address, true)) => address,
                    _ => {
                        for (address, length) in allocations {
                            let _ = vm.deallocate(memory, address, length);
                        }
                        return Err(NO_BUFFER);
                    }
                }
            };
            slot[..4].copy_from_slice(&target.to_le_bytes());
            slot[4..8].copy_from_slice(&length.to_le_bytes());
            slot[8..].copy_from_slice(&[1, *copy, 0, *kind]);
        }
        Ok(())
    }

    fn make_send_once(&mut self, receiver: u32) -> u32 {
        let alias = self
            .allocate_name()
            .expect("send-once name reserved before copying message");
        self.send_once.insert(alias, receiver);
        alias
    }
}

fn received_disposition(disposition: u8) -> u8 {
    match disposition {
        19 | 20 => 17,
        21 => 18,
        value => value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(fields: &[u32]) -> Vec<u8> {
        fields.iter().flat_map(|word| word.to_le_bytes()).collect()
    }

    #[test]
    fn render_request_transfers_memory_and_one_reply_right() {
        let mut mach = Mach::new(true);
        let mut memory = Memory::new();
        let mut vm = Vm::default();
        let server = mach.allocate_receive().unwrap();
        mach.issue_send(server);
        let client = mach.allocate_receive().unwrap();
        let address = 0x1000;
        assert!(memory.map(address, 0x1000, 3));
        assert!(memory.write_raw(address, b"pixels"));
        let request = packet(&[
            COMPLEX | 0x1513,
            40,
            server,
            client,
            0,
            40003,
            1,
            address,
            6,
            0x01000001,
        ]);
        mach.send(&request, &mut memory, &mut vm, |_| None).unwrap();
        assert!(!memory.read_raw(address, &mut [0; 1]));
        let received = &mach.replies[&server].messages.front().unwrap().bytes;
        let reply = word(received, 8);
        assert_eq!(word(received, 0), COMPLEX | 0x1112);
        assert_eq!(mach.send_once.get(&reply), Some(&client));
        let mut data = [0; 6];
        assert!(memory.read_raw(word(received, 28), &mut data));
        assert_eq!(&data, b"pixels");
        let response = packet(&[COMPLEX | 0x1112, 28, reply, 0, 0, 40003, 0]);
        mach.send(&response, &mut memory, &mut vm, |_| None)
            .unwrap();
        assert_eq!(
            mach.send(&response, &mut memory, &mut vm, |_| None),
            Err(SEND_INVALID_DEST)
        );
        let received = &mach.replies[&client].messages.front().unwrap().bytes;
        assert_eq!(word(received, 12), client);
        assert_eq!(word(received, 20), 40003);
    }

    #[test]
    fn invalid_copy_leaves_sender_memory_and_port_rights_intact() {
        let mut mach = Mach::new(true);
        let mut memory = Memory::new();
        let mut vm = Vm::default();
        let port = mach.allocate_receive().unwrap();
        mach.issue_send(port);
        let address = 0x1000;
        assert!(memory.map(address, 0x1000, 3));
        let request = packet(&[
            COMPLEX | 0x11,
            52,
            port,
            0,
            0,
            40002,
            2,
            address,
            8,
            0x01000001,
            0x2000,
            8,
            0x01000001,
        ]);
        assert_eq!(
            mach.send(&request, &mut memory, &mut vm, |_| None),
            Err(INVALID_MEMORY)
        );
        assert!(memory.read_raw(address, &mut [0; 1]));
        assert_eq!(mach.send_rights.get(&port), Some(&1));
        assert!(mach.replies[&port].messages.is_empty());
        assert!(mach.send_once.is_empty());
    }
}
