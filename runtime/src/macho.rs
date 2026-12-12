//! ARM executable and dynamic linker images from legacy iOS firmware.

use std::io::{self, ErrorKind};
use std::ops::Range;
use std::path::Path;

const CPU_ARM: u32 = 12;
const ARM_V6: u32 = 6;
const ARM_V7: u32 = 9;
const HEADER_SIZE: usize = 28;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileType {
    Executable,
    DynamicLinker,
}

#[derive(Debug)]
pub struct Segment {
    pub name: String,
    pub address: u32,
    pub size: u32,
    pub file: Range<usize>,
    pub protection: u32,
}

#[derive(Debug)]
pub struct Image {
    bytes: Vec<u8>,
    slice: Range<usize>,
    symbols: Option<SymbolTable>,
    pub file_type: FileType,
    pub segments: Vec<Segment>,
    pub entry: Option<u32>,
    pub interpreter: Option<String>,
}

#[derive(Debug)]
struct SymbolTable {
    entries: Range<usize>,
    strings: Range<usize>,
}

pub(crate) fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message)
}

fn arm_slice(bytes: &[u8]) -> io::Result<Range<usize>> {
    if !bytes.starts_with(&0xcafebabe_u32.to_be_bytes()) {
        return Ok(0..bytes.len());
    }
    if bytes.len() < 8 {
        return Err(invalid("truncated universal header"));
    }
    let be_word = |bytes: &[u8], offset| word(bytes, offset).swap_bytes();
    let count = be_word(bytes, 4) as usize;
    if count > (bytes.len() - 8) / 20 {
        return Err(invalid("truncated universal architecture table"));
    }
    let table = &bytes[8..8 + 20 * count];
    for subtype in [ARM_V7, ARM_V6] {
        for arch in table.as_chunks::<20>().0 {
            if be_word(arch, 0) == CPU_ARM && be_word(arch, 4) & 0xffffff == subtype {
                let start = be_word(arch, 8) as usize;
                let length = be_word(arch, 12) as usize;
                if start > bytes.len() || length > bytes.len() - start {
                    return Err(invalid("truncated ARM slice"));
                }
                return Ok(start..start + length);
            }
        }
    }
    Err(invalid("universal binary has no ARMv6 or ARMv7 slice"))
}

impl Image {
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn read(path: &Path) -> io::Result<Self> {
        Self::parse(std::fs::read(path)?)
    }

    pub fn parse(bytes: Vec<u8>) -> io::Result<Self> {
        let slice = arm_slice(&bytes)?;
        let data = &bytes[slice.clone()];
        if data.len() < HEADER_SIZE {
            return Err(invalid("truncated Mach-O header"));
        }
        if word(data, 0) != 0xfeedface
            || word(data, 4) != CPU_ARM
            || !matches!(word(data, 8) & 0xffffff, ARM_V6 | ARM_V7)
        {
            return Err(invalid("expected a 32-bit ARMv6 or ARMv7 Mach-O"));
        }
        let file_type = match word(data, 12) {
            2 => FileType::Executable,
            7 => FileType::DynamicLinker,
            _ => return Err(invalid("expected MH_EXECUTE or MH_DYLINKER")),
        };
        let count = word(data, 16);
        let command_bytes = word(data, 20) as usize;
        if command_bytes > data.len() - HEADER_SIZE {
            return Err(invalid("truncated load commands"));
        }
        let mut commands = &data[HEADER_SIZE..HEADER_SIZE + command_bytes];
        let mut segments = Vec::new();
        let mut entry = None;
        let mut interpreter = None;
        let mut main_offset = None;
        let mut symbols = None;
        for _ in 0..count {
            if commands.len() < 8 {
                return Err(invalid("truncated load command"));
            }
            let kind = word(commands, 0);
            let size = word(commands, 4) as usize;
            if size < 8 || !size.is_multiple_of(4) || size > commands.len() {
                return Err(invalid("invalid load command size"));
            }
            let command = &commands[..size];
            commands = &commands[size..];
            match kind {
                1 => {
                    if let Some(segment) = parse_segment(command, data.len())? {
                        segments.push(segment);
                    }
                }
                2 if size >= 24 => {
                    let entries = word(command, 8) as usize;
                    let count = word(command, 12) as usize;
                    let strings = word(command, 16) as usize;
                    let length = word(command, 20) as usize;
                    if entries <= data.len()
                        && count <= (data.len() - entries) / 12
                        && strings <= data.len()
                        && length <= data.len() - strings
                    {
                        symbols = Some(SymbolTable {
                            entries: entries..entries + count * 12,
                            strings: strings..strings + length,
                        });
                    }
                }
                5 if size >= 84 && word(command, 8) == 1 && word(command, 12) == 17 => {
                    let pc = word(command, 76);
                    let thumb = (word(command, 80) >> 5) & 1;
                    entry = Some(pc | thumb);
                }
                0x80000028 => {
                    if file_type != FileType::Executable || size != 24 || main_offset.is_some() {
                        return Err(invalid("invalid LC_MAIN command"));
                    }
                    main_offset = Some(u64::from_le_bytes(command[8..16].try_into().unwrap()));
                }
                0xe => interpreter = Some(interpreter_path(command)?),
                0x21 if size < 20 || word(command, 16) != 0 => {
                    return Err(invalid("invalid or encrypted LC_ENCRYPTION_INFO"));
                }
                _ => {}
            }
        }
        if !commands.is_empty() {
            return Err(invalid(
                "load command count does not match its declared size",
            ));
        }
        if let Some(offset) = main_offset {
            if entry.is_some() || interpreter.is_none() {
                return Err(invalid("LC_MAIN requires dyld and no LC_UNIXTHREAD"));
            }
            let text = segments.iter().find(|segment| {
                segment.file.start == 0
                    && segment.protection & 4 != 0
                    && offset & !1 >= HEADER_SIZE as u64
                    && offset & !1 < segment.file.end as u64
            });
            let offset = u32::try_from(offset).ok();
            entry = text
                .zip(offset)
                .and_then(|(text, offset)| text.address.checked_add(offset));
            if entry.is_none() {
                return Err(invalid("LC_MAIN is outside the executable header segment"));
            }
        }
        Ok(Self {
            bytes,
            slice,
            symbols,
            file_type,
            segments,
            entry,
            interpreter,
        })
    }

    pub fn header_address(&self) -> io::Result<u32> {
        self.segments
            .iter()
            .find(|segment| segment.file.start == 0 && segment.file.end >= HEADER_SIZE)
            .map(|segment| segment.address)
            .ok_or_else(|| invalid("no mapped Mach-O header"))
    }

    pub(crate) fn segment_bytes(&self, segment: &Segment) -> &[u8] {
        &self.bytes[self.slice.start + segment.file.start..self.slice.start + segment.file.end]
    }

    #[cfg(any(target_vendor = "apple", target_os = "android"))]
    pub(crate) fn imported_symbols(&self) -> impl Iterator<Item = &[u8]> {
        let data = &self.bytes[self.slice.clone()];
        self.symbols.iter().flat_map(move |table| {
            let strings = &data[table.strings.clone()];
            data[table.entries.clone()]
                .as_chunks::<12>()
                .0
                .iter()
                // Undefined and external. A prebound executable (2010 and earlier) marks its
                // imports N_PBUD and keeps the address they were bound to as the value.
                .filter(|entry| match entry[4] & 0xef {
                    0x01 => word(*entry, 8) == 0,
                    0x0d => true,
                    _ => false,
                })
                .filter_map(move |entry| {
                    std::ffi::CStr::from_bytes_until_nul(strings.get(word(entry, 0) as usize..)?)
                        .ok()
                        .map(std::ffi::CStr::to_bytes)
                })
        })
    }

    pub(crate) fn arm_text_symbol(&self, name: &[u8]) -> Option<u32> {
        let table = self.symbols.as_ref()?;
        let data = &self.bytes[self.slice.clone()];
        let strings = &data[table.strings.clone()];
        for entry in data[table.entries.clone()].as_chunks::<12>().0 {
            // Require a section definition without debug or Thumb flags.
            if entry[4] & 0xee != 0x0e || entry[5] == 0 || entry[6] & 8 != 0 {
                continue;
            }
            let Some(symbol) = strings.get(word(entry, 0) as usize..) else {
                continue;
            };
            if symbol
                .strip_prefix(name)
                .is_none_or(|end| end.first() != Some(&0))
            {
                continue;
            }
            let address = word(entry, 8);
            if address.is_multiple_of(4)
                && self.segments.iter().any(|segment| {
                    segment.protection & 4 != 0
                        && address
                            .checked_sub(segment.address)
                            .is_some_and(|offset| (offset as usize) < segment.file.len())
                })
            {
                return Some(address);
            }
        }
        None
    }
}

fn parse_segment(command: &[u8], image_size: usize) -> io::Result<Option<Segment>> {
    if command.len() < 56 {
        return Err(invalid("truncated LC_SEGMENT"));
    }
    let name = &command[8..24];
    let end = name
        .iter()
        .rposition(|&byte| byte != 0)
        .map_or(0, |index| index + 1);
    let name = &name[..end];
    if !name.is_ascii() {
        return Err(invalid("invalid segment name"));
    }
    let name = std::str::from_utf8(name).unwrap();
    let address = word(command, 24);
    let size = word(command, 28);
    let start = word(command, 32) as usize;
    let length = word(command, 36) as usize;
    if start > image_size
        || length > image_size - start
        || length > size as usize
        || u64::from(address) + u64::from(size) > 1 << 32
    {
        return Err(invalid(
            "segment is outside the image or guest address space",
        ));
    }
    Ok((size != 0 && name != "__PAGEZERO").then(|| Segment {
        name: name.to_owned(),
        address,
        size,
        file: start..start + length,
        protection: word(command, 44),
    }))
}

fn interpreter_path(command: &[u8]) -> io::Result<String> {
    if command.len() < 12 {
        return Err(invalid("truncated interpreter command"));
    }
    let start = word(command, 8) as usize;
    if !(12..command.len()).contains(&start) {
        return Err(invalid("invalid interpreter path offset"));
    }
    let bytes = &command[start..];
    let end = bytes
        .iter()
        .position(|&byte| byte == 0)
        .ok_or_else(|| invalid("unterminated interpreter path"))?;
    if end == 0 || !bytes[..end].is_ascii() {
        return Err(invalid("invalid interpreter path"));
    }
    Ok(std::str::from_utf8(&bytes[..end]).unwrap().to_owned())
}
