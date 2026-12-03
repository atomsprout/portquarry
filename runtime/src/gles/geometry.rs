use super::{symbol, words, Array, Context, Host, Operation as Hook, MAX_TRANSFER};
use pqcpu::mem::Memory;
use std::collections::HashMap;
use std::ffi::c_void;
use std::io;

const ARRAY_BUFFER: u32 = 0x8892;
const ELEMENT_ARRAY_BUFFER: u32 = 0x8893;
const MAX_BUFFER_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) enum Operation {
    AttributePointer,
    EnableAttribute,
    DisableAttribute,
    DrawElements,
    BindBuffer,
    GenerateBuffers,
    DeleteBuffers,
    BufferData,
    BufferSubData,
}

pub(super) const HOOKS: &[(u32, Hook)] = &[
    (0x36a61870, Hook::Geometry(Operation::AttributePointer)),
    (0x36a618a4, Hook::Geometry(Operation::EnableAttribute)),
    (0x36a618c0, Hook::Geometry(Operation::DisableAttribute)),
    (0x36a60418, Hook::Geometry(Operation::DrawElements)),
    (0x36a61598, Hook::Geometry(Operation::BindBuffer)),
    (0x36a615d0, Hook::Geometry(Operation::GenerateBuffers)),
    (0x36a615b4, Hook::Geometry(Operation::DeleteBuffers)),
    (0x36a61610, Hook::Geometry(Operation::BufferData)),
    (0x36a6163c, Hook::Geometry(Operation::BufferSubData)),
];

#[derive(Default)]
pub(super) struct Geometry {
    bindings: [u32; 2],
    buffers: HashMap<u32, Vec<u8>>,
    next_buffer: u32,
    attributes: [Option<(Array, u8)>; 16],
    enabled: u16,
}

impl Geometry {
    pub(super) fn vertex_buffer(&self) -> u32 {
        self.bindings[0]
    }

    pub(super) fn binding(&self, token: u32) -> Option<u32> {
        match token {
            0x8894 => Some(self.bindings[0]),
            0x8895 => Some(self.bindings[1]),
            _ => None,
        }
    }

    fn bytes(&self, memory: &Memory, buffer: u32, address: u32, size: usize) -> Option<Vec<u8>> {
        if buffer == 0 {
            let mut bytes = vec![0; size];
            memory.read_raw(address, &mut bytes).then_some(bytes)
        } else {
            let address = address as usize;
            Some(
                self.buffers
                    .get(&buffer)?
                    .get(address..address.checked_add(size)?)?
                    .to_vec(),
            )
        }
    }
}

pub(super) fn call(
    context: &mut Context,
    host: &Host,
    operation: Operation,
    [a, b, c, d]: [u32; 4],
    stack: u32,
    memory: &mut Memory,
) -> io::Result<u32> {
    use Operation::*;
    let geometry = &mut context.geometry;
    match operation {
        AttributePointer => {
            let Some([stride, address]) = words(memory, stack) else {
                return Ok(context.reject());
            };
            let units = match c {
                0x1400 | 0x1401 => 1,
                0x1402 | 0x1403 => 2,
                0x1406 => 4,
                _ => return Ok(context.reject()),
            };
            let buffer = geometry.vertex_buffer();
            let Some(attribute) = geometry.attributes.get_mut(a as usize) else {
                return Ok(context.reject());
            };
            if !(1..=4).contains(&b) || stride > i32::MAX as u32 {
                return Ok(context.reject());
            }
            let components = b * units;
            *attribute = Some((
                Array {
                    count: b,
                    format: c,
                    components,
                    stride: if stride == 0 { components } else { stride },
                    address,
                    buffer,
                },
                u8::from(d != 0),
            ));
        }
        EnableAttribute | DisableAttribute => {
            if a >= geometry.attributes.len() as u32 {
                return Ok(context.reject());
            }
            if matches!(operation, EnableAttribute) {
                geometry.enabled |= 1 << a;
                gl!(host, c"glEnableVertexAttribArray", (u32), a);
            } else {
                geometry.enabled &= !(1 << a);
                gl!(host, c"glDisableVertexAttribArray", (u32), a);
            }
        }
        DrawElements => {
            if b == 0 {
                return Ok(0);
            }
            let element = match c {
                0x1401 => 1,
                0x1403 => 2,
                0x1405 => 4,
                _ => return Ok(context.reject()),
            };
            if b > 131_072 {
                return Ok(context.reject());
            }
            let Some(bytes) = geometry.bytes(memory, geometry.bindings[1], d, b as usize * element)
            else {
                return Ok(context.reject());
            };
            let largest = match element {
                1 => bytes.iter().copied().max().map(u32::from),
                2 => bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|item| u32::from(u16::from_le_bytes(*item)))
                    .max(),
                _ => bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|item| u32::from_le_bytes(*item))
                    .max(),
            }
            .unwrap();
            let Some(vertices) = largest.checked_add(1) else {
                return Ok(context.reject());
            };
            draw(context, host, a, 0, vertices, Some((b, c, &bytes)), memory)?;
        }
        BindBuffer | BufferData | BufferSubData => {
            let index = match a {
                ARRAY_BUFFER => 0,
                ELEMENT_ARRAY_BUFFER => 1,
                _ => return Ok(context.reject()),
            };
            if matches!(operation, BindBuffer) {
                if b != 0 && !geometry.buffers.contains_key(&b) {
                    if geometry.buffers.len() >= 4096 {
                        return Ok(context.reject());
                    }
                    geometry.buffers.insert(b, Vec::new());
                }
                geometry.bindings[index] = b;
            } else if matches!(operation, BufferData) {
                let id = geometry.bindings[index];
                let Some(old) = geometry.buffers.get(&id) else {
                    return Ok(context.reject());
                };
                let total: usize = geometry.buffers.values().map(Vec::len).sum();
                if b as usize > MAX_TRANSFER || total - old.len() + b as usize > MAX_BUFFER_BYTES {
                    return Ok(context.reject());
                }
                let mut bytes = vec![0; b as usize];
                if c != 0 && !memory.read_raw(c, &mut bytes) {
                    return Ok(context.reject());
                }
                geometry.buffers.insert(id, bytes);
            } else {
                let id = geometry.bindings[index];
                let Some(end) = b.checked_add(c) else {
                    return Ok(context.reject());
                };
                let Some(bytes) = geometry
                    .buffers
                    .get_mut(&id)
                    .and_then(|buffer| buffer.get_mut(b as usize..end as usize))
                else {
                    return Ok(context.reject());
                };
                let mut source = vec![0; bytes.len()];
                if !memory.read_raw(d, &mut source) {
                    return Ok(context.reject());
                }
                bytes.copy_from_slice(&source);
            }
        }
        GenerateBuffers | DeleteBuffers => {
            if a > 1024
                || matches!(operation, GenerateBuffers)
                    && geometry.buffers.len() + a as usize > 4096
            {
                return Ok(context.reject());
            }
            if matches!(operation, GenerateBuffers) {
                let mut names = Vec::with_capacity(a as usize);
                for _ in 0..a {
                    loop {
                        geometry.next_buffer = geometry.next_buffer.wrapping_add(1).max(1);
                        if !geometry.buffers.contains_key(&geometry.next_buffer) {
                            break;
                        }
                    }
                    names.push(geometry.next_buffer);
                }
                let bytes: Vec<_> = names.iter().flat_map(|name| name.to_le_bytes()).collect();
                if !memory.write_raw(b, &bytes) {
                    return Ok(context.reject());
                }
                geometry
                    .buffers
                    .extend(names.into_iter().map(|name| (name, Vec::new())));
            } else {
                let mut bytes = vec![0; a as usize * 4];
                if !memory.read_raw(b, &mut bytes) {
                    return Ok(context.reject());
                }
                for name in bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|name| u32::from_le_bytes(*name))
                {
                    geometry.buffers.remove(&name);
                    for binding in &mut geometry.bindings {
                        if *binding == name {
                            *binding = 0;
                        }
                    }
                }
            }
        }
    }
    Ok(0)
}

pub(super) fn draw(
    context: &mut Context,
    host: &Host,
    mode: u32,
    first: u32,
    vertices: u32,
    indices: Option<(u32, u32, &[u8])>,
    memory: &Memory,
) -> io::Result<()> {
    if vertices == 0 {
        return Ok(());
    }
    let programmable = context.host_index == 1;
    if vertices > 131_072 || !programmable && !context.enabled[0] {
        context.reject();
        return Ok(());
    }
    let attributes = if programmable {
        context.geometry.attributes.len()
    } else {
        context.arrays.len()
    };
    let mut backing = Vec::new();
    let mut available = MAX_TRANSFER;
    for index in 0..attributes {
        let array = if programmable {
            if context.geometry.enabled & (1 << index) == 0 {
                continue;
            }
            context.geometry.attributes[index]
        } else {
            if !context.enabled[index] {
                continue;
            }
            context.arrays[index].map(|array| (array, 0))
        };
        let Some((array, normalized)) = array else {
            context.reject();
            return Ok(());
        };
        let address = first
            .checked_mul(array.stride)
            .and_then(|offset| array.address.checked_add(offset));
        let length = (vertices - 1)
            .checked_mul(array.stride)
            .and_then(|size| size.checked_add(array.components));
        let data = address.zip(length).and_then(|(address, length)| {
            available = available.checked_sub(length as usize)?;
            context
                .geometry
                .bytes(memory, array.buffer, address, length as usize)
        });
        let Some(data) = data else {
            context.reject();
            return Ok(());
        };
        backing.push((index, array, normalized, data));
    }
    for (index, array, normalized, data) in &backing {
        if programmable {
            gl!(
                host,
                c"glVertexAttribPointer",
                (u32, i32, u32, u8, i32, *const c_void),
                *index as u32,
                array.count as i32,
                array.format,
                *normalized,
                array.stride as i32,
                data.as_ptr().cast()
            );
        } else {
            let name = [c"glVertexPointer", c"glColorPointer", c"glTexCoordPointer"][*index];
            let pointer: unsafe extern "C" fn(i32, u32, i32, *const c_void) = symbol(host, name)?;
            unsafe {
                pointer(
                    array.count as i32,
                    array.format,
                    array.stride as i32,
                    data.as_ptr().cast(),
                )
            };
        }
    }
    if let Some((count, format, bytes)) = indices {
        gl!(
            host,
            c"glDrawElements",
            (u32, i32, u32, *const c_void),
            mode,
            count as i32,
            format,
            bytes.as_ptr().cast()
        );
    } else {
        gl!(
            host,
            c"glDrawArrays",
            (u32, i32, i32),
            mode,
            0,
            vertices as i32
        );
    }
    Ok(())
}
