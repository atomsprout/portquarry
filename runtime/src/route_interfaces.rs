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
