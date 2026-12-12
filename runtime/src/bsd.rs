use crate::events::{self, EventWait};
use crate::file_lock::{Key as LockKey, Locks};
use crate::local_socket::Socket;
use crate::mach::Mach;
use crate::macho::word;
use crate::network::{NetworkSocket, AF_INET, AF_INET6, EXCEPTION, READABLE, WRITABLE};
/// The routing socket family.
const PF_ROUTE: u32 = 17;
use crate::record_lock::{self, RecordOwner};
use crate::shared_memory::{self, FileMappings, SharedMemory};
use crate::vm::Vm;
use crate::xattr::Attributes;
use crate::Firmware;
use pqcpu::mem::{Memory, PAGE_SIZE};
use std::collections::HashMap;
use std::ffi::{CString, OsStr};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::mem::MaybeUninit;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

pub(crate) const EBADF: u32 = 9;
pub(crate) const EBUSY: u32 = 16;
pub(crate) const EFAULT: u32 = 14;
pub(crate) const EPERM: u32 = 1;
pub(crate) const EINVAL: u32 = 22;
pub(crate) const EIO: u32 = 5;
pub(crate) const EROFS: u32 = 30;
pub(crate) const ENOENT: u32 = 2;
pub(crate) const ENOMEM: u32 = 12;
pub(crate) const ENOTSUP: u32 = 45;
pub(crate) const ENOSYS: u32 = 78;
pub(crate) const ETIMEDOUT: u32 = 60;
pub(crate) const MAX_IO: u32 = 1024 * 1024;
const FD_LIMIT: u32 = 256;
const EMFILE: u32 = 24;
const ENOTDIR: u32 = 20;
const ENODEV: u32 = 19;
const ENOTSOCK: u32 = 38;
const ENOPROTOOPT: u32 = 42;
pub(crate) const EOPNOTSUPP: u32 = 102;
pub(crate) const MOBILE_ID: u32 = 501;
// UUIDv5 of the guest's device model in the URL namespace. Matches the original PortQuarry device.
const PLATFORM_UUID: [u8; 16] = [
    0x11, 0x02, 0x42, 0xa9, 0x0d, 0x57, 0x56, 0x9e, 0xba, 0x72, 0xa7, 0xb6, 0x26, 0xbc, 0x37, 0xd4,
];
const O_CLOEXEC: u32 = 0x01000000;
const O_DIRECTORY: u32 = 0x100000;
const O_NOFOLLOW: u32 = 0x100;
const O_NONBLOCK: u32 = 0x4;
const O_CREAT: u32 = 0x200;
const O_TRUNC: u32 = 0x400;
const O_EXCL: u32 = 0x800;
const GUARD_CLOSE: u32 = 1;
const GUARD_DUP: u32 = 2;
const GUARD_ALL: u32 = 0xf;

type BsdResult = Result<u32, u32>;

const FD_SET_LIMIT: u32 = 1024;
const FD_SET_BYTES: usize = FD_SET_LIMIT as usize / 8;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct SelectWait {
    width: u32,
    sets: [u32; 3],
    pub(crate) deadline: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct SocketWait {
    call: u32,
    args: [u32; 6],
    direction: u8,
    socket_id: u64,
}

pub(crate) struct Files {
    descriptors: HashMap<u32, Descriptor>,
    local_sockets: HashMap<u32, Socket>,
    network_sockets: HashMap<u32, NetworkSocket>,
    /// Routing sockets: the guest holds one end of a host socket pair, in `network_sockets`,
    /// and this runtime writes the routing replies into the other end. With whether the guest
    /// was online when the socket was made.
    route_sockets: HashMap<u32, (NetworkSocket, bool)>,
    queues: HashMap<u32, events::Queue>,
    shared_descriptors: HashMap<u32, shared_memory::Descriptor>,
    // POSIX named semaphores: a `sem_t` is a descriptor that names a Mach semaphore.
    semaphore_descriptors: HashMap<u32, u32>,
    named_semaphores: HashMap<Vec<u8>, u32>,
    controls: HashMap<u32, DescriptorControl>,
    locks: Locks,
    record_owner: RecordOwner,
    attributes: Attributes,
    pub(crate) shared: SharedMemory,
    file_mappings: FileMappings,
    creation_mask: u32,
}

impl Default for Files {
    fn default() -> Self {
        Self::for_firmware(None, crate::process::PID)
    }
}

impl Files {
    pub(crate) fn for_firmware(firmware: Option<&Firmware>, pid: u32) -> Self {
        Self {
            descriptors: HashMap::new(),
            local_sockets: HashMap::new(),
            network_sockets: HashMap::new(),
            route_sockets: HashMap::new(),
            queues: HashMap::new(),
            shared_descriptors: HashMap::new(),
            semaphore_descriptors: HashMap::new(),
            named_semaphores: HashMap::new(),
            controls: HashMap::new(),
            locks: Locks::default(),
            record_owner: RecordOwner::new(
                firmware.and_then(Firmware::record_locks).unwrap_or_default(),
                pid,
            ),
            attributes: Attributes::default(),
            shared: SharedMemory::default(),
            file_mappings: firmware.and_then(Firmware::file_mappings).unwrap_or_default(),
            creation_mask: 0o022,
        }
    }
}

struct Descriptor {
    file: File,
    directory: Option<Directory>,
    is_data: bool,
    writable_volume: bool,
}

struct DescriptorControl {
    access: u32,
    close_on_exec: bool,
    guard: Option<(u64, u32)>,
}

impl DescriptorControl {
    fn from_flags(flags: u32) -> Self {
        Self {
            access: flags & 0xf,
            close_on_exec: flags & O_CLOEXEC != 0,
            guard: None,
        }
    }
}

struct Directory {
    path: PathBuf,
    parent: PathBuf,
    mounts: Vec<DirectoryEntry>,
    entries: Option<Vec<DirectoryEntry>>,
    cursor: usize,
}

#[derive(Clone)]
struct DirectoryEntry {
    name: Vec<u8>,
    inode: u64,
    kind: u8,
}

impl Files {
    pub(crate) fn extended_attribute(
        &mut self,
        memory: &mut Memory,
        firmware: Option<&Firmware>,
        syscall: u32,
        args: [u32; 6],
    ) -> BsdResult {
        let changed = matches!(syscall, 236..=239);
        let metadata = if syscall % 2 == 1 {
            let descriptor = self.descriptors.get(&args[0]).ok_or(EBADF)?;
            if changed && !descriptor.writable_volume {
                return Err(EROFS);
            }
            descriptor.file.metadata().map_err(errno)?
        } else {
            let firmware = firmware.ok_or(ENOENT)?;
            let path = guest_path(memory, args[0])?;
            let options = match syscall {
                238 => args[2],
                240 => args[3],
                _ => args[5],
            };
            let follow = options & 1 == 0;
            let host = if changed {
                firmware.writable(&path, follow)
            } else if follow {
                firmware.resolve(&path)
            } else {
                firmware.resolve_link(&path)
            }
            .map_err(errno)?;
            host.symlink_metadata().map_err(errno)?
        };
        self.attributes
            .access(memory, (metadata.dev(), metadata.ino()), syscall, args)
    }

    pub(crate) fn umask(&mut self, mask: u32) -> BsdResult {
        Ok(std::mem::replace(&mut self.creation_mask, mask & 0o777))
    }

    pub(crate) fn mkdir(
        &self,
        memory: &Memory,
        firmware: Option<&Firmware>,
        pointer: u32,
        mode: u32,
    ) -> BsdResult {
        mkdir(memory, firmware, pointer, mode & !self.creation_mask)
    }

    fn has_descriptor(&self, descriptor: u32) -> bool {
        descriptor < 3
            || self.descriptors.contains_key(&descriptor)
            || self.local_sockets.contains_key(&descriptor)
            || self.network_sockets.contains_key(&descriptor)
            || self.queues.contains_key(&descriptor)
            || self.shared_descriptors.contains_key(&descriptor)
            || self.semaphore_descriptors.contains_key(&descriptor)
    }

    pub(crate) fn ioctl(
        &mut self,
        memory: &mut Memory,
        [descriptor, command, argument]: [u32; 3],
        online: bool,
    ) -> BsdResult {
        if let Some(socket) = self.network_sockets.get_mut(&descriptor) {
            match command {
                0xc0206911 => {
                    // SIOCGIFFLAGS, which reachability checks ask of the interface a route uses.
                    let mut request = [0; 18];
                    if !memory.read_raw(argument, &mut request) {
                        return Err(EFAULT);
                    }
                    let name = request[..16].split(|&byte| byte == 0).next().unwrap_or_default();
                    let flags = crate::route_interfaces::interface_flags(name, online).ok_or(6u32)?; // ENXIO.
                    if !memory.write_raw(argument + 16, &flags.to_le_bytes()) {
                        return Err(EFAULT);
                    }
                    return Ok(0);
                }
                0xc020698e | 0xc0286938 => {
                    // SIOCGIFEFLAGS, with no extended flags, and SIOCGIFMEDIA, by which Settings
                    // tells the Wi-Fi interface from the others.
                    let mut name = [0; 16];
                    if !memory.read_raw(argument, &mut name) {
                        return Err(EFAULT);
                    }
                    let name = name.split(|&byte| byte == 0).next().unwrap_or_default();
                    crate::route_interfaces::interface_flags(name, online).ok_or(6u32)?; // ENXIO.
                    let reply = if command == 0xc020698e {
                        vec![0; 4]
                    } else {
                        crate::route_interfaces::interface_media(name, online).ok_or(102u32)? // EOPNOTSUPP.
                    };
                    if !memory.write_raw(argument + 16, &reply) {
                        return Err(EFAULT);
                    }
                    return Ok(0);
                }
                0x8004667e => {
                    // FIONBIO.
                    let mut mode = [0; 4];
                    if !memory.read_raw(argument, &mut mode) {
                        return Err(EFAULT);
                    }
                    let flag = if word(&mode, 0) != 0 { O_NONBLOCK } else { 0 };
                    socket
                        .status()
                        .set((socket.status().get() & !O_NONBLOCK) | flag);
                    return Ok(0);
                }
                0x4004667f => {
                    // FIONREAD.
                    let count = socket.option(0xffff, 0x1020, None)?;
                    if !memory.write_raw(argument, &count.to_le_bytes()) {
                        return Err(EFAULT);
                    }
                    return Ok(0);
                }
                _ => (),
            }
        }
        if self.has_descriptor(descriptor) {
            return Err(25); // ENOTTY. None of these guest devices expose ioctl operations.
        }
        Err(EBADF)
    }

    pub(crate) fn fcntl(
        &mut self,
        memory: &mut Memory,
        descriptor: u32,
        command: u32,
        value: u32,
    ) -> BsdResult {
        if !self.has_descriptor(descriptor) {
            return Err(EBADF);
        }
        if matches!(command, 7..=9) {
            return self.record_lock(memory, descriptor, command, value);
        }
        if matches!(command, 0 | 67) {
            return self.duplicate(descriptor, value, command == 67);
        }
        if matches!(command, 63 | 64) {
            let descriptor = self.descriptors.get(&descriptor).ok_or(EBADF)?;
            if command == 63 {
                return if descriptor.writable_volume {
                    crate::xattr::protection_class(&descriptor.file)
                } else {
                    Err(ENOTSUP)
                };
            }
            if !descriptor.writable_volume {
                return Err(EROFS);
            }
            return crate::xattr::set_protection_class(&descriptor.file, value);
        }
        if let Some(socket) = self.network_sockets.get(&descriptor) {
            if command == 3 {
                return Ok(socket.status().get());
            }
            if command == 4 {
                let mutable = O_NONBLOCK | 0x8 | 0x40;
                socket
                    .status()
                    .set((socket.status().get() & !mutable) | (value & mutable));
                return Ok(0);
            }
        }
        let control = self.controls.entry(descriptor).or_insert_with(|| {
            DescriptorControl::from_flags(u32::from(matches!(descriptor, 1 | 2)))
        });
        match command {
            1 => Ok(u32::from(control.close_on_exec)),
            2 => {
                if control.guard.is_some() && value & 1 == 0 {
                    return Err(EPERM);
                }
                control.close_on_exec = value & 1 != 0;
                Ok(0)
            }
            3 => Ok(control.access),
            4 => {
                let mutable = O_NONBLOCK | 0x8 | 0x40; // O_NONBLOCK, O_APPEND, O_ASYNC.
                control.access = (control.access & !mutable) | (value & mutable);
                Ok(0)
            }
            _ => Err(ENOTSUP),
        }
    }

    fn record_lock(
        &self,
        memory: &mut Memory,
        descriptor: u32,
        command: u32,
        address: u32,
    ) -> BsdResult {
        let mut file = &self.descriptors.get(&descriptor).ok_or(EBADF)?.file;
        let info = file.metadata().map_err(errno)?;
        if !info.is_file() {
            return Err(EBADF);
        }
        let mut bytes = [0; 24];
        if !memory.read_raw(address, &mut bytes) {
            return Err(EFAULT);
        }
        let mode = u16::from_le_bytes(bytes[20..22].try_into().unwrap());
        let whence = u16::from_le_bytes(bytes[22..24].try_into().unwrap());
        if !matches!(mode, 1..=3) || whence > 2 {
            return Err(EINVAL);
        }
        let access = self.controls.get(&descriptor).ok_or(EBADF)?.access & 3;
        if command != 7
            && ((mode == record_lock::READ && access == 1) || (mode == record_lock::WRITE && access == 0))
        {
            return Err(EBADF);
        }
        let origin = match whence {
            1 => file.stream_position().map_err(errno)?,
            2 => info.len(),
            _ => 0,
        };
        let relative = i64::from_le_bytes(bytes[..8].try_into().unwrap());
        let start = i128::from(origin) + i128::from(relative);
        let length = i128::from(i64::from_le_bytes(bytes[8..16].try_into().unwrap()));
        let first = start + length.min(0);
        let end = start + length.max(0);
        if first < 0 {
            return Err(EINVAL);
        }
        if start > i128::from(i64::MAX) || end > i128::from(i64::MAX) + 1 {
            return Err(84); // EOVERFLOW.
        }
        let end = if length == 0 {
            record_lock::END_OF_FILE
        } else {
            end as u64
        };
        let key = LockKey::of_file(&info);
        // Cooperating guests run inside one host process and need distinct POSIX lock owners.
        let requested = self.record_owner.request(first as u64, end, mode);
        let conflict = self.record_owner.conflict(key, requested);
        if command == 7 {
            let mode = conflict.map_or(record_lock::UNLOCK, |lock| lock.mode);
            bytes[20..22].copy_from_slice(&mode.to_le_bytes());
            if let Some(lock) = conflict {
                let length = if lock.end == record_lock::END_OF_FILE {
                    0
                } else {
                    lock.end - lock.start
                };
                bytes[..8].copy_from_slice(&lock.start.to_le_bytes());
                bytes[8..16].copy_from_slice(&length.to_le_bytes());
                bytes[16..20].copy_from_slice(&lock.pid.to_le_bytes());
                bytes[22..24].copy_from_slice(&0u16.to_le_bytes());
            }
            if !memory.write_raw(address, &bytes) {
                return Err(EFAULT);
            }
        } else if conflict.is_some() {
            return Err(if command == 8 { 35 } else { ENOTSUP }); // EAGAIN for F_SETLK.
        } else {
            self.record_owner.replace(key, requested);
        }
        Ok(0)
    }

    pub(crate) fn count(&self) -> u32 {
        3 + self.descriptors.len() as u32
            + self.local_sockets.len() as u32
            + self.network_sockets.len() as u32
            + self.queues.len() as u32
            + self.shared_descriptors.len() as u32
            + self.semaphore_descriptors.len() as u32
    }

    fn free_descriptor(&self) -> BsdResult {
        (3..FD_LIMIT)
            .find(|&fd| !self.has_descriptor(fd))
            .ok_or(EMFILE)
    }

    pub(crate) fn duplicate(
        &mut self,
        source: u32,
        minimum: u32,
        close_on_exec: bool,
    ) -> BsdResult {
        if !self.has_descriptor(source) {
            return Err(EBADF);
        }
        if minimum >= FD_LIMIT {
            return Err(EINVAL);
        }
        if self
            .controls
            .get(&source)
            .is_some_and(|control| control.guard.is_some())
        {
            return Err(EPERM);
        }
        let destination = (minimum.max(3)..FD_LIMIT)
            .find(|&descriptor| !self.has_descriptor(descriptor))
            .ok_or(EMFILE)?;
        if let Some(original) = self.descriptors.get(&source) {
            // A host duplicate shares the file offset, as two Darwin descriptors for one open
            // file do. Directory streams keep their own position and are not duplicated.
            if original.directory.is_some() {
                return Err(ENOTSUP);
            }
            let copy = Descriptor {
                file: original.file.try_clone().map_err(|_| EMFILE)?,
                directory: None,
                is_data: original.is_data,
                writable_volume: original.writable_volume,
            };
            let access = self.controls.get(&source).map_or(0, |control| control.access);
            self.descriptors.insert(destination, copy);
            self.controls.insert(
                destination,
                DescriptorControl {
                    access,
                    close_on_exec,
                    guard: None,
                },
            );
            return Ok(destination);
        }
        let original = self.network_sockets.get(&source).ok_or(ENOTSUP)?;
        let mut control = DescriptorControl::from_flags(original.status().get());
        self.network_sockets
            .insert(destination, original.duplicate());
        control.close_on_exec = close_on_exec;
        self.controls.insert(destination, control);
        Ok(destination)
    }

    pub(crate) fn kqueue(&mut self) -> BsdResult {
        let descriptor = self.free_descriptor()?;
        self.queues.insert(descriptor, events::Queue::default());
        Ok(descriptor)
    }

    pub(crate) fn select(
        &self,
        memory: &mut Memory,
        [width, read, write, exceptions, timeout]: [u32; 5],
    ) -> Result<(u32, Option<SelectWait>), u32> {
        if width > FD_SET_LIMIT {
            return Err(EINVAL);
        }
        let deadline = if timeout == 0 {
            None
        } else {
            let mut bytes = [0; 8];
            if !memory.read_raw(timeout, &mut bytes) {
                return Err(EFAULT);
            }
            let seconds = word(&bytes, 0);
            let micros = word(&bytes, 4);
            if seconds > i32::MAX as u32 || micros >= 1_000_000 {
                return Err(EINVAL);
            }
            let duration = Duration::new(u64::from(seconds), micros * 1000);
            Some(Instant::now().checked_add(duration).ok_or(EINVAL)?)
        };
        let wait = SelectWait {
            width,
            sets: [read, write, exceptions],
            deadline,
        };
        Ok(match self.poll_select(memory, &wait)? {
            Some(count) => (count, None),
            None => (0, Some(wait)),
        })
    }

    pub(crate) fn poll_select(
        &self,
        memory: &mut Memory,
        wait: &SelectWait,
    ) -> Result<Option<u32>, u32> {
        let length = wait.width.div_ceil(32) as usize * 4;
        let mut sets = [[0; FD_SET_BYTES]; 3];
        for (&pointer, set) in wait.sets.iter().zip(&mut sets) {
            if pointer != 0 && length != 0 && !memory.read_raw(pointer, &mut set[..length]) {
                return Err(EFAULT);
            }
        }
        let kinds = [READABLE, WRITABLE, EXCEPTION];
        let mut completed = [[0; FD_SET_BYTES]; 3];
        let mut count = 0;
        for descriptor in 0..wait.width {
            let index = descriptor as usize / 8;
            let bit = 1 << (descriptor % 8);
            let mut requested = 0;
            for (set, kind) in sets.iter().zip(kinds) {
                if set[index] & bit != 0 {
                    requested |= kind;
                }
            }
            if requested == 0 {
                continue;
            }
            let ready = self.descriptor_readiness(descriptor, requested)?;
            for (set, kind) in completed.iter_mut().zip(kinds) {
                if ready & kind != 0 {
                    set[index] |= bit;
                    count += 1;
                }
            }
        }
        if count == 0
            && wait
                .deadline
                .is_none_or(|deadline| Instant::now() < deadline)
        {
            return Ok(None);
        }
        for (&pointer, set) in wait.sets.iter().zip(&completed) {
            if pointer != 0 && length != 0 && !memory.write_raw(pointer, &set[..length]) {
                return Err(EFAULT);
            }
        }
        Ok(Some(count))
    }

    fn descriptor_readiness(&self, descriptor: u32, requested: u8) -> Result<u8, u32> {
        if let Some(socket) = self.network_sockets.get(&descriptor) {
            return socket.readiness(requested);
        }
        if let Some(socket) = self.local_sockets.get(&descriptor) {
            return Ok(socket.readiness() & requested);
        }
        if !self.has_descriptor(descriptor) {
            return Err(EBADF);
        }
        let ready = if self.queues.contains_key(&descriptor) {
            0
        } else {
            READABLE | WRITABLE
        };
        Ok(ready & requested)
    }

    pub(crate) fn guarded_open(
        &mut self,
        memory: &Memory,
        firmware: Option<&Firmware>,
        args: [u32; 5],
    ) -> BsdResult {
        let [path, guard, policy, flags, mode] = args;
        if flags & O_CLOEXEC == 0 || policy & GUARD_DUP == 0 || policy & !GUARD_ALL != 0 {
            return Err(EINVAL);
        }
        let token = guard_token(memory, guard)?;
        if token == 0 {
            return Err(EINVAL);
        }
        let descriptor = self.open(memory, firmware, path, flags, mode)?;
        self.controls.get_mut(&descriptor).unwrap().guard = Some((token, policy));
        Ok(descriptor)
    }

    pub(crate) fn guarded_close(
        &mut self,
        memory: &Memory,
        descriptor: u32,
        guard: u32,
    ) -> BsdResult {
        let token = guard_token(memory, guard)?;
        if !self.has_descriptor(descriptor) {
            return Err(EBADF);
        }
        let control = self.controls.get_mut(&descriptor).ok_or(EINVAL)?;
        let (required, _) = control.guard.ok_or(EINVAL)?;
        if token != required {
            return Err(EPERM);
        }
        control.guard = None;
        self.close(descriptor)
    }

    pub(crate) fn socket(
        &mut self,
        family: u32,
        kind: u32,
        protocol: u32,
        reach: crate::network::Reach,
    ) -> BsdResult {
        let descriptor = self.free_descriptor()?;
        if matches!(family, AF_INET | AF_INET6) {
            self.network_sockets
                .insert(descriptor, NetworkSocket::new(family, kind, protocol, reach)?);
        } else if (family, kind) == (PF_ROUTE, 3) {
            // SOCK_RAW. SystemConfiguration looks up routes this way for reachability.
            let (guest, replies) = NetworkSocket::pair(2)?;
            self.network_sockets.insert(descriptor, guest);
            self.route_sockets
                .insert(descriptor, (replies, reach == crate::network::Reach::Online));
        } else {
            self.local_sockets
                .insert(descriptor, Socket::new(family, kind, protocol)?);
        }
        self.controls
            .insert(descriptor, DescriptorControl::from_flags(2));
        Ok(descriptor)
    }

    pub(crate) fn socket_pair(
        &mut self,
        memory: &mut Memory,
        [family, kind, protocol, output]: [u32; 4],
    ) -> BsdResult {
        if family != 1 {
            return Err(crate::network::EAFNOSUPPORT);
        }
        if protocol != 0 {
            return Err(43); // EPROTONOSUPPORT.
        }
        let mut free = (3..FD_LIMIT).filter(|&descriptor| !self.has_descriptor(descriptor));
        let left = free.next().ok_or(EMFILE)?;
        let right = free.next().ok_or(EMFILE)?;
        let (left_socket, right_socket) = NetworkSocket::pair(kind)?;
        let mut descriptors = [0; 8];
        descriptors[..4].copy_from_slice(&left.to_le_bytes());
        descriptors[4..].copy_from_slice(&right.to_le_bytes());
        if !memory.write_raw(output, &descriptors) {
            return Err(EFAULT);
        }
        for (descriptor, socket) in [(left, left_socket), (right, right_socket)] {
            self.network_sockets.insert(descriptor, socket);
            self.controls
                .insert(descriptor, DescriptorControl::from_flags(2));
        }
        Ok(0)
    }

    pub(crate) fn pipe(&mut self) -> Result<[u32; 2], u32> {
        let mut free = (3..FD_LIMIT).filter(|&descriptor| !self.has_descriptor(descriptor));
        let read = free.next().ok_or(EMFILE)?;
        let write = free.next().ok_or(EMFILE)?;
        let (reader, writer) = NetworkSocket::pipe()?;
        for (descriptor, socket) in [(read, reader), (write, writer)] {
            self.controls.insert(descriptor, DescriptorControl::from_flags(socket.status().get()));
            self.network_sockets.insert(descriptor, socket);
        }
        Ok([read, write])
    }

    fn local_socket(&mut self, descriptor: u32) -> Result<&mut Socket, u32> {
        let error = if self.has_descriptor(descriptor) {
            ENOTSOCK
        } else {
            EBADF
        };
        self.local_sockets.get_mut(&descriptor).ok_or(error)
    }

    fn network_socket(&self, descriptor: u32) -> Result<&NetworkSocket, u32> {
        self.network_sockets.get(&descriptor).ok_or_else(|| {
            if self.has_descriptor(descriptor) {
                ENOTSOCK
            } else {
                EBADF
            }
        })
    }

    pub(crate) fn connect(
        &mut self,
        firmware: Option<&Firmware>,
        memory: &Memory,
        args: [u32; 3],
        reach: crate::network::Reach,
    ) -> BsdResult {
        let [descriptor, address, size] = args;
        if let Some(socket) = self.network_sockets.get(&descriptor) {
            return socket.connect(&socket_address(memory, address, size)?);
        }
        let local = self.local_socket(descriptor)?;
        let address = socket_address(memory, address, size)?;
        if local.accepts_dns(&address) {
            // While the host keeps the guest offline, a resolver finds nothing and notes what an
            // app looks up.
            let online = firmware.is_some_and(Firmware::network_online);
            if online || firmware.is_some_and(|firmware| !firmware.network_enabled()) {
                let resolver = crate::dns::open(local.no_sigpipe, reach)?;
                self.local_sockets.remove(&descriptor);
                self.network_sockets.insert(descriptor, resolver);
                return Ok(0);
            }
        }
        local.connect(&address, firmware).map(|()| 0)
    }

    pub(crate) fn bind(&self, memory: &Memory, [descriptor, address, size]: [u32; 3]) -> BsdResult {
        self.network_socket(descriptor)?
            .bind(&socket_address(memory, address, size)?)
    }

    fn listener(&self, descriptor: u32) -> Result<&NetworkSocket, u32> {
        if self.local_sockets.contains_key(&descriptor) {
            return Err(EOPNOTSUPP);
        }
        self.network_socket(descriptor)
    }

    pub(crate) fn listen(&self, descriptor: u32, backlog: i32) -> BsdResult {
        self.listener(descriptor)?.listen(backlog)
    }

    pub(crate) fn accept(
        &mut self,
        memory: &mut Memory,
        [descriptor, address, size]: [u32; 3],
    ) -> BsdResult {
        let listener = self.listener(descriptor)?;
        let descriptor = self.free_descriptor()?;
        let (socket, peer) = listener.accept()?;
        write_socket_address(memory, address, size, &peer)?;
        self.controls
            .insert(descriptor, DescriptorControl::from_flags(socket.status().get()));
        self.network_sockets.insert(descriptor, socket);
        Ok(descriptor)
    }

    pub(crate) fn socket_name(
        &self,
        memory: &mut Memory,
        [descriptor, address, size]: [u32; 3],
        peer: bool,
    ) -> BsdResult {
        let socket = self.network_socket(descriptor)?;
        let bytes = if peer {
            socket.peer_address()?
        } else {
            socket.local_address()?
        };
        write_socket_address(memory, address, size, &bytes)?;
        Ok(0)
    }

    pub(crate) fn socket_option(
        &mut self,
        memory: &mut Memory,
        args: [u32; 5],
        read: bool,
    ) -> BsdResult {
        let [descriptor, level, option, address, size] = args;
        let option_input = || -> Result<Option<i32>, u32> {
            let mut bytes = [0; 4];
            if !read && size != 4 {
                return Err(EINVAL);
            }
            if !memory.read_raw(if read { size } else { address }, &mut bytes) {
                return Err(EFAULT);
            }
            if read && u32::from_le_bytes(bytes) < 4 {
                return Err(EINVAL);
            }
            Ok((!read).then(|| i32::from_le_bytes(bytes)))
        };
        let result = if let Some(socket) = self.network_sockets.get_mut(&descriptor) {
            socket.option(level, option, option_input()?)?
        } else {
            let socket = self.local_socket(descriptor)?;
            if (level, option) != (0xffff, 0x1022) {
                return Err(ENOPROTOOPT); // SOL_SOCKET, SO_NOSIGPIPE.
            }
            if let Some(value) = option_input()? {
                socket.no_sigpipe = value != 0;
            }
            i32::from(socket.no_sigpipe)
        };
        if read
            && (!memory.write_raw(address, &result.to_le_bytes())
                || !memory.write_raw(size, &4u32.to_le_bytes()))
        {
            return Err(EFAULT);
        }
        Ok(0)
    }

    pub(crate) fn socket_transfer(
        &mut self,
        memory: &mut Memory,
        args: [u32; 6],
        receive: bool,
    ) -> BsdResult {
        let [descriptor, pointer, count, flags, peer, peer_size] = args;
        if count > MAX_IO {
            return Err(EINVAL);
        }
        if let Some(socket) = self.network_sockets.get(&descriptor) {
            if receive {
                return receive_network(socket, memory, [pointer, count, flags, peer, peer_size]);
            }
            let address = (peer != 0)
                .then(|| socket_address(memory, peer, peer_size))
                .transpose()?;
            let mut bytes = vec![0; count as usize];
            if !memory.read_raw(pointer, &mut bytes) {
                return Err(EFAULT);
            }
            return socket.send(&bytes, flags, address.as_deref());
        }
        let socket = self.local_socket(descriptor)?;
        if flags & !0x80 != 0 || peer != 0 {
            return Err(ENOTSUP);
        }
        if receive {
            return receive_local(socket, memory, pointer, count);
        }
        let mut bytes = vec![0; count as usize];
        if !memory.read_raw(pointer, &mut bytes) {
            return Err(EFAULT);
        }
        socket.write(&bytes)
    }

    pub(crate) fn send_socket_message(
        &mut self,
        memory: &Memory,
        [descriptor, address, flags]: [u32; 3],
    ) -> BsdResult {
        let mut message = [0; 28];
        if !memory.read_raw(address, &mut message) {
            return Err(EFAULT);
        }
        let peer = word(&message, 0);
        let control = word(&message, 16);
        let control_size = word(&message, 20);
        let bytes = socket_vectors(memory, word(&message, 8), word(&message, 12))?;
        if let Some(socket) = self.network_sockets.get(&descriptor) {
            if control_size != 0 {
                if control_size != 16 || peer != 0 {
                    return Err(ENOTSUP);
                }
                let mut rights = [0; 16];
                if !memory.read_raw(control, &mut rights) {
                    return Err(EFAULT);
                }
                if [word(&rights, 0), word(&rights, 4), word(&rights, 8)] != [16, 0xffff, 1] {
                    return Err(ENOTSUP); // SCM_RIGHTS with one Darwin socket descriptor.
                }
                let status = self.network_sockets.get(&word(&rights, 12)).ok_or(EBADF)?;
                return socket.send_dns_status(&bytes, status, flags);
            }
            let destination = (peer != 0)
                .then(|| socket_address(memory, peer, word(&message, 4)))
                .transpose()?;
            return socket.send(&bytes, flags, destination.as_deref());
        }
        if flags & !0x80 != 0 || peer != 0 || word(&message, 4) != 0 || control_size != 0 {
            return Err(ENOTSUP);
        }
        self.local_socket(descriptor)?.write(&bytes)
    }

    pub(crate) fn socket_shutdown(&mut self, descriptor: u32, how: u32) -> BsdResult {
        if let Some(socket) = self.network_sockets.get(&descriptor) {
            return socket.shutdown(how);
        }
        self.local_socket(descriptor)?.shutdown(how)
    }

    pub(crate) fn disconnect_guest_network(&mut self) {
        let descriptors: Vec<_> = self
            .network_sockets
            .iter()
            .filter_map(|(&descriptor, socket)| socket.uses_guest_network().then_some(descriptor))
            .collect();
        for descriptor in descriptors {
            let _ = self.close(descriptor);
        }
    }

    pub(crate) fn socket_wait(&self, call: u32, args: [u32; 6], error: u32) -> Option<SocketWait> {
        let descriptor = args[0];
        let socket = self.network_sockets.get(&descriptor)?;
        if socket.status().get() & O_NONBLOCK != 0 {
            return None;
        }
        let direction = match (call, error) {
            (98 | 409, 36) => WRITABLE,
            (3 | 30 | 396 | 404, 35) => READABLE,
            (4 | 397, 35) => WRITABLE,
            (28 | 402, 35) if args[2] & 0x80 == 0 => WRITABLE,
            (29 | 403, 35) if args[3] & 0x80 == 0 => READABLE,
            (133 | 413, 35) if args[3] & 0x80 == 0 => WRITABLE,
            _ => return None,
        };
        Some(SocketWait {
            call,
            args,
            direction,
            socket_id: socket.id,
        })
    }

    pub(crate) fn poll_socket(
        &mut self,
        memory: &mut Memory,
        wait: &SocketWait,
    ) -> Result<Option<u32>, u32> {
        let [descriptor, pointer, count, ..] = wait.args;
        let socket = self
            .network_sockets
            .get(&descriptor)
            .filter(|socket| socket.id == wait.socket_id)
            .ok_or(EBADF)?;
        if socket.readiness(wait.direction)? == 0 {
            return Ok(None);
        }
        let result = match wait.call {
            98 | 409 => {
                let status = self
                    .network_sockets
                    .get_mut(&descriptor)
                    .unwrap()
                    .option(0xffff, 0x1007, None)?;
                if status == 0 {
                    Ok(0)
                } else {
                    Err(status as u32)
                }
            }
            3 | 396 => self.read(memory, descriptor, pointer, count),
            30 | 404 => self.accept(memory, [descriptor, pointer, count]),
            28 | 402 => self.send_socket_message(memory, wait.args[..3].try_into().unwrap()),
            4 | 397 => {
                let mut bytes = vec![0; count.min(MAX_IO) as usize];
                if !memory.read_raw(pointer, &mut bytes) {
                    return Err(EFAULT);
                }
                self.write(descriptor, &bytes)
            }
            _ => self.socket_transfer(memory, wait.args, matches!(wait.call, 29 | 403)),
        };
        match result {
            Err(35) => Ok(None),
            result => result.map(Some),
        }
    }

    pub(crate) fn kevent(
        &mut self,
        memory: &mut Memory,
        mach: &mut Mach,
        descriptor: u32,
        args: [u32; 5],
        wide: bool,
    ) -> Result<events::Outcome, u32> {
        self.with_queue(descriptor, |files, queue| {
            queue.submit(descriptor, memory, mach, args, wide, |fd, reading| {
                files.inspect_descriptor(fd, reading)
            })
        })
    }

    pub(crate) fn poll_queue(
        &mut self,
        memory: &mut Memory,
        mach: &mut Mach,
        wait: &EventWait,
    ) -> BsdResult {
        self.with_queue(wait.descriptor, |files, queue| {
            queue.poll(memory, mach, wait.output, wait.count, |fd, reading| {
                files.inspect_descriptor(fd, reading)
            })
        })
    }

    fn with_queue<T>(
        &mut self,
        descriptor: u32,
        handle: impl FnOnce(&Self, &mut events::Queue) -> Result<T, u32>,
    ) -> Result<T, u32> {
        let mut queue = self.queues.remove(&descriptor).ok_or(EBADF)?;
        let result = handle(self, &mut queue);
        self.queues.insert(descriptor, queue);
        result
    }

    fn inspect_descriptor(
        &self,
        descriptor: u32,
        reading: bool,
    ) -> Result<Option<(i64, bool)>, u32> {
        if let Some(socket) = self.network_sockets.get(&descriptor) {
            return socket.event_readiness(reading);
        }
        let direction = if reading { READABLE } else { WRITABLE };
        if self.descriptor_readiness(descriptor, direction)? == 0 {
            return Ok(None);
        }
        if reading {
            if let Some(socket) = self.local_sockets.get(&descriptor) {
                let size = socket.available(usize::MAX)?.len() as i64;
                return Ok(Some((size, size == 0)));
            }
        }
        Ok(Some((1, false)))
    }

    pub(crate) fn open(
        &mut self,
        memory: &Memory,
        firmware: Option<&Firmware>,
        pointer: u32,
        flags: u32,
        mode: u32,
    ) -> BsdResult {
        let name = guest_path(memory, pointer)?;
        let descriptor = self.free_descriptor()?;
        let access = flags & 3;
        if access == 3 {
            return Err(EINVAL);
        }
        let modifying = access != 0 || flags & (O_CREAT | O_TRUNC) != 0;
        let path = match name.as_os_str().as_bytes() {
            b"/dev/random" | b"/dev/urandom" if !modifying => PathBuf::from("/dev/urandom"),
            b"/dev/null" if !modifying => PathBuf::from("/dev/null"),
            _ if modifying => firmware
                .ok_or(ENOENT)?
                .writable(&name, flags & O_NOFOLLOW == 0)
                .map_err(errno)?,
            _ => firmware.ok_or(ENOENT)?.resolve(&name).map_err(errno)?,
        };
        let file = if modifying {
            if flags & O_DIRECTORY != 0 {
                return Err(EINVAL);
            }
            let create = flags & O_CREAT != 0;
            OpenOptions::new()
                .read(access != 1)
                .write(access != 0 || create || flags & O_TRUNC != 0)
                .create(create)
                .create_new(create && flags & O_EXCL != 0)
                .mode(mode & !self.creation_mask & 0o777)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&path)
                .map_err(errno)?
        } else {
            if flags & O_NOFOLLOW != 0
                && firmware
                    .and_then(|firmware| firmware.resolve_link(&name).ok())
                    .is_some_and(|original| original.is_symlink())
            {
                return Err(62); // ELOOP
            }
            File::open(&path).map_err(errno)?
        };
        let info = file.metadata().map_err(errno)?;
        if flags & O_TRUNC != 0 && info.is_file() && info.len() != 0 {
            self.file_mappings
                .check_resize(LockKey::of_file(&info), 0)?;
            file.set_len(0).map_err(errno)?;
        }
        let is_data = firmware
            .and_then(|firmware| firmware.guest_path_for(&path).ok())
            .is_some_and(|guest| guest.starts_with("/private/var"));
        let writable_volume = firmware.is_some_and(|firmware| firmware.on_writable_data(&path));
        let directory = if info.is_dir() {
            let firmware = firmware.ok_or(ENOENT)?;
            let guest = firmware.guest_path_for(&path).map_err(errno)?;
            let parent = firmware
                .resolve(guest.parent().unwrap_or(&guest))
                .map_err(errno)?;
            let mut mounts = Vec::new();
            if guest == Path::new("/Applications") {
                for (name, bundle) in firmware.applications() {
                    let metadata = bundle.metadata().map_err(errno)?;
                    mounts.push(DirectoryEntry {
                        name: name.as_bytes().to_vec(),
                        inode: metadata.ino(),
                        kind: 4,
                    });
                }
            }
            Some(Directory {
                path,
                parent,
                mounts,
                entries: None,
                cursor: 0,
            })
        } else {
            if flags & O_DIRECTORY != 0 {
                return Err(ENOTDIR);
            }
            None
        };
        self.descriptors.insert(
            descriptor,
            Descriptor {
                file,
                directory,
                is_data,
                writable_volume,
            },
        );
        self.controls
            .insert(descriptor, DescriptorControl::from_flags(flags));
        Ok(descriptor)
    }

    pub(crate) fn read(
        &mut self,
        memory: &mut Memory,
        descriptor: u32,
        pointer: u32,
        count: u32,
    ) -> BsdResult {
        if self.shared_descriptors.contains_key(&descriptor) {
            return Err(ENOTSUP); // Shared-memory objects are accessed through a mapping.
        }
        if let Some(socket) = self.local_sockets.get_mut(&descriptor) {
            return receive_local(socket, memory, pointer, count.min(MAX_IO));
        }
        if let Some(socket) = self.network_sockets.get(&descriptor) {
            if socket.status().get() & 3 == 1 { return Err(EBADF); }
            return receive_network(socket, memory, [pointer, count.min(MAX_IO), 0, 0, 0]);
        }
        if self
            .controls
            .get(&descriptor)
            .is_some_and(|control| control.access & 3 == 1)
        {
            return Err(EBADF);
        }
        let descriptor = self.descriptors.get_mut(&descriptor).ok_or(EBADF)?;
        if descriptor.directory.is_some() {
            return Err(21); // EISDIR.
        }
        if count > i32::MAX as u32 {
            return Err(EINVAL);
        }
        // Copy in bounded chunks so large guest reads can reach EOF in one call.
        let mut bytes = vec![0; count.min(MAX_IO) as usize];
        let mut total = 0;
        while total < count {
            let wanted = (count - total).min(MAX_IO) as usize;
            let result = pointer.checked_add(total).ok_or(EFAULT).and_then(|address| {
                let received = descriptor.file.read(&mut bytes[..wanted]).map_err(errno)?;
                memory.write_raw(address, &bytes[..received]).then_some(received).ok_or(EFAULT)
            });
            let received = match result {
                Ok(received) => received,
                Err(_) if total != 0 => break,
                Err(error) => return Err(error),
            };
            total += received as u32;
            if received < wanted {
                break;
            }
        }
        Ok(total)
    }

    pub(crate) fn is_file_backed(&self, descriptor: u32) -> bool {
        self.descriptors.contains_key(&descriptor)
    }

    pub(crate) fn can_write(&self, descriptor: u32) -> bool {
        self.controls
            .get(&descriptor)
            .is_some_and(|control| control.access & 3 != 0)
    }

    pub(crate) fn write(&mut self, descriptor: u32, bytes: &[u8]) -> BsdResult {
        if let Some(socket) = self.local_sockets.get_mut(&descriptor) {
            return socket.write(bytes);
        }
        if let Some((replies, online)) = self.route_sockets.get(&descriptor) {
            let reply = crate::route_interfaces::route_reply(bytes, *online)?;
            replies.send(&reply, 0, None)?;
            return Ok(bytes.len() as u32);
        }
        if let Some(socket) = self.network_sockets.get(&descriptor) {
            if socket.status().get() & 3 == 0 { return Err(EBADF); }
            return socket.send(bytes, 0, None);
        }
        let control = self
            .controls
            .get(&descriptor)
            .filter(|control| control.access & 3 != 0)
            .ok_or(EBADF)?;
        let file = &mut self.descriptors.get_mut(&descriptor).ok_or(EBADF)?.file;
        if control.access & 8 != 0 {
            // O_APPEND
            file.seek(SeekFrom::End(0)).map_err(errno)?;
        }
        file.write(bytes).map(|count| count as u32).map_err(errno)
    }

    pub(crate) fn positioned_io(
        &self,
        memory: &mut Memory,
        args: [u32; 5],
        write: bool,
    ) -> BsdResult {
        let [descriptor, pointer, size, low, high] = args;
        let access = self.controls.get(&descriptor).ok_or(EBADF)?.access & 3;
        if (write && access == 0) || (!write && access == 1) {
            return Err(EBADF);
        }
        let file = self.descriptors.get(&descriptor).ok_or(EBADF)?;
        if file.directory.is_some() {
            return Err(21); // EISDIR
        }
        let offset = u64::from(low) | (u64::from(high) << 32);
        if offset > i64::MAX as u64 - u64::from(size)
            || u64::from(pointer) + u64::from(size) > 1 << 32
        {
            return Err(EINVAL);
        }
        let mut buffer = vec![0; size.min(MAX_IO) as usize];
        let mut total = 0;
        while total < size {
            let wanted = (size - total).min(MAX_IO) as usize;
            let disk = offset + u64::from(total);
            let guest = pointer + total;
            let part = if write {
                if memory.read_raw(guest, &mut buffer[..wanted]) {
                    file.file.write_at(&buffer[..wanted], disk).map_err(errno)
                } else {
                    Err(EFAULT)
                }
            } else {
                file.file
                    .read_at(&mut buffer[..wanted], disk)
                    .map_err(errno)
                    .and_then(|length| {
                        memory
                            .write_raw(guest, &buffer[..length])
                            .then_some(length)
                            .ok_or(EFAULT)
                    })
            };
            let length = match part {
                Ok(length) => length,
                Err(_) if total != 0 => break,
                Err(error) => return Err(error),
            };
            total += length as u32;
            if length < wanted {
                break;
            }
        }
        Ok(total)
    }

    pub(crate) fn close(&mut self, descriptor: u32) -> BsdResult {
        if self
            .controls
            .get(&descriptor)
            .and_then(|control| control.guard)
            .is_some_and(|(_, policy)| policy & GUARD_CLOSE != 0)
        {
            return Err(EPERM);
        }
        self.controls.remove(&descriptor);
        self.route_sockets.remove(&descriptor);
        self.locks.close(descriptor);
        for queue in self.queues.values_mut() {
            queue.remove_descriptor(descriptor);
        }
        if self.queues.remove(&descriptor).is_some()
            || self.shared_descriptors.remove(&descriptor).is_some()
            || self.semaphore_descriptors.remove(&descriptor).is_some()
            || self.local_sockets.remove(&descriptor).is_some()
            || self.network_sockets.remove(&descriptor).is_some()
        {
            return Ok(0);
        }
        let descriptor = self.descriptors.remove(&descriptor).ok_or(EBADF)?;
        if self.record_owner.volume_has_locks() {
            if let Ok(info) = descriptor.file.metadata() {
                self.record_owner.close(LockKey::of_file(&info));
            }
        }
        Ok(0)
    }

    pub(crate) fn seek(&mut self, descriptor: u32, offset: i64, whence: u32) -> Result<u64, u32> {
        if descriptor < 3
            || self.shared_descriptors.contains_key(&descriptor)
            || self.queues.contains_key(&descriptor)
            || self.local_sockets.contains_key(&descriptor)
            || self.network_sockets.contains_key(&descriptor)
        {
            return Err(29); // ESPIPE.
        }
        let open = self.descriptors.get_mut(&descriptor).ok_or(EBADF)?;
        if open.directory.is_some() {
            return Err(29);
        }
        let from = match whence {
            0 if offset >= 0 => SeekFrom::Start(offset as u64),
            1 => SeekFrom::Current(offset),
            2 => SeekFrom::End(offset),
            _ => return Err(EINVAL),
        };
        open.file.seek(from).map_err(errno)
    }

    pub(crate) fn flock(&mut self, descriptor: u32, operation: u32) -> Result<Option<u64>, u32> {
        let key = if let Some(shared) = self.shared_descriptors.get(&descriptor) {
            LockKey::Shared(shared.identity())
        } else if let Some(open) = self.descriptors.get(&descriptor) {
            let info = open.file.metadata().map_err(errno)?;
            if !info.is_file() && !info.is_dir() {
                return Err(ENOTSUP);
            }
            LockKey::File {
                device: info.dev(),
                inode: info.ino(),
            }
        } else if descriptor < 3 || self.queues.contains_key(&descriptor) {
            return Err(ENOTSUP);
        } else {
            return Err(EBADF);
        };
        self.locks.flock(descriptor, key, operation)
    }

    pub(crate) fn lock_result(&mut self, ticket: u64) -> Option<BsdResult> {
        self.locks.result(ticket)
    }

    pub(crate) fn stat64(&self, memory: &mut Memory, descriptor: u32, address: u32) -> BsdResult {
        if let Some(shared) = self.shared_descriptors.get(&descriptor) {
            let mut stat = [0; 108];
            stat[4..6].copy_from_slice(&0o100600u16.to_le_bytes());
            stat[6..8].copy_from_slice(&1u16.to_le_bytes());
            stat[16..20].copy_from_slice(&501u32.to_le_bytes());
            stat[20..24].copy_from_slice(&501u32.to_le_bytes());
            stat[60..68].copy_from_slice(&u64::from(shared.length()).to_le_bytes());
            stat[76..80].copy_from_slice(&PAGE_SIZE.to_le_bytes());
            return if memory.write_raw(address, &stat) {
                Ok(0)
            } else {
                Err(EFAULT)
            };
        }
        let (info, owner) = if descriptor < 3 {
            (Path::new("/dev/null").metadata(), 0)
        } else {
            let file = self.descriptors.get(&descriptor).ok_or(EBADF)?;
            (file.file.metadata(), guest_owner(file.writable_volume))
        };
        write_stat64(memory, address, &info.map_err(errno)?, owner)
    }

    pub(crate) fn shm_open(&mut self, memory: &Memory, name: u32, flags: u32) -> BsdResult {
        let path = guest_path(memory, name)?;
        let descriptor = self.free_descriptor()?;
        let object = self
            .shared
            .open(path.into_os_string().into_encoded_bytes(), flags)?;
        self.shared_descriptors.insert(descriptor, object);
        self.controls
            .insert(descriptor, DescriptorControl::from_flags(flags));
        Ok(descriptor)
    }

    /// `sem_open`: `create` makes the Mach semaphore when the name is new.
    pub(crate) fn semaphore_open(
        &mut self,
        name: Vec<u8>,
        flags: u32,
        create: impl FnOnce() -> Option<u32>,
    ) -> BsdResult {
        const O_CREAT: u32 = 0x200;
        const O_EXCL: u32 = 0x800;
        if name.len() > 31 {
            return Err(63); // ENAMETOOLONG: PSEMNAMLEN is 31.
        }
        let descriptor = self.free_descriptor()?;
        let port = match self.named_semaphores.get(&name) {
            Some(_) if flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL => return Err(17), // EEXIST
            Some(&port) => port,
            None if flags & O_CREAT == 0 => return Err(ENOENT),
            None => {
                let port = create().ok_or(ENOMEM)?;
                self.named_semaphores.insert(name, port);
                port
            }
        };
        self.semaphore_descriptors.insert(descriptor, port);
        Ok(descriptor)
    }

    pub(crate) fn semaphore_port(&self, descriptor: u32) -> Result<u32, u32> {
        self.semaphore_descriptors.get(&descriptor).copied().ok_or(EINVAL)
    }

    pub(crate) fn semaphore_close(&mut self, descriptor: u32) -> BsdResult {
        self.semaphore_descriptors.remove(&descriptor).map(|_| 0).ok_or(EINVAL)
    }

    /// `sem_unlink` removes the name; open descriptors keep the semaphore.
    pub(crate) fn semaphore_unlink(&mut self, name: &[u8]) -> BsdResult {
        self.named_semaphores.remove(name).map(|_| 0).ok_or(ENOENT)
    }

    pub(crate) fn ftruncate(&self, descriptor: u32, length: u64) -> BsdResult {
        if let Some(object) = self.shared_descriptors.get(&descriptor) {
            return object.truncate(length);
        }
        if let Some(open) = self.descriptors.get(&descriptor) {
            if self.can_write(descriptor) && open.directory.is_none() && length <= i64::MAX as u64 {
                let info = open.file.metadata().map_err(errno)?;
                if length < info.len() {
                    self.file_mappings
                        .check_resize(LockKey::of_file(&info), length)?;
                }
                return open.file.set_len(length).map(|()| 0).map_err(errno);
            }
            return Err(EINVAL);
        }
        if self.descriptors.contains_key(&descriptor)
            || descriptor < 3
            || self.queues.contains_key(&descriptor)
        {
            return Err(EINVAL);
        }
        Err(EBADF)
    }

    pub(crate) fn fsync(&self, descriptor: u32) -> BsdResult {
        let open = self.descriptors.get(&descriptor).ok_or(EBADF)?;
        if open.directory.is_some() || self.can_write(descriptor) {
            open.file.sync_all().map_err(errno)?;
        }
        Ok(0)
    }

    fn writable_file(&self, descriptor: u32) -> Result<&File, u32> {
        let open = self.descriptors.get(&descriptor).ok_or(EBADF)?;
        if !open.writable_volume {
            return Err(EROFS);
        }
        Ok(&open.file)
    }

    pub(crate) fn fchmod(&self, descriptor: u32, mode: u32) -> BsdResult {
        self.writable_file(descriptor)?
            .set_permissions(fs::Permissions::from_mode(mode & 0o777))
            .map(|()| 0)
            .map_err(errno)
    }

    pub(crate) fn fchown(&self, descriptor: u32, user: u32, group: u32) -> BsdResult {
        self.writable_file(descriptor)?;
        // Guest files on writable volumes always belong to mobile. Never change host ownership.
        if !matches!(user, MOBILE_ID | u32::MAX) || !matches!(group, MOBILE_ID | u32::MAX) {
            return Err(EPERM);
        }
        Ok(0)
    }

    pub(crate) fn fchflags(&self, descriptor: u32, flags: u32) -> BsdResult {
        self.writable_file(descriptor)?;
        // The guest volumes have no BSD file flags. Clearing them is already satisfied.
        if flags != 0 {
            return Err(ENOTSUP);
        }
        Ok(0)
    }

    pub(crate) fn futimes(&self, memory: &Memory, descriptor: u32, time_pointer: u32) -> BsdResult {
        let file = self.writable_file(descriptor)?;
        let times = file_times(memory, time_pointer)?;
        let times = times.as_ref().map_or(std::ptr::null(), |times| times.as_ptr());
        if unsafe { libc::futimens(file.as_raw_fd(), times) } != 0 {
            return Err(errno(io::Error::last_os_error()));
        }
        Ok(0)
    }

    pub(crate) fn fchmod_extended(
        &self,
        [descriptor, user, group, mode, security]: [u32; 5],
    ) -> BsdResult {
        self.fchown(descriptor, user, group)?;
        if !matches!(security, 0 | u32::MAX) {
            return Err(ENOTSUP);
        }
        if mode != u32::MAX {
            return self.fchmod(descriptor, mode);
        }
        Ok(0)
    }

    pub(crate) fn mmap_file(
        &self,
        memory: &mut Memory,
        vm: &mut Vm,
        [address, size, protection, flags, descriptor, low, high]: [u32; 7],
    ) -> BsdResult {
        let offset = u64::from(low) | (u64::from(high) << 32);
        if !matches!(flags, 1 | 2 | 0x12)
            || size == 0
            || protection & !7 != 0
            || offset > i64::MAX as u64
            || !offset.is_multiple_of(u64::from(PAGE_SIZE))
        {
            return Err(EINVAL);
        }
        if let Some(shared) = self.shared_descriptors.get(&descriptor) {
            if flags != 1 {
                return Err(EINVAL);
            }
            let maximum = if shared.writable { 7 } else { 5 };
            return vm.map_shared(memory, shared.backing()?, offset, size, protection, maximum);
        }
        let open = self.descriptors.get(&descriptor).ok_or(EBADF)?;
        let access = self.controls[&descriptor].access & 3;
        let file = &open.file;
        let info = file.metadata().map_err(errno)?;
        if !info.is_file() {
            return Err(ENODEV);
        }
        if access == 1 {
            return Err(13); // EACCES. All file mappings require read access.
        }
        if flags == 1 {
            if open.writable_volume && access == 2 {
                let backing = shared_memory::Backing::map_file(
                    &self.file_mappings,
                    file,
                    &info,
                    offset,
                    size,
                )?;
                return vm.map_shared(memory, backing, 0, size, protection, 7);
            }
            if protection & 2 != 0 {
                return Err(13);
            }
        }
        let mapped = vm.map_anonymous(memory, address, size, protection, flags == 0x12)?;
        if let Err(error) = copy_file_contents(memory, file, mapped, size, offset) {
            let _ = vm.deallocate(memory, mapped, size);
            return Err(error);
        }
        if flags == 1 {
            vm.restrict_mapping(mapped, size, 5);
        }
        Ok(mapped)
    }

    pub(crate) fn is_shared(&self, descriptor: u32) -> bool {
        self.shared_descriptors.contains_key(&descriptor)
    }

    pub(crate) fn statfs64(&self, memory: &mut Memory, descriptor: u32, address: u32) -> BsdResult {
        let descriptor = self.descriptors.get(&descriptor).ok_or(EBADF)?;
        let info = descriptor.file.metadata().map_err(errno)?;
        if !info.is_file() && !info.is_dir() {
            return Err(EBADF);
        }
        write_statfs64(
            memory,
            address,
            &descriptor.file,
            descriptor.is_data,
            descriptor.writable_volume,
        )
    }

    pub(crate) fn getdirentries(
        &mut self,
        memory: &mut Memory,
        [descriptor, address, capacity, offset]: [u32; 4],
        wide: bool,
    ) -> BsdResult {
        let file = self.descriptors.get_mut(&descriptor).ok_or(EBADF)?;
        let directory = file.directory.as_mut().ok_or(ENOTDIR)?;
        directory.read(memory, address, capacity.min(MAX_IO) as usize, offset, wide)
    }
}

fn socket_vectors(memory: &Memory, address: u32, count: u32) -> Result<Vec<u8>, u32> {
    if count > FD_LIMIT {
        return Err(EINVAL);
    }
    let mut vectors = vec![0; count as usize * 8];
    if !memory.read_raw(address, &mut vectors) {
        return Err(EFAULT);
    }
    let mut bytes = Vec::new();
    for vector in vectors.chunks_exact(8) {
        let start = bytes.len();
        let size = word(vector, 4) as usize;
        let end = start
            .checked_add(size)
            .filter(|&end| end <= MAX_IO as usize)
            .ok_or(EINVAL)?;
        bytes.resize(end, 0);
        if size != 0 && !memory.read_raw(word(vector, 0), &mut bytes[start..]) {
            return Err(EFAULT);
        }
    }
    Ok(bytes)
}

fn socket_address(memory: &Memory, address: u32, size: u32) -> Result<Vec<u8>, u32> {
    if !(3..=255).contains(&size) {
        return Err(EINVAL);
    }
    let mut bytes = vec![0; (size as usize).min(106)];
    if !memory.read_raw(address, &mut bytes) {
        return Err(EFAULT);
    }
    Ok(bytes)
}

fn write_socket_address(
    memory: &mut Memory,
    address: u32,
    size: u32,
    bytes: &[u8],
) -> Result<(), u32> {
    if address == 0 {
        return Ok(());
    }
    let mut capacity = [0; 4];
    if !memory.read_raw(size, &mut capacity) {
        return Err(EFAULT);
    }
    let capacity = u32::from_le_bytes(capacity) as usize;
    if !memory.write_raw(address, &bytes[..bytes.len().min(capacity)])
        || !memory.write_raw(size, &(bytes.len() as u32).to_le_bytes())
    {
        return Err(EFAULT);
    }
    Ok(())
}

fn receive_network(
    socket: &NetworkSocket,
    memory: &mut Memory,
    [address, size, flags, peer, peer_size]: [u32; 5],
) -> BsdResult {
    let mut buffer = vec![MaybeUninit::<u8>::uninit(); size as usize];
    let (count, source) = socket.receive(&mut buffer, flags, peer != 0)?;
    // recvfrom may report the datagram's full size. Only the part in our buffer was initialized.
    let bytes = unsafe {
        std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), count.min(buffer.len()))
    };
    if !memory.write_raw(address, bytes) {
        return Err(EFAULT);
    }
    write_socket_address(memory, peer, peer_size, &source)?;
    Ok(count as u32)
}

fn receive_local(socket: &mut Socket, memory: &mut Memory, address: u32, size: u32) -> BsdResult {
    let bytes = socket.available(size as usize)?;
    if !memory.write_raw(address, bytes) {
        return Err(EFAULT);
    }
    let count = bytes.len();
    socket.consume(count);
    Ok(count as u32)
}

fn guard_token(memory: &Memory, address: u32) -> Result<u64, u32> {
    let mut bytes = [0; 8];
    if !memory.read_raw(address, &mut bytes) {
        return Err(EFAULT);
    }
    Ok(u64::from_le_bytes(bytes))
}

fn copy_file_contents(
    memory: &mut Memory,
    file: &File,
    address: u32,
    size: u32,
    offset: u64,
) -> Result<(), u32> {
    let mut buffer = vec![0; size.min(MAX_IO) as usize];
    let mut cursor = 0;
    while cursor < size {
        let count = ((size - cursor) as usize).min(buffer.len());
        let received = match file.read_at(&mut buffer[..count], offset + u64::from(cursor)) {
            Ok(received) => received,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(errno(error)),
        };
        if !memory.write_raw(address + cursor, &buffer[..received]) {
            return Err(EFAULT);
        }
        if received < count {
            break;
        }
        cursor += received as u32;
    }
    Ok(())
}

impl Directory {
    fn read(
        &mut self,
        memory: &mut Memory,
        address: u32,
        capacity: usize,
        offset: u32,
        wide: bool,
    ) -> BsdResult {
        if self.entries.is_none() {
            let entries = self.all_entries().map_err(errno)?;
            self.entries = Some(entries);
        }
        let entries = self.entries.as_ref().unwrap();
        let header_size = if wide { 21 } else { 8 };
        let mut cursor = self.cursor;
        let mut output = Vec::new();
        for entry in &entries[self.cursor..] {
            let size = (header_size + entry.name.len() + 1).next_multiple_of(4);
            if output.len() + size > capacity {
                if output.is_empty() {
                    return Err(EINVAL);
                }
                break;
            }
            if wide {
                output.extend(entry.inode.to_le_bytes());
                output.extend((cursor as u64 + 1).to_le_bytes());
                output.extend((size as u16).to_le_bytes());
                output.extend((entry.name.len() as u16).to_le_bytes());
                output.push(entry.kind);
            } else {
                output.extend((entry.inode as u32).to_le_bytes());
                output.extend((size as u16).to_le_bytes());
                output.extend([entry.kind, entry.name.len() as u8]);
            }
            output.extend(&entry.name);
            output.resize(output.len() + size - header_size - entry.name.len(), 0);
            cursor += 1;
        }
        let position = self.cursor as u64;
        if !memory.write_raw(address, &output)
            || !memory.write_raw(offset, &position.to_le_bytes()[..if wide { 8 } else { 4 }])
        {
            return Err(EFAULT);
        }
        self.cursor = cursor;
        Ok(output.len() as u32)
    }

    fn all_entries(&self) -> io::Result<Vec<DirectoryEntry>> {
        let entry = |name: Vec<u8>, metadata: std::fs::Metadata| DirectoryEntry {
            name,
            inode: metadata.ino(),
            kind: ((metadata.mode() >> 12) & 0xf) as u8,
        };
        let mut entries = vec![
            entry(b".".to_vec(), self.path.metadata()?),
            entry(b"..".to_vec(), self.parent.metadata()?),
        ];
        for item in self.path.read_dir()? {
            let item = item?;
            entries.push(entry(
                item.file_name().as_bytes().to_vec(),
                item.path().symlink_metadata()?,
            ));
        }
        entries.extend_from_slice(&self.mounts);
        entries[2..].sort_unstable_by(|left, right| left.name.cmp(&right.name));
        Ok(entries)
    }
}

pub(crate) fn guest_path(memory: &Memory, address: u32) -> Result<PathBuf, u32> {
    let mut bytes = Vec::new();
    for index in 0..1024 {
        let mut byte = [0];
        let pointer = address.checked_add(index).ok_or(EFAULT)?;
        if !memory.read_raw(pointer, &mut byte) {
            return Err(EFAULT);
        }
        if byte[0] == 0 {
            return Ok(PathBuf::from(Path::new(OsStr::from_bytes(&bytes))));
        }
        bytes.push(byte[0]);
    }
    Err(63) // ENAMETOOLONG
}

pub(crate) fn errno(error: io::Error) -> u32 {
    // Translate the host result to Darwin errno values at the syscall boundary.
    if error.raw_os_error() == Some(libc::ELOOP) {
        return 62;
    }
    if error.raw_os_error() == Some(libc::EXDEV) {
        return 18;
    }
    match error.kind() {
        io::ErrorKind::NotFound => ENOENT,
        io::ErrorKind::PermissionDenied => 13,
        io::ErrorKind::InvalidInput => EINVAL,
        io::ErrorKind::AlreadyExists => 17,
        io::ErrorKind::NotADirectory => 20,
        io::ErrorKind::IsADirectory => 21,
        io::ErrorKind::ReadOnlyFilesystem => EROFS,
        io::ErrorKind::DirectoryNotEmpty => 66,
        io::ErrorKind::Interrupted => 4,
        io::ErrorKind::WouldBlock => 35,
        io::ErrorKind::NotSeekable => 29,
        io::ErrorKind::OutOfMemory => ENOMEM,
        _ => EIO,
    }
}

pub(crate) fn link(
    memory: &Memory,
    firmware: Option<&Firmware>,
    source: u32,
    target: u32,
) -> BsdResult {
    let source = guest_path(memory, source)?;
    let target = guest_path(memory, target)?;
    let firmware = firmware.ok_or(ENOENT)?;
    let source = firmware.writable(&source, true).map_err(errno)?;
    let target = firmware.writable(&target, false).map_err(errno)?;
    if source.metadata().map_err(errno)?.is_dir() {
        return Err(EPERM);
    }
    fs::hard_link(source, target).map(|()| 0).map_err(errno)
}

pub(crate) fn unlink(memory: &Memory, firmware: Option<&Firmware>, pointer: u32) -> BsdResult {
    let path = guest_path(memory, pointer)?;
    let firmware = firmware.ok_or(ENOENT)?;
    let info = firmware
        .resolve_link(&path)
        .and_then(|host| host.symlink_metadata())
        .map_err(errno)?;
    if info.is_dir() {
        return Err(EPERM);
    }
    fs::remove_file(firmware.writable(&path, false).map_err(errno)?)
        .map(|()| 0)
        .map_err(errno)
}

pub(crate) fn chmod(
    memory: &Memory,
    firmware: Option<&Firmware>,
    pointer: u32,
    mode: u32,
) -> BsdResult {
    let guest = guest_path(memory, pointer)?;
    let host = firmware
        .ok_or(ENOENT)?
        .writable(&guest, true)
        .map_err(errno)?;
    fs::set_permissions(host, fs::Permissions::from_mode(mode & 0o777))
        .map(|()| 0)
        .map_err(errno)
}

pub(crate) fn utimes(
    memory: &Memory,
    firmware: Option<&Firmware>,
    name: u32,
    time_pointer: u32,
) -> BsdResult {
    let path = guest_path(memory, name)?;
    let host = firmware
        .ok_or(ENOENT)?
        .writable(&path, true)
        .map_err(errno)?;
    let path = CString::new(host.as_os_str().as_bytes()).map_err(|_| EINVAL)?;
    let times = file_times(memory, time_pointer)?;
    let times = times.as_ref().map_or(std::ptr::null(), |times| times.as_ptr());
    if unsafe { libc::utimensat(libc::AT_FDCWD, path.as_ptr(), times, 0) } != 0 {
        return Err(errno(io::Error::last_os_error()));
    }
    Ok(0)
}

fn file_times(memory: &Memory, pointer: u32) -> Result<Option<[libc::timespec; 2]>, u32> {
    if pointer == 0 {
        return Ok(None);
    }
    let mut bytes = [0; 16];
    if !memory.read_raw(pointer, &mut bytes) {
        return Err(EFAULT);
    }
    let mut times = [libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    }; 2];
    for (time, raw) in times.iter_mut().zip(bytes.as_chunks::<8>().0) {
        let fraction = word(raw, 4);
        if fraction >= 1_000_000 {
            return Err(EINVAL);
        }
        time.tv_sec = (word(raw, 0) as i32).into();
        time.tv_nsec = (fraction * 1000).into();
    }
    Ok(Some(times))
}

pub(crate) fn chown(
    memory: &Memory,
    firmware: Option<&Firmware>,
    pointer: u32,
    user: u32,
    group: u32,
) -> BsdResult {
    if !matches!(user, MOBILE_ID | u32::MAX) || !matches!(group, MOBILE_ID | u32::MAX) {
        return Err(EPERM);
    }
    let guest = guest_path(memory, pointer)?;
    let firmware = firmware.ok_or(ENOENT)?;
    firmware
        .writable(&guest, true)
        .and_then(fs::metadata)
        .map_err(errno)?;
    // The data volume always presents mobile ownership. Host IDs stay private to the host.
    Ok(0)
}

pub(crate) fn gethostuuid(memory: &mut Memory, output: u32, timeout: u32) -> BsdResult {
    if !memory.read_raw(timeout, &mut [0; 8]) || !memory.write_raw(output, &PLATFORM_UUID) {
        return Err(EFAULT);
    }
    Ok(0)
}

fn mkdir(memory: &Memory, firmware: Option<&Firmware>, pointer: u32, mode: u32) -> BsdResult {
    let path = guest_path(memory, pointer)?;
    let firmware = firmware.ok_or(ENOENT)?;
    if firmware
        .resolve_link(&path)
        .is_ok_and(|host| host.symlink_metadata().is_ok())
    {
        return Err(17); // EEXIST
    }
    DirBuilder::new()
        .mode(mode & 0o777)
        .create(firmware.writable(&path, false).map_err(errno)?)
        .map(|()| 0)
        .map_err(errno)
}

pub(crate) fn rmdir(memory: &Memory, firmware: Option<&Firmware>, pointer: u32) -> BsdResult {
    let path = guest_path(memory, pointer)?;
    let path = firmware
        .ok_or(ENOENT)?
        .writable(&path, false)
        .map_err(errno)?;
    fs::remove_dir(path).map(|()| 0).map_err(errno)
}

pub(crate) fn rename(
    memory: &Memory,
    firmware: Option<&Firmware>,
    source: u32,
    target: u32,
) -> BsdResult {
    let source = guest_path(memory, source)?;
    let target = guest_path(memory, target)?;
    let firmware = firmware.ok_or(ENOENT)?;
    let source = firmware.writable(&source, false).map_err(errno)?;
    let target = firmware.writable(&target, false).map_err(errno)?;
    fs::rename(source, target).map(|()| 0).map_err(errno)
}

pub(crate) fn get_audit_address(memory: &mut Memory, address: u32, length: u32) -> BsdResult {
    let mut record = [0; 48];
    if (length as usize) < record.len() {
        return Err(EINVAL);
    }
    record[0..4].copy_from_slice(&u32::MAX.to_le_bytes()); // AU_DEFAUDITID.
    record[16..20].copy_from_slice(&4u32.to_le_bytes()); // AU_IPv4.
    if !memory.write_raw(address, &record) {
        return Err(EFAULT);
    }
    Ok(0)
}

pub(crate) fn getrusage(memory: &mut Memory, who: u32, output: u32) -> BsdResult {
    if !matches!(who, 0 | u32::MAX) {
        return Err(EINVAL);
    }
    let mut record = [0; 72];
    if who == 0 {
        let mut time = MaybeUninit::<libc::timespec>::uninit();
        if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, time.as_mut_ptr()) } != 0 {
            return Err(errno(io::Error::last_os_error()));
        }
        let time = unsafe { time.assume_init() };
        record[..4].copy_from_slice(&(time.tv_sec as u32).to_le_bytes());
        record[4..8].copy_from_slice(&((time.tv_nsec / 1_000) as u32).to_le_bytes());
    }
    memory.write_raw(output, &record).then_some(0).ok_or(EFAULT)
}

pub(crate) fn getdtablesize() -> u32 {
    FD_LIMIT
}

pub(crate) fn getrlimit(
    memory: &mut Memory,
    resource: u32,
    address: u32,
    stack_size: u32,
) -> BsdResult {
    let limit = match resource & !0x1000 {
        3 => stack_size,
        8 => FD_LIMIT,
        _ => return Err(EINVAL),
    };
    let mut record = [0; 16];
    record[..8].copy_from_slice(&u64::from(limit).to_le_bytes());
    record[8..].copy_from_slice(&u64::from(limit).to_le_bytes());
    if !memory.write_raw(address, &record) {
        return Err(EFAULT);
    }
    Ok(0)
}

pub(crate) fn stat_path(
    memory: &mut Memory,
    firmware: Option<&Firmware>,
    path: u32,
    output: u32,
    follow_final: bool,
    legacy: bool,
) -> BsdResult {
    let name = guest_path(memory, path)?;
    let firmware = firmware.ok_or(ENOENT)?;
    let host = if follow_final {
        firmware.resolve(&name)
    } else {
        firmware.resolve_link(&name)
    }
    .map_err(errno)?;
    let info = host.symlink_metadata().map_err(errno)?;
    let owner = guest_owner(firmware.on_writable_data(&host));
    if legacy {
        write_legacy_stat(memory, output, &info, owner)
    } else {
        write_stat64(memory, output, &info, owner)
    }
}

pub(crate) fn empty_acl(memory: &mut Memory, address: u32, length: u32) -> BsdResult {
    // Virtual volumes have no ACL records. Darwin leaves the buffer untouched and returns zero size.
    if address != 0 && !memory.write_raw(length, &[0; 4]) {
        return Err(EFAULT);
    }
    Ok(0)
}

pub(crate) fn readlink(
    memory: &mut Memory,
    firmware: Option<&Firmware>,
    pointer: u32,
    output: u32,
    capacity: u32,
) -> BsdResult {
    if capacity == 0 {
        return Err(EINVAL);
    }
    let name = guest_path(memory, pointer)?;
    let path = firmware.ok_or(ENOENT)?.resolve_link(&name).map_err(errno)?;
    let target = path.read_link().map_err(errno)?;
    let bytes = target.as_os_str().as_bytes();
    let bytes = &bytes[..bytes.len().min(capacity as usize)];
    if !memory.write_raw(output, bytes) {
        return Err(EFAULT);
    }
    Ok(bytes.len() as u32)
}

pub(crate) fn getattrlist(
    memory: &mut Memory,
    firmware: Option<&Firmware>,
    [pointer, attributes, output, capacity, options]: [u32; 5],
) -> BsdResult {
    const RETURNED: u32 = 0x80000000;
    const COMMON: u32 = 0x8803ceab | 0x8627de2f;
    let mut bytes = [0; 24];
    if !memory.read_raw(attributes, &mut bytes) {
        return Err(EFAULT);
    }
    if word(&bytes, 0) as u16 != 5 || capacity < 4 {
        return Err(EINVAL);
    }
    let (common, volume, directory, file, fork) = (
        word(&bytes, 4),
        word(&bytes, 8),
        word(&bytes, 12),
        word(&bytes, 16),
        word(&bytes, 20),
    );
    if options & !13 != 0
        || options & 8 != 0 && common & RETURNED == 0
        || common & !COMMON != 0
        || directory & !5 != 0
        || file & !0x3601 != 0
        || volume != 0
        || fork != 0
    {
        return Err(ENOTSUP);
    }
    let firmware = firmware.ok_or(ENOENT)?;
    let guest = guest_path(memory, pointer)?;
    let host = if options & 1 != 0 {
        firmware.resolve_link(&guest)
    } else {
        firmware.resolve(&guest)
    }
    .map_err(errno)?;
    let info = host.symlink_metadata().map_err(errno)?;
    let name = firmware.guest_path_for(&host).map_err(errno)?;
    let is_directory = info.is_dir();
    let parent = if common & 0x04000080 != 0 {
        firmware
            .resolve(name.parent().unwrap_or(&name))
            .map_err(errno)?
            .metadata()
            .map_err(errno)?
            .ino()
    } else {
        0
    };
    let vnode = match info.mode() >> 12 {
        8 => 1,
        4 => 2,
        6 => 3,
        2 => 4,
        10 => 5,
        12 => 6,
        1 => 7,
        _ => 0,
    };
    let mut record = vec![0; 4];
    let mut references = Vec::new();
    if common & RETURNED != 0 {
        for value in [
            common,
            0,
            if is_directory { directory } else { 0 },
            if is_directory { 0 } else { file },
            0,
        ] {
            record.extend(value.to_le_bytes());
        }
    }
    if common & 1 != 0 {
        references.push((
            record.len(),
            name.file_name().unwrap_or(OsStr::new("/")).as_bytes(),
        ));
        record.extend([0; 8]);
    }
    if common & 2 != 0 {
        record.extend((info.dev() as u32).to_le_bytes());
    }
    if common & 4 != 0 {
        record.extend(info.dev().to_le_bytes());
    }
    if common & 8 != 0 {
        record.extend((vnode as u32).to_le_bytes());
    }
    for (flag, value) in [(0x20, info.ino()), (0x80, parent)] {
        if common & flag != 0 {
            record.extend((value as u32).to_le_bytes());
            record.extend([0; 4]); // The guest does not expose inode generations.
        }
    }
    for (flag, (seconds, nanos)) in [
        (0x200, creation_time(&info)),
        (0x400, (info.mtime(), info.mtime_nsec())),
        (0x800, (info.ctime(), info.ctime_nsec())),
        (0x1000, (info.atime(), info.atime_nsec())),
    ] {
        if common & flag != 0 {
            record.extend((seconds as u32).to_le_bytes());
            record.extend((nanos as u32).to_le_bytes());
        }
    }
    if common & 0x4000 != 0 {
        record.extend([0; 32]);
    }
    let owner = guest_owner(firmware.on_writable_data(&host));
    for (flag, value) in [
        (0x8000, owner),
        (0x10000, owner),
        (0x20000, info.mode()),
        (0x40000, 0),
        (0x200000, 5),
    ] {
        if common & flag != 0 {
            record.extend(value.to_le_bytes());
        }
    }
    if common & 0x02000000 != 0 {
        record.extend(info.ino().to_le_bytes());
    }
    if common & 0x04000000 != 0 {
        record.extend(parent.to_le_bytes());
    }
    if common & 0x08000000 != 0 {
        references.push((record.len(), name.as_os_str().as_bytes()));
        record.extend([0; 8]);
    }
    if (if is_directory { directory } else { file }) & 1 != 0 {
        record.extend((info.nlink() as u32).to_le_bytes());
    }
    if is_directory {
        if directory & 4 != 0 {
            record.extend(
                u32::from(name == Path::new("/") || name == Path::new("/private/var"))
                    .to_le_bytes(),
            );
        }
    } else {
        for (flag, value) in [
            (0x200, info.size()),
            (0x400, info.blocks() * 512),
            (0x1000, 0),
            (0x2000, 0),
        ] {
            if file & flag != 0 {
                record.extend(value.to_le_bytes());
            }
        }
    }
    for (offset, value) in references {
        let distance = (record.len() - offset) as u32;
        let size = (value.len() + 1) as u32;
        record[offset..offset + 4].copy_from_slice(&distance.to_le_bytes());
        record[offset + 4..offset + 8].copy_from_slice(&size.to_le_bytes());
        record.extend(value);
        record.resize((record.len() + 1).next_multiple_of(4), 0);
    }
    let size = record.len() as u32;
    let returned = size.min(capacity);
    let reported = if options & 4 != 0 { size } else { returned };
    record[..4].copy_from_slice(&reported.to_le_bytes());
    if !memory.write_raw(output, &record[..returned as usize]) {
        return Err(EFAULT);
    }
    Ok(0)
}

pub(crate) fn access(
    memory: &Memory,
    firmware: Option<&Firmware>,
    pointer: u32,
    mode: u32,
) -> BsdResult {
    if mode & !7 != 0 {
        return Err(EINVAL);
    }
    let name = guest_path(memory, pointer)?;
    if name.as_os_str().is_empty() {
        return Err(ENOENT);
    }
    let firmware = firmware.ok_or(ENOENT)?;
    let path = firmware.resolve(&name).map_err(errno)?;
    if mode & 2 != 0 && !firmware.on_writable_data(&path) {
        return Err(EROFS);
    }
    let path = CString::new(path.as_os_str().as_bytes()).map_err(|_| EINVAL)?;
    if unsafe { libc::access(path.as_ptr(), mode as i32) } != 0 {
        return Err(errno(io::Error::last_os_error()));
    }
    Ok(0)
}

fn guest_owner(writable_volume: bool) -> u32 {
    if writable_volume {
        MOBILE_ID
    } else {
        0
    }
}

fn write_stat64(
    memory: &mut Memory,
    output: u32,
    info: &std::fs::Metadata,
    owner: u32,
) -> BsdResult {
    let mut bytes = [0; 108];
    bytes[0..4].copy_from_slice(&(info.dev() as u32).to_le_bytes());
    bytes[4..6].copy_from_slice(&(info.mode() as u16).to_le_bytes());
    bytes[6..8].copy_from_slice(&(info.nlink() as u16).to_le_bytes());
    bytes[8..16].copy_from_slice(&info.ino().to_le_bytes());
    bytes[16..20].copy_from_slice(&owner.to_le_bytes());
    bytes[20..24].copy_from_slice(&owner.to_le_bytes());
    bytes[24..28].copy_from_slice(&(info.rdev() as u32).to_le_bytes());
    let times = [
        (info.atime(), info.atime_nsec()),
        (info.mtime(), info.mtime_nsec()),
        (info.ctime(), info.ctime_nsec()),
        creation_time(info),
    ];
    for (slot, (sec, nanos)) in bytes[28..60].as_chunks_mut::<8>().0.iter_mut().zip(times) {
        slot[..4].copy_from_slice(&(sec as u32).to_le_bytes());
        slot[4..].copy_from_slice(&(nanos as u32).to_le_bytes());
    }
    bytes[60..68].copy_from_slice(&info.size().to_le_bytes());
    bytes[68..76].copy_from_slice(&info.blocks().to_le_bytes());
    bytes[76..80].copy_from_slice(&(info.blksize() as u32).to_le_bytes());
    // The read-only firmware view does not expose host file flags or inode generations.
    if !memory.write_raw(output, &bytes) {
        return Err(EFAULT);
    }
    Ok(0)
}

fn creation_time(info: &std::fs::Metadata) -> (i64, i64) {
    info.created()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or((0, 0), |time| {
            (time.as_secs() as i64, i64::from(time.subsec_nanos()))
        })
}

fn write_legacy_stat(
    memory: &mut Memory,
    output: u32,
    info: &std::fs::Metadata,
    owner: u32,
) -> BsdResult {
    // The old Darwin ARM stat ABI uses a 32-bit inode and has no creation timestamp.
    let mut bytes = [0; 96];
    for (slot, value) in bytes[..24].as_chunks_mut::<4>().0.iter_mut().zip([
        info.dev() as u32,
        info.ino() as u32,
        (info.mode() & 0xffff) | ((info.nlink() as u32 & 0xffff) << 16),
        owner,
        owner,
        info.rdev() as u32,
    ]) {
        *slot = value.to_le_bytes();
    }
    let times = [(info.atime(), info.atime_nsec()), (info.mtime(), info.mtime_nsec()), (info.ctime(), info.ctime_nsec())];
    for (slot, (sec, nanos)) in bytes[24..48].as_chunks_mut::<8>().0.iter_mut().zip(times) {
        slot[..4].copy_from_slice(&(sec as u32).to_le_bytes());
        slot[4..].copy_from_slice(&(nanos as u32).to_le_bytes());
    }
    bytes[48..56].copy_from_slice(&info.size().to_le_bytes());
    bytes[56..64].copy_from_slice(&info.blocks().to_le_bytes());
    bytes[64..68].copy_from_slice(&(info.blksize() as u32).to_le_bytes());
    if !memory.write_raw(output, &bytes) { return Err(EFAULT); }
    Ok(0)
}

pub(crate) fn statfs64(
    memory: &mut Memory,
    firmware: Option<&Firmware>,
    pointer: u32,
    address: u32,
) -> BsdResult {
    let name = guest_path(memory, pointer)?;
    let firmware = firmware.ok_or(ENOENT)?;
    let path = firmware.resolve(&name).map_err(errno)?;
    let file = File::open(&path).map_err(errno)?;
    write_statfs64(
        memory,
        address,
        &file,
        firmware
            .guest_path_for(&path)
            .is_ok_and(|guest| guest.starts_with("/private/var")),
        firmware.on_writable_data(&path),
    )
}

pub(crate) fn getfsstat64(
    memory: &mut Memory,
    firmware: Option<&Firmware>,
    [output, capacity, flags]: [u32; 3],
) -> BsdResult {
    if !matches!(flags, 0 | 1 | 2 | 4) || capacity > i32::MAX as u32 {
        return Err(EINVAL);
    }
    let firmware = firmware.ok_or(ENOENT)?;
    let mounts = [Path::new("/"), Path::new("/private/var")];
    if output == 0 {
        return Ok(mounts.len() as u32);
    }
    let count = mounts.len().min(capacity as usize / STATFS64_SIZE);
    for (index, mount) in mounts.into_iter().take(count).enumerate() {
        let path = firmware.resolve(mount).map_err(errno)?;
        let file = File::open(&path).map_err(errno)?;
        let address = output
            .checked_add((index * STATFS64_SIZE) as u32)
            .ok_or(EFAULT)?;
        write_statfs64(
            memory,
            address,
            &file,
            index != 0,
            firmware.on_writable_data(&path),
        )?;
    }
    Ok(count as u32)
}

const STATFS64_SIZE: usize = 2168;

fn write_statfs64(
    memory: &mut Memory,
    address: u32,
    file: &File,
    is_data: bool,
    writable: bool,
) -> BsdResult {
    let mut stat = MaybeUninit::<libc::statvfs>::uninit();
    // The platform fills a native record; the guest receives the fixed ARM Darwin layout below.
    if unsafe { libc::fstatvfs(file.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return Err(errno(io::Error::last_os_error()));
    }
    let stat = unsafe { stat.assume_init() };
    let mut bytes = [0; STATFS64_SIZE];
    let block_size = if stat.f_frsize == 0 {
        stat.f_bsize
    } else {
        stat.f_frsize
    };
    bytes[0..4].copy_from_slice(&(block_size as u32).to_le_bytes());
    bytes[4..8].copy_from_slice(&(stat.f_bsize as u32).to_le_bytes());
    for (slot, value) in bytes[8..48].as_chunks_mut::<8>().0.iter_mut().zip([
        stat.f_blocks as u64,
        stat.f_bfree as u64,
        stat.f_bavail as u64,
        stat.f_files as u64,
        stat.f_ffree as u64,
    ]) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    let volume = if is_data { 2u32 } else { 1 };
    let flags = 0x1000 | u32::from(!writable); // MNT_LOCAL and MNT_RDONLY.
    for (slot, value) in bytes[48..72]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip([volume, 17, 0, 17, flags, 0])
    {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    bytes[72..75].copy_from_slice(b"hfs");
    let mounted: &[u8] = if is_data { b"/private/var" } else { b"/" };
    bytes[88..88 + mounted.len()].copy_from_slice(mounted);
    let device = if is_data {
        b"/dev/disk0s2"
    } else {
        b"/dev/disk0s1"
    };
    bytes[1112..1112 + device.len()].copy_from_slice(device);
    if !memory.write_raw(address, &bytes) {
        return Err(EFAULT);
    }
    Ok(0)
}

pub(crate) fn sysctl(
    memory: &mut Memory,
    firmware: Option<&Firmware>,
    process: &crate::process_info::ProcessInfo,
    stack_top: u32,
    [name, count, output, size, new, new_size]: [u32; 6],
) -> BsdResult {
    if !(1..=16).contains(&count) || size == 0 {
        return Err(EINVAL);
    }
    let mut mib = [0; 64];
    let mib = &mut mib[..count as usize * 4];
    if !memory.read_raw(name, mib) {
        return Err(EFAULT);
    }
    let fd_limit = FD_LIMIT.to_le_bytes();
    let stack_top = stack_top.to_le_bytes();
    let one = 1u32.to_le_bytes();
    let page = PAGE_SIZE.to_le_bytes();
    let memory_size = (512u64 * 1024 * 1024).to_le_bytes();
    let build = firmware.map_or(b"9A334\0".as_slice(), |firmware| firmware.build);
    let darwin = firmware.map_or(b"11.0.0\0".as_slice(), |firmware| firmware.darwin);
    let values: [(u32, u32, &[u8], &[u8]); 12] = [
        (1, 1, b"kern.ostype", b"Darwin\0"),
        (1, 2, b"kern.osrelease", darwin),
        (1, 10, b"kern.hostname", b"portquarry\0"),
        (1, 29, b"kern.maxfilesperproc", &fd_limit),
        (1, 35, b"kern.usrstack", &stack_top),
        (1, 65, b"kern.osversion", build),
        (6, 1, b"hw.machine", b"iPhone3,1\0"),
        (6, 2, b"hw.model", b"N90AP\0"),
        (6, 3, b"hw.ncpu", &one),
        (6, 7, b"hw.pagesize", &page),
        (6, 24, b"hw.memsize", &memory_size),
        (6, 25, b"hw.availcpu", &one),
    ];
    let mut oid = [0; 8];
    let interfaces;
    let process_record;
    let value: &[u8] =
        if count == 2 && crate::macho::word(mib, 0) == 0 && crate::macho::word(mib, 4) == 3 {
            if new == 0 || !(1..=128).contains(&new_size) {
                return Err(EINVAL);
            }
            let mut bytes = [0; 128];
            let key = &mut bytes[..new_size as usize];
            if !memory.read_raw(new, key) {
                return Err(EFAULT);
            }
            let key = key.strip_suffix(&[0]).unwrap_or(key);
            let (group, number, _, _) = values
                .iter()
                .find(|(_, _, name, _)| *name == key)
                .ok_or(ENOENT)?;
            oid[..4].copy_from_slice(&group.to_le_bytes());
            oid[4..].copy_from_slice(&number.to_le_bytes());
            &oid
        } else {
            if new != 0 || new_size != 0 {
                return Err(1); // EPERM
            }
            let group = crate::macho::word(mib, 0);
            match (count, group) {
                (2, group) => {
                    values
                        .iter()
                        .find(|(a, b, _, _)| *a == group && *b == crate::macho::word(mib, 4))
                        .ok_or(ENOENT)?
                        .3
                }
                (4, 1) if word(mib, 4) == 14 && word(mib, 8) == 1 => {
                    // CTL_KERN, KERN_PROC, KERN_PROC_PID. Only this guest process is visible.
                    if word(mib, 12) == process.pid() {
                        process_record = process.kinfo_proc();
                        &process_record
                    } else {
                        &[]
                    }
                }
                (6, 4)
                    if crate::macho::word(mib, 4) == 17
                        && crate::macho::word(mib, 8) == 0
                        && crate::macho::word(mib, 16) == 3 =>
                {
                    let online = firmware.is_some_and(Firmware::network_online);
                    interfaces = crate::route_interfaces::interface_list(
                        online,
                        word(mib, 12),
                        word(mib, 20),
                    );
                    &interfaces
                }
                _ => return Err(ENOENT),
            }
        };
    if output != 0 {
        let mut capacity = [0; 4];
        if !memory.read_raw(size, &mut capacity) {
            return Err(EFAULT);
        }
        if (u32::from_le_bytes(capacity) as usize) < value.len() {
            return Err(12); // ENOMEM
        }
        if !memory.write_raw(output, value) {
            return Err(EFAULT);
        }
    }
    if !memory.write_raw(size, &(value.len() as u32).to_le_bytes()) {
        return Err(EFAULT);
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kern_proc_pid_returns_the_guest_process_in_the_32_bit_layout() {
        let process = crate::process_info::ProcessInfo::new(42, b"/Applications/Test.app/Test");
        let mut memory = Memory::new();
        assert!(memory.map(0x1000, u64::from(PAGE_SIZE), 3));
        for (index, value) in [1, 14, 1, 42].into_iter().enumerate() {
            memory.write32(0x1000 + index as u32 * 4, value).unwrap();
        }
        assert_eq!(sysctl(&mut memory, None, &process, 0, [0x1000, 4, 0, 0x1010, 0, 0]), Ok(0));
        assert_eq!(memory.read32(0x1010).unwrap(), 492);
        assert_eq!(sysctl(&mut memory, None, &process, 0, [0x1000, 4, 0x1100, 0x1010, 0, 0]), Ok(0));
        assert_eq!(memory.read32(0x1110).unwrap(), 0); // No guest process is traced.
        assert_eq!(memory.read32(0x1118).unwrap(), 42);
        let mut name = [0; 5];
        assert!(memory.read_raw(0x1100 + 163, &mut name));
        assert_eq!(&name, b"Test\0");
        memory.write32(0x100c, 43).unwrap();
        assert_eq!(sysctl(&mut memory, None, &process, 0, [0x1000, 4, 0, 0x1010, 0, 0]), Ok(0));
        assert_eq!(memory.read32(0x1010).unwrap(), 0);
    }

    #[test]
    fn named_semaphores_follow_posix_open_and_unlink_rules() {
        let mut files = Files::default();
        let mut next = 100;
        let mut create = || {
            next += 4;
            Some(next)
        };
        assert_eq!(files.semaphore_open(b"/q".to_vec(), 0, &mut create), Err(ENOENT));
        let first = files.semaphore_open(b"/q".to_vec(), 0x200, &mut create).unwrap();
        assert_eq!(files.semaphore_open(b"/q".to_vec(), 0xa00, &mut create), Err(17));
        let second = files.semaphore_open(b"/q".to_vec(), 0, &mut create).unwrap();
        assert_ne!(first, second);
        assert_eq!(files.semaphore_port(first), files.semaphore_port(second));
        assert_eq!(files.semaphore_unlink(b"/q"), Ok(0));
        assert_eq!(files.semaphore_unlink(b"/q"), Err(ENOENT));
        assert_eq!(files.semaphore_port(first), Ok(104), "open descriptors outlive the name");
        assert_eq!(files.semaphore_close(first), Ok(0));
        assert_eq!(files.semaphore_port(first), Err(EINVAL));
        assert_eq!(files.close(second), Ok(0));
        assert_eq!(files.semaphore_open(vec![b'a'; 32], 0x200, &mut create), Err(63));
    }

    #[test]
    fn anonymous_pipe_has_directional_access_and_eof() {
        let mut memory = Memory::new();
        assert!(memory.map(0x1000, u64::from(PAGE_SIZE), 3));
        let mut files = Files::default();
        let [reader, writer] = files.pipe().unwrap();
        assert_eq!(files.read(&mut memory, writer, 0x1000, 3), Err(EBADF));
        assert_eq!(files.write(reader, b"hey"), Err(EBADF));
        assert_eq!(files.descriptor_readiness(reader, READABLE), Ok(0));
        assert_eq!(files.write(writer, b"hey"), Ok(3));
        assert_eq!(files.descriptor_readiness(reader, READABLE), Ok(READABLE));
        assert_eq!(files.read(&mut memory, reader, 0x1000, 3), Ok(3));
        let mut bytes = [0; 3];
        assert!(memory.read_raw(0x1000, &mut bytes));
        assert_eq!(&bytes, b"hey");
        assert_eq!(files.close(writer), Ok(0));
        assert_eq!(files.read(&mut memory, reader, 0x1000, 3), Ok(0));
    }

    #[test]
    fn regular_file_reads_continue_past_the_scratch_buffer() -> io::Result<()> {
        let file = tempfile::tempfile()?;
        assert_eq!(file.write_at(b"edge", u64::from(MAX_IO - 2))?, 4);
        let mut files = Files::default();
        files.descriptors.insert(
            3,
            Descriptor {
                file,
                directory: None,
                is_data: false,
                writable_volume: false,
            },
        );
        let mut memory = Memory::new();
        let address = 0x1000;
        let count = MAX_IO + PAGE_SIZE;
        assert!(memory.map(address, u64::from(count), 3));
        assert_eq!(files.read(&mut memory, 3, address, count), Ok(MAX_IO + 2));
        let mut boundary = [0; 4];
        assert!(memory.read_raw(address + MAX_IO - 2, &mut boundary));
        assert_eq!(&boundary, b"edge");
        assert_eq!(files.read(&mut memory, 3, address, 1), Ok(0));
        Ok(())
    }

    #[test]
    fn duplicated_files_share_one_offset() -> io::Result<()> {
        let file = tempfile::tempfile()?;
        assert_eq!(file.write_at(b"abcdef", 0)?, 6);
        let mut files = Files::default();
        files.descriptors.insert(
            3,
            Descriptor {
                file,
                directory: None,
                is_data: false,
                writable_volume: false,
            },
        );
        let copy = files.duplicate(3, 0, false).unwrap();
        assert_ne!(copy, 3);
        let mut memory = Memory::new();
        assert!(memory.map(0x1000, u64::from(PAGE_SIZE), 3));
        assert_eq!(files.read(&mut memory, 3, 0x1000, 3), Ok(3));
        assert_eq!(files.read(&mut memory, copy, 0x1000, 3), Ok(3));
        let mut bytes = [0; 3];
        assert!(memory.read_raw(0x1000, &mut bytes));
        assert_eq!(&bytes, b"def");
        assert_eq!(files.close(3), Ok(0));
        assert_eq!(files.read(&mut memory, copy, 0x1000, 3), Ok(0));
        Ok(())
    }

    #[test]
    fn absent_acl_leaves_the_buffer_untouched() {
        let mut memory = Memory::new();
        assert!(memory.map(0x1000, u64::from(PAGE_SIZE), 3));
        memory.write32(0x1000, 0xaabbccdd).unwrap();
        memory.write32(0x1004, 128).unwrap();
        assert_eq!(empty_acl(&mut memory, 0x1000, 0x1004), Ok(0));
        assert_eq!(memory.read32(0x1000).unwrap(), 0xaabbccdd);
        assert_eq!(memory.read32(0x1004).unwrap(), 0);
        assert_eq!(empty_acl(&mut memory, 0, 0), Ok(0));
        assert_eq!(empty_acl(&mut memory, 0x1000, 0), Err(EFAULT));
    }

    #[test]
    fn socket_listener_errors_distinguish_invalid_handles() {
        let mut files = Files::default();
        let socket = files.socket(1, 1, 0, crate::network::Reach::Offline).unwrap();
        assert_eq!(files.listen(u32::MAX, 1), Err(EBADF));
        assert_eq!(files.listen(1, 1), Err(ENOTSOCK));
        assert_eq!(files.listen(socket, 1), Err(EOPNOTSUPP));
        let tcp = files.socket(AF_INET, 1, 0, crate::network::Reach::Offline).unwrap();
        assert_eq!(files.listen(tcp, 1), Err(EOPNOTSUPP));
    }

    #[test]
    fn writes_persist_only_in_the_mounted_guest_data_volume() -> io::Result<()> {
        let workspace = tempfile::tempdir()?;
        let system = workspace.path().join("firmware");
        let core_services = system.join("System/Library/CoreServices");
        fs::create_dir_all(&core_services)?;
        let profile = [("ProductVersion", "6.0"), ("ProductBuildVersion", "10A403")]
            .into_iter()
            .map(|(name, value)| (name.to_owned(), plist::Value::String(value.into())))
            .collect();
        plist::Value::Dictionary(profile)
            .to_file_xml(core_services.join("SystemVersion.plist"))
            .map_err(io::Error::other)?;
        fs::create_dir_all(system.join("private/var/tmp"))?;
        std::os::unix::fs::symlink("private/var", system.join("var"))?;
        let data = workspace.path().join("device");
        fs::create_dir_all(data.join("tmp"))?;
        std::os::unix::fs::symlink(&core_services, data.join("outside"))?;
        let mut firmware = Firmware::read(&system)?;
        assert!(firmware.mount_data(&system.join("private/var")).is_err());
        firmware.mount_data(&data)?;
        assert!(firmware.resolve(Path::new("/var/mobile/Documents"))?.is_dir());
        assert!(Firmware::read(&system)?.mount_data(&data).is_err());

        let mut memory = Memory::new();
        assert!(memory.map(0x1000, u64::from(PAGE_SIZE), 3));
        assert!(memory.write_raw(0x1000, b"/var/tmp/file\0"));
        assert!(memory.write_raw(0x1100, b"/private/var/tmp/saved\0"));
        assert!(memory.write_raw(0x1200, b"/System/test\0"));
        assert!(memory.write_raw(0x1300, b"/var/outside/test\0"));
        assert!(memory.write_raw(0x1400, b"/tmp/saved\0"));
        assert!(memory.write_raw(0x1500, b"ab"));
        assert!(memory.write_raw(0x1600, b"com.apple.test\0"));

        let mut files = Files::for_firmware(Some(&firmware), 42);
        let mut vm = Vm::default();
        assert_eq!(
            files.open(&memory, Some(&firmware), 0x1200, O_CREAT | 2, 0o644),
            Err(EROFS)
        );
        assert_eq!(
            files.open(&memory, Some(&firmware), 0x1300, O_CREAT | 2, 0o644),
            Err(13)
        );
        let descriptor = files
            .open(&memory, Some(&firmware), 0x1000, O_CREAT | 2, 0o644)
            .unwrap();
        assert_eq!(files.fchown(descriptor, 0, 0), Err(EPERM));
        assert_eq!(
            files.fchmod_extended([descriptor, MOBILE_ID, u32::MAX, 0o600, 0]),
            Ok(0)
        );
        assert_eq!(fs::metadata(data.join("tmp/file"))?.mode() & 0o777, 0o600);
        assert_eq!(files.fchflags(descriptor, 0), Ok(0));
        assert_eq!(files.fchflags(descriptor, 2), Err(ENOTSUP));
        let times = [31_i32, 1000, 32, 2000].map(i32::to_le_bytes).concat();
        assert!(memory.write_raw(0x1700, &times));
        assert_eq!(files.futimes(&memory, descriptor, 0x1700), Ok(0));
        let metadata = fs::metadata(data.join("tmp/file"))?;
        assert_eq!((metadata.mtime(), metadata.mtime_nsec()), (32, 2_000_000));
        assert_eq!(access(&memory, Some(&firmware), 0x1000, 2), Ok(0));
        assert_eq!(
            files.positioned_io(&mut memory, [descriptor, 0x1500, 2, 1, 0], true),
            Ok(2)
        );
        assert_eq!(files.seek(descriptor, 0, 1), Ok(0));
        assert_eq!(files.fsync(descriptor), Ok(0));
        assert_eq!(files.ftruncate(descriptor, u64::from(2 * PAGE_SIZE)), Ok(0));
        let mapping = files
            .mmap_file(
                &mut memory,
                &mut vm,
                [0, PAGE_SIZE, 3, 1, descriptor, PAGE_SIZE, 0],
            )
            .unwrap();
        let alias = files
            .mmap_file(
                &mut memory,
                &mut vm,
                [0, 2 * PAGE_SIZE, 1, 1, descriptor, 0, 0],
            )
            .unwrap();
        assert!(memory.write_raw(mapping, b"cd"));
        let mut shared = [0; 2];
        assert!(memory.read_raw(alias + PAGE_SIZE, &mut shared));
        assert_eq!(&shared, b"cd");
        assert_eq!(vm.sync(&memory, mapping, PAGE_SIZE, 0x10), Ok(0));
        let second_firmware = firmware.clone();
        let mut second = Files::for_firmware(Some(&second_firmware), 43);
        let second_descriptor = second
            .open(&memory, Some(&second_firmware), 0x1000, 2, 0o644)
            .unwrap();
        assert_eq!(second.ftruncate(second_descriptor, 3), Err(EBUSY));
        assert_eq!(
            second.open(&memory, Some(&second_firmware), 0x1000, O_TRUNC | 2, 0o644),
            Err(EBUSY)
        );
        vm.deallocate(&mut memory, alias, 2 * PAGE_SIZE).unwrap();
        assert_eq!(files.close(descriptor), Ok(0));
        assert!(memory.read_raw(mapping, &mut shared));
        assert_eq!(&shared, b"cd");
        let descriptor = files
            .open(&memory, Some(&firmware), 0x1000, 2, 0o644)
            .unwrap();
        vm.deallocate(&mut memory, mapping, PAGE_SIZE).unwrap();
        assert_eq!(
            &fs::read(data.join("tmp/file"))?[PAGE_SIZE as usize..][..2],
            b"cd"
        );
        assert_eq!(second.ftruncate(second_descriptor, 3), Ok(0));
        assert_eq!(
            files.extended_attribute(
                &mut memory,
                Some(&firmware),
                237,
                [descriptor, 0x1600, 0x1500, 2, 0, 0],
            ),
            Ok(0)
        );
        assert_eq!(files.close(descriptor), Ok(0));
        assert_eq!(rename(&memory, Some(&firmware), 0x1000, 0x1100), Ok(0));
        assert_eq!(fs::read(data.join("tmp/saved"))?, b"\0ab");
        assert_eq!(
            files.extended_attribute(
                &mut memory,
                Some(&firmware),
                234,
                [0x1400, 0x1600, 0x1700, 2, 0, 0],
            ),
            Ok(2)
        );
        let mut attribute = [0; 2];
        assert!(memory.read_raw(0x1700, &mut attribute));
        assert_eq!(&attribute, b"ab");
        assert_eq!(
            firmware.resolve(Path::new("/tmp/saved"))?,
            data.join("tmp/saved").canonicalize()?
        );
        assert_eq!(unlink(&memory, Some(&firmware), 0x1400), Ok(0));
        assert!(!system.join("private/var/tmp/file").exists());
        assert!(!core_services.join("test").exists());
        drop(firmware);
        assert!(Firmware::read(&system)?.mount_data(&data).is_err());
        drop(second_firmware);
        Firmware::read(&system)?.mount_data(&data)?;
        Ok(())
    }
}
