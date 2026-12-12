//! CoreVideo render targets for the iPhone 4 iOS 6.0 (10A403) shared cache.

use super::{activate, shared, symbol, words, Gles, Host, BGRA, RGBA, UNSIGNED_BYTE};
use crate::vm::Vm;
use pqcpu::{cpu::Cpu, state_reg_write, REG_PC_INTERWORK};
use std::{collections::HashMap, io, ptr};

const CACHE_TYPE: u32 = 0x37edf761;
const TEXTURE_TYPE: u32 = 0x37edf2b1;
const CF_CREATE_INSTANCE: u32 = 0x32194641;
const CF_RETAIN: u32 = 0x32194d1d;
const CF_RELEASE: u32 = 0x321962ad;
const INVALID_ARGUMENT: u32 = -6661i32 as u32;
const ALLOCATION_FAILED: u32 = -6662i32 as u32;
const TEXTURE_2D: u32 = 0x0de1;
const TEXTURE_BINDING_2D: u32 = 0x8069;

#[derive(Clone, Copy)]
pub(super) enum Operation {
    CreateCache,
    CreateTexture,
    Flush,
    GetName,
    GetTarget,
    FinalizeCache,
    FinalizeTexture,
}

pub(super) const HOOKS: &[(u32, Operation, &str)] = &[
    (
        0x37edf588,
        Operation::CreateCache,
        "CVOpenGLESTextureCacheCreate",
    ),
    (
        0x37edf62c,
        Operation::CreateTexture,
        "CVOpenGLESTextureCacheCreateTextureFromImage",
    ),
    (0x37edf704, Operation::Flush, "CVOpenGLESTextureCacheFlush"),
    (0x37edf0dc, Operation::GetName, "CVOpenGLESTextureGetName"),
    (
        0x37edf098,
        Operation::GetTarget,
        "CVOpenGLESTextureGetTarget",
    ),
    (
        0x37edf720,
        Operation::FinalizeCache,
        "CVOpenGLESTextureCache finalize",
    ),
    (
        0x37edf270,
        Operation::FinalizeTexture,
        "CVOpenGLESTexture finalize",
    ),
];

#[derive(Default)]
pub(super) struct Objects {
    caches: HashMap<u32, u32>,
    textures: HashMap<u32, Texture>,
}

struct Texture {
    name: u32,
    cache: u32,
}

pub(super) enum Object {
    Cache { context: u32 },
    Texture { cache: u32, width: i32, height: i32 },
}

pub(super) enum Pending {
    TypeId {
        allocator: u32,
        out: u32,
        object: Object,
    },
    Instance {
        out: u32,
        object: Object,
    },
    Publish {
        out: u32,
        reference: u32,
    },
}

impl Gles {
    pub(super) fn call_video(
        &mut self,
        cpu: &mut Cpu,
        vm: &mut Vm,
        thread: u32,
        operation: Operation,
    ) -> io::Result<Option<u32>> {
        let receiver = cpu.st.r[0];
        let stack = cpu.st.r[13];
        let (type_function, out, object) = match operation {
            Operation::CreateCache => {
                let context = cpu.st.r[2];
                if !self.contexts.contains_key(&context) {
                    return Ok(None);
                }
                let Some([out]) = words(&cpu.mem, stack) else {
                    return Ok(Some(INVALID_ARGUMENT));
                };
                (CACHE_TYPE, out, Object::Cache { context })
            }
            Operation::CreateTexture => {
                let cache = cpu.st.r[1];
                if !self.video.caches.contains_key(&cache) {
                    return Ok(None);
                }
                // ARMv7 passes target through textureOut on the stack.
                let Some([target, internal, width, height, format, kind, plane, out]) =
                    words(&cpu.mem, stack)
                else {
                    return Ok(Some(INVALID_ARGUMENT));
                };
                if cpu.st.r[2] == 0
                    || target != TEXTURE_2D
                    || internal != RGBA
                    || !matches!(format, BGRA | RGBA)
                    || kind != UNSIGNED_BYTE
                    || plane != 0
                    || width as i32 <= 0
                    || height as i32 <= 0
                {
                    return Ok(Some(INVALID_ARGUMENT));
                }
                (
                    TEXTURE_TYPE,
                    out,
                    Object::Texture {
                        cache,
                        width: width as i32,
                        height: height as i32,
                    },
                )
            }
            Operation::Flush => {
                // Each allocation has its own storage and is owned by the returned texture.
                return Ok(self.video.caches.contains_key(&receiver).then_some(0));
            }
            Operation::GetName | Operation::GetTarget => {
                return Ok(self.video.textures.get(&receiver).map(|texture| {
                    if matches!(operation, Operation::GetName) {
                        texture.name
                    } else {
                        TEXTURE_2D
                    }
                }));
            }
            Operation::FinalizeCache => {
                if let Some(context) = self.video.caches.remove(&receiver) {
                    tail_call(cpu, shared::RELEASE, context);
                    return Ok(None);
                }
                return Ok(empty_backing(cpu, receiver));
            }
            Operation::FinalizeTexture => {
                if let Some(texture) = self.video.textures.remove(&receiver) {
                    let context = self.video.caches[&texture.cache];
                    if let Some(context) = self.contexts.get_mut(&context) {
                        context.sampling.delete(&[texture.name]);
                        if activate(&mut self.hosts, &mut self.active_host, context) {
                            let host = self.hosts[context.host_index].as_ref().unwrap();
                            gl!(
                                host,
                                c"glDeleteTextures",
                                (i32, *const u32),
                                1,
                                &texture.name
                            );
                        }
                    }
                    tail_call(cpu, CF_RELEASE, texture.cache);
                    return Ok(None);
                }
                return Ok(empty_backing(cpu, receiver));
            }
        };

        if out == 0 || !cpu.mem.write_raw(out, &[0; 4]) {
            return Ok(Some(INVALID_ARGUMENT));
        }
        self.share_calls.start(
            cpu,
            vm,
            thread,
            type_function,
            &[],
            shared::Result::Video(Pending::TypeId {
                allocator: receiver,
                out,
                object,
            }),
        )?;
        Ok(None)
    }

    pub(super) fn finish_video_call(
        &mut self,
        cpu: &mut Cpu,
        vm: &mut Vm,
        thread: u32,
        pending: Pending,
        value: u32,
    ) -> io::Result<Option<u32>> {
        let (function, args, result) = match pending {
            Pending::TypeId {
                allocator,
                out,
                object,
            } if value != 0 => (
                CF_CREATE_INSTANCE,
                vec![allocator, value, 4, 0],
                shared::Result::Video(Pending::Instance { out, object }),
            ),
            Pending::Instance { out, object } if value != 0 => {
                // CoreFoundation owns the header and reference count. The native backing field
                // stays null because PortQuarry owns the data and handles finalization.
                let retain = match object {
                    Object::Cache { context } => {
                        self.video.caches.insert(value, context);
                        Some((shared::RETAIN, context))
                    }
                    Object::Texture {
                        cache,
                        width,
                        height,
                    } => {
                        if let Some(name) = self.allocate_video_texture(cache, width, height)? {
                            self.video.textures.insert(value, Texture { name, cache });
                            Some((CF_RETAIN, cache))
                        } else {
                            None
                        }
                    }
                };
                if let Some((function, dependency)) = retain {
                    (
                        function,
                        vec![dependency],
                        shared::Result::Video(Pending::Publish {
                            out,
                            reference: value,
                        }),
                    )
                } else {
                    (
                        CF_RELEASE,
                        vec![value],
                        shared::Result::Return(ALLOCATION_FAILED),
                    )
                }
            }
            Pending::Publish { out, reference } => {
                if cpu.mem.write_raw(out, &reference.to_le_bytes()) {
                    return Ok(Some(0));
                }
                (
                    CF_RELEASE,
                    vec![reference],
                    shared::Result::Return(INVALID_ARGUMENT),
                )
            }
            _ => return Ok(Some(ALLOCATION_FAILED)),
        };
        self.share_calls
            .start(cpu, vm, thread, function, &args, result)?;
        Ok(None)
    }

    fn allocate_video_texture(
        &mut self,
        cache: u32,
        width: i32,
        height: i32,
    ) -> io::Result<Option<u32>> {
        let Some(context) = self
            .video
            .caches
            .get(&cache)
            .and_then(|id| self.contexts.get_mut(id))
        else {
            return Ok(None);
        };
        if !activate(&mut self.hosts, &mut self.active_host, context) {
            return Ok(None);
        }
        let host = self.hosts[context.host_index].as_ref().unwrap();
        let pending = gl!(host, c"glGetError", () -> u32);
        if context.error == 0 {
            context.error = pending;
        }
        allocate_texture(host, width, height)
    }
}

fn empty_backing(cpu: &Cpu, object: u32) -> Option<u32> {
    // A failed allocation can release its CF shell before it acquires any host resources.
    (words::<1>(&cpu.mem, object.wrapping_add(8)) == Some([0])).then_some(0)
}

fn tail_call(cpu: &mut Cpu, function: u32, argument: u32) {
    cpu.st.r[0] = argument;
    state_reg_write(&mut cpu.st, REG_PC_INTERWORK, u64::from(function));
}

fn allocate_texture(host: &Host, width: i32, height: i32) -> io::Result<Option<u32>> {
    let mut previous = 0;
    let mut name = 0;
    gl!(
        host,
        c"glGetIntegerv",
        (u32, *mut i32),
        TEXTURE_BINDING_2D,
        &mut previous
    );
    gl!(host, c"glGenTextures", (i32, *mut u32), 1, &mut name);
    if name == 0 {
        return Ok(None);
    }
    gl!(host, c"glBindTexture", (u32, u32), TEXTURE_2D, name);
    // Rendering needs color storage only. BGRA describes the unused pixel buffer backing.
    gl!(
        host,
        c"glTexImage2D",
        (u32, i32, i32, i32, i32, i32, u32, u32, *const u8),
        TEXTURE_2D,
        0,
        RGBA as i32,
        width,
        height,
        0,
        RGBA,
        UNSIGNED_BYTE,
        ptr::null()
    );
    gl!(
        host,
        c"glTexParameteri",
        (u32, u32, i32),
        TEXTURE_2D,
        0x2801,
        0x2601
    );
    for axis in [0x2802, 0x2803] {
        gl!(
            host,
            c"glTexParameteri",
            (u32, u32, i32),
            TEXTURE_2D,
            axis,
            0x812f
        );
    }
    gl!(
        host,
        c"glBindTexture",
        (u32, u32),
        TEXTURE_2D,
        previous as u32
    );
    if gl!(host, c"glGetError", () -> u32) != 0 {
        gl!(host, c"glDeleteTextures", (i32, *const u32), 1, &name);
        return Ok(None);
    }
    Ok(Some(name))
}
