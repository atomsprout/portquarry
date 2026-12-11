const AF_INET: u32 = 2;
const AF_LINK: u8 = 18;
const RTM_VERSION: u8 = 5;
const RTM_NEWADDR: u8 = 0x0c;
const RTM_IFINFO: u8 = 0x0e;
const RTA_IFP: u32 = 0x10;
const RTA_NETMASK_IFA_BROADCAST: u32 = 0xa4;
const IFF_UP: u32 = 0x01;
const IFF_BROADCAST: u32 = 0x02;
const IFF_LOOPBACK: u32 = 0x08;
const IFF_RUNNING: u32 = 0x40;
const IFF_SIMPLEX: u32 = 0x800;
const IFF_MULTICAST: u32 = 0x8000;

/// Darwin's 32-bit routing-socket records for `getifaddrs()` inside the guest.
pub(crate) fn interface_list(online: bool, family: u32, index: u32) -> Vec<u8> {
    let mut list = Vec::new();
    if matches!(index, 0 | 1) {
        let loopback = IFF_UP | IFF_LOOPBACK | IFF_RUNNING | IFF_MULTICAST;
        append_interface(&mut list, 1, b"lo0", 0x18, loopback, 16_384, &[]);
        if matches!(family, 0 | AF_INET) {
            let local = [127, 0, 0, 1];
            append_addresses(&mut list, 1, loopback, [[255, 0, 0, 0], local, local]);
        }
    }
    if !matches!(index, 0 | 2) {
        return list;
    }
    let ethernet = IFF_BROADCAST | IFF_SIMPLEX | IFF_MULTICAST;
    let ethernet = if online {
        ethernet | IFF_UP | IFF_RUNNING
    } else {
        ethernet
    };
    append_interface(
        &mut list,
        2,
        b"en0",
        0x06,
        ethernet,
        1_500,
        &[0x02, 0x50, 0x4f, 0x52, 0x54, 0x51],
    );
    if online && matches!(family, 0 | AF_INET) {
        append_addresses(
            &mut list,
            2,
            ethernet,
            [[255, 255, 255, 0], [192, 0, 2, 2], [192, 0, 2, 255]],
        );
    }
    list
}

fn append_interface(
    list: &mut Vec<u8>,
    index: u16,
    name: &[u8],
    kind: u8,
    flags: u32,
    mtu: u32,
    hardware: &[u8],
) {
    const IF_DATA: usize = 96;
    const SOCKADDR_DL: usize = 20;
    append_header(
        list,
        16 + IF_DATA + SOCKADDR_DL,
        RTM_IFINFO,
        RTA_IFP,
        flags,
        index,
    );
    let address_len = hardware.len() as u8;
    let header_len = if hardware.is_empty() { 0 } else { 14 };
    list.extend([kind, 0, 0, address_len, header_len, 0, 0, 0]);
    list.extend(mtu.to_le_bytes());
    list.extend([0; IF_DATA - 12]);

    let link = list.len();
    list.extend([SOCKADDR_DL as u8, AF_LINK]);
    list.extend(index.to_le_bytes());
    list.extend([kind, name.len() as u8, address_len, 0]);
    list.extend(name);
    list.extend(hardware);
    list.resize(link + SOCKADDR_DL, 0);
}

fn append_addresses(list: &mut Vec<u8>, index: u16, flags: u32, addresses: [[u8; 4]; 3]) {
    append_header(
        list,
        68,
        RTM_NEWADDR,
        RTA_NETMASK_IFA_BROADCAST,
        flags,
        index,
    );
    list.extend([0; 4]); // ifa_metric.
    for address in addresses {
        list.extend([16, AF_INET as u8, 0, 0]);
        list.extend(address);
        list.extend([0; 8]);
    }
}

fn append_header(list: &mut Vec<u8>, size: usize, kind: u8, flags: u32, state: u32, index: u16) {
    list.extend((size as u16).to_le_bytes());
    list.extend([RTM_VERSION, kind]);
    list.extend(flags.to_le_bytes());
    list.extend(state.to_le_bytes());
    list.extend(index.to_le_bytes());
    list.extend([0; 2]); // 32-bit alignment before the record data.
}

const RTM_GET: u8 = 0x4;
/// Like `RTM_GET`, without telling other routing sockets. The reply is an `RTM_GET`.
const RTM_GET_SILENT: u8 = 0x11;
const RTF_UP: u32 = 0x1;
const RTF_GATEWAY: u32 = 0x2;
const RTF_HOST: u32 = 0x4;
const RTF_DONE: u32 = 0x40;
const RTF_LOCAL: u32 = 0x200000;
const RTA_DST: u32 = 0x1;
const RTA_GATEWAY: u32 = 0x2;
const RTA_IFA: u32 = 0x20;
const RT_MSGHDR: usize = 92;
const IFT_ETHER: u8 = 0x06;
const IFT_LOOP: u8 = 0x18;
/// ESRCH: the routing socket's answer when no route leads to a destination.
pub(crate) const NO_ROUTE: u32 = 3;
const ROUTER: [u8; 4] = [192, 0, 2, 1];
const ADDRESS: [u8; 4] = [192, 0, 2, 2];
const HARDWARE: [u8; 6] = [0x02, 0x50, 0x4f, 0x52, 0x54, 0x51];

/// The routing socket's reply to an `RTM_GET` request, as SystemConfiguration's reachability
/// checks send it: the host loopback is always there, and any other IPv4 address goes through
/// the virtual Wi-Fi interface `en0` while the guest is online. `Err` is the request's errno.
pub(crate) fn route_reply(request: &[u8], online: bool) -> Result<Vec<u8>, u32> {
    const EINVAL: u32 = 22;
    let length = request.get(..2).map_or(0, |length| u16::from_le_bytes([length[0], length[1]]));
    if request.len() < RT_MSGHDR || usize::from(length) != request.len() || request[2] != RTM_VERSION {
        return Err(EINVAL);
    }
    if !matches!(request[3], RTM_GET | RTM_GET_SILENT) {
        return Err(45); // ENOTSUP: the guest cannot change the host's routes.
    }
    let addresses = u32::from_le_bytes(request[12..16].try_into().unwrap());
    let destination = &request[RT_MSGHDR..];
    if addresses & RTA_DST == 0 || destination.len() < 8 {
        return Err(EINVAL);
    }
    if u32::from(destination[1]) != AF_INET {
        return Err(NO_ROUTE);
    }
    let target: [u8; 4] = destination[4..8].try_into().unwrap();
    let loopback = target[0] == 127;
    if !loopback && !online {
        return Err(NO_ROUTE);
    }
    let inet = |address: [u8; 4]| {
        let mut sockaddr = vec![16, AF_INET as u8, 0, 0];
        sockaddr.extend(address);
        sockaddr.extend([0; 8]);
        sockaddr
    };
    let link = |index: u16, kind: u8, name: &[u8], hardware: &[u8]| {
        let mut sockaddr = vec![20, AF_LINK];
        sockaddr.extend(index.to_le_bytes());
        sockaddr.extend([kind, name.len() as u8, hardware.len() as u8, 0]);
        sockaddr.extend(name);
        sockaddr.extend(hardware);
        sockaddr.resize(20, 0);
        sockaddr
    };
    let (index, flags, records) = if loopback {
        let records = [
            (RTA_DST, inet(target)),
            (RTA_GATEWAY, link(1, IFT_LOOP, b"lo0", &[])),
            (RTA_IFP, link(1, IFT_LOOP, b"lo0", &[])),
            (RTA_IFA, inet([127, 0, 0, 1])),
        ];
        (1u16, RTF_UP | RTF_HOST | RTF_LOCAL | RTF_DONE, records)
    } else {
        let records = [
            (RTA_DST, inet([0; 4])),
            (RTA_GATEWAY, inet(ROUTER)),
            (RTA_IFP, link(2, IFT_ETHER, b"en0", &HARDWARE)),
            (RTA_IFA, inet(ADDRESS)),
        ];
        (2, RTF_UP | RTF_GATEWAY | RTF_DONE, records)
    };
    let mut reply = request[..RT_MSGHDR].to_vec();
    reply[3] = RTM_GET;
    reply[4..6].copy_from_slice(&index.to_le_bytes());
    reply[8..12].copy_from_slice(&flags.to_le_bytes());
    let present = records.iter().fold(0, |all, (bit, _)| all | bit);
    reply[12..16].copy_from_slice(&present.to_le_bytes());
    reply[24..28].fill(0); // rtm_errno.
    for (_, sockaddr) in records {
        reply.extend(sockaddr);
    }
    let length = reply.len() as u16;
    reply[..2].copy_from_slice(&length.to_le_bytes());
    Ok(reply)
}

/// `SIOCGIFFLAGS` for an interface name: the loopback, and `en0`, which is up while the guest
/// is online. `None` for an interface the guest does not have.
pub(crate) fn interface_flags(name: &[u8], online: bool) -> Option<u16> {
    let flags = match name {
        b"lo0" => IFF_UP | IFF_LOOPBACK | IFF_RUNNING | IFF_MULTICAST,
        b"en0" if online => IFF_UP | IFF_BROADCAST | IFF_RUNNING | IFF_SIMPLEX | IFF_MULTICAST,
        b"en0" => IFF_BROADCAST | IFF_SIMPLEX | IFF_MULTICAST,
        _ => return None,
    };
    Some(flags as u16)
}

/// `SIOCGIFMEDIA`'s answer after the interface name, `struct ifmediareq` from `ifm_current`
/// to `ifm_count`: `en0` is IEEE 802.11 Wi-Fi, active while the guest is online.
pub(crate) fn interface_media(name: &[u8], online: bool) -> Option<Vec<u8>> {
    const IFM_IEEE80211: u32 = 0x80;
    const IFM_AVALID: u32 = 1;
    const IFM_ACTIVE: u32 = 2;
    if name != b"en0" {
        return None;
    }
    let status = if online { IFM_AVALID | IFM_ACTIVE } else { IFM_AVALID };
    let words = [IFM_IEEE80211, 0, status, IFM_IEEE80211, 0];
    Some(words.iter().flat_map(|word| word.to_le_bytes()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(address: [u8; 4]) -> Vec<u8> {
        let mut request = vec![0; RT_MSGHDR];
        request[2] = RTM_VERSION;
        request[3] = RTM_GET_SILENT;
        request[12..16].copy_from_slice(&(RTA_DST | RTA_IFP).to_le_bytes());
        request[16..20].copy_from_slice(&42u32.to_le_bytes()); // rtm_pid.
        request[20..24].copy_from_slice(&7u32.to_le_bytes()); // rtm_seq.
        request.extend([16, AF_INET as u8, 0, 0]);
        request.extend(address);
        request.extend([0; 8]);
        request.extend([20, AF_LINK]);
        request.resize(RT_MSGHDR + 16 + 20, 0);
        let length = request.len() as u16;
        request[..2].copy_from_slice(&length.to_le_bytes());
        request
    }

    #[test]
    fn routes_lead_through_en0_only_while_online() {
        assert_eq!(route_reply(&request([8, 8, 8, 8]), false), Err(NO_ROUTE));
        let reply = route_reply(&request([8, 8, 8, 8]), true).unwrap();
        assert_eq!(usize::from(u16::from_le_bytes([reply[0], reply[1]])), reply.len());
        assert_eq!(reply[3], RTM_GET);
        assert_eq!(&reply[16..24], &request([0; 4])[16..24]); // The same pid and sequence.
        // Destination, gateway, then the interface's link address with its name.
        let interface = RT_MSGHDR + 32;
        assert_eq!(&reply[interface..interface + 2], &[20, AF_LINK]);
        assert_eq!(&reply[interface + 8..interface + 11], b"en0");
        assert!(route_reply(&request([127, 0, 0, 1]), false).is_ok());
        assert_eq!(interface_flags(b"en0", true).unwrap() & IFF_UP as u16, IFF_UP as u16);
        assert_eq!(interface_flags(b"en0", false).unwrap() & IFF_UP as u16, 0);
    }
}
