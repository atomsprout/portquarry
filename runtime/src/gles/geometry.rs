use super::{
    symbol, words, Array, Context, Host, Operation as Hook, COLOR_ARRAY, FIXED, FIXED_ARRAYS,
    MAX_TRANSFER, NORMAL_ARRAY, TEXCOORD_ARRAYS, TEXTURE0, VERTEX_ARRAY,
};
use crate::vm::Vm;
use pqcpu::mem::{Memory, PAGE_SIZE};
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
    BindVertexArray,
    DeleteVertexArrays,
    GenerateVertexArrays,
    IsVertexArray,
    MapBuffer,
    UnmapBuffer,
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
    (0x36a62794, Hook::Geometry(Operation::MapBuffer)),
    (0x36a627b4, Hook::Geometry(Operation::UnmapBuffer)),
    (0x36a630b4, Hook::Geometry(Operation::BindVertexArray)),
    (0x36a630d0, Hook::Geometry(Operation::DeleteVertexArrays)),
    (0x36a630ec, Hook::Geometry(Operation::GenerateVertexArrays)),
    (0x36a63108, Hook::Geometry(Operation::IsVertexArray)),
];

#[derive(Clone, Copy, Default)]
struct VertexArray {
    element_buffer: u32,
    attributes: [Option<(Array, u8)>; 16],
    enabled: u16,
    fixed_arrays: [Option<Array>; FIXED_ARRAYS],
    fixed_enabled: [bool; FIXED_ARRAYS],
}

struct BufferMapping {
    address: u32,
    length: u32,
    active: bool,
}

#[derive(Default)]
pub(super) struct Geometry {
    bindings: [u32; 2],
    buffers: HashMap<u32, Vec<u8>>,
    next_buffer: u32,
    attributes: [Option<(Array, u8)>; 16],
    enabled: u16,
    current_array: u32,
    next_array: u32,
    vertex_arrays: HashMap<u32, Option<VertexArray>>,
    buffer_mappings: HashMap<u32, BufferMapping>,
}

impl Geometry {
    pub(super) fn vertex_buffer(&self) -> u32 {
        self.bindings[0]
    }

    pub(super) fn vertex_array_bound(&self) -> bool {
        self.current_array != 0
    }

    pub(super) fn binding(&self, token: u32) -> Option<u32> {
        match token {
            0x8894 => Some(self.bindings[0]),
            0x8895 => Some(self.bindings[1]),
            0x85b5 => Some(self.current_array),
            _ => None,
        }
    }

    pub(super) fn free_mappings(&mut self, vm: &mut Vm, memory: &mut Memory) {
        for (_, mapping) in self.buffer_mappings.drain() {
            let _ = vm.deallocate(memory, mapping.address, mapping.length);
        }
    }

    fn is_mapped(&self, id: u32) -> bool {
        self.buffer_mappings
            .get(&id)
            .is_some_and(|mapping| mapping.active)
    }

    fn free_mapping(&mut self, id: u32, vm: &mut Vm, memory: &mut Memory) {
        if let Some(mapping) = self.buffer_mappings.remove(&id) {
            let _ = vm.deallocate(memory, mapping.address, mapping.length);
        }
    }

    fn bytes(&self, memory: &Memory, buffer: u32, address: u32, size: usize) -> Option<Vec<u8>> {
        if buffer == 0 {
            let mut bytes = vec![0; size];
            memory.read_raw(address, &mut bytes).then_some(bytes)
        } else {
            if self.is_mapped(buffer) {
                return None;
            }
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
    vm: &mut Vm,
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
            if geometry.vertex_array_bound() && buffer == 0 && address != 0 {
                return Ok(context.reject());
            }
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
        BindBuffer | BufferData | BufferSubData | MapBuffer | UnmapBuffer => {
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
            } else if matches!(operation, MapBuffer) {
                let id = geometry.bindings[index];
                let Some(bytes) = geometry.buffers.get(&id) else {
                    return Ok(context.reject());
                };
                if b != 0x88b9 || bytes.is_empty() || geometry.is_mapped(id) {
                    return Ok(context.reject());
                }
                // Streaming VBOs can map every frame. Reuse the guest address and revoke
                // access while unmapped so streaming does not exhaust the guest address space.
                let mapping = if let Some(mapping) = geometry.buffer_mappings.get_mut(&id) {
                    mapping
                } else {
                    let length = (bytes.len() as u32).next_multiple_of(PAGE_SIZE);
                    let Ok(address) = vm.allocate(memory, length, 3) else {
                        return Ok(context.reject());
                    };
                    geometry.buffer_mappings.entry(id).or_insert(BufferMapping {
                        address,
                        length,
                        active: false,
                    })
                };
                if !memory.protect(mapping.address, u64::from(mapping.length), 3)
                    || !memory.write_raw(mapping.address, bytes)
                {
                    geometry.free_mapping(id, vm, memory);
                    return Ok(context.reject());
                }
                mapping.active = true;
                return Ok(mapping.address);
            } else if matches!(operation, UnmapBuffer) {
                let id = geometry.bindings[index];
                let Some(mapping) = geometry
                    .buffer_mappings
                    .get_mut(&id)
                    .filter(|mapping| mapping.active)
                else {
                    return Ok(context.reject());
                };
                let copied = geometry
                    .buffers
                    .get_mut(&id)
                    .is_some_and(|bytes| memory.read_raw(mapping.address, bytes));
                mapping.active = false;
                if !memory.protect(mapping.address, u64::from(mapping.length), 0) {
                    geometry.free_mapping(id, vm, memory);
                    return Ok(context.reject());
                }
                return Ok(u32::from(copied));
            } else if matches!(operation, BufferData) {
                let id = geometry.bindings[index];
                if geometry.is_mapped(id) {
                    return Ok(context.reject());
                }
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
                if geometry
                    .buffer_mappings
                    .get(&id)
                    .is_some_and(|mapping| mapping.length != b.next_multiple_of(PAGE_SIZE))
                {
                    geometry.free_mapping(id, vm, memory);
                }
                geometry.buffers.insert(id, bytes);
            } else {
                let id = geometry.bindings[index];
                if geometry.is_mapped(id) {
                    return Ok(context.reject());
                }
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
                    geometry.free_mapping(name, vm, memory);
                    geometry.buffers.remove(&name);
                    for binding in &mut geometry.bindings {
                        if *binding == name {
                            *binding = 0;
                        }
                    }
                }
            }
        }
        BindVertexArray => return bind_vertex_array(context, host, a),
        IsVertexArray => {
            let exists = a != 0
                && (geometry.current_array == a
                    || geometry.vertex_arrays.get(&a).is_some_and(Option::is_some));
            return Ok(u32::from(exists));
        }
        GenerateVertexArrays => {
            if a > 1024 || geometry.vertex_arrays.len() + a as usize > 4096 {
                return Ok(context.reject());
            }
            let mut names = Vec::with_capacity(a as usize);
            for _ in 0..a {
                loop {
                    geometry.next_array = geometry.next_array.wrapping_add(1).max(1);
                    if !geometry.vertex_arrays.contains_key(&geometry.next_array) {
                        break;
                    }
                }
                names.push(geometry.next_array);
            }
            let bytes: Vec<_> = names.iter().flat_map(|name| name.to_le_bytes()).collect();
            if !bytes.is_empty() && !memory.write_raw(b, &bytes) {
                return Ok(context.reject());
            }
            geometry
                .vertex_arrays
                .extend(names.into_iter().map(|name| (name, None)));
        }
        DeleteVertexArrays => {
            if a > 1024 {
                return Ok(context.reject());
            }
            let mut bytes = vec![0; a as usize * 4];
            if !bytes.is_empty() && !memory.read_raw(b, &mut bytes) {
                return Ok(context.reject());
            }
            for name in bytes
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
                .map(u32::from_le_bytes)
            {
                if name == 0 {
                    continue;
                }
                if context.geometry.current_array == name {
                    bind_vertex_array(context, host, 0)?;
                }
                context.geometry.vertex_arrays.remove(&name);
            }
        }
    }
    Ok(0)
}

fn bind_vertex_array(context: &mut Context, host: &Host, name: u32) -> io::Result<u32> {
    let geometry = &mut context.geometry;
    if geometry.current_array == name {
        return Ok(0);
    }
    let stored = geometry.vertex_arrays.get(&name);
    if name != 0 && stored.is_none() {
        return Ok(context.reject());
    }
    let incoming = stored.copied().flatten().unwrap_or_default();
    if context.host_index == 0 {
        let mut texture_changed = false;
        for (index, enabled) in incoming.fixed_enabled.into_iter().enumerate() {
            if context.enabled[index] == enabled {
                continue;
            }
            let capability = match index {
                VERTEX_ARRAY => 0x8074,
                COLOR_ARRAY => 0x8076,
                NORMAL_ARRAY => 0x8075,
                texture => {
                    let unit = TEXTURE0 + (texture - TEXCOORD_ARRAYS) as u32;
                    gl!(host, c"glClientActiveTexture", (u32), unit);
                    texture_changed = true;
                    0x8078
                }
            };
            set_array_enabled(host, capability, enabled, false)?;
        }
        if texture_changed {
            gl!(
                host,
                c"glClientActiveTexture",
                (u32),
                TEXTURE0 + context.client_texture as u32
            );
        }
    } else {
        let changed = geometry.enabled ^ incoming.enabled;
        for index in 0..incoming.attributes.len() {
            if changed & (1 << index) != 0 {
                set_array_enabled(
                    host,
                    index as u32,
                    incoming.enabled & (1 << index) != 0,
                    true,
                )?;
            }
        }
    }
    geometry.vertex_arrays.insert(
        geometry.current_array,
        Some(VertexArray {
            element_buffer: geometry.bindings[1],
            attributes: geometry.attributes,
            enabled: geometry.enabled,
            fixed_arrays: context.arrays,
            fixed_enabled: context.enabled,
        }),
    );
    geometry.current_array = name;
    geometry.bindings[1] = incoming.element_buffer;
    geometry.attributes = incoming.attributes;
    geometry.enabled = incoming.enabled;
    context.arrays = incoming.fixed_arrays;
    context.enabled = incoming.fixed_enabled;
    Ok(0)
}

fn set_array_enabled(host: &Host, token: u32, enabled: bool, programmable: bool) -> io::Result<()> {
    let name = match (programmable, enabled) {
        (true, true) => c"glEnableVertexAttribArray",
        (true, false) => c"glDisableVertexAttribArray",
        (false, true) => c"glEnableClientState",
        (false, false) => c"glDisableClientState",
    };
    let set: unsafe extern "C" fn(u32) = symbol(host, name)?;
    unsafe { set(token) };
    Ok(())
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
        let Some((mut array, normalized)) = array else {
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
        let Some(mut data) = data else {
            context.reject();
            return Ok(());
        };
        if array.format == FIXED {
            // Desktop OpenGL's client arrays take floats for GLES 16.16 coordinates.
            for vertex in data.chunks_mut(array.stride as usize) {
                for component in vertex[..array.components as usize].as_chunks_mut::<4>().0 {
                    let value = i32::from_le_bytes(*component) as f32 / 65536.0;
                    *component = value.to_ne_bytes();
                }
            }
            array.format = 0x1406; // GL_FLOAT
        }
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
        } else if *index == NORMAL_ARRAY {
            gl!(
                host,
                c"glNormalPointer",
                (u32, i32, *const c_void),
                array.format,
                array.stride as i32,
                data.as_ptr().cast()
            );
        } else {
            let name = match *index {
                VERTEX_ARRAY => c"glVertexPointer",
                COLOR_ARRAY => c"glColorPointer",
                unit => {
                    gl!(
                        host,
                        c"glClientActiveTexture",
                        (u32),
                        TEXTURE0 + (unit - TEXCOORD_ARRAYS) as u32
                    );
                    c"glTexCoordPointer"
                }
            };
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
    if !programmable
        && backing
            .iter()
            .any(|(index, _, _, _)| *index >= TEXCOORD_ARRAYS)
    {
        gl!(
            host,
            c"glClientActiveTexture",
            (u32),
            TEXTURE0 + context.client_texture as u32
        );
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
