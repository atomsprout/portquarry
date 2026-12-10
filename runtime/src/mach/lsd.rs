//! The LaunchServices daemon's store request, answered from the store lsd wrote.
//!
//! LaunchServices clients ask `com.apple.lsd` for the store with message 14007 and read it
//! themselves. lsd builds the store when the Home screen starts and again when an app is added
//! or removed; this service hands SpringBoard the current copy. Other lsd requests are refused,
//! as they were while no lsd was reachable.

use super::{Mach, HEADER_SIZE, NDR, SEND_INVALID_DATA, SEND_INVALID_DEST, SEND_TIMED_OUT};
use crate::macho::word;
use crate::vm::Vm;
use pqcpu::mem::Memory;

const SERVICE: &[u8] = b"com.apple.lsd";
const GET_STORE: u32 = 14007;
const STORE_NAME: &[u8] = b"com.apple.LaunchServices-045";
const STORE_PATH: &[u8] = b"/var/mobile/Library/Caches/com.apple.LaunchServices-045.csstore";
const STORE_MAGIC: [u8; 4] = [0xd0, 0xfa, 0xd0, 0xda];

impl Mach {
    pub(crate) fn install_launch_services(&mut self, store: Vec<u8>) -> Option<()> {
        if !self.services.contains_key(SERVICE) {
            let port = self.allocate_name()?;
            self.services.insert(SERVICE.to_vec(), port);
            self.lsd_port = Some(port);
        }
        self.set_launch_services_store(store);
        Some(())
    }

    /// The store later requests receive, after lsd rebuilt it.
    pub(crate) fn set_launch_services_store(&mut self, store: Vec<u8>) {
        let valid = store.starts_with(&STORE_MAGIC)
            && (4..=crate::bsd::MAX_IO as usize * 16).contains(&store.len());
        self.lsd_store = valid.then_some(store);
    }

    pub(super) fn lsd_message(
        &mut self,
        destination: u32,
        request: &[u8],
        memory: &mut Memory,
        vm: &mut Vm,
    ) -> Result<(), u32> {
        if !self.send_rights.contains_key(&destination) {
            return Err(SEND_INVALID_DEST);
        }
        let (bits, reply, id) = (word(request, 0), word(request, 12), word(request, 20));
        if id != GET_STORE || bits != 0x1513 || reply == 0 || request.len() != HEADER_SIZE {
            return Err(SEND_INVALID_DATA);
        }
        let store = self.lsd_store.as_ref().ok_or(SEND_INVALID_DATA)?;
        let queue = self.replies.get(&reply).ok_or(SEND_INVALID_DATA)?;
        if queue.messages.len() >= queue.queue_limit {
            return Err(SEND_TIMED_OUT);
        }
        let length = u32::try_from(store.len()).map_err(|_| SEND_INVALID_DATA)?;
        let address = vm.allocate(memory, length, 3).map_err(|_| SEND_TIMED_OUT)?;
        if !memory.write_raw(address, store) {
            let _ = vm.deallocate(memory, address, length);
            return Err(SEND_INVALID_DATA);
        }
        let mut body: Vec<_> = [1u32, address, length]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        body.extend([1, 1, 0, 1]); // Deallocated by the sender, copied, out-of-line memory.
        body.extend(NDR);
        let mut name = STORE_NAME.to_vec();
        name.resize(256, 0);
        body.extend(name);
        let mut path = STORE_PATH.to_vec();
        path.resize(1024, 0);
        body.extend(path);
        body.extend(length.to_le_bytes());
        body.extend(0u32.to_le_bytes());
        let mut packet: Vec<_> = [
            0x80001200,
            (HEADER_SIZE + body.len()) as u32,
            0,
            reply,
            0,
            GET_STORE + 100,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        packet.extend(body);
        self.enqueue(reply, packet);
        Ok(())
    }
}
