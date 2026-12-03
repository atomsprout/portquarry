//! Fast DEFLATE decoding for the verified ARM inflater in iPhone3,1 10A403.
use pqcpu::{
    cpu::Cpu,
    mem::{Memory, CODE, PAGE_SHIFT, PROT_R, PROT_W, PROT_X, WATCH},
};

pub(crate) const ENTRY: u32 = 0x35d7_71a0;
const MAX_IO: usize = 1024 * 1024;
const STACK_BYTES: usize = 0x54;
// A root entry can select a 16-bit subtable base and up to 15 index bits.
const MAX_TABLE_BYTES: usize = (u16::MAX as usize + (1 << 15)) * 4;
const ENTRY_SIGNATURE: [u8; 12] = [
    0x70, 0x4f, 0x2d, 0xe9, 0x34, 0xd0, 0x4d, 0xe2, 0xd0, 0x20, 0xc0, 0xe1,
];

pub(crate) fn recognized(mem: &Memory) -> bool {
    let flags = mem.entry((ENTRY >> PAGE_SHIFT) as usize);
    let mut signature = [0; ENTRY_SIGNATURE.len()];
    flags & (PROT_X | PROT_W | WATCH) == PROT_X
        && mem.read_raw(ENTRY, &mut signature)
        && signature == ENTRY_SIGNATURE
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn set_word(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn accepts(mem: &Memory, addr: u32, length: usize, write: bool) -> bool {
    if length == 0 {
        return true;
    }
    let Some(last) = addr.checked_add(length as u32 - 1) else {
        return false;
    };
    let required = PROT_R | if write { PROT_W } else { 0 };
    let rejected = WATCH | if write { CODE } else { 0 };
    (addr >> PAGE_SHIFT..=last >> PAGE_SHIFT).all(|page| {
        let flags = mem.entry(page as usize);
        flags & (required | rejected) == required
    })
}

fn read(mem: &Memory, addr: u32, bytes: &mut [u8]) -> Option<()> {
    (accepts(mem, addr, bytes.len(), false) && mem.read_raw(addr, bytes)).then_some(())
}

fn mask(bits: u32) -> u32 {
    (1u32 << bits) - 1
}

struct Bits<'a> {
    input: &'a [u8],
    at: usize,
    hold: u32,
    count: u32,
}

struct Codes {
    address: u32,
    root: u32,
    entries: Vec<[u8; 4]>,
}

impl Codes {
    fn new(mem: &Memory, address: u32, root: u32, cache_root: bool) -> Self {
        let mut entries = Vec::new();
        if cache_root && root <= 12 {
            entries.resize(1 << root, [0; 4]);
            if read(mem, address, entries.as_flattened_mut()).is_none() {
                entries.clear();
            }
        }
        Self { address, root, entries }
    }

    fn get(&self, mem: &Memory, index: u32) -> Option<[u8; 4]> {
        if let Some(&entry) = self.entries.get(index as usize) {
            return Some(entry);
        }
        let mut bytes = [0; 4];
        read(mem, self.address.checked_add(index.checked_mul(4)?)?, &mut bytes)?;
        Some(bytes)
    }
}

fn copy_match(
    output: &mut Vec<u8>, mut length: usize, distance: usize, window: Option<&[u8]>, window_write: usize,
) -> Option<()> {
    if distance > output.len() {
        let window = window?;
        let need = distance - output.len();
        let mut start = (window.len() + window_write - need) % window.len();
        let mut from_window = length.min(need);
        length -= from_window;
        while from_window != 0 {
            let count = from_window.min(window.len() - start);
            output.extend_from_slice(&window[start..start + count]);
            from_window -= count;
            start = 0;
        }
    }
    if length == 0 {
        return Some(());
    }
    // A match can include bytes produced by the same match. Each extension
    // makes the newly produced part available for the next, larger copy.
    let start = output.len() - distance;
    while length != 0 {
        let count = length.min(output.len() - start);
        output.extend_from_within(start..start + count);
        length -= count;
    }
    Some(())
}

impl Bits<'_> {
    fn append(&mut self, bytes: usize) -> Option<()> {
        if self.count + 8 * bytes as u32 > 32 {
            return None;
        }
        let rest = self.input.get(self.at..self.at + bytes)?;
        for &byte in rest {
            self.hold |= u32::from(byte) << self.count;
            self.count += 8;
        }
        self.at += bytes;
        Some(())
    }

    fn prime(&mut self) -> Option<()> {
        if self.count < 15 {
            self.append(2)?;
        }
        Some(())
    }

    fn take(&mut self, count: u32) -> Option<u32> {
        if count > 15 {
            return None;
        }
        while self.count < count {
            self.append(1)?;
        }
        let value = self.hold & mask(count);
        self.hold >>= count;
        self.count -= count;
        Some(value)
    }

    fn code(&mut self, mem: &Memory, table: &Codes) -> Option<(u8, u32)> {
        let mut index = self.hold & mask(table.root);
        for _ in 0..2 {
            let [operation, used, low, high] = table.get(mem, index)?;
            let used = u32::from(used);
            if used == 0 || used > self.count || used > 15 {
                return None;
            }
            self.hold >>= used;
            self.count -= used;
            let value = u32::from(u16::from_le_bytes([low, high]));
            if operation == 0 || operation & 0x70 != 0 {
                return Some((operation, value));
            }
            if operation > 15 || u32::from(operation) > self.count {
                return None;
            }
            index = value + (self.hold & mask(u32::from(operation)));
        }
        None
    }
}

fn overlap(a: u32, a_len: usize, b: u32, b_len: usize) -> bool {
    a_len != 0
        && b_len != 0
        && u64::from(a) < u64::from(b) + b_len as u64
        && u64::from(b) < u64::from(a) + a_len as u64
}

fn stack_frame(mem: &Memory, sp: u32) -> Option<u32> {
    let frame = sp.checked_sub(STACK_BYTES as u32)?;
    let last = sp - 1;
    let owned = |address| mem.host_page(address).is_some_and(|(_, owned)| owned);
    // The original ARM routine pushes eight registers and reserves 52 more bytes.
    // Shared stack pages could also appear under another guest address.
    (sp.is_multiple_of(4)
        && accepts(mem, frame, STACK_BYTES, true)
        && owned(frame)
        && (frame >> PAGE_SHIFT == last >> PAGE_SHIFT || owned(last)))
    .then_some(frame)
}

pub(crate) struct Inflation {
    out_addr: u32,
    output: Vec<u8>,
    prefix: usize,
    stream_addr: u32,
    stream: [u8; 32],
    state_addr: u32,
    state: [u8; 92],
}

impl Inflation {
    fn writes(&self) -> [(u32, &[u8]); 3] {
        [
            (self.out_addr, &self.output[self.prefix..]),
            (self.stream_addr, &self.stream[..20]),
            (self.state_addr, &self.state[..64]),
        ]
    }

    pub(crate) fn apply(self, mem: &mut Memory) -> std::io::Result<()> {
        for (address, data) in self.writes() {
            if !mem.write_raw(address, data) {
                return Err(std::io::Error::other(
                    "validated guest inflater memory disappeared",
                ));
            }
        }
        Ok(())
    }
}

pub(crate) fn prepare(cpu: &Cpu) -> Option<Inflation> {
    if cpu.st.thumb
        || cpu.side
        || !cpu.link.is_null()
        || cpu.check.is_some()
        || cpu.mem.write_log.is_some()
        || !recognized(&cpu.mem)
    {
        return None;
    }
    let stream_addr = cpu.st.r[0];
    let start_out = cpu.st.r[1] as usize;
    let mem = &cpu.mem;
    let frame = stack_frame(mem, cpu.st.r[13])?;
    let overlaps_frame = |address, length| overlap(frame, STACK_BYTES, address, length);
    let mut stream = [0; 32];
    if overlaps_frame(stream_addr, stream.len()) {
        return None;
    }
    read(mem, stream_addr, &mut stream)?;
    let in_addr = word(&stream, 0);
    let in_len = word(&stream, 4) as usize;
    let out_addr = word(&stream, 12);
    let out_len = word(&stream, 16) as usize;
    let state_addr = word(&stream, 28);
    let prefix = start_out.checked_sub(out_len)?;
    let out_beg = out_addr.checked_sub(prefix as u32)?;

    if !(6..=MAX_IO).contains(&in_len)
        || !(258..=MAX_IO).contains(&out_len)
        || start_out > MAX_IO
        || !accepts(mem, out_addr, out_len, true)
        || !accepts(mem, stream_addr, 32, true)
        || !accepts(mem, state_addr, 64, true)
        || overlaps_frame(in_addr, in_len)
        || overlaps_frame(out_beg, start_out)
        || overlaps_frame(state_addr, 92)
        || overlap(stream_addr, 32, state_addr, 92)
        || overlap(out_addr, out_len, stream_addr, 32)
        || overlap(out_addr, out_len, state_addr, 92)
        || overlap(out_addr, out_len, in_addr, in_len)
    {
        return None;
    }

    let mut state = [0; 92];
    read(mem, state_addr, &mut state)?;
    let window_size = word(&state, 40) as usize;
    let window_have = word(&state, 44) as usize;
    let window_write = word(&state, 48) as usize;
    let window_addr = word(&state, 52);
    let hold = word(&state, 56);
    let count = word(&state, 60);
    let lencode = word(&state, 76);
    let distcode = word(&state, 80);
    let lenroot = word(&state, 84);
    let distroot = word(&state, 88);
    if count > 7
        || hold & !mask(count) != 0
        || !(1..=15).contains(&lenroot)
        || !(1..=15).contains(&distroot)
        || window_size > 32768
        || window_have > window_size
        || (window_size != 0 && window_write >= window_size)
        || overlap(out_addr, out_len, window_addr, window_size)
        || overlaps_frame(window_addr, window_size)
        || overlaps_frame(lencode, MAX_TABLE_BYTES)
        || overlaps_frame(distcode, MAX_TABLE_BYTES)
    {
        return None;
    }

    let mut input = vec![0; in_len];
    read(mem, in_addr, &mut input)?;
    let mut output = Vec::with_capacity(start_out);
    output.resize(prefix, 0);
    read(mem, out_beg, &mut output)?;
    let mut bits = Bits {
        input: &input,
        at: 0,
        hold,
        count,
    };
    let mut window = None;
    let mut end_of_block = false;
    let cache_root = in_len >= 512 && out_len >= 1024;
    let literals = Codes::new(mem, lencode, lenroot, cache_root);
    let distances = Codes::new(mem, distcode, distroot, cache_root);
    while bits.at < in_len - 5 && output.len() < start_out - 257 {
        bits.prime()?;
        let (operation, value) = bits.code(mem, &literals)?;
        if operation == 0 {
            output.push(u8::try_from(value).ok()?);
        } else if operation & 16 != 0 {
            let length = (value + bits.take(u32::from(operation & 15))?) as usize;
            if !(3..=258).contains(&length) || output.len() + length > start_out {
                return None;
            }
            bits.prime()?;
            let (operation, value) = bits.code(mem, &distances)?;
            if operation & 16 == 0 {
                return None;
            }
            let distance = (value + bits.take(u32::from(operation & 15))?) as usize;
            if !(1..=32768).contains(&distance) || distance > output.len() + window_have {
                return None;
            }
            if distance > output.len() && window.is_none() {
                let mut bytes = vec![0; window_size];
                read(mem, window_addr, &mut bytes)?;
                window = Some(bytes);
            }
            copy_match(&mut output, length, distance, window.as_deref(), window_write)?;
        } else if operation & 32 != 0 {
            end_of_block = true;
            break;
        } else {
            return None;
        }
    }

    let input_used = bits.at.checked_sub((bits.count / 8) as usize)?;
    let remaining = bits.count % 8;
    let input_end = in_addr.checked_add(input_used as u32)?;
    let output_end = out_beg.checked_add(output.len() as u32)?;
    set_word(&mut stream, 0, input_end);
    set_word(&mut stream, 4, (in_len - input_used) as u32);
    set_word(&mut stream, 12, output_end);
    set_word(&mut stream, 16, (start_out - output.len()) as u32);
    if end_of_block {
        set_word(&mut state, 0, 11);
    }
    set_word(&mut state, 56, bits.hold & mask(remaining));
    set_word(&mut state, 60, remaining);

    Some(Inflation {
        out_addr,
        output,
        prefix,
        stream_addr,
        stream,
        state_addr,
        state,
    })
}

#[cfg(test)]
mod tests {
    use super::copy_match;

    #[test]
    fn match_copies_repeat_existing_bytes_and_wrap_the_window() {
        let mut output = b"abc".to_vec();
        copy_match(&mut output, 10, 3, None, 0).unwrap();
        assert_eq!(output, b"abcabcabcabca");

        let mut output = b"X".to_vec();
        copy_match(&mut output, 9, 4, Some(b"abcdef"), 1).unwrap();
        assert_eq!(output, b"XefaXefaXe");
    }
}
