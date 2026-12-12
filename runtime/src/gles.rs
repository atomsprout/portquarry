//! For the verified iPhone 4 iOS 6 cache, translate EAGL and OpenGL ES 1.1 and 2.0 guest calls.
mod drawable;
mod host;
mod names;
mod shared;

use crate::{vm::Vm, DisplayFrame};
use drawable::{Layout, Rotation};
use host::Host;
use pqcpu::{cpu::Cpu, mem::Memory};
use std::collections::HashMap;
use std::ffi::{c_void, CStr};
use std::io;
use std::ptr;

const WIDTH: i32 = 320;
const HEIGHT: i32 = 480;
const FRAMEBUFFER: u32 = 0x8d40;
const FRAMEBUFFER_COMPLETE: u32 = 0x8cd5;
const RENDERBUFFER: u32 = 0x8d41;
const RGBA: u32 = 0x1908;
const BGRA: u32 = 0x80e1;
const UNSIGNED_BYTE: u32 = 0x1401;
const FIXED: u32 = 0x140c;
const MAX_TRANSFER: usize = 16 * 1024 * 1024;
const MAX_TEXTURE_UPLOAD: usize = 4096 * 4096 * 4;
const INVALID_OPERATION: u32 = 0x0502;
const TEXTURE0: u32 = 0x84c0;
const CLIENT_TEXTURE_UNITS: usize = 8;
const VERTEX_ARRAY: usize = 0;
const COLOR_ARRAY: usize = 1;
const NORMAL_ARRAY: usize = 2;
const TEXCOORD_ARRAYS: usize = 3;
const FIXED_ARRAYS: usize = TEXCOORD_ARRAYS + CLIENT_TEXTURE_UNITS;
const PVRTC_FORMATS: [u32; 4] = [0x8c00, 0x8c01, 0x8c02, 0x8c03];

fn drawable_extent(api: u32) -> (i32, i32) {
    // EGL's fallback pixel buffer has a fixed size. EAGL drawables use their layer's bounds.
    (WIDTH * api as i32, HEIGHT * api as i32)
}

#[derive(Clone, Copy)]
enum Operation {
    Initialize,
    InitializeShared,
    SetCurrent,
    Current,
    Api,
    Sharegroup,
    SharegroupApis,
    SharegroupDeallocate,
    Deallocate,
    Storage,
    Present,
    BindFramebuffer,
    BindRenderbuffer,
    ConnectRenderbuffer,
    ConnectTexture,
    CheckFramebuffer,
    FramebufferAttachmentParameter,
    RenderbufferStorage,
    RenderbufferStorageMultisample,
    ResolveMultisampleFramebuffer,
    RenderbufferParameter,
    GenFramebuffers,
    GenRenderbuffers,
    GenTextures,
    DeleteFramebuffers,
    DeleteRenderbuffers,
    DeleteTextures,
    DiscardFramebuffer,
    GenerateMipmap,
    Finish,
    Hint,
    Clear,
    ClearColor,
    ClearColorFixed,
    IsEnabled,
    GetBoolean,
    TextureParameterFixed,
    LoadMatrixFixed,
    OrthoFixed,
    Color,
    Viewport,
    Scissor,
    Identity,
    LoadMatrix,
    Ortho,
    MatrixMode,
    Blend,
    BlendSeparate,
    ColorMask,
    DepthFunc,
    DepthMask,
    ClearDepth,
    CullFace,
    FrontFace,
    StencilFunc,
    StencilFuncSeparate,
    StencilMask,
    StencilOp,
    StencilOpSeparate,
    ClearStencil,
    BlendColor,
    BlendEquation,
    BlendEquationSeparate,
    SampleCoverage,
    Flush,
    IsTexture,
    TextureParameterFloat,
    Enable,
    Disable,
    BindTexture,
    TextureParameter,
    TextureEnvironment,
    UploadTexture,
    CompressedTexture,
    UpdateTexture,
    PixelStore,
    ReadPixels,
    ActiveTexture,
    ClientActiveTexture,
    VertexPointer,
    ColorPointer,
    TexcoordPointer,
    NormalPointer,
    EnableArray,
    DisableArray,
    DrawArrays,
    Integer,
    String,
    Shader(shader::Operation),
    Geometry(geometry::Operation),
    Fixed(fixed::Operation),
    Error,
}

const HOOKS: &[(u32, Operation)] = &[
    (0x36a63234, Operation::Initialize),
    (0x36a632f4, Operation::InitializeShared),
    (0x36a63ac8, Operation::SetCurrent),
    (0x36a63b68, Operation::Current),
    (0x36a63b7c, Operation::Api),
    (0x36a63b90, Operation::Sharegroup),
    (0x36a6479c, Operation::SharegroupApis),
    (0x36a64708, Operation::SharegroupDeallocate),
    (0x36a639b4, Operation::Deallocate),
    (0x36a63ba4, Operation::Storage),
    (0x36a63d8c, Operation::Present),
    (0x36a62158, Operation::BindFramebuffer),
    (0x36a62660, Operation::BindFramebuffer),
    (0x36a62094, Operation::BindRenderbuffer),
    (0x36a6259c, Operation::BindRenderbuffer),
    (0x36a6222c, Operation::ConnectRenderbuffer),
    (0x36a626d0, Operation::ConnectRenderbuffer),
    (0x36a621c8, Operation::ConnectTexture),
    (0x36a626fc, Operation::ConnectTexture),
    (0x36a621ac, Operation::CheckFramebuffer),
    (0x36a626b4, Operation::CheckFramebuffer),
    (0x36a62258, Operation::FramebufferAttachmentParameter),
    (0x36a6272c, Operation::FramebufferAttachmentParameter),
    (0x36a620e8, Operation::RenderbufferStorage),
    (0x36a625f0, Operation::RenderbufferStorage),
    (0x36a62114, Operation::RenderbufferParameter),
    (0x36a6261c, Operation::RenderbufferParameter),
    (0x36a62190, Operation::GenFramebuffers),
    (0x36a62698, Operation::GenFramebuffers),
    (0x36a620cc, Operation::GenRenderbuffers),
    (0x36a625d4, Operation::GenRenderbuffers),
    (0x36a605d0, Operation::GenTextures),
    (0x36a62174, Operation::DeleteFramebuffers),
    (0x36a6267c, Operation::DeleteFramebuffers),
    (0x36a620b0, Operation::DeleteRenderbuffers),
    (0x36a625b8, Operation::DeleteRenderbuffers),
    (0x36a60328, Operation::DeleteTextures),
    (0x36a62a30, Operation::DiscardFramebuffer),
    (0x36a62a50, Operation::RenderbufferStorageMultisample),
    (0x36a62a80, Operation::ResolveMultisampleFramebuffer),
    (0x36a62284, Operation::GenerateMipmap),
    (0x36a62758, Operation::GenerateMipmap),
    (0x36a6047c, Operation::Finish),
    (0x36a608b0, Operation::Hint),
    (0x36a60044, Operation::BindTexture),
    (0x36a610a8, Operation::TextureParameter),
    (0x36a60f90, Operation::TextureEnvironment),
    (0x36a61010, Operation::UploadTexture),
    (0x36a613cc, Operation::CompressedTexture),
    (0x36a61128, Operation::UpdateTexture),
    (0x36a60ca0, Operation::PixelStore),
    (0x36a60d6c, Operation::ReadPixels),
    (0x36a60060, Operation::Blend),
    (0x36a6156c, Operation::BlendSeparate),
    (0x36a6023c, Operation::ColorMask),
    (0x36a60344, Operation::DepthFunc),
    (0x36a60360, Operation::DepthMask),
    (0x36a6010c, Operation::ClearDepth),
    (0x36a6030c, Operation::CullFace),
    (0x36a60524, Operation::FrontFace),
    (0x36a60ec0, Operation::StencilFunc),
    (0x36a6200c, Operation::StencilOpSeparate),
    (0x36a61fe0, Operation::StencilFuncSeparate),
    (0x36a60ee0, Operation::StencilMask),
    (0x36a60efc, Operation::StencilOp),
    (0x36a60148, Operation::ClearStencil),
    (0x36a61228, Operation::BlendColor),
    (0x36a61274, Operation::BlendEquation),
    (0x36a62054, Operation::BlendEquationSeparate),
    (0x36a614b4, Operation::SampleCoverage),
    (0x36a60494, Operation::Flush),
    (0x36a608f0, Operation::IsTexture),
    (0x36a61060, Operation::TextureParameterFloat),
    (0x36a6007c, Operation::Clear),
    (0x36a60094, Operation::ClearColor),
    (0x36a600e0, Operation::ClearColorFixed),
    (0x36a608cc, Operation::IsEnabled),
    (0x36a605ec, Operation::GetBoolean),
    (0x36a610e8, Operation::TextureParameterFixed),
    (0x36a60a84, Operation::LoadMatrixFixed),
    (0x36a60c6c, Operation::OrthoFixed),
    (0x36a60198, Operation::Color),
    (0x36a603c0, Operation::Disable),
    (0x36a60444, Operation::Enable),
    (0x36a60a50, Operation::Identity),
    (0x36a60a68, Operation::LoadMatrix),
    (0x36a60b44, Operation::MatrixMode),
    (0x36a60c10, Operation::Ortho),
    (0x36a611fc, Operation::Viewport),
    (0x36a60e78, Operation::Scissor),
    (0x36a612e0, Operation::ActiveTexture),
    (0x36a612c4, Operation::ClientActiveTexture),
    (0x36a60268, Operation::ColorPointer),
    (0x36a60f1c, Operation::TexcoordPointer),
    (0x36a60bf0, Operation::NormalPointer),
    (0x36a611d0, Operation::VertexPointer),
    (0x36a603dc, Operation::DisableArray),
    (0x36a60460, Operation::EnableArray),
    (0x36a603f8, Operation::DrawArrays),
    (0x36a60694, Operation::Integer),
    (0x36a6074c, Operation::String),
    (0x36a60640, Operation::Error),
];

type ContextHandle = *mut c_void;

#[derive(Default)]
pub(crate) struct Gles {
    hosts: [Option<Host>; 2],
    active_host: Option<usize>,
    strings: [[u32; 5]; 2],
    contexts: HashMap<u32, Context>,
    sharegroups: HashMap<u32, Sharegroup>,
    share_calls: shared::Calls,
    video: video::Objects,
    current: HashMap<u32, u32>,
    drawable_queries: drawable::Queries,
    frame: Option<DisplayFrame>,
    latest_frame: Option<DisplayFrame>,
    capturing: bool,
    /// The CAEAGLLayer last given to `renderbufferStorage:fromDrawable:`.
    drawable_layer: u32,
    /// With PQ_TRACE_GL=1: how often each hook ran, printed when the app ends.
    counts: HashMap<u32, u64>,
}

struct Context {
    handle: ContextHandle,
    host_index: usize,
    sharegroup: u32,
    drawable: Option<Layout>,
    #[cfg(target_os = "ios")]
    packed: packed::Attachments,
    default_surface: bool,
    error: u32,
    arrays: [Option<Array>; FIXED_ARRAYS],
    enabled: [bool; FIXED_ARRAYS],
    client_texture: usize,
    unpack_alignment: u32,
    pack_alignment: u32,
    geometry: geometry::Geometry,
    sampling: sampling::Sampling,
}

struct Sharegroup {
    host_index: usize,
    // A retained guest sharegroup keeps its objects after its last context is released.
    anchor: Option<ContextHandle>,
}

#[derive(Clone, Copy)]
struct Array {
    count: u32,
    format: u32,
    components: u32,
    stride: u32,
    address: u32,
    buffer: u32,
}

impl Gles {
    pub(crate) fn install(cpu: &mut Cpu) {
        for &(address, _) in HOOKS
            .iter()
            .chain(shader::HOOKS)
            .chain(geometry::HOOKS)
            .chain(fixed::HOOKS)
        {
            cpu.breaks.insert(address);
            cpu.mark(address);
        }
        for &(address, _, _) in video::HOOKS {
            cpu.breaks.insert(address);
            cpu.mark(address);
        }
    }

    pub(crate) fn has_frame(&self) -> bool {
        self.frame.is_some()
    }

    pub(crate) fn take_frame(&mut self) -> Option<DisplayFrame> {
        let frame = self.frame.take()?;
        self.latest_frame = Some(frame.clone());
        Some(frame)
    }

    pub(crate) fn drawable_layer(&self) -> u32 {
        self.drawable_layer
    }

    pub(crate) fn latest_frame(&self) -> Option<&DisplayFrame> {
        self.latest_frame.as_ref()
    }

    pub(crate) fn capture(&mut self) {
        self.capturing = true;
    }

    pub(crate) fn invoke(
        &mut self,
        cpu: &mut Cpu,
        vm: &mut Vm,
        thread: u32,
    ) -> io::Result<Option<u32>> {
        if self.share_calls.returned(cpu.st.r[15]) {
            use shared::Result;
            let (result, value) = self.share_calls.finish(cpu, thread)?;
            return match result {
                Result::Allocated(receiver) if value != 0 => {
                    if let Some(context) = self
                        .contexts
                        .get_mut(&receiver)
                        .filter(|c| c.sharegroup == 0)
                    {
                        context.sharegroup = value;
                        self.sharegroups.insert(
                            value,
                            Sharegroup {
                                host_index: context.host_index,
                                anchor: None,
                            },
                        );
                        Ok(Some(value))
                    } else {
                        let existing = self
                            .contexts
                            .get(&receiver)
                            .map_or(0, |context| context.sharegroup);
                        self.share_calls.start(
                            cpu,
                            vm,
                            thread,
                            shared::RELEASE,
                            &[value],
                            Result::Return(existing),
                        )?;
                        Ok(None)
                    }
                }
                Result::Allocated(_) => Ok(Some(0)),
                Result::Return(value) => Ok(Some(value)),
                Result::Video(pending) => self.finish_video_call(cpu, vm, thread, pending, value),
                Result::Continue => {
                    cpu.skip_break = true;
                    Ok(None)
                }
            };
        }
        if self.drawable_queries.returned(cpu.st.r[15]) {
            let layout = match self.drawable_queries.advance(cpu, thread)? {
                drawable::Progress::Running => return Ok(None),
                drawable::Progress::Complete(None) => return Ok(Some(0)),
                drawable::Progress::Complete(Some(layout)) => layout,
            };
            let receiver = cpu.st.r[0];
            let Some(context) = self.contexts.get_mut(&receiver) else {
                return Ok(Some(0));
            };
            if self.current.get(&thread) != Some(&receiver)
                || !activate(&mut self.hosts, &mut self.active_host, context)
            {
                return Ok(Some(0));
            }
            let host = self.hosts[context.host_index].as_ref().unwrap();
            return Ok(Some(u32::from(context.allocate_drawable(host, layout)?)));
        }
        if let Some(&(_, operation, _)) = video::HOOKS
            .iter()
            .find(|&&(address, _, _)| address == cpu.st.r[15])
        {
            if trace_calls() {
                *self.counts.entry(cpu.st.r[15]).or_default() += 1;
            }
            return self.call_video(cpu, vm, thread, operation);
        }
        let Some((_, operation)) = HOOKS
            .iter()
            .chain(shader::HOOKS)
            .chain(geometry::HOOKS)
            .chain(fixed::HOOKS)
            .find(|(address, _)| *address == cpu.st.r[15])
        else {
            return Err(io::Error::other("unhandled guest breakpoint"));
        };
        if trace_calls() {
            *self.counts.entry(cpu.st.r[15]).or_default() += 1;
        }
        let parts: [u32; 4] = cpu.st.r[..4].try_into().unwrap();
        let [receiver, _, argument, layer] = parts;
        let current = self.current.get(&thread).copied().unwrap_or(0);
        let result = match operation {
            Operation::Initialize | Operation::InitializeShared => {
                if !matches!(argument, 1 | 2) || receiver == 0 {
                    return Ok(None);
                }
                if self.contexts.contains_key(&receiver) {
                    return Ok(Some(receiver));
                }
                if self.contexts.len() >= 8 {
                    return Ok(Some(0));
                }
                let host_index = (argument - 1) as usize;
                let sharegroup = if matches!(operation, Operation::InitializeShared) {
                    layer
                } else {
                    0
                };
                let shared = if sharegroup == 0 {
                    ptr::null_mut()
                } else {
                    let Some(group) = self.sharegroups.get(&sharegroup) else {
                        return Ok(None);
                    };
                    if group.host_index != host_index {
                        return Ok(Some(0));
                    }
                    let Some(handle) = group.anchor.or_else(|| {
                        self.contexts
                            .values()
                            .find(|context| context.sharegroup == sharegroup)
                            .map(|context| context.handle)
                    }) else {
                        return Ok(Some(0));
                    };
                    handle
                };
                if self.hosts[host_index].is_none() {
                    self.hosts[host_index] = Some(Host::open(argument)?);
                }
                let Some(handle) = self.hosts[host_index]
                    .as_ref()
                    .and_then(|host| host.create_context(shared))
                else {
                    return Err(io::Error::other(format!(
                        "cannot initialize an OpenGL ES {argument} context on this host",
                    )));
                };
                self.contexts.insert(
                    receiver,
                    Context {
                        handle,
                        host_index,
                        sharegroup,
                        drawable: None,
                        #[cfg(target_os = "ios")]
                        packed: packed::Attachments::default(),
                        default_surface: false,
                        error: 0,
                        arrays: [None; FIXED_ARRAYS],
                        enabled: [false; FIXED_ARRAYS],
                        client_texture: 0,
                        unpack_alignment: 4,
                        pack_alignment: 4,
                        geometry: geometry::Geometry::default(),
                        sampling: sampling::Sampling::default(),
                    },
                );
                if sharegroup != 0 {
                    self.share_calls.start(
                        cpu,
                        vm,
                        thread,
                        shared::RETAIN,
                        &[sharegroup],
                        shared::Result::Return(receiver),
                    )?;
                    return Ok(None);
                }
                receiver
            }
            Operation::SetCurrent => {
                if self.hosts.iter().all(Option::is_none) {
                    return Ok(None);
                }
                let switched = if argument == 0 {
                    deactivate(&mut self.hosts, &mut self.active_host)
                } else if let Some(context) = self.contexts.get(&argument) {
                    activate(&mut self.hosts, &mut self.active_host, context)
                } else {
                    self.current.remove(&thread);
                    deactivate(&mut self.hosts, &mut self.active_host);
                    return Ok(None);
                };
                if !switched {
                    return Ok(Some(0));
                }
                self.current.insert(thread, argument);
                1
            }
            Operation::Current => {
                if self.hosts.iter().any(Option::is_some) {
                    current
                } else {
                    return Ok(None);
                }
            }
            Operation::Api => {
                if let Some(context) = self.contexts.get(&receiver) {
                    context.host_index as u32 + 1
                } else {
                    return Ok(None);
                }
            }
            Operation::Sharegroup => {
                let Some(context) = self.contexts.get(&receiver) else {
                    return Ok(None);
                };
                if context.sharegroup != 0 {
                    return Ok(Some(context.sharegroup));
                }
                if self.sharegroups.len() >= 8 {
                    return Ok(Some(0));
                }
                self.share_calls.start(
                    cpu,
                    vm,
                    thread,
                    shared::MESSAGE,
                    &[shared::SHAREGROUP_CLASS, shared::ALLOC],
                    shared::Result::Allocated(receiver),
                )?;
                return Ok(None);
            }
            Operation::SharegroupApis => {
                return Ok(self
                    .sharegroups
                    .get(&receiver)
                    .map(|group| group.host_index as u32 + 1));
            }
            Operation::SharegroupDeallocate => {
                if let Some(group) = self.sharegroups.remove(&receiver) {
                    if let Some(anchor) = group.anchor {
                        self.hosts[group.host_index]
                            .as_mut()
                            .unwrap()
                            .destroy_context(anchor);
                    }
                }
                return Ok(None);
            }
            Operation::Deallocate => {
                if let Some(mut context) = self.contexts.remove(&receiver) {
                    self.current.retain(|_, object| *object != receiver);
                    context.geometry.free_mappings(vm, &mut cpu.mem);
                    #[cfg(target_os = "ios")]
                    if !context.packed.is_empty()
                        && activate(&mut self.hosts, &mut self.active_host, &context)
                    {
                        context
                            .packed
                            .clear(self.hosts[context.host_index].as_ref().unwrap())?;
                    }
                    let host = self.hosts[context.host_index].as_mut().unwrap();
                    let group = self
                        .sharegroups
                        .get_mut(&context.sharegroup)
                        .filter(|group| {
                            group.anchor.is_none()
                                && !self
                                    .contexts
                                    .values()
                                    .any(|other| other.sharegroup == context.sharegroup)
                        });
                    if let Some(group) = group {
                        host.clear_current_context(context.handle);
                        group.anchor = Some(context.handle);
                    } else {
                        host.destroy_context(context.handle);
                    }
                    if self.contexts.is_empty() {
                        self.frame = None;
                        self.latest_frame = None;
                    }
                    if context.sharegroup != 0 {
                        self.share_calls.start(
                            cpu,
                            vm,
                            thread,
                            shared::RELEASE,
                            &[context.sharegroup],
                            shared::Result::Continue,
                        )?;
                    }
                }
                return Ok(None); // The Objective-C object itself is released by the original method.
            }
            Operation::Storage => {
                if receiver == 0 || receiver != current || argument != RENDERBUFFER || layer == 0 {
                    return Ok(Some(0));
                }
                self.drawable_layer = layer;
                self.drawable_queries.start(cpu, vm, thread)?;
                return Ok(None);
            }
            _ => {
                let Some(context) = self.contexts.get_mut(&current) else {
                    return Ok(None);
                };
                if !activate(&mut self.hosts, &mut self.active_host, context) {
                    return Ok(Some(context.reject()));
                }
                let host = self.hosts[context.host_index].as_ref().unwrap();
                if matches!(operation, Operation::Present) {
                    if receiver != current || argument != RENDERBUFFER {
                        return Ok(Some(0));
                    }
                    let Some(layout) = context.drawable else {
                        return Ok(Some(0));
                    };
                    if context.framebuffer_status(host, FRAMEBUFFER)? == FRAMEBUFFER_COMPLETE {
                        if self.capturing {
                            self.frame = Some(multisample::read_drawable(
                                host,
                                layout,
                                context.pack_alignment,
                            )?);
                        }
                        1
                    } else {
                        0
                    }
                } else if matches!(operation, Operation::String) {
                    let index = match receiver {
                        0x1f00..=0x1f03 => (receiver - 0x1f00) as usize,
                        0x8b8c if context.host_index == 1 => 4,
                        _ => return Ok(Some(context.reject())),
                    };
                    let strings = &mut self.strings[context.host_index];
                    if strings[0] == 0 {
                        *strings = strings_for_api(context.host_index, host, &mut cpu.mem, vm)?;
                    }
                    strings[index]
                } else {
                    context.call(host, *operation, parts, cpu.st.r[13], &mut cpu.mem, vm)?
                }
            }
        };
        Ok(Some(result))
    }
}

/// The OpenGL ES functions an app imports that PortQuarry does not translate. A call to one of
/// them runs the iOS 6 framework's own code, which does nothing on our contexts, so a missing
/// function shows up only as missing drawing. Sorted and without duplicates.
pub(crate) fn untranslated_imports<'a>(symbols: impl Iterator<Item = &'a [u8]>) -> Vec<String> {
    let mut missing: Vec<String> = symbols
        .filter_map(|symbol| symbol.strip_prefix(b"_"))
        // An OpenGL name has a capital after "gl"; libc's glob and globfree do not.
        .filter(|name| name.starts_with(b"gl") && name.get(2).is_some_and(u8::is_ascii_uppercase))
        .filter(|name| !names::NAMES.iter().any(|(known, _)| known.as_bytes() == *name))
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect();
    missing.sort();
    missing.dedup();
    missing
}

fn strings_for_api(index: usize, host: &Host, memory: &mut Memory, vm: &mut Vm) -> io::Result<[u32; 5]> {
    let mut extensions = b"GL_IMG_texture_compression_pvrtc GL_OES_compressed_paletted_texture".to_vec();
    let (version, shader): (&[u8], &[u8]) = if index == 0 {
        // BGRA uploads are converted to RGBA. Cocos2d also checks the Apple name for NPOT.
        extensions.extend_from_slice(b" GL_OES_framebuffer_object GL_OES_vertex_array_object GL_APPLE_texture_format_BGRA8888");
        if host.supports_npot() {
            extensions.extend_from_slice(b" GL_APPLE_texture_2D_limited_npot");
        }
        (b"OpenGL ES-CM 1.1\0", b"\0")
    } else {
        (b"OpenGL ES 2.0\0", b"OpenGL ES GLSL ES 1.00\0")
    };
    extensions.push(0);
    let values = [
        b"PortQuarry\0".as_slice(),
        b"Host OpenGL\0",
        version,
        extensions.as_slice(),
        shader,
    ];
    let length = values.iter().map(|value| value.len() as u32).sum();
    let address = vm.allocate(memory, length, 3).map_err(|error| {
        io::Error::other(format!(
            "cannot allocate guest OpenGL strings: errno {error}"
        ))
    })?;
    let mut strings = [0; 5];
    let mut cursor = address;
    for (slot, value) in strings.iter_mut().zip(values) {
        if !memory.write_raw(cursor, value) {
            return Err(io::Error::other("cannot write guest OpenGL strings"));
        }
        *slot = cursor;
        cursor += value.len() as u32;
    }
    vm.protect(memory, address, length, 1).map_err(|error| {
        io::Error::other(format!(
            "cannot protect guest OpenGL strings: errno {error}"
        ))
    })?;
    Ok(strings)
}

/// PQ_TRACE_GL=1 counts the OpenGL ES calls an app makes, for a game that draws nothing.
fn trace_calls() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("PQ_TRACE_GL").is_some())
}

impl Drop for Gles {
    fn drop(&mut self) {
        if !self.counts.is_empty() {
            let mut counts: Vec<_> = self.counts.drain().collect();
            counts.sort_by_key(|&(address, count)| (std::cmp::Reverse(count), address));
            let text: Vec<String> = counts
                .iter()
                .map(|&(address, count)| {
                    let name = names::NAMES
                        .iter()
                        .find_map(|&(name, known)| (known == address).then_some(name))
                        .or_else(|| {
                            video::HOOKS.iter().find_map(|&(known, _, name)| {
                                (known == address).then_some(name)
                            })
                        });
                    match name {
                        Some(name) => format!("{name} {count}"),
                        None => format!("{address:#x} {count}"),
                    }
                })
                .collect();
            eprintln!("[gl] {}", text.join(", "));
        }
        for (_, context) in self.contexts.drain() {
            self.hosts[context.host_index]
                .as_mut()
                .unwrap()
                .destroy_context(context.handle);
        }
        for (_, group) in self.sharegroups.drain() {
            if let Some(anchor) = group.anchor {
                self.hosts[group.host_index]
                    .as_mut()
                    .unwrap()
                    .destroy_context(anchor);
            }
        }
    }
}

fn deactivate(hosts: &mut [Option<Host>; 2], active: &mut Option<usize>) -> bool {
    if let Some(index) = *active {
        if !hosts[index].as_mut().unwrap().make_current(ptr::null_mut()) {
            return false;
        }
        *active = None;
    }
    true
}

fn activate(hosts: &mut [Option<Host>; 2], active: &mut Option<usize>, context: &Context) -> bool {
    let index = context.host_index;
    if *active != Some(index) && !deactivate(hosts, active) {
        return false;
    }
    if !hosts[index].as_mut().unwrap().make_current(context.handle) {
        return false;
    }
    *active = Some(index);
    true
}

fn symbol<T: Copy>(host: &Host, name: &CStr) -> io::Result<T> {
    host.symbol(name).ok_or_else(|| {
        io::Error::other(format!(
            "host OpenGL entry {} is unavailable",
            name.to_string_lossy()
        ))
    })
}

fn framebuffer_symbol<T: Copy>(host: &Host, desktop: &CStr, embedded: &CStr) -> io::Result<T> {
    host.framebuffer_symbol(desktop, embedded).ok_or_else(|| {
        io::Error::other(format!(
            "host OpenGL framebuffer entry {} is unavailable",
            embedded.to_string_lossy()
        ))
    })
}

macro_rules! gl {
    ($host:ident, $name:literal, ($($arg:ty),*) $(-> $out:ty)? $(, $value:expr)*) => {{
        let function: unsafe extern "C" fn($($arg),*) $(-> $out)? = symbol($host, $name)?;
        unsafe { function($($value),*) }
    }};
}

macro_rules! fbo {
    ($host:ident, $desktop:literal, $embedded:literal, ($($arg:ty),*) $(-> $out:ty)? $(, $value:expr)*) => {{
        let function: unsafe extern "C" fn($($arg),*) $(-> $out)? = framebuffer_symbol($host, $desktop, $embedded)?;
        unsafe { function($($value),*) }
    }};
}

mod fixed;
mod geometry;
mod multisample;
mod paletted;
#[cfg(target_os = "ios")]
mod packed;
mod sampling;
mod shader;
mod video;

impl Context {
    fn reject(&mut self) -> u32 {
        if self.error == 0 {
            self.error = INVALID_OPERATION;
        }
        0
    }

    fn supports_texture_image_target(&self, target: u32) -> bool {
        target == 0x0de1 || (self.host_index == 1 && matches!(target, 0x8515..=0x851a))
    }

    fn allocate_drawable(&mut self, host: &Host, layout: Layout) -> io::Result<bool> {
        #[cfg(target_os = "ios")]
        self.packed.change_storage(host)?;
        let pending = gl!(host, c"glGetError", () -> u32);
        if self.error == 0 {
            self.error = pending;
        }
        self.drawable = None;
        self.default_surface = false;
        let (width, height) = layout.extent;
        // RGBA8 is optional in GLES 1.1. Fall back to its required RGBA4 format on those drivers.
        for format in [0x8058, 0x8056] {
            fbo!(
                host,
                c"glRenderbufferStorageEXT",
                c"glRenderbufferStorageOES",
                (u32, u32, i32, i32),
                RENDERBUFFER,
                format,
                width,
                height
            );
            if gl!(host, c"glGetError", () -> u32) == 0 {
                self.drawable = Some(layout);
                break;
            }
        }
        if self.drawable.is_none() && cfg!(target_os = "android") {
            // Some Android emulators reject GLES 1 renderbuffer formats. The EGL pixel buffer
            // can serve as a fullscreen drawable at the same extent.
            fbo!(
                host,
                c"glBindFramebufferEXT",
                c"glBindFramebufferOES",
                (u32, u32),
                FRAMEBUFFER,
                0
            );
            let _ = gl!(host, c"glGetError", () -> u32);
            self.default_surface = true;
            self.drawable = Some(Layout {
                extent: drawable_extent(self.host_index as u32 + 1),
                rotation: Rotation::None,
            });
        }
        Ok(self.drawable.is_some())
    }

    fn framebuffer_status(&mut self, host: &Host, target: u32) -> io::Result<u32> {
        if self.default_surface && target == FRAMEBUFFER {
            return Ok(FRAMEBUFFER_COMPLETE);
        }
        let status = framebuffer_status(host, target)?;
        #[cfg(target_os = "ios")]
        if target == FRAMEBUFFER && status == packed::UNSUPPORTED {
            return self.packed.repair(host);
        }
        Ok(status)
    }

    fn call(
        &mut self,
        host: &Host,
        operation: Operation,
        parts: [u32; 4],
        stack: u32,
        memory: &mut Memory,
        vm: &mut Vm,
    ) -> io::Result<u32> {
        use Operation::*;
        let [a, b, c, d] = parts;
        match operation {
            BindFramebuffer | BindRenderbuffer | ConnectRenderbuffer if self.default_surface => (),
            BindFramebuffer => fbo!(
                host,
                c"glBindFramebufferEXT",
                c"glBindFramebufferOES",
                (u32, u32),
                a,
                b
            ),
            BindRenderbuffer => fbo!(
                host,
                c"glBindRenderbufferEXT",
                c"glBindRenderbufferOES",
                (u32, u32),
                a,
                b
            ),
            ConnectRenderbuffer => {
                #[cfg(target_os = "ios")]
                self.packed.change_attachment(host, a, b)?;
                fbo!(
                    host,
                    c"glFramebufferRenderbufferEXT",
                    c"glFramebufferRenderbufferOES",
                    (u32, u32, u32, u32),
                    a,
                    b,
                    c,
                    d
                );
            }
            ConnectTexture => {
                let Some([level]) = words(memory, stack) else {
                    return Ok(self.reject());
                };
                #[cfg(target_os = "ios")]
                self.packed.change_attachment(host, a, b)?;
                fbo!(
                    host,
                    c"glFramebufferTexture2DEXT",
                    c"glFramebufferTexture2DOES",
                    (u32, u32, u32, u32, i32),
                    a,
                    b,
                    c,
                    d,
                    level as i32
                );
            }
            CheckFramebuffer => return self.framebuffer_status(host, a),
            RenderbufferStorageMultisample => {
                let Some([height]) = words(memory, stack) else {
                    return Ok(self.reject());
                };
                if d > 4096 || height > 4096 {
                    return Ok(self.reject());
                }
                #[cfg(target_os = "ios")]
                if a == RENDERBUFFER {
                    self.packed.change_storage(host)?;
                }
                if !multisample::storage(host, a, b as i32, c, d as i32, height as i32)? {
                    return Ok(self.reject());
                }
            }
            ResolveMultisampleFramebuffer => {
                if !multisample::resolve(host)? {
                    return Ok(self.reject());
                }
            }
            FramebufferAttachmentParameter => {
                let mut value = 0;
                fbo!(
                    host,
                    c"glGetFramebufferAttachmentParameterivEXT",
                    c"glGetFramebufferAttachmentParameterivOES",
                    (u32, u32, u32, *mut i32),
                    a,
                    b,
                    c,
                    &mut value
                );
                if memory.write32(d, value as u32).is_err() {
                    return Ok(self.reject());
                }
            }
            RenderbufferStorage => {
                if c > 4096 || d > 4096 {
                    return Ok(self.reject());
                }
                #[cfg(target_os = "ios")]
                if a == RENDERBUFFER {
                    self.packed.change_storage(host)?;
                }
                fbo!(
                    host,
                    c"glRenderbufferStorageEXT",
                    c"glRenderbufferStorageOES",
                    (u32, u32, i32, i32),
                    a,
                    b,
                    c as i32,
                    d as i32
                );
            }
            RenderbufferParameter => {
                let value = if self.default_surface {
                    let Some(Layout { extent: (width, height), .. }) = self.drawable else {
                        return Ok(self.reject());
                    };
                    match b {
                        0x8d42 => width,
                        0x8d43 => height,
                        0x8d44 => 0x8058,
                        _ => return Ok(self.reject()),
                    }
                } else {
                    let mut value = 0;
                    fbo!(
                        host,
                        c"glGetRenderbufferParameterivEXT",
                        c"glGetRenderbufferParameterivOES",
                        (u32, u32, *mut i32),
                        a,
                        b,
                        &mut value
                    );
                    value
                };
                if memory.write32(c, value as u32).is_err() {
                    return Ok(self.reject());
                }
            }
            GenFramebuffers | GenRenderbuffers | GenTextures => {
                if a > 1024 {
                    return Ok(self.reject());
                }
                let mut names = vec![0u32; a as usize];
                let out = names.as_mut_ptr();
                match operation {
                    GenFramebuffers => fbo!(
                        host,
                        c"glGenFramebuffersEXT",
                        c"glGenFramebuffersOES",
                        (i32, *mut u32),
                        a as i32,
                        out
                    ),
                    GenRenderbuffers => fbo!(
                        host,
                        c"glGenRenderbuffersEXT",
                        c"glGenRenderbuffersOES",
                        (i32, *mut u32),
                        a as i32,
                        out
                    ),
                    _ => gl!(host, c"glGenTextures", (i32, *mut u32), a as i32, out),
                }
                let data: Vec<_> = names.into_iter().flat_map(u32::to_le_bytes).collect();
                if !memory.write_raw(b, &data) {
                    return Ok(self.reject());
                }
            }
            DeleteFramebuffers | DeleteRenderbuffers | DeleteTextures => {
                if a > 1024 {
                    return Ok(self.reject());
                }
                let mut bytes = vec![0; a as usize * 4];
                if !bytes.is_empty() && !memory.read_raw(b, &mut bytes) {
                    return Ok(self.reject());
                }
                let names: Vec<_> = bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(u32::from_le_bytes)
                    .collect();
                #[cfg(target_os = "ios")]
                if matches!(operation, DeleteRenderbuffers) {
                    self.packed.remove_renderbuffers(host, &names)?;
                }
                match operation {
                    DeleteFramebuffers => {
                        fbo!(
                            host,
                            c"glDeleteFramebuffersEXT",
                            c"glDeleteFramebuffersOES",
                            (i32, *const u32),
                            a as i32,
                            names.as_ptr()
                        );
                        #[cfg(target_os = "ios")]
                        self.packed.remove_framebuffers(host, &names)?;
                    }
                    DeleteRenderbuffers => fbo!(
                        host,
                        c"glDeleteRenderbuffersEXT",
                        c"glDeleteRenderbuffersOES",
                        (i32, *const u32),
                        a as i32,
                        names.as_ptr()
                    ),
                    _ => {
                        gl!(
                            host,
                            c"glDeleteTextures",
                            (i32, *const u32),
                            a as i32,
                            names.as_ptr()
                        );
                        self.sampling.delete(&names);
                    }
                }
            }
            // This is an optional tiler hint. Keep the contents for software readback.
            DiscardFramebuffer => (),
            GenerateMipmap => {
                fbo!(
                    host,
                    c"glGenerateMipmapEXT",
                    c"glGenerateMipmapOES",
                    (u32),
                    a
                );
                self.sampling.mipmaps(host, a)?;
            }
            Finish => gl!(host, c"glFinish", ()),
            Hint => gl!(host, c"glHint", (u32, u32), a, b),
            Clear => gl!(host, c"glClear", (u32), a),
            ClearColor => gl!(
                host,
                c"glClearColor",
                (f32, f32, f32, f32),
                f32::from_bits(a),
                f32::from_bits(b),
                f32::from_bits(c),
                f32::from_bits(d)
            ),
            ClearColorFixed => {
                let [red, green, blue, alpha] = [a, b, c, d].map(|value| value as i32 as f32 / 65536.0);
                gl!(host, c"glClearColor", (f32, f32, f32, f32), red, green, blue, alpha);
            }
            IsEnabled => return Ok(u32::from(gl!(host, c"glIsEnabled", (u32) -> u8, a))),
            GetBoolean => {
                // The colour mask is four values; every other boolean state here is one.
                let count = if a == 0x0c23 { 4 } else { 1 };
                let mut values = [0u8; 16];
                gl!(host, c"glGetBooleanv", (u32, *mut u8), a, values.as_mut_ptr());
                if !memory.write_raw(b, &values[..count]) {
                    return Ok(self.reject());
                }
            }
            // Every texture parameter of OpenGL ES 1.1 takes an enum, which is not scaled.
            TextureParameterFixed => self.sampling.parameter(host, a, b, c as i32)?,
            LoadMatrixFixed => {
                let Some(matrix) = words::<16>(memory, a).map(|matrix| matrix.map(|value| value as i32 as f32 / 65536.0))
                else {
                    return Ok(self.reject());
                };
                gl!(host, c"glLoadMatrixf", (*const f32), matrix.as_ptr());
            }
            OrthoFixed => {
                let Some([e, f]) = words(memory, stack) else {
                    return Ok(self.reject());
                };
                let [a, b, c, d, e, f] = [a, b, c, d, e, f].map(|value| value as i32 as f32 / 65536.0);
                if cfg!(target_os = "macos") {
                    gl!(host, c"glOrtho", (f64, f64, f64, f64, f64, f64),
                        a.into(), b.into(), c.into(), d.into(), e.into(), f.into());
                } else {
                    gl!(host, c"glOrthof", (f32, f32, f32, f32, f32, f32), a, b, c, d, e, f);
                }
            }
            Color => gl!(
                host,
                c"glColor4f",
                (f32, f32, f32, f32),
                f32::from_bits(a),
                f32::from_bits(b),
                f32::from_bits(c),
                f32::from_bits(d)
            ),
            MatrixMode => gl!(host, c"glMatrixMode", (u32), a),
            Identity => gl!(host, c"glLoadIdentity", ()),
            LoadMatrix => {
                let Some(matrix) = words::<16>(memory, a).map(|matrix| matrix.map(f32::from_bits))
                else {
                    return Ok(self.reject());
                };
                gl!(host, c"glLoadMatrixf", (*const f32), matrix.as_ptr());
            }
            Ortho => {
                let Some([e, f]) = words(memory, stack) else {
                    return Ok(self.reject());
                };
                let [a, b, c, d, e, f] = [a, b, c, d, e, f].map(f32::from_bits);
                if cfg!(target_os = "macos") {
                    gl!(
                        host,
                        c"glOrtho",
                        (f64, f64, f64, f64, f64, f64),
                        a.into(),
                        b.into(),
                        c.into(),
                        d.into(),
                        e.into(),
                        f.into()
                    );
                } else {
                    gl!(
                        host,
                        c"glOrthof",
                        (f32, f32, f32, f32, f32, f32),
                        a,
                        b,
                        c,
                        d,
                        e,
                        f
                    );
                }
            }
            Viewport => gl!(
                host,
                c"glViewport",
                (i32, i32, i32, i32),
                a as i32,
                b as i32,
                c as i32,
                d as i32
            ),
            Scissor => gl!(
                host,
                c"glScissor",
                (i32, i32, i32, i32),
                a as i32,
                b as i32,
                c as i32,
                d as i32
            ),
            Blend => gl!(host, c"glBlendFunc", (u32, u32), a, b),
            BlendSeparate => gl!(
                host,
                c"glBlendFuncSeparate",
                (u32, u32, u32, u32),
                a,
                b,
                c,
                d
            ),
            ColorMask => gl!(
                host,
                c"glColorMask",
                (u8, u8, u8, u8),
                a as u8,
                b as u8,
                c as u8,
                d as u8
            ),
            DepthFunc => gl!(host, c"glDepthFunc", (u32), a),
            DepthMask => gl!(host, c"glDepthMask", (u8), a as u8),
            ClearDepth if cfg!(target_os = "macos") => {
                gl!(host, c"glClearDepth", (f64), f64::from(f32::from_bits(a)))
            }
            ClearDepth => gl!(host, c"glClearDepthf", (f32), f32::from_bits(a)),
            CullFace => gl!(host, c"glCullFace", (u32), a),
            FrontFace => gl!(host, c"glFrontFace", (u32), a),
            StencilFunc => gl!(host, c"glStencilFunc", (u32, i32, u32), a, b as i32, c),
            StencilOpSeparate if self.host_index == 0 => return Ok(self.reject()),
            StencilOpSeparate => gl!(
                host,
                c"glStencilOpSeparate",
                (u32, u32, u32, u32),
                a,
                b,
                c,
                d
            ),
            ActiveTexture => gl!(host, c"glActiveTexture", (u32), a),
            ClientActiveTexture => {
                if self.host_index != 0
                    || !(TEXTURE0..TEXTURE0 + CLIENT_TEXTURE_UNITS as u32).contains(&a)
                {
                    return Ok(self.reject());
                }
                self.client_texture = (a - TEXTURE0) as usize;
                gl!(host, c"glClientActiveTexture", (u32), a);
            }
            Enable => gl!(host, c"glEnable", (u32), a),
            Disable => gl!(host, c"glDisable", (u32), a),
            BindTexture => gl!(host, c"glBindTexture", (u32, u32), a, b),
            TextureParameter => self.sampling.parameter(host, a, b, c as i32)?,
            // Every texture parameter of OpenGL ES 1.1 and 2.0 takes an enum or an integer.
            TextureParameterFloat => self.sampling.parameter(host, a, b, f32::from_bits(c) as i32)?,
            StencilFuncSeparate if self.host_index == 0 => return Ok(self.reject()),
            StencilFuncSeparate => gl!(host, c"glStencilFuncSeparate", (u32, u32, i32, u32), a, b, c as i32, d),
            StencilMask => gl!(host, c"glStencilMask", (u32), a),
            StencilOp => gl!(host, c"glStencilOp", (u32, u32, u32), a, b, c),
            ClearStencil => gl!(host, c"glClearStencil", (i32), a as i32),
            BlendColor if self.host_index == 0 => return Ok(self.reject()),
            BlendColor => gl!(host, c"glBlendColor", (f32, f32, f32, f32),
                f32::from_bits(a), f32::from_bits(b), f32::from_bits(c), f32::from_bits(d)),
            BlendEquation if self.host_index == 0 => return Ok(self.reject()),
            BlendEquation => gl!(host, c"glBlendEquation", (u32), a),
            BlendEquationSeparate if self.host_index == 0 => return Ok(self.reject()),
            BlendEquationSeparate => gl!(host, c"glBlendEquationSeparate", (u32, u32), a, b),
            SampleCoverage => gl!(host, c"glSampleCoverage", (f32, u8), f32::from_bits(a), b as u8),
            Flush => gl!(host, c"glFlush", ()),
            IsTexture => return Ok(u32::from(gl!(host, c"glIsTexture", (u32) -> u8, a))),
            TextureEnvironment => gl!(host, c"glTexEnvi", (u32, u32, i32), a, b, c as i32),
            UploadTexture | UpdateTexture => self.upload(
                host,
                parts,
                stack,
                memory,
                matches!(operation, UpdateTexture),
            )?,
            CompressedTexture => self.upload_compressed(host, parts, stack, memory)?,
            PixelStore => {
                if !matches!(a, 0x0d05 | 0x0cf5) || !matches!(b, 1 | 2 | 4 | 8) {
                    return Ok(self.reject());
                }
                if a == 0x0cf5 {
                    self.unpack_alignment = b;
                } else {
                    self.pack_alignment = b;
                }
                gl!(host, c"glPixelStorei", (u32, i32), a, b as i32);
            }
            ReadPixels => self.read_pixels(host, parts, stack, memory)?,
            VertexPointer | ColorPointer | TexcoordPointer | NormalPointer => {
                let index = match operation {
                    VertexPointer => VERTEX_ARRAY,
                    ColorPointer => COLOR_ARRAY,
                    NormalPointer => NORMAL_ARRAY,
                    _ => TEXCOORD_ARRAYS + self.client_texture,
                };
                let [a, b, c, d] = if matches!(operation, NormalPointer) {
                    [3, a, b, c]
                } else {
                    [a, b, c, d]
                };
                let component_size = match b {
                    0x1406 | FIXED => 4,
                    0x1400 | UNSIGNED_BYTE => 1,
                    0x1402 => 2,
                    _ => return Ok(self.reject()),
                };
                let count_ok = match operation {
                    VertexPointer => (2..=4).contains(&a),
                    ColorPointer => (3..=4).contains(&a),
                    _ => (1..=4).contains(&a),
                };
                if !count_ok || c > i32::MAX as u32 || c != 0 && c < a * component_size {
                    return Ok(self.reject());
                }
                let buffer = self.geometry.vertex_buffer();
                if self.geometry.vertex_array_bound() && buffer == 0 && d != 0 {
                    return Ok(self.reject());
                }
                self.arrays[index] = Some(Array {
                    count: a,
                    format: b,
                    components: a * component_size,
                    stride: if c == 0 { a * component_size } else { c },
                    address: d,
                    buffer,
                });
            }
            EnableArray | DisableArray => {
                let index = match a {
                    0x8074 => VERTEX_ARRAY,
                    0x8076 => COLOR_ARRAY,
                    0x8075 => NORMAL_ARRAY,
                    0x8078 => TEXCOORD_ARRAYS + self.client_texture,
                    _ => return Ok(self.reject()),
                };
                let enabled = matches!(operation, EnableArray);
                if enabled {
                    gl!(host, c"glEnableClientState", (u32), a);
                } else {
                    gl!(host, c"glDisableClientState", (u32), a);
                }
                self.enabled[index] = enabled;
            }
            DrawArrays => geometry::draw(self, host, a, b, c, None, memory)?,
            Integer => {
                let read_parameter = match a {
                    0x8b9a => Some(UNSIGNED_BYTE), // GL_IMPLEMENTATION_COLOR_READ_TYPE
                    0x8b9b => Some(RGBA),          // GL_IMPLEMENTATION_COLOR_READ_FORMAT
                    _ => None,
                };
                if let Some(value) = read_parameter {
                    return Ok(if memory.write32(b, value).is_ok() {
                        0
                    } else {
                        self.reject()
                    });
                }
                if matches!(a, 0x86a2 | 0x86a3) {
                    let formats = PVRTC_FORMATS.into_iter().chain(paletted::FORMATS);
                    let bytes: Vec<_> = if a == 0x86a2 { // GL_NUM_COMPRESSED_TEXTURE_FORMATS
                        (formats.count() as u32).to_le_bytes().to_vec()
                    } else { // GL_COMPRESSED_TEXTURE_FORMATS
                        formats.flat_map(u32::to_le_bytes).collect()
                    };
                    return Ok(if memory.write_raw(b, &bytes) { 0 } else { self.reject() });
                }
                if let Some(value) = self.geometry.binding(a) {
                    if memory.write32(b, value).is_err() {
                        return Ok(self.reject());
                    }
                    return Ok(0);
                }
                let count = match a {
                    0x0ba2 | 0x0c10 => 4,          // Viewport, scissor box.
                    0x0d3a | 0x846d | 0x846e => 2, // Viewport dimensions and size ranges.
                    0x0ba0
                    | 0x0d05
                    | 0x0cf5
                    | 0x0d33
                    | 0x0d52..=0x0d57
                    | 0x0d31
                    | 0x0d32
                    | 0x0d36
                    | 0x0d38
                    | 0x8069
                    | 0x84e0..=0x84e2
                    | 0x8894
                    | 0x8895
                    | 0x8869
                    | 0x8872
                    | 0x8b4d
                    | 0x8b4c
                    | 0x8b4a
                    | 0x8b4b
                    | 0x8b49
                    | 0x8b4f
                    | 0x8b8d
                    | 0x8ca6
                    | 0x8ca7
                    | 0x8caa
                    | 0x8d57
                    | 0x8dfb..=0x8dfd => 1,
                    _ => return Ok(self.reject()),
                };
                let mut values = [0i32; 4];
                gl!(
                    host,
                    c"glGetIntegerv",
                    (u32, *mut i32),
                    a,
                    values.as_mut_ptr()
                );
                let data: Vec<_> = values[..count]
                    .iter()
                    .flat_map(|value| value.to_le_bytes())
                    .collect();
                if !memory.write_raw(b, &data) {
                    return Ok(self.reject());
                }
            }
            Shader(operation) => return shader::call(self, host, operation, parts, stack, memory),
            Geometry(operation) => {
                return geometry::call(self, host, operation, parts, stack, memory, vm)
            }
            Fixed(operation) => return fixed::call(self, host, operation, parts, stack, memory),
            Error => {
                let stored = std::mem::take(&mut self.error);
                return Ok(if stored != 0 {
                    stored
                } else {
                    gl!(host, c"glGetError", () -> u32)
                });
            }
            _ => unreachable!(),
        }
        Ok(0)
    }

    fn read_pixels(
        &mut self,
        host: &Host,
        [x, y, width, height]: [u32; 4],
        stack: u32,
        memory: &mut Memory,
    ) -> io::Result<()> {
        let Some([format, kind, address]) = words(memory, stack) else {
            self.reject();
            return Ok(());
        };
        if !matches!(format, RGBA | BGRA) || kind != UNSIGNED_BYTE || width > 4096 || height > 4096 {
            self.reject();
            return Ok(());
        }
        if width == 0 || height == 0 {
            return Ok(());
        }
        let row = width * 4;
        let stride = row.next_multiple_of(self.pack_alignment);
        let length = stride * (height - 1) + row;
        if length as usize > MAX_TRANSFER
            || address == 0
            || address.checked_add(length - 1).is_none()
        {
            self.reject();
            return Ok(());
        }
        let mut pixels = vec![0u8; length as usize];
        let pending = gl!(host, c"glGetError", () -> u32);
        gl!(
            host,
            c"glReadPixels",
            (i32, i32, i32, i32, u32, u32, *mut c_void),
            x as i32,
            y as i32,
            width as i32,
            height as i32,
            RGBA,
            kind,
            pixels.as_mut_ptr().cast()
        );
        let error = gl!(host, c"glGetError", () -> u32);
        if self.error == 0 {
            self.error = if pending != 0 { pending } else { error };
        }
        if error != 0 {
            return Ok(());
        }
        for (index, bytes) in pixels.chunks_mut(stride as usize).enumerate() {
            let bytes = &mut bytes[..row as usize];
            if format == BGRA {
                for pixel in bytes.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
            }
            if !memory.write_raw(address + index as u32 * stride, bytes) {
                self.reject();
                break;
            }
        }
        Ok(())
    }

    fn upload(
        &mut self,
        host: &Host,
        [target, level, third, fourth]: [u32; 4],
        stack: u32,
        memory: &Memory,
        sub_image: bool,
    ) -> io::Result<()> {
        let Some([fifth, sixth, format, kind, pointer]) = words(memory, stack) else {
            self.reject();
            return Ok(());
        };
        let (width, height) = if sub_image {
            (fifth, sixth)
        } else {
            (fourth, fifth)
        };
        let element = match (format, kind) {
            (0x1906 | 0x1909, UNSIGNED_BYTE) => 1, // ALPHA, LUMINANCE.
            (0x190a, UNSIGNED_BYTE) => 2,          // LUMINANCE_ALPHA.
            (0x1907, UNSIGNED_BYTE) => 3,          // RGB.
            (RGBA | 0x80e1, UNSIGNED_BYTE) => 4,   // RGBA, BGRA.
            (0x1907, 0x8363) | (RGBA, 0x8033 | 0x8034) => 2, // Packed 16-bit pixels.
            _ => 0,
        };
        if !self.supports_texture_image_target(target)
            || element == 0
            || width > 4096
            || height > 4096
            || !sub_image && sixth != 0
            || sub_image && pointer == 0 && width != 0 && height != 0
        {
            self.reject();
            return Ok(());
        }
        let row = width * element;
        let stride = row.next_multiple_of(self.unpack_alignment);
        let length = if width == 0 || height == 0 {
            0
        } else {
            (height - 1) * stride + row
        };
        // A 4096 × 4096 atlas can expand to RGBA even when its file is indexed.
        if length as usize > MAX_TEXTURE_UPLOAD {
            self.reject();
            return Ok(());
        }
        let mut data = Vec::new();
        let bytes = if pointer == 0 || length == 0 {
            ptr::null()
        } else {
            data.resize(length as usize, 0);
            if !memory.read_raw(pointer, &mut data) {
                self.reject();
                return Ok(());
            }
            if format == 0x80e1 {
                for line in data.chunks_mut(stride as usize) {
                    for pixel in line[..row as usize].as_chunks_mut::<4>().0 {
                        pixel.swap(0, 2);
                    }
                }
            }
            data.as_ptr().cast()
        };
        let format = if format == 0x80e1 { RGBA } else { format };
        if sub_image {
            gl!(
                host,
                c"glTexSubImage2D",
                (u32, i32, i32, i32, i32, i32, u32, u32, *const c_void),
                target,
                level as i32,
                third as i32,
                fourth as i32,
                width as i32,
                height as i32,
                format,
                kind,
                bytes
            );
        } else {
            let internal = if third == 0x80e1 { RGBA } else { third };
            gl!(
                host,
                c"glTexImage2D",
                (u32, i32, i32, i32, i32, i32, u32, u32, *const c_void),
                target,
                level as i32,
                internal as i32,
                width as i32,
                height as i32,
                0,
                format,
                kind,
                bytes
            );
            if width != 0 && height != 0 {
                self.sampling.image(host, target, level)?;
            }
        }
        Ok(())
    }

    fn upload_compressed(
        &mut self,
        host: &Host,
        [target, level, format, width]: [u32; 4],
        stack: u32,
        memory: &Memory,
    ) -> io::Result<()> {
        let Some([height, border, length, address]) = words(memory, stack) else {
            self.reject();
            return Ok(());
        };
        if !self.supports_texture_image_target(target)
            || border != 0
            || !width.is_power_of_two()
            || !height.is_power_of_two()
            || width > 4096
            || height > 4096
        {
            self.reject();
            return Ok(());
        }
        if let Some(format) = paletted::Format::from_gl(format) {
            let Some(levels) =
                format.levels(level as i32, width as usize, height as usize, length as usize)
            else {
                self.reject();
                return Ok(());
            };
            let mut source = vec![0; length as usize];
            if !memory.read_raw(address, &mut source) {
                self.reject();
                return Ok(());
            }
            return format.upload(self, host, target, &source, levels);
        }
        if !PVRTC_FORMATS.contains(&format) {
            self.reject();
            return Ok(());
        }
        let two_bits = format & 1 != 0;
        let alpha = format & 2 != 0;
        let padded_width = width.max(if two_bits { 16 } else { 8 }) as usize;
        let padded_height = height.max(8) as usize;
        let pixels = padded_width * padded_height;
        if pixels * 4 > MAX_TRANSFER || length as usize != pixels / if two_bits { 4 } else { 2 } {
            self.reject();
            return Ok(());
        }
        let mut source = vec![0; length as usize];
        let mut decoded = vec![0; pixels];
        if !memory.read_raw(address, &mut source)
            || texture2ddecoder::decode_pvrtc(
                &source,
                padded_width,
                padded_height,
                &mut decoded,
                two_bits,
            )
            .is_err()
        {
            self.reject();
            return Ok(());
        }
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for row in decoded.chunks_exact(padded_width).take(height as usize) {
            for &pixel in &row[..width as usize] {
                let [blue, green, red, opacity] = pixel.to_le_bytes();
                rgba.extend([red, green, blue, if alpha { opacity } else { 255 }]);
            }
        }
        gl!(host, c"glPixelStorei", (u32, i32), 0x0cf5, 1);
        gl!(
            host,
            c"glTexImage2D",
            (u32, i32, i32, i32, i32, i32, u32, u32, *const c_void),
            target,
            level as i32,
            RGBA as i32,
            width as i32,
            height as i32,
            0,
            RGBA,
            UNSIGNED_BYTE,
            rgba.as_ptr().cast()
        );
        gl!(
            host,
            c"glPixelStorei",
            (u32, i32),
            0x0cf5,
            self.unpack_alignment as i32
        );
        self.sampling.image(host, target, level)?;
        Ok(())
    }
}

fn words<const N: usize>(memory: &Memory, stack: u32) -> Option<[u32; N]> {
    let mut result = [0; N];
    for (index, word) in result.iter_mut().enumerate() {
        let mut bytes = [0; 4];
        if !memory.read_raw(stack.checked_add(index as u32 * 4)?, &mut bytes) {
            return None;
        }
        *word = u32::from_le_bytes(bytes);
    }
    Some(result)
}

fn framebuffer_status(host: &Host, target: u32) -> io::Result<u32> {
    Ok(
        fbo!(host, c"glCheckFramebufferStatusEXT", c"glCheckFramebufferStatusOES", (u32) -> u32, target),
    )
}

fn read_drawable(host: &Host, layout: Layout, pack_alignment: u32) -> io::Result<DisplayFrame> {
    let (drawable_width, drawable_height) = layout.extent;
    let mut buffer = vec![0u32; (drawable_width * drawable_height) as usize];
    let has_padding = (drawable_width as u32 * 4) % pack_alignment != 0;
    if has_padding {
        gl!(host, c"glPixelStorei", (u32, i32), 0x0d05, 1);
    }
    gl!(
        host,
        c"glReadPixels",
        (i32, i32, i32, i32, u32, u32, *mut c_void),
        0,
        0,
        drawable_width,
        drawable_height,
        RGBA,
        UNSIGNED_BYTE,
        buffer.as_mut_ptr().cast()
    );
    if has_padding {
        gl!(
            host,
            c"glPixelStorei",
            (u32, i32),
            0x0d05,
            pack_alignment as i32
        );
    }
    Ok(orient_drawable(&buffer, layout))
}

fn orient_drawable(pixels: &[u32], layout: Layout) -> DisplayFrame {
    const WIDTH_PX: usize = WIDTH as usize * 2;
    const HEIGHT_PX: usize = HEIGHT as usize * 2;
    let (width, height) = (layout.extent.0 as usize, layout.extent.1 as usize);
    let mut argb = Vec::with_capacity(WIDTH_PX * HEIGHT_PX);
    let opaque = |pixel| 0xff00_0000 | (u32::from_be(pixel) >> 8);
    // glReadPixels starts at the bottom left. Compute the scaled coordinates
    // along each axis once instead of doing divisions for every output pixel.
    match layout.rotation {
        Rotation::None => {
            let columns: [usize; WIDTH_PX] = std::array::from_fn(|x| x * width / WIDTH_PX);
            for y in 0..HEIGHT_PX {
                let start = (height - 1 - y * height / HEIGHT_PX) * width;
                let row = &pixels[start..start + width];
                if width == WIDTH_PX {
                    argb.extend(row.iter().copied().map(opaque));
                } else {
                    argb.extend(columns.iter().map(|&x| opaque(row[x])));
                }
            }
        }
        rotation => {
            let counterclockwise = matches!(rotation, Rotation::Counterclockwise);
            let rows: [usize; WIDTH_PX] = std::array::from_fn(|x| {
                let row = x * height / WIDTH_PX;
                (if counterclockwise { height - 1 - row } else { row }) * width
            });
            for y in 0..HEIGHT_PX {
                let column = y * width / HEIGHT_PX;
                let column = if counterclockwise { width - 1 - column } else { column };
                argb.extend(rows.iter().map(|&row| opaque(pixels[row + column])));
            }
        }
    }
    DisplayFrame::new(WIDTH_PX as u32, HEIGHT_PX as u32, argb)
}

#[cfg(test)]
mod untranslated_tests {
    use super::{fixed, geometry, names::NAMES, shader, untranslated_imports, HOOKS};

    #[test]
    fn every_named_function_is_a_hook() {
        let hooks: Vec<u32> = HOOKS.iter().map(|&(address, _)| address)
            .chain(shader::HOOKS.iter().map(|&(address, _)| address))
            .chain(geometry::HOOKS.iter().map(|&(address, _)| address))
            .chain(fixed::HOOKS.iter().map(|&(address, _)| address))
            .collect();
        for (name, address) in NAMES {
            assert!(hooks.contains(address), "{name} at {address:#x} has no hook");
        }
        // Every hook except the 11 EAGLContext methods has its function name.
        let mut unique = hooks.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), NAMES.len() + 11);
    }

    #[test]
    fn lists_only_untranslated_gl_imports() {
        let symbols: [&[u8]; 6] = [b"_glGetFloatv", b"_glLogicOp", b"_objc_msgSend", b"_glLogicOp", b"_glClipPlanef", b"_globfree"];
        assert_eq!(untranslated_imports(symbols.into_iter()), ["glClipPlanef", "glLogicOp"]);
    }
}

#[cfg(test)]
mod drawable_pixel_tests {
    use super::*;

    #[test]
    fn maps_bottom_left_readback_to_portrait_for_each_rotation() {
        let pixels = [1, 2, 3, 4].map(|red| u32::from_ne_bytes([red, 0, 0, 9]));
        for (rotation, expected) in [
            (Rotation::None, [3, 4, 1, 2]),
            (Rotation::Clockwise, [1, 3, 2, 4]),
            (Rotation::Counterclockwise, [4, 2, 3, 1]),
        ] {
            let frame = orient_drawable(&pixels, Layout { extent: (2, 2), rotation });
            let (right, bottom) = (frame.width as usize - 1, frame.height as usize - 1);
            let points = [(0, 0), (right, 0), (0, bottom), (right, bottom)];
            assert_eq!(points.map(|(x, y)| frame.rgb_pixel(x, y)[0]), expected);
            assert!(frame.argb.iter().all(|pixel| pixel >> 24 == 255));
        }
    }
}
