//! For the verified iPhone 4 iOS 6 cache, translate EAGL and OpenGL ES 1.1 and 2.0 guest calls.
mod host;

use crate::{vm::Vm, DisplayFrame};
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
const UNSIGNED_BYTE: u32 = 0x1401;
const MAX_TRANSFER: usize = 16 * 1024 * 1024;
const INVALID_OPERATION: u32 = 0x0502;

fn drawable_extent(api: u32) -> (i32, i32) {
    // Fixed-function guest apps use points. Programmable contexts use the Retina display.
    (WIDTH * api as i32, HEIGHT * api as i32)
}

#[derive(Clone, Copy)]
enum Operation {
    Initialize,
    InitializeShared,
    SetCurrent,
    Current,
    Api,
    Deallocate,
    Storage,
    Present,
    BindFramebuffer,
    BindRenderbuffer,
    ConnectRenderbuffer,
    ConnectTexture,
    CheckFramebuffer,
    RenderbufferStorage,
    RenderbufferParameter,
    GenFramebuffers,
    GenRenderbuffers,
    GenTextures,
    Clear,
    ClearColor,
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
    StencilOpSeparate,
    Enable,
    Disable,
    BindTexture,
    TextureParameter,
    TextureEnvironment,
    UploadTexture,
    CompressedTexture,
    UpdateTexture,
    PixelStore,
    ActiveTexture,
    ClientActiveTexture,
    VertexPointer,
    ColorPointer,
    TexcoordPointer,
    EnableArray,
    DisableArray,
    DrawArrays,
    Integer,
    String,
    Shader(shader::Operation),
    Geometry(geometry::Operation),
    Error,
}

const HOOKS: &[(u32, Operation)] = &[
    (0x36a63234, Operation::Initialize),
    (0x36a632f4, Operation::InitializeShared),
    (0x36a63ac8, Operation::SetCurrent),
    (0x36a63b68, Operation::Current),
    (0x36a63b7c, Operation::Api),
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
    (0x36a620e8, Operation::RenderbufferStorage),
    (0x36a625f0, Operation::RenderbufferStorage),
    (0x36a6261c, Operation::RenderbufferParameter),
    (0x36a62190, Operation::GenFramebuffers),
    (0x36a62698, Operation::GenFramebuffers),
    (0x36a620cc, Operation::GenRenderbuffers),
    (0x36a625d4, Operation::GenRenderbuffers),
    (0x36a605d0, Operation::GenTextures),
    (0x36a60044, Operation::BindTexture),
    (0x36a610a8, Operation::TextureParameter),
    (0x36a60f90, Operation::TextureEnvironment),
    (0x36a61010, Operation::UploadTexture),
    (0x36a613cc, Operation::CompressedTexture),
    (0x36a61128, Operation::UpdateTexture),
    (0x36a60ca0, Operation::PixelStore),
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
    (0x36a6007c, Operation::Clear),
    (0x36a60094, Operation::ClearColor),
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
    current: HashMap<u32, u32>,
    frame: Option<DisplayFrame>,
    latest_frame: Option<DisplayFrame>,
    capturing: bool,
}

struct Context {
    handle: ContextHandle,
    host_index: usize,
    drawable: bool,
    default_surface: bool,
    error: u32,
    arrays: [Option<Array>; 3],
    enabled: [bool; 3],
    unpack_alignment: u32,
    geometry: geometry::Geometry,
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
        for &(address, _) in HOOKS.iter().chain(shader::HOOKS).chain(geometry::HOOKS) {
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
        let Some((_, operation)) = HOOKS
            .iter()
            .chain(shader::HOOKS)
            .chain(geometry::HOOKS)
            .find(|(address, _)| *address == cpu.st.r[15])
        else {
            return Err(io::Error::other("unhandled guest breakpoint"));
        };
        let parts: [u32; 4] = cpu.st.r[..4].try_into().unwrap();
        let [receiver, _, argument, layer] = parts;
        let current = self.current.get(&thread).copied().unwrap_or(0);
        let result = match operation {
            Operation::Initialize | Operation::InitializeShared => {
                if !matches!(argument, 1 | 2)
                    || receiver == 0
                    || matches!(operation, Operation::InitializeShared) && layer != 0
                {
                    return Ok(None);
                }
                if self.contexts.contains_key(&receiver) {
                    return Ok(Some(receiver));
                }
                if self.contexts.len() >= 8 {
                    return Ok(Some(0));
                }
                let host_index = (argument - 1) as usize;
                if self.hosts[host_index].is_none() {
                    self.hosts[host_index] = Some(Host::open(argument)?);
                }
                let Some(handle) = self.hosts[host_index]
                    .as_ref()
                    .and_then(Host::create_context)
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
                        drawable: false,
                        default_surface: false,
                        error: 0,
                        arrays: [None; 3],
                        enabled: [false; 3],
                        unpack_alignment: 4,
                        geometry: geometry::Geometry::default(),
                    },
                );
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
            Operation::Deallocate => {
                if let Some(context) = self.contexts.remove(&receiver) {
                    self.current.retain(|_, object| *object != receiver);
                    self.hosts[context.host_index]
                        .as_mut()
                        .unwrap()
                        .destroy_context(context.handle);
                    if self.contexts.is_empty() {
                        self.frame = None;
                        self.latest_frame = None;
                    }
                }
                return Ok(None); // The Objective-C object itself is released by the original method.
            }
            _ => {
                let Some(context) = self.contexts.get_mut(&current) else {
                    return Ok(None);
                };
                if !activate(&mut self.hosts, &mut self.active_host, context) {
                    return Ok(Some(context.reject()));
                }
                let host = self.hosts[context.host_index].as_ref().unwrap();
                if matches!(operation, Operation::Storage | Operation::Present) {
                    if receiver != current || argument != RENDERBUFFER {
                        return Ok(Some(0));
                    }
                    if matches!(operation, Operation::Storage) {
                        u32::from(layer != 0 && context.allocate_drawable(host)?)
                    } else if context.drawable
                        && context.framebuffer_status(host, FRAMEBUFFER)? == FRAMEBUFFER_COMPLETE
                    {
                        if self.capturing {
                            self.frame = Some(read_drawable(host, context.host_index as u32 + 1)?);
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
                        *strings = strings_for_api(context.host_index, &mut cpu.mem, vm)?;
                    }
                    strings[index]
                } else {
                    context.call(host, *operation, parts, cpu.st.r[13], &mut cpu.mem)?
                }
            }
        };
        Ok(Some(result))
    }
}

fn strings_for_api(index: usize, memory: &mut Memory, vm: &mut Vm) -> io::Result<[u32; 5]> {
    let (version, extensions, shader): (&[u8], &[u8], &[u8]) = if index == 0 {
        (b"OpenGL ES-CM 1.1\0", b"GL_OES_framebuffer_object\0", b"\0")
    } else {
        (b"OpenGL ES 2.0\0", b"\0", b"OpenGL ES GLSL ES 1.00\0")
    };
    let values = [
        b"PortQuarry\0".as_slice(),
        b"Host OpenGL\0",
        version,
        extensions,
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

impl Drop for Gles {
    fn drop(&mut self) {
        for (_, context) in self.contexts.drain() {
            self.hosts[context.host_index]
                .as_mut()
                .unwrap()
                .destroy_context(context.handle);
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

mod geometry;
mod shader;

impl Context {
    fn reject(&mut self) -> u32 {
        if self.error == 0 {
            self.error = INVALID_OPERATION;
        }
        0
    }

    fn allocate_drawable(&mut self, host: &Host) -> io::Result<bool> {
        let pending = gl!(host, c"glGetError", () -> u32);
        if self.error == 0 {
            self.error = pending;
        }
        self.drawable = false;
        let (width, height) = drawable_extent(self.host_index as u32 + 1);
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
                self.drawable = true;
                break;
            }
        }
        if !self.drawable && cfg!(target_os = "android") {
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
            self.drawable = true;
        }
        Ok(self.drawable)
    }

    fn framebuffer_status(&self, host: &Host, target: u32) -> io::Result<u32> {
        if self.default_surface && target == FRAMEBUFFER {
            return Ok(FRAMEBUFFER_COMPLETE);
        }
        framebuffer_status(host, target)
    }

    fn call(
        &mut self,
        host: &Host,
        operation: Operation,
        parts: [u32; 4],
        stack: u32,
        memory: &mut Memory,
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
            ConnectRenderbuffer => fbo!(
                host,
                c"glFramebufferRenderbufferEXT",
                c"glFramebufferRenderbufferOES",
                (u32, u32, u32, u32),
                a,
                b,
                c,
                d
            ),
            ConnectTexture => {
                let Some([level]) = words(memory, stack) else {
                    return Ok(self.reject());
                };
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
            RenderbufferStorage => {
                if c > 4096 || d > 4096 {
                    return Ok(self.reject());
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
                    let (width, height) = drawable_extent(self.host_index as u32 + 1);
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
            ClientActiveTexture => gl!(host, c"glClientActiveTexture", (u32), a),
            Enable => gl!(host, c"glEnable", (u32), a),
            Disable => gl!(host, c"glDisable", (u32), a),
            BindTexture => gl!(host, c"glBindTexture", (u32, u32), a, b),
            TextureParameter => gl!(host, c"glTexParameteri", (u32, u32, i32), a, b, c as i32),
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
                }
                gl!(host, c"glPixelStorei", (u32, i32), a, b as i32);
            }
            VertexPointer | ColorPointer | TexcoordPointer => {
                let index = match operation {
                    VertexPointer => 0,
                    ColorPointer => 1,
                    _ => 2,
                };
                let component_size = match b {
                    0x1406 => 4,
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
                self.arrays[index] = Some(Array {
                    count: a,
                    format: b,
                    components: a * component_size,
                    stride: if c == 0 { a * component_size } else { c },
                    address: d,
                    buffer: self.geometry.vertex_buffer(),
                });
            }
            EnableArray | DisableArray => {
                let index = match a {
                    0x8074 => 0,
                    0x8076 => 1,
                    0x8078 => 2,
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
            Shader(operation) => return shader::call(self, host, operation, parts, memory),
            Geometry(operation) => {
                return geometry::call(self, host, operation, parts, stack, memory)
            }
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
        if target != 0x0de1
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
        if length as usize > MAX_TRANSFER {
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
        if target != 0x0de1
            || border != 0
            || !matches!(format, 0x8c00..=0x8c03)
            || !width.is_power_of_two()
            || !height.is_power_of_two()
            || width > 4096
            || height > 4096
        {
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

fn read_drawable(host: &Host, api: u32) -> io::Result<DisplayFrame> {
    let (drawable_width, drawable_height) = drawable_extent(api);
    let mut buffer = vec![0u8; (drawable_width * drawable_height * 4) as usize];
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
    let width = WIDTH as u32 * 2;
    let height = HEIGHT as u32 * 2;
    let row_pixels = width as usize;
    let mut argb = Vec::with_capacity(row_pixels * height as usize);
    for row in buffer.chunks_exact(drawable_width as usize * 4).rev() {
        let start = argb.len();
        for &[red, green, blue, _] in row.as_chunks::<4>().0 {
            let pixel = u32::from_be_bytes([255, red, green, blue]);
            argb.push(pixel);
            if api == 1 {
                argb.push(pixel);
            }
        }
        if api == 1 {
            argb.extend_from_within(start..start + row_pixels);
        }
    }
    Ok(DisplayFrame::new(width, height, argb))
}
