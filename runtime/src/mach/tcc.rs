use super::{xpc, Mach, HEADER_SIZE, SEND_INVALID_DATA, SEND_INVALID_DEST, SEND_TIMED_OUT};
use crate::bsd::{guest_path, EFAULT, ENOSYS};
use crate::macho::word;
use pqcpu::mem::Memory;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;

const SERVICE: &[u8] = b"com.apple.tccd";
pub(crate) const ASSETSD: &str =
    "/System/Library/Frameworks/AssetsLibrary.framework/Support/assetsd";
const PHOTOS_DATABASE: &str = "/var/mobile/Media/PhotoData/Photos.sqlite";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Resource {
    AddressBook,
    Photos,
}

const FIRMWARE_PROGRAMS: &[(&[u8], &str, Resource)] = &[
    (
        b"/System/Library/CoreServices/SpringBoard.app/SpringBoard",
        "2d4681440248d5f916e0c95ce8c517921f22c54b75c2d6c0ea9d9a1d0c1f4a8e",
        Resource::AddressBook,
    ),
    (
        b"/System/Library/Frameworks/AddressBook.framework/Support/ABDatabaseDoctor",
        "490b719fa3367994da9a6641d5dda2413acd2a375edab49ccec817900272ecad",
        Resource::AddressBook,
    ),
    (
        b"/Applications/Contacts~iphone.app/Contacts~iphone",
        "503d72a0e6baf54d423a823aa763f3a5709c47f96e272144bb0e5a3a15c2924b",
        Resource::AddressBook,
    ),
    (
        b"/Applications/MobilePhone.app/MobilePhone",
        "93ecdb13e0898743557b8062adb9166dec0a05801450a24f718d36dd4cebe11c",
        Resource::AddressBook,
    ),
    (
        b"/Applications/MobileSMS.app/MobileSMS",
        "6b9c1eca29fb238430b5ce93fcfd0df4cafc84e8b29bdcc11210fa4f779ac575",
        Resource::AddressBook,
    ),
    (
        b"/Applications/MobileMail.app/MobileMail",
        "628494a893856640aa1c1726e08995df25466e5ae9f048f5a62852dbd4f530d5",
        Resource::AddressBook,
    ),
    (
        b"/Applications/MobileSlideShow.app/MobileSlideShow",
        "0f8ee34d952491514437b7463a9d3410f065ece26ad954a831fb7dc5fc53db2f",
        Resource::Photos,
    ),
    (
        ASSETSD.as_bytes(),
        "fe35def5396b0d4883300f0e8a75bc45af266b5848b9e627a8f6f733380ccf7d",
        Resource::Photos,
    ),
    (
        b"/Applications/Camera.app/Camera",
        "8c006a0c5fa70f72c1a50776a322115ed763c1fb7b0f0af38ef14cc767f45e8d",
        Resource::Photos,
    ),
    (
        b"/Applications/Preferences.app/Preferences",
        "099154cdbc65d7b7f590400fe451ae5652bb5fd036329351e87d9d0370156e06",
        Resource::Photos,
    ),
];

pub(super) struct Privacy {
    manager: u32,
    channels: HashMap<u32, u32>,
    resource: Option<Resource>,
    database_writer: bool,
}

impl Privacy {
    pub(super) fn owns(&self, port: u32) -> bool {
        self.manager == port || self.channels.contains_key(&port)
    }

    pub(super) fn remove_port(&mut self, name: u32) {
        self.channels
            .retain(|server, receiver| *server != name && *receiver != name);
    }
}

impl Mach {
    pub(crate) fn install_privacy(
        &mut self,
        executable: &[u8],
        image: &[u8],
        photo_client: bool,
    ) -> Option<()> {
        // Authorize only the matching files in the original 10A403 firmware, for data in this guest.
        let resource = FIRMWARE_PROGRAMS
            .iter()
            .find(|(path, _, _)| *path == executable)
            .filter(|(_, digest, _)| crate::hash::matches_hex(&Sha256::digest(image), digest))
            .map(|(_, _, resource)| *resource);
        let manager = self.allocate_name()?;
        self.services.insert(SERVICE.to_vec(), manager);
        self.privacy = Some(Privacy {
            manager,
            channels: HashMap::new(),
            resource,
            database_writer: resource == Some(Resource::Photos)
                && (executable == ASSETSD.as_bytes() || photo_client),
        });
        Some(())
    }

    pub(super) fn privacy_message(&mut self, destination: u32, request: &[u8]) -> Result<(), u32> {
        if !self.send_rights.contains_key(&destination) {
            return Err(SEND_INVALID_DEST);
        }
        let (bits, local, id) = (word(request, 0), word(request, 12), word(request, 20));
        let data = &request[HEADER_SIZE..];
        let privacy = self.privacy.as_ref().ok_or(SEND_INVALID_DEST)?;
        if destination == privacy.manager {
            if (bits, local, id) != (0x80000013, 0, xpc::CONNECT) {
                return Err(SEND_INVALID_DATA);
            }
            let (server, receiver) = self.open_xpc_channel(data)?;
            self.privacy
                .as_mut()
                .unwrap()
                .channels
                .insert(server, receiver);
            return Ok(());
        }
        if (bits, id) != (0x1513, xpc::MESSAGE) {
            return Err(SEND_INVALID_DATA);
        }
        let port = self.replies.get(&local).ok_or(SEND_INVALID_DATA)?;
        if port.messages.len() >= port.queue_limit {
            return Err(SEND_TIMED_OUT);
        }
        let requested = preflight(data)?;
        let allowed = requested.is_some() && requested == privacy.resource;
        let reply = xpc::message(&[(b"result", &xpc::boolean(allowed))]);
        self.enqueue_guest(local, xpc::packet(local, xpc::REPLY, 18, false, &reply));
        Ok(())
    }

    pub(crate) fn sandbox_policy(
        &self,
        memory: &mut Memory,
        [policy, operation, request]: [u32; 3],
    ) -> Result<u32, u32> {
        if guest_path(memory, policy)? != Path::new("Sandbox")
            || operation != 2
            || !self
                .privacy
                .as_ref()
                .is_some_and(|privacy| privacy.database_writer)
        {
            return Err(ENOSYS);
        }
        let result = database_write_check(memory, request, self.pid).ok_or(ENOSYS)?;
        memory.write64(result, 0).map_err(|_| EFAULT)?;
        Ok(0)
    }
}

fn database_write_check(memory: &Memory, request: u32, pid: u32) -> Option<u32> {
    let mut bytes = [0; 48];
    if !memory.read_raw(request, &mut bytes) {
        return None;
    }
    let slot = |offset: usize| u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
    let output = u32::try_from(slot(0)).ok()?;
    if output != request.checked_add(48)?
        || !output.is_multiple_of(8)
        || slot(8) != u64::from(pid)
        || slot(24) != 1
        || slot(40) != 1
    {
        return None;
    }
    let operation = guest_path(memory, u32::try_from(slot(16)).ok()?).ok()?;
    let path = guest_path(memory, u32::try_from(slot(32)).ok()?).ok()?;
    (operation == Path::new("file-write-data") && path == Path::new(PHOTOS_DATABASE))
        .then_some(output)
}

fn preflight(data: &[u8]) -> Result<Option<Resource>, u32> {
    if data.len() > 512 {
        return Err(SEND_INVALID_DATA);
    }
    let fields = xpc::Dictionary::from_message(data)?.fields();
    let mut matched = 0;
    let mut resource = None;
    for (key, cell) in fields {
        let kind = word(cell, 0);
        let contents = match kind {
            xpc::NULL => &[][..],
            xpc::BOOL if word(cell, 4) <= 1 => &[][..],
            xpc::STRING => xpc::text(cell)?,
            _ => return Err(SEND_INVALID_DATA),
        };
        let (field, valid) = match key {
            b"function" => (1, contents == b"TCCAccessRequest"),
            b"preflight" => (2, cell == xpc::boolean(true)),
            b"service" => {
                resource = match contents {
                    b"kTCCServiceAddressBook" => Some(Resource::AddressBook),
                    b"kTCCServicePhotos" => Some(Resource::Photos),
                    _ => None,
                };
                (4, kind == xpc::STRING)
            }
            b"target_token" => (8, kind == xpc::NULL),
            _ => return Err(SEND_INVALID_DATA),
        };
        if valid {
            matched |= field;
        }
    }
    Ok(if matched == 15 { resource } else { None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_photo_database_policy_checks_the_process_path_and_result_pointer() {
        let mut memory = Memory::new();
        assert!(memory.map(0x1000, 4096, 3));
        assert!(memory.write_raw(0x1100, b"Sandbox\0"));
        assert!(memory.write_raw(0x1200, b"file-write-data\0"));
        assert!(memory.write_raw(0x1300, format!("{PHOTOS_DATABASE}\0").as_bytes()));
        let request = 0x1400;
        let result = request + 48;
        let mut mach = Mach::new(true);
        for (index, value) in [u64::from(result), u64::from(mach.pid), 0x1200, 1, 0x1300, 1]
            .into_iter()
            .enumerate()
        {
            memory.write64(request + index as u32 * 8, value).unwrap();
        }
        assert_eq!(
            mach.sandbox_policy(&mut memory, [0x1100, 2, request]),
            Err(ENOSYS)
        );
        mach.privacy = Some(Privacy {
            manager: 0,
            channels: HashMap::new(),
            resource: Some(Resource::Photos),
            database_writer: true,
        });
        memory.write64(result, u64::MAX).unwrap();
        assert_eq!(
            mach.sandbox_policy(&mut memory, [0x1100, 2, request]),
            Ok(0)
        );
        assert_eq!(memory.read64(result).unwrap(), 0);
        memory.write64(request, u64::from(result + 8)).unwrap();
        assert_eq!(
            mach.sandbox_policy(&mut memory, [0x1100, 2, request]),
            Err(ENOSYS)
        );
    }

    #[test]
    fn allows_only_the_expected_guest_preflight() {
        let mut bytes: Vec<_> = [xpc::MAGIC, xpc::VERSION, xpc::DICTIONARY, 0, 4]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        for (key, text) in [
            ("function", "TCCAccessRequest"),
            ("service", "kTCCServiceAddressBook"),
        ] {
            bytes.extend(key.as_bytes());
            bytes.resize((bytes.len() + 1).next_multiple_of(4), 0);
            bytes.extend(xpc::STRING.to_le_bytes());
            bytes.extend((text.len() as u32 + 1).to_le_bytes());
            bytes.extend(text.as_bytes());
            bytes.resize((bytes.len() + 1).next_multiple_of(4), 0);
        }
        bytes.extend(b"target_token\0\0\0\0");
        bytes.extend(xpc::NULL.to_le_bytes());
        bytes.extend(b"preflight\0\0\0");
        bytes.extend(xpc::BOOL.to_le_bytes());
        bytes.extend(1u32.to_le_bytes());
        let length = bytes.len() as u32 - 16;
        bytes[12..16].copy_from_slice(&length.to_le_bytes());
        assert!(matches!(preflight(&bytes), Ok(Some(Resource::AddressBook))));
        let last_word = bytes.len() - 4;
        bytes[last_word..].copy_from_slice(&0u32.to_le_bytes());
        assert!(matches!(preflight(&bytes), Ok(None)));
        assert_eq!(
            preflight(&bytes[..last_word]).err(),
            Some(SEND_INVALID_DATA)
        );
    }
}
