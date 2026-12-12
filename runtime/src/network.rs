use crate::bsd::{self, EINVAL, ENOTSUP};
use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use std::cell::Cell;
use std::io;
use std::mem::MaybeUninit;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::ptr;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const AF_INET: u32 = 2;
pub(crate) const AF_INET6: u32 = 30;
pub(crate) const EAFNOSUPPORT: u32 = 47;
pub(crate) const ENOPROTOOPT: u32 = 42;
const SOL_SOCKET: u32 = 0xffff;
const SO_NOSIGPIPE: u32 = 0x1022;
const SO_NREAD: u32 = 0x1020;
const SO_ERROR: u32 = 0x1007;
pub(crate) const READABLE: u8 = 1;
pub(crate) const WRITABLE: u8 = 2;
pub(crate) const EXCEPTION: u8 = 4;
static NEXT_SOCKET: AtomicU64 = AtomicU64::new(1);
/// How many times the guest tried to reach the network while the host's setting kept it off.
static BLOCKED_ATTEMPTS: AtomicU64 = AtomicU64::new(0);

/// How many times, since this process started, an iOS 6 guest tried to reach an address
/// beyond the host loopback, or to look up a name, while Guest network access was off. A host
/// can watch it to suggest turning the setting on.
pub fn blocked_network_attempts() -> u64 {
    BLOCKED_ATTEMPTS.load(Ordering::Relaxed)
}

pub(crate) fn note_blocked_attempt() {
    BLOCKED_ATTEMPTS.fetch_add(1, Ordering::Relaxed);
}

/// Where a guest socket's traffic can go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reach {
    /// The host's network.
    Online,
    /// Only the host loopback, as the guest's Wi-Fi switch or the host's Guest network access
    /// setting is off.
    Offline,
    /// Only the host loopback, as the host's Guest network access setting is off, for an app
    /// whose attempts to go further are counted.
    Blocked,
}

#[repr(C, align(8))]
struct Control([u8; 64]);

pub(crate) struct NetworkSocket {
    pub(crate) id: u64,
    socket: Rc<SocketState>,
}

struct SocketState {
    host: Socket,
    family: u32,
    kind: Type,
    no_sigpipe: Cell<bool>,
    status: Cell<u32>,
    dns: bool,
    /// Created while the guest network was off: like a phone without a connection, the socket
    /// works on the host loopback, and anything else is unreachable.
    offline: bool,
    /// The host's setting, rather than the guest's Wi-Fi switch, kept it offline.
    blocked: bool,
}

impl NetworkSocket {
    pub(crate) fn new(family: u32, kind: u32, protocol: u32, reach: Reach) -> Result<Self, u32> {
        let domain = match family {
            AF_INET => Domain::IPV4,
            AF_INET6 => Domain::IPV6,
            _ => return Err(EAFNOSUPPORT),
        };
        let (kind, protocol) = match (kind, protocol) {
            (1, 0 | 6) => (Type::STREAM, Protocol::TCP),
            (2, 0 | 17) => (Type::DGRAM, Protocol::UDP),
            (1 | 2, _) => return Err(43), // EPROTONOSUPPORT.
            _ => return Err(44),          // ESOCKTNOSUPPORT.
        };
        let host = Socket::new(domain, kind, Some(protocol)).map_err(socket_error)?;
        let mut socket = Self::from_host(host, family, kind, false, false)?;
        let state = Rc::get_mut(&mut socket.socket).expect("new socket");
        state.offline = reach != Reach::Online;
        state.blocked = reach == Reach::Blocked;
        Ok(socket)
    }

    pub(crate) fn resolver(host: Socket, no_sigpipe: bool) -> Result<Self, u32> {
        Self::from_host(host, 1, Type::STREAM, no_sigpipe, true)
    }

    pub(crate) fn pair(kind: u32) -> Result<(Self, Self), u32> {
        let kind = match kind {
            1 => Type::STREAM,
            2 => Type::DGRAM,
            _ => return Err(43), // EPROTONOSUPPORT.
        };
        let (left, right) = Socket::pair(Domain::UNIX, kind, None).map_err(socket_error)?;
        Ok((
            Self::from_host(left, 1, kind, false, false)?,
            Self::from_host(right, 1, kind, false, false)?,
        ))
    }

    pub(crate) fn pipe() -> Result<(Self, Self), u32> {
        let (reader, writer) = Self::pair(1)?;
        reader.status().set(0);
        writer.status().set(1);
        Ok((reader, writer))
    }

    fn from_host(
        host: Socket,
        family: u32,
        kind: Type,
        no_sigpipe: bool,
        dns: bool,
    ) -> Result<Self, u32> {
        host.set_nonblocking(true).map_err(socket_error)?;
        #[cfg(target_vendor = "apple")]
        host.set_nosigpipe(true).map_err(socket_error)?;
        Ok(Self {
            id: NEXT_SOCKET.fetch_add(1, Ordering::Relaxed),
            socket: Rc::new(SocketState {
                host,
                family,
                kind,
                no_sigpipe: Cell::new(no_sigpipe),
                status: Cell::new(2),
                dns,
                offline: false,
                blocked: false,
            }),
        })
    }

    pub(crate) fn duplicate(&self) -> Self {
        Self {
            id: NEXT_SOCKET.fetch_add(1, Ordering::Relaxed),
            socket: Rc::clone(&self.socket),
        }
    }

    pub(crate) fn status(&self) -> &Cell<u32> {
        &self.socket.status
    }

    pub(crate) fn uses_guest_network(&self) -> bool {
        !self.socket.offline && (self.socket.dns || matches!(self.socket.family, AF_INET | AF_INET6))
    }

    pub(crate) fn connect(&self, raw: &[u8]) -> Result<u32, u32> {
        self.socket
            .host
            .connect(&self.reachable(raw)?)
            .map_err(socket_error)?;
        Ok(0)
    }

    pub(crate) fn readiness(&self, directions: u8) -> Result<u8, u32> {
        self.poll(directions).map(|(ready, _)| ready)
    }

    pub(crate) fn event_readiness(&self, reading: bool) -> Result<Option<(i64, bool)>, u32> {
        let (ready, eof) = self.poll(if reading { READABLE } else { WRITABLE })?;
        if ready == 0 {
            return Ok(None);
        }
        let available = if reading {
            i64::from(self.pending_bytes()?)
        } else {
            1
        };
        Ok(Some((available, eof)))
    }

    fn poll(&self, directions: u8) -> Result<(u8, bool), u32> {
        let flags = [
            (READABLE, libc::POLLIN),
            (WRITABLE, libc::POLLOUT),
            (EXCEPTION, libc::POLLPRI),
        ];
        let events = flags
            .iter()
            .filter(|(bit, _)| directions & bit != 0)
            .fold(0, |events, (_, flag)| events | flag);
        let mut poll = libc::pollfd {
            fd: self.socket.host.as_raw_fd(),
            events,
            revents: 0,
        };
        syscall_result(unsafe { libc::poll(&mut poll, 1, 0) })?;
        let alerts = libc::POLLHUP | libc::POLLERR;
        if poll.revents & alerts != 0 {
            poll.revents |= libc::POLLIN | libc::POLLOUT;
        }
        let ready = flags
            .into_iter()
            .filter(|(_, flag)| poll.revents & flag != 0)
            .fold(0, |ready, (bit, _)| ready | bit)
            & directions;
        Ok((ready, poll.revents & libc::POLLHUP != 0))
    }

    pub(crate) fn bind(&self, raw: &[u8]) -> Result<u32, u32> {
        let mut address = self.address(raw)?.as_socket().ok_or(EINVAL)?;
        if address.ip().is_unspecified() {
            let loopback = match address {
                SocketAddr::V4(_) => IpAddr::V4(Ipv4Addr::LOCALHOST),
                SocketAddr::V6(_) => IpAddr::V6(Ipv6Addr::LOCALHOST),
            };
            address.set_ip(loopback);
        }
        if !address.ip().is_loopback() {
            return Err(49); // EADDRNOTAVAIL. Guest listeners stay on the host loopback.
        }
        self.socket
            .host
            .bind(&address.into())
            .map_err(socket_error)?;
        Ok(0)
    }

    fn check_listener_address(&self) -> Result<(), u32> {
        if self.socket.kind != Type::STREAM || !matches!(self.socket.family, AF_INET | AF_INET6) {
            return Err(bsd::EOPNOTSUPP);
        }
        // An unbound socket would listen on every interface.
        let address = self.socket.host.local_addr().map_err(socket_error)?;
        if !address.as_socket().is_some_and(|address| address.ip().is_loopback()) {
            return Err(bsd::EOPNOTSUPP);
        }
        Ok(())
    }

    pub(crate) fn listen(&self, backlog: i32) -> Result<u32, u32> {
        self.check_listener_address()?;
        self.socket.host.listen(backlog).map_err(socket_error)?;
        Ok(0)
    }

    pub(crate) fn accept(&self) -> Result<(Self, Vec<u8>), u32> {
        self.check_listener_address()?;
        let (host, peer) = self.socket.host.accept().map_err(socket_error)?;
        let mut accepted = Self::from_host(
            host,
            self.socket.family,
            self.socket.kind,
            self.socket.no_sigpipe.get(),
            false,
        )?;
        let state = Rc::get_mut(&mut accepted.socket).expect("new socket");
        state.status.set(self.socket.status.get());
        state.offline = self.socket.offline;
        state.blocked = self.socket.blocked;
        Ok((accepted, encode_address(&peer)?))
    }

    pub(crate) fn local_address(&self) -> Result<Vec<u8>, u32> {
        if self.socket.family == 1 {
            return Ok(vec![2, 1]);
        }
        let address = self.socket.host.local_addr().map_err(socket_error)?;
        encode_address(&address)
    }

    pub(crate) fn peer_address(&self) -> Result<Vec<u8>, u32> {
        if self.socket.family == 1 {
            return Ok(vec![2, 1]);
        }
        let address = self.socket.host.peer_addr().map_err(socket_error)?;
        encode_address(&address)
    }

    pub(crate) fn receive(
        &self,
        buffer: &mut [MaybeUninit<u8>],
        flags: u32,
        peer: bool,
    ) -> Result<(usize, Vec<u8>), u32> {
        let flags = message_flags(flags)?;
        if peer {
            let (count, source) = self
                .socket
                .host
                .recv_from_with_flags(buffer, flags)
                .map_err(socket_error)?;
            // Connected TCP sockets can omit the source on recvfrom.
            let source = source.as_socket().map_or_else(Vec::new, pack_address);
            Ok((count, source))
        } else {
            let count = self
                .socket
                .host
                .recv_with_flags(buffer, flags)
                .map_err(socket_error)?;
            Ok((count, Vec::new()))
        }
    }

    pub(crate) fn send(
        &self,
        bytes: &[u8],
        flags: u32,
        destination: Option<&[u8]>,
    ) -> Result<u32, u32> {
        let flags = send_flags(flags)?;
        let count = if let Some(destination) = destination {
            self.socket
                .host
                .send_to_with_flags(bytes, &self.reachable(destination)?, flags)
        } else {
            self.socket.host.send_with_flags(bytes, flags)
        };
        count.map(|length| length as u32).map_err(socket_error)
    }

    pub(crate) fn send_dns_status(
        &self,
        buffer: &[u8],
        status: &Self,
        flags: u32,
    ) -> Result<u32, u32> {
        // The only right that crosses the emulated Unix socket is the resolver's private
        // status channel. Guest network and host file descriptors are never transferable.
        if !self.socket.dns
            || status.socket.family != 1
            || status.socket.kind != Type::STREAM
            || status.socket.dns
            || buffer.is_empty()
        {
            return Err(ENOTSUP);
        }
        let flags = send_flags(flags)?;
        let mut control = Control([0; 64]);
        let mut vector = libc::iovec {
            iov_base: buffer.as_ptr().cast_mut().cast(),
            iov_len: buffer.len(),
        };
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &mut vector;
        message.msg_iovlen = 1;
        message.msg_control = control.0.as_mut_ptr().cast();
        let fd_size = size_of::<RawFd>() as u32;
        let sent = unsafe {
            message.msg_controllen = libc::CMSG_SPACE(fd_size) as _;
            let header = libc::CMSG_FIRSTHDR(&message);
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(fd_size) as _;
            ptr::write_unaligned(
                libc::CMSG_DATA(header).cast::<RawFd>(),
                status.socket.host.as_raw_fd(),
            );
            libc::sendmsg(self.socket.host.as_raw_fd(), &message, flags)
        };
        if sent < 0 {
            return Err(socket_error(io::Error::last_os_error()));
        }
        Ok(sent as u32)
    }

    pub(crate) fn shutdown(&self, how: u32) -> Result<u32, u32> {
        let how = match how {
            0 => Shutdown::Read,
            1 => Shutdown::Write,
            2 => Shutdown::Both,
            _ => return Err(EINVAL),
        };
        self.socket.host.shutdown(how).map_err(socket_error)?;
        Ok(0)
    }

    pub(crate) fn option(&mut self, level: u32, name: u32, value: Option<i32>) -> Result<i32, u32> {
        if (level, name) == (SOL_SOCKET, SO_NOSIGPIPE) {
            if let Some(value) = value {
                self.socket.no_sigpipe.set(value != 0);
            }
            return Ok(i32::from(self.socket.no_sigpipe.get()));
        }
        if (level, name) == (SOL_SOCKET, SO_NREAD) {
            if value.is_some() {
                return Err(ENOPROTOOPT);
            }
            return self.pending_bytes();
        }
        let (host_level, host_option) = socket_option(level, name).ok_or(ENOPROTOOPT)?;
        let fd = self.socket.host.as_raw_fd();
        let size = size_of::<i32>() as libc::socklen_t;
        if let Some(value) = value {
            let status = unsafe {
                libc::setsockopt(fd, host_level, host_option, (&raw const value).cast(), size)
            };
            return syscall_result(status).map(|()| 0);
        }
        let mut result = 0i32;
        let mut length = size;
        let status = unsafe {
            libc::getsockopt(
                fd,
                host_level,
                host_option,
                (&raw mut result).cast(),
                &mut length,
            )
        };
        syscall_result(status)?;
        if (level, name) == (SOL_SOCKET, SO_ERROR) && result != 0 {
            result = socket_error(io::Error::from_raw_os_error(result)) as i32;
        }
        Ok(result)
    }

    fn pending_bytes(&self) -> Result<i32, u32> {
        let mut waiting = 0i32;
        let result =
            unsafe { libc::ioctl(self.socket.host.as_raw_fd(), libc::FIONREAD, &mut waiting) };
        syscall_result(result).map(|()| waiting)
    }

    /// The address to connect or send to, which for a socket made while offline must be on
    /// the host loopback.
    fn reachable(&self, raw: &[u8]) -> Result<SockAddr, u32> {
        let address = self.address(raw)?;
        if self.socket.offline && !address.as_socket().is_some_and(|address| address.ip().is_loopback()) {
            if self.socket.blocked {
                note_blocked_attempt();
            }
            return Err(51); // ENETUNREACH.
        }
        Ok(address)
    }

    fn address(&self, raw: &[u8]) -> Result<SockAddr, u32> {
        if raw.len() < 2 {
            return Err(EINVAL);
        }
        if u32::from(raw[1]) != self.socket.family {
            return Err(EAFNOSUPPORT);
        }
        let address = match self.socket.family {
            AF_INET if raw.len() >= 16 => {
                let port = u16::from_be_bytes(raw[2..4].try_into().unwrap());
                let ip = Ipv4Addr::from(<[u8; 4]>::try_from(&raw[4..8]).unwrap());
                SocketAddr::V4(SocketAddrV4::new(ip, port))
            }
            AF_INET6 if raw.len() >= 28 => {
                let port = u16::from_be_bytes(raw[2..4].try_into().unwrap());
                let flow = u32::from_be_bytes(raw[4..8].try_into().unwrap());
                if flow > 0xfffff {
                    return Err(EINVAL);
                }
                let ip = Ipv6Addr::from(<[u8; 16]>::try_from(&raw[8..24]).unwrap());
                let scope = u32::from_le_bytes(raw[24..28].try_into().unwrap());
                SocketAddr::V6(SocketAddrV6::new(ip, port, flow, scope))
            }
            _ => return Err(EINVAL),
        };
        Ok(address.into())
    }
}

pub(crate) fn read_dns_message(
    stream: &UnixStream,
    mut remaining: &mut [u8],
    status: &mut Option<OwnedFd>,
) -> io::Result<()> {
    #[cfg(target_vendor = "apple")]
    let flags = 0;
    #[cfg(not(target_vendor = "apple"))]
    let flags = libc::MSG_CMSG_CLOEXEC;
    while !remaining.is_empty() {
        let mut control = Control([0; 64]);
        let mut vector = libc::iovec {
            iov_base: remaining.as_mut_ptr().cast(),
            iov_len: remaining.len(),
        };
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &mut vector;
        message.msg_iovlen = 1;
        message.msg_control = control.0.as_mut_ptr().cast();
        message.msg_controllen = control.0.len() as _;
        let received = unsafe { libc::recvmsg(stream.as_raw_fd(), &mut message, flags) };
        if received < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if received == 0 {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        }
        let mut invalid = message.msg_flags & libc::MSG_CTRUNC != 0;
        unsafe {
            let mut header = libc::CMSG_FIRSTHDR(&message);
            while !header.is_null() {
                if (*header).cmsg_level == libc::SOL_SOCKET
                    && (*header).cmsg_type == libc::SCM_RIGHTS
                {
                    let length =
                        ((*header).cmsg_len as usize).saturating_sub(libc::CMSG_LEN(0) as usize);
                    let count = length / size_of::<RawFd>();
                    let descriptors = libc::CMSG_DATA(header).cast::<RawFd>();
                    for index in 0..count {
                        let fd = OwnedFd::from_raw_fd(ptr::read_unaligned(descriptors.add(index)));
                        let cloexec = libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
                        if status.is_some() || cloexec != 0 {
                            invalid = true;
                        } else {
                            *status = Some(fd);
                        }
                    }
                }
                header = libc::CMSG_NXTHDR(&message, header);
            }
        }
        if invalid {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid guest DNS status channel",
            ));
        }
        remaining = &mut remaining[received as usize..];
    }
    Ok(())
}

fn encode_address(address: &SockAddr) -> Result<Vec<u8>, u32> {
    Ok(pack_address(address.as_socket().ok_or(EAFNOSUPPORT)?))
}

fn pack_address(address: SocketAddr) -> Vec<u8> {
    match address {
        SocketAddr::V4(address) => {
            let mut bytes = vec![0; 16];
            bytes[..2].copy_from_slice(&[16, AF_INET as u8]);
            bytes[2..4].copy_from_slice(&address.port().to_be_bytes());
            bytes[4..8].copy_from_slice(&address.ip().octets());
            bytes
        }
        SocketAddr::V6(address) => {
            let mut bytes = vec![0; 28];
            bytes[..2].copy_from_slice(&[28, AF_INET6 as u8]);
            bytes[2..4].copy_from_slice(&address.port().to_be_bytes());
            bytes[4..8].copy_from_slice(&address.flowinfo().to_be_bytes());
            bytes[8..24].copy_from_slice(&address.ip().octets());
            bytes[24..28].copy_from_slice(&address.scope_id().to_le_bytes());
            bytes
        }
    }
}

fn socket_option(level: u32, name: u32) -> Option<(i32, i32)> {
    let pair = match (level, name) {
        (SOL_SOCKET, 0x0004) => (libc::SOL_SOCKET, libc::SO_REUSEADDR),
        (SOL_SOCKET, 0x0008) => (libc::SOL_SOCKET, libc::SO_KEEPALIVE),
        (SOL_SOCKET, 0x0010) => (libc::SOL_SOCKET, libc::SO_DONTROUTE),
        (SOL_SOCKET, 0x0020) => (libc::SOL_SOCKET, libc::SO_BROADCAST),
        (SOL_SOCKET, 0x0100) => (libc::SOL_SOCKET, libc::SO_OOBINLINE),
        (SOL_SOCKET, 0x0200) => (libc::SOL_SOCKET, libc::SO_REUSEPORT),
        (SOL_SOCKET, 0x1001) => (libc::SOL_SOCKET, libc::SO_SNDBUF),
        (SOL_SOCKET, 0x1002) => (libc::SOL_SOCKET, libc::SO_RCVBUF),
        (SOL_SOCKET, 0x1003) => (libc::SOL_SOCKET, libc::SO_SNDLOWAT),
        (SOL_SOCKET, 0x1004) => (libc::SOL_SOCKET, libc::SO_RCVLOWAT),
        (SOL_SOCKET, SO_ERROR) => (libc::SOL_SOCKET, libc::SO_ERROR),
        (SOL_SOCKET, 0x1008) => (libc::SOL_SOCKET, libc::SO_TYPE),
        (0, 3) => (libc::IPPROTO_IP, libc::IP_TOS),
        (0, 4) => (libc::IPPROTO_IP, libc::IP_TTL),
        (6, 1) => (libc::IPPROTO_TCP, libc::TCP_NODELAY),
        (41, 4) => (libc::IPPROTO_IPV6, libc::IPV6_UNICAST_HOPS),
        (41, 27) => (libc::IPPROTO_IPV6, libc::IPV6_V6ONLY),
        _ => return None,
    };
    Some(pair)
}

fn message_flags(value: u32) -> Result<i32, u32> {
    if value & !0xff != 0 {
        return Err(ENOTSUP);
    }
    let mapping = [
        libc::MSG_OOB,
        libc::MSG_PEEK,
        libc::MSG_DONTROUTE,
        libc::MSG_EOR,
        libc::MSG_TRUNC,
        libc::MSG_CTRUNC,
        libc::MSG_WAITALL,
    ];
    Ok(mapping
        .into_iter()
        .enumerate()
        .filter(|(bit, _)| value & (1 << bit) != 0)
        .fold(0, |flags, (_, host)| flags | host))
}

fn send_flags(value: u32) -> Result<i32, u32> {
    let flags = message_flags(value)?;
    #[cfg(not(target_vendor = "apple"))]
    let flags = flags | libc::MSG_NOSIGNAL;
    Ok(flags)
}

fn syscall_result(result: i32) -> Result<(), u32> {
    if result < 0 {
        Err(socket_error(io::Error::last_os_error()))
    } else {
        Ok(())
    }
}

fn socket_error(error: io::Error) -> u32 {
    match error.raw_os_error() {
        Some(libc::EINPROGRESS) => 36,
        Some(libc::EALREADY) => 37,
        Some(libc::ENOTSOCK) => 38,
        Some(libc::EDESTADDRREQ) => 39,
        Some(libc::EMSGSIZE) => 40,
        Some(libc::ENOPROTOOPT) => 42,
        Some(libc::EOPNOTSUPP) => 45,
        Some(libc::EAFNOSUPPORT) => EAFNOSUPPORT,
        Some(libc::EADDRINUSE) => 48,
        Some(libc::EADDRNOTAVAIL) => 49,
        Some(libc::ENETDOWN) => 50,
        Some(libc::ENETUNREACH) => 51,
        Some(libc::ECONNABORTED) => 53,
        Some(libc::ECONNRESET) => 54,
        Some(libc::ENOBUFS) => 55,
        Some(libc::EISCONN) => 56,
        Some(libc::ENOTCONN) => 57,
        Some(libc::ETIMEDOUT) => 60,
        Some(libc::ECONNREFUSED) => 61,
        Some(libc::EHOSTUNREACH) => 65,
        Some(libc::EPIPE) => 32,
        _ => bsd::errno(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inet(ip: [u8; 4], port: u16) -> Vec<u8> {
        pack_address(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::from(ip), port)))
    }

    #[test]
    fn offline_sockets_reach_only_the_loopback() {
        let socket = NetworkSocket::new(AF_INET, 2, 0, Reach::Blocked).unwrap();
        assert_eq!(socket.bind(&inet([0, 0, 0, 0], 0)), Ok(0));
        assert!(!socket.uses_guest_network());
        let blocked = blocked_network_attempts();
        assert_eq!(socket.send(b"ping", 0, Some(&inet([255, 255, 255, 255], 19132))), Err(51));
        assert_eq!(socket.connect(&inet([8, 8, 8, 8], 53)), Err(51));
        // Other tests may count attempts at the same time.
        assert!(blocked_network_attempts() >= blocked + 2);
        let local = socket.local_address().unwrap();
        assert_eq!(socket.send(b"ping", 0, Some(&local)), Ok(4));
    }
}
