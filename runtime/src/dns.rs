use crate::network::{read_dns_message, NetworkSocket, Reach};
use socket2::{Domain, SockAddr, Socket, Type};
use std::ffi::{CStr, CString};
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(crate) const SERVICE_PATH: &[u8] = b"/var/run/mDNSResponder";
const MAX_MESSAGE: usize = 4096;
const MAX_RESULTS: usize = 32;
const HEADER: usize = 28;
const CREATE_CONNECTION: u32 = 1;
const QUERY_RECORD: u32 = 8;
const GET_ADDR_INFO: u32 = 15;
const CANCEL: u32 = 63;
const BAD_PARAM: i32 = -65540;
const UNSUPPORTED: i32 = -65544;
const NO_SUCH_RECORD: i32 = -65554;
const A: u16 = 1;
const AAAA: u16 = 28;
const PTR: u16 = 12;

static CONNECTIONS: AtomicUsize = AtomicUsize::new(0);
const MAX_CONNECTIONS: usize = 16;

struct Connection;

impl Drop for Connection {
    fn drop(&mut self) {
        CONNECTIONS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Opens a guest connection to the resolver. Offline it finds no records; blocked it also counts
/// the names asked for as attempts to use the network.
pub(crate) fn open(no_sigpipe: bool, reach: Reach) -> Result<NetworkSocket, u32> {
    CONNECTIONS
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |open| {
            (open < MAX_CONNECTIONS).then_some(open + 1)
        })
        .map_err(|_| 35u32)?;
    let connection = Connection;
    let (client, service) =
        Socket::pair(Domain::UNIX, Type::STREAM, None).map_err(crate::bsd::errno)?;
    #[cfg(target_vendor = "apple")]
    service.set_nosigpipe(true).map_err(crate::bsd::errno)?;
    let client = NetworkSocket::resolver(client, no_sigpipe)?;
    std::thread::Builder::new()
        .name("PortQuarry guest DNS".into())
        .spawn(move || {
            let _connection = connection;
            let _ = serve(service.into(), reach);
        })
        .map_err(crate::bsd::errno)?;
    Ok(client)
}

fn serve(mut socket: UnixStream, reach: Reach) -> io::Result<()> {
    let offline = reach != Reach::Online;
    let mut shared = false;
    loop {
        let mut header = [0; HEADER];
        let mut status_channel = None;
        read_dns_message(&socket, &mut header, &mut status_channel)?;
        let size = word(&header, 4) as usize;
        let flags = word(&header, 8);
        let operation = word(&header, 12);
        let context = &header[16..24];
        if word(&header, 0) != 1 || size > MAX_MESSAGE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid guest DNS message",
            ));
        }
        let mut body = vec![0; size];
        read_dns_message(&socket, &mut body, &mut status_channel)?;
        if operation == CANCEL {
            continue;
        }
        if !shared && operation == CREATE_CONNECTION && body.is_empty() && status_channel.is_none()
        {
            socket.write_all(&0u32.to_be_bytes())?;
            shared = true;
            continue;
        }
        let query = if shared && status_channel.is_some() {
            body.strip_prefix(&[0]).ok_or_else(invalid_status)?
        } else if !shared && status_channel.is_none() {
            body.as_slice()
        } else {
            return Err(invalid_status());
        };
        let (name, records) = match parse_query(operation, query) {
            Ok(query) => query,
            Err(status) => {
                write_status(&mut socket, status_channel, status)?;
                continue;
            }
        };
        write_status(&mut socket, status_channel, 0)?;
        if reach == Reach::Blocked && records.iter().any(|&record| record != PTR) && !local_name(name) {
            crate::network::note_blocked_attempt();
        }
        if flags & 1 != 0 {
            continue;
        }
        let answers: Vec<_> = records
            .into_iter()
            .flat_map(|record| {
                let entries = if offline {
                    vec![]
                } else if record == PTR {
                    reverse_lookup(name).into_iter().collect()
                } else {
                    lookup(name, record)
                };
                let entries = if entries.is_empty() {
                    vec![vec![]]
                } else {
                    entries
                };
                entries.into_iter().map(move |entry| (record, entry))
            })
            .collect();
        let reply = if operation == QUERY_RECORD { 68 } else { 71 };
        for (index, (record, data)) in answers.iter().enumerate() {
            let more = index + 1 < answers.len();
            socket.write_all(&reply_frame(reply, context, name, *record, data, more))?;
        }
    }
}

/// Whether a name stays on the device, so that looking it up is no attempt to use the network.
fn local_name(name: &str) -> bool {
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    name == "localhost" || name.ends_with(".localhost") || name.ends_with(".local") || name.parse::<IpAddr>().is_ok()
}

fn invalid_status() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "missing or unexpected guest DNS status channel",
    )
}

fn write_status(socket: &mut UnixStream, channel: Option<OwnedFd>, status: i32) -> io::Result<()> {
    let bytes = status.to_be_bytes();
    if let Some(channel) = channel {
        UnixStream::from(channel).write_all(&bytes)
    } else {
        socket.write_all(&bytes)
    }
}

fn parse_query(operation: u32, body: &[u8]) -> Result<(&str, Vec<u16>), i32> {
    let (name, records) = match operation {
        QUERY_RECORD if body.len() >= 13 => {
            let end = body[8..]
                .iter()
                .position(|&byte| byte == 0)
                .ok_or(BAD_PARAM)?
                + 8;
            let [high, low, class_high, class_low] = body[end + 1..] else {
                return Err(BAD_PARAM);
            };
            let record = u16::from_be_bytes([high, low]);
            if u16::from_be_bytes([class_high, class_low]) != 1 || !matches!(record, A | AAAA | PTR)
            {
                return Err(UNSUPPORTED);
            }
            (&body[8..end], vec![record])
        }
        GET_ADDR_INFO if body.len() >= 13 && body.last() == Some(&0) => {
            let protocols = word(body, 8);
            if protocols & !3 != 0 {
                return Err(UNSUPPORTED);
            }
            let records = [(1, A), (2, AAAA)]
                .into_iter()
                .filter_map(|(bit, record)| {
                    (protocols == 0 || protocols & bit != 0).then_some(record)
                })
                .collect();
            (&body[12..body.len() - 1], records)
        }
        QUERY_RECORD | GET_ADDR_INFO => return Err(BAD_PARAM),
        _ => return Err(UNSUPPORTED),
    };
    if name.is_empty() || name.len() > 253 || !name.is_ascii() || name.contains(&0) {
        return Err(BAD_PARAM);
    }
    Ok((std::str::from_utf8(name).map_err(|_| BAD_PARAM)?, records))
}

fn reply_frame(
    operation: u32,
    context: &[u8],
    name: &str,
    kind: u16,
    data: &[u8],
    more: bool,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend((2u32 | u32::from(more)).to_be_bytes());
    body.extend(0u32.to_be_bytes()); // Virtual interface index.
    body.extend(if data.is_empty() { NO_SUCH_RECORD } else { 0 }.to_be_bytes());
    body.extend(name.trim_end_matches('.').as_bytes());
    body.extend(b".\0");
    body.extend(kind.to_be_bytes());
    body.extend(1u16.to_be_bytes()); // Internet class.
    body.extend((data.len() as u16).to_be_bytes());
    body.extend(data);
    body.extend(0u32.to_be_bytes()); // No guest-side caching beyond the host resolver.
    let mut message = Vec::with_capacity(HEADER + body.len());
    for field in [1, body.len() as u32, 0, operation] {
        message.extend(field.to_be_bytes());
    }
    message.extend(context);
    message.extend(0u32.to_be_bytes());
    message.extend(body);
    message
}

fn lookup(name: &str, record: u16) -> Vec<Vec<u8>> {
    let Ok(name) = CString::new(name) else {
        return vec![];
    };
    let mut hints: libc::addrinfo = unsafe { std::mem::zeroed() };
    hints.ai_family = if record == A {
        libc::AF_INET
    } else {
        libc::AF_INET6
    };
    hints.ai_socktype = libc::SOCK_STREAM;
    let mut results = ptr::null_mut();
    if unsafe { libc::getaddrinfo(name.as_ptr(), ptr::null(), &hints, &mut results) } != 0 {
        return vec![];
    }
    let mut records = Vec::new();
    let mut current = results;
    while !current.is_null() && records.len() < MAX_RESULTS {
        // getaddrinfo owns the records and their family-specific socket addresses until freeaddrinfo.
        let info = unsafe { &*current };
        let address = match info.ai_family {
            libc::AF_INET if info.ai_addrlen as usize >= size_of::<libc::sockaddr_in>() => {
                let address = unsafe { &*info.ai_addr.cast::<libc::sockaddr_in>() };
                address.sin_addr.s_addr.to_ne_bytes().to_vec()
            }
            libc::AF_INET6 if info.ai_addrlen as usize >= size_of::<libc::sockaddr_in6>() => {
                let address = unsafe { &*info.ai_addr.cast::<libc::sockaddr_in6>() };
                address.sin6_addr.s6_addr.to_vec()
            }
            _ => vec![],
        };
        if !address.is_empty() && !records.contains(&address) {
            records.push(address);
        }
        current = info.ai_next;
    }
    if !results.is_null() {
        unsafe { libc::freeaddrinfo(results) };
    }
    records
}

fn reverse_lookup(name: &str) -> Option<Vec<u8>> {
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    let address = if let Some(labels) = name.strip_suffix(".in-addr.arpa") {
        let labels: Vec<_> = labels
            .split('.')
            .rev()
            .map(str::parse::<u8>)
            .collect::<Result<_, _>>()
            .ok()?;
        IpAddr::V4(Ipv4Addr::from(<[u8; 4]>::try_from(labels).ok()?))
    } else {
        let labels = name.strip_suffix(".ip6.arpa")?;
        let labels: Vec<_> = labels.split('.').rev().collect();
        if labels.len() != 32 || labels.iter().any(|label| label.len() != 1) {
            return None;
        }
        IpAddr::V6(Ipv6Addr::from(
            u128::from_str_radix(&labels.concat(), 16).ok()?,
        ))
    };
    let address = SockAddr::from(SocketAddr::new(address, 0));
    let mut hostname = [0i8; 1025];
    let status = unsafe {
        libc::getnameinfo(
            address.as_ptr().cast(),
            address.len(),
            hostname.as_mut_ptr().cast(),
            hostname.len() as _,
            ptr::null_mut(),
            0,
            libc::NI_NAMEREQD,
        )
    };
    if status != 0 {
        return None;
    }
    let host = unsafe { CStr::from_ptr(hostname.as_ptr().cast()) }
        .to_str()
        .ok()?;
    let mut wire = Vec::new();
    for label in host.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 || !label.is_ascii() {
            return None;
        }
        wire.push(label.len() as u8);
        wire.extend(label.as_bytes());
    }
    wire.push(0);
    Some(wire)
}

fn word(data: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(data[offset..offset + 4].try_into().unwrap())
}
