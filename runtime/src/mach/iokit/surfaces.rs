use super::{status, Method, BAD_ARGUMENT, NOT_SUPPORTED, NO_MEMORY};
use crate::macho::word;
use crate::vm::Vm;
use crate::DisplayFrame;
use pqcpu::mem::{Memory, PAGE_SIZE};
use std::collections::HashMap;

const MAX_DIMENSION: u32 = 8192;
const MAX_ALLOCATION: u32 = 64 << 20;
pub(super) const BGRA: u32 = u32::from_be_bytes(*b"BGRA");

#[derive(Clone, Copy)]
struct Layout {
    width: u32,
    height: u32,
    stride: u32,
    element: u32,
    format: u32,
    size: u32,
}

impl Layout {
    fn from_properties(data: &[u8]) -> Option<Self> {
        let end = data.iter().rposition(|&byte| byte != 0)?;
        let text = resolve_references(std::str::from_utf8(&data[..=end]).ok()?)?;
        let properties = plist::Value::from_reader_xml(text.as_bytes())
            .ok()?
            .into_dictionary()?;
        if properties.contains_key("IOSurfacePlaneInfo") {
            return None;
        }
        let number = |key, default| match properties.get(key) {
            Some(value) => u32::try_from(value.as_unsigned_integer()?).ok(),
            None => default,
        };
        let width = number("IOSurfaceWidth", None)?;
        let height = number("IOSurfaceHeight", None)?;
        let element = number("IOSurfaceBytesPerElement", Some(1))?;
        let format = number("IOSurfacePixelFormat", Some(0))?;
        if !(1..=MAX_DIMENSION).contains(&width)
            || !(1..=MAX_DIMENSION).contains(&height)
            || !(1..=16).contains(&element)
        {
            return None;
        }
        let minimum_row = width * element;
        let stride = number("IOSurfaceBytesPerRow", Some(minimum_row))?;
        let minimum_size = stride.checked_mul(height)?;
        let size = number("IOSurfaceAllocSize", Some(minimum_size))?;
        (stride >= minimum_row && (minimum_size..=MAX_ALLOCATION).contains(&size)).then_some(Self {
            width,
            height,
            stride,
            element,
            format,
            size,
        })
    }
}

/// IOKit's serializer writes a number it has written before as `<integer IDREF="n"/>`, pointing
/// at the `<integer ID="n" ...>` with the value. This puts the value in place of each reference.
fn resolve_references(text: &str) -> Option<String> {
    const REFERENCE: &str = "<integer IDREF=\"";
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(REFERENCE) {
        let (before, tail) = rest.split_at(at);
        let tail = &tail[REFERENCE.len()..];
        let (id, after) = tail.split_once("\"/>")?;
        let definition = format!("<integer ID=\"{id}\"");
        let defined = &text[text.find(&definition)? + definition.len()..];
        let value = defined.split_once('>')?.1.split_once("</integer>")?.0;
        output.push_str(before);
        output.push_str("<integer>");
        output.push_str(value);
        output.push_str("</integer>");
        rest = after;
    }
    output.push_str(rest);
    Some(output)
}

struct Surface {
    address: u32,
    shared_info: u32,
    layout: Layout,
    seed: u32,
    use_count: u32,
}

impl Surface {
    fn metadata(&self, identifier: u32, wide: bool) -> Vec<u8> {
        let layout = self.layout;
        let mut record = vec![0; info_size(wide)];
        let position = if wide {
            record[..8].copy_from_slice(&u64::from(self.address).to_le_bytes());
            record[8..16].copy_from_slice(&u64::from(self.shared_info).to_le_bytes());
            record[0x38..0x3c].copy_from_slice(&[layout.element as u8, 0, 1, 1]);
            16
        } else {
            record[..4].copy_from_slice(&self.address.to_le_bytes());
            record[0x30..0x32].copy_from_slice(&(layout.element as u16).to_le_bytes());
            record[0x34..0x38].copy_from_slice(&self.seed.to_le_bytes());
            record[0x38..0x3c].copy_from_slice(&self.shared_info.to_le_bytes());
            8
        };
        let values = [
            identifier,
            layout.size,
            layout.width,
            layout.height,
            layout.stride,
            0,
            layout.format,
        ];
        for (slot, value) in record[position..]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(values)
        {
            *slot = value.to_le_bytes();
        }
        record
    }
}

fn info_size(wide: bool) -> usize {
    if wide {
        0x548
    } else {
        0x540
    }
}

#[derive(Default)]
pub(super) struct Surfaces {
    entries: HashMap<u32, Surface>,
    last_identifier: u32,
    default: Option<u32>,
}

impl Surfaces {
    pub(super) fn contains(&self, id: u32) -> bool {
        self.entries.contains_key(&id)
    }

    fn allocate(&mut self, layout: Layout, vm: &mut Vm, memory: &mut Memory) -> Result<u32, u32> {
        let identifier = self.last_identifier.checked_add(1).ok_or(NO_MEMORY)?;
        let shared_info = vm.allocate(memory, PAGE_SIZE, 3).map_err(|_| NO_MEMORY)?;
        let address = match vm.allocate(memory, layout.size, 3) {
            Ok(address) => address,
            Err(_) => {
                let _ = vm.deallocate(memory, shared_info, PAGE_SIZE);
                return Err(NO_MEMORY);
            }
        };
        self.last_identifier = identifier;
        self.entries.insert(
            identifier,
            Surface {
                address,
                shared_info,
                layout,
                seed: 0,
                use_count: 0,
            },
        );
        Ok(identifier)
    }

    pub(super) fn framebuffer(
        &mut self,
        width: u32,
        height: u32,
        vm: &mut Vm,
        memory: &mut Memory,
    ) -> Result<u32, u32> {
        if let Some(identifier) = self.default {
            return Ok(identifier);
        }
        let identifier = self.allocate(
            Layout {
                width,
                height,
                stride: width * 4,
                element: 4,
                format: BGRA,
                size: width * height * 4,
            },
            vm,
            memory,
        )?;
        self.default = Some(identifier);
        Ok(identifier)
    }

    pub(super) fn snapshot(
        &mut self,
        existing: Option<u32>,
        frame: &DisplayFrame,
        vm: &mut Vm,
        memory: &mut Memory,
    ) -> Result<u32, u32> {
        if (frame.width, frame.height, frame.argb.len()) != (640, 960, 640 * 960) {
            return Err(BAD_ARGUMENT);
        }
        let identifier = match existing {
            Some(identifier) => identifier,
            None => self.allocate(
                Layout {
                    width: 640,
                    height: 960,
                    stride: 640 * 4,
                    element: 4,
                    format: BGRA,
                    size: 640 * 960 * 4,
                },
                vm,
                memory,
            )?,
        };
        let surface = self.entries.get(&identifier).ok_or(BAD_ARGUMENT)?;
        #[cfg(target_endian = "little")]
        // ARGB words are already BGRA bytes in little-endian memory.
        let pixels = unsafe {
            std::slice::from_raw_parts(frame.argb.as_ptr().cast(), frame.argb.len() * 4)
        };
        #[cfg(target_endian = "big")]
        let storage: Vec<_> = frame.argb.iter().flat_map(|word| word.to_le_bytes()).collect();
        #[cfg(target_endian = "big")]
        let pixels = storage.as_slice();
        if !memory.write_raw(surface.address, pixels) {
            return Err(BAD_ARGUMENT);
        }
        Ok(identifier)
    }

    pub(super) fn preview(
        &mut self,
        vm: &mut Vm,
        memory: &mut Memory,
    ) -> Result<(u32, u32), u32> {
        let (width, height) = (crate::camera::WIDTH as u32, crate::camera::HEIGHT as u32);
        let id = self.allocate(
            Layout {
                width,
                height,
                stride: width * 4,
                element: 4,
                format: BGRA,
                size: width * height * 4,
            },
            vm,
            memory,
        )?;
        Ok((id, self.entries[&id].address))
    }

    pub(super) fn read_frame(
        &self,
        identifier: u32,
        width: u32,
        height: u32,
        memory: &Memory,
    ) -> Option<DisplayFrame> {
        let surface = self.entries.get(&identifier)?;
        let layout = surface.layout;
        if (layout.width, layout.height, layout.element, layout.format) != (width, height, 4, BGRA)
        {
            return None;
        }
        DisplayFrame::read_bgra(memory, surface.address, width, height, layout.stride)
    }

    pub(super) fn imported(&self, identifier: u32, method: Method<'_>) -> Vec<u8> {
        if method.selector == 0 && method.empty() && method.bytes_out == 0x548 {
            if let Some(surface) = self.entries.get(&identifier) {
                return method.reply(&[], &surface.metadata(identifier, true));
            }
        }
        status(NOT_SUPPORTED)
    }

    pub(super) fn call(
        &mut self,
        method: Method<'_>,
        wide: bool,
        vm: &mut Vm,
        memory: &mut Memory,
    ) -> Vec<u8> {
        match (method.selector, method.scalars.as_slice(), method.data) {
            (0, [], _) if method.bytes_out >= info_size(wide) => {
                let Some(layout) = Layout::from_properties(method.data) else {
                    return status(BAD_ARGUMENT);
                };
                match self.allocate(layout, vm, memory) {
                    Ok(identifier) => {
                        method.reply(&[], &self.entries[&identifier].metadata(identifier, wide))
                    }
                    Err(error) => status(error),
                }
            }
            (6, &[identifier], []) => u32::try_from(identifier)
                .ok()
                .and_then(|identifier| {
                    Some(method.reply(
                        &[],
                        &self.entries.get(&identifier)?.metadata(identifier, wide),
                    ))
                })
                .unwrap_or_else(|| status(NOT_SUPPORTED)),
            (16, [], []) if wide && method.bytes_out == 20 => {
                let limits: Vec<_> = [
                    PAGE_SIZE - 1,
                    63,
                    MAX_ALLOCATION,
                    MAX_DIMENSION,
                    MAX_DIMENSION,
                ]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect();
                method.reply(&[], &limits)
            }
            (17 | 18 | 25, &[identifier], []) if wide => {
                let Some(surface) = u32::try_from(identifier)
                    .ok()
                    .and_then(|id| self.entries.get_mut(&id))
                else {
                    return status(BAD_ARGUMENT);
                };
                if method.selector == 25 {
                    return method.reply(&[0], &[]);
                }
                let Some(count) = surface
                    .use_count
                    .checked_add_signed(if method.selector == 17 { 1 } else { -1 })
                else {
                    return status(BAD_ARGUMENT);
                };
                if !memory.write_raw(surface.shared_info + 12, &count.to_le_bytes()) {
                    return status(BAD_ARGUMENT);
                }
                surface.use_count = count;
                method.reply(&[], &[])
            }
            (2 | 3, [], data) if data.len() == 12 => {
                let identifier = word(data, 0);
                let Some(surface) = self.entries.get_mut(&identifier) else {
                    return status(NOT_SUPPORTED);
                };
                if method.selector == 2 {
                    return method.reply(&[], &surface.metadata(identifier, wide));
                }
                if method.bytes_out < 4 {
                    return status(NOT_SUPPORTED);
                }
                if word(data, 4) & 1 == 0 {
                    let seed = surface.seed.wrapping_add(1);
                    if !memory.write_raw(surface.shared_info + 8, &seed.to_le_bytes()) {
                        return status(BAD_ARGUMENT);
                    }
                    surface.seed = seed;
                }
                method.reply(&[], &surface.seed.to_le_bytes())
            }
            _ => status(NOT_SUPPORTED),
        }
    }
}
