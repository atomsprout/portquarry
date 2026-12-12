//! Multisampled framebuffers (APPLE_framebuffer_multisample), which games use for anti-aliasing.

use super::{read_drawable as read_frame, symbol, DisplayFrame, Host, Layout, RENDERBUFFER};
use std::io;

const READ_FRAMEBUFFER: u32 = 0x8ca8;
const DRAW_FRAMEBUFFER_BINDING: u32 = 0x8ca6;
const READ_FRAMEBUFFER_BINDING: u32 = 0x8caa;

/// `glRenderbufferStorageMultisampleAPPLE`. iOS has the function itself, desktop OpenGL its EXT
/// twin and OpenGL ES 3 the unsuffixed one. A host with none refuses the call, as before.
pub(super) fn storage(
    host: &Host,
    target: u32,
    samples: i32,
    format: u32,
    width: i32,
    height: i32,
) -> io::Result<bool> {
    let names: &[&std::ffi::CStr] = if cfg!(target_os = "macos") {
        &[c"glRenderbufferStorageMultisampleEXT"]
    } else {
        &[c"glRenderbufferStorageMultisampleAPPLE", c"glRenderbufferStorageMultisample"]
    };
    let Some(storage) = names
        .iter()
        .find_map(|name| host.symbol::<unsafe extern "C" fn(u32, i32, u32, i32, i32)>(name))
    else {
        return Ok(false);
    };
    unsafe { storage(target, samples, format, width, height) };
    Ok(true)
}

/// `glResolveMultisampleFramebufferAPPLE` copies the read framebuffer's colour into the draw
/// framebuffer. Hosts without it blit the whole colour attachment instead.
pub(super) fn resolve(host: &Host) -> io::Result<bool> {
    let desktop = cfg!(target_os = "macos");
    if !desktop {
        if let Some(resolve) = host.symbol::<unsafe extern "C" fn()>(c"glResolveMultisampleFramebufferAPPLE") {
            unsafe { resolve() };
            return Ok(true);
        }
    }
    let name = |extension: &'static std::ffi::CStr, plain: &'static std::ffi::CStr| {
        if desktop { extension } else { plain }
    };
    type Blit = unsafe extern "C" fn(i32, i32, i32, i32, i32, i32, i32, i32, u32, u32);
    let (Some(attachment), Some(bind), Some(parameter), Some(blit)) = (
        host.symbol::<unsafe extern "C" fn(u32, u32, u32, *mut i32)>(name(
            c"glGetFramebufferAttachmentParameterivEXT",
            c"glGetFramebufferAttachmentParameteriv",
        )),
        host.symbol::<unsafe extern "C" fn(u32, u32)>(name(c"glBindRenderbufferEXT", c"glBindRenderbuffer")),
        host.symbol::<unsafe extern "C" fn(u32, u32, *mut i32)>(name(
            c"glGetRenderbufferParameterivEXT",
            c"glGetRenderbufferParameteriv",
        )),
        host.symbol::<Blit>(name(c"glBlitFramebufferEXT", c"glBlitFramebuffer")),
    ) else {
        return Ok(false);
    };
    const COLOR_ATTACHMENT: u32 = 0x8ce0;
    let mut source = 0;
    unsafe { attachment(READ_FRAMEBUFFER, COLOR_ATTACHMENT, 0x8cd0, &mut source) }; // object type
    if source as u32 != RENDERBUFFER {
        return Ok(false);
    }
    unsafe { attachment(READ_FRAMEBUFFER, COLOR_ATTACHMENT, 0x8cd1, &mut source) }; // object name
    let previous = integer(host, 0x8ca7)?; // GL_RENDERBUFFER_BINDING
    let (mut width, mut height) = (0, 0);
    unsafe {
        bind(RENDERBUFFER, source as u32);
        parameter(RENDERBUFFER, 0x8d42, &mut width); // GL_RENDERBUFFER_WIDTH
        parameter(RENDERBUFFER, 0x8d43, &mut height); // GL_RENDERBUFFER_HEIGHT
        bind(RENDERBUFFER, previous);
        // GL_COLOR_BUFFER_BIT, GL_NEAREST.
        blit(0, 0, width, height, 0, 0, width, height, 0x4000, 0x2600);
    }
    Ok(true)
}

pub(super) fn read_drawable(
    host: &Host,
    layout: Layout,
    alignment: u32,
) -> io::Result<DisplayFrame> {
    if !cfg!(target_os = "macos") {
        return read_frame(host, layout, alignment);
    }
    // After a resolve the read framebuffer can still be the multisampled source.
    let draw = integer(host, DRAW_FRAMEBUFFER_BINDING)?;
    let read = integer(host, READ_FRAMEBUFFER_BINDING)?;
    if read == draw {
        return read_frame(host, layout, alignment);
    }
    let bind: unsafe extern "C" fn(u32, u32) = symbol(host, c"glBindFramebufferEXT")?;
    unsafe { bind(READ_FRAMEBUFFER, draw) };
    let frame = read_frame(host, layout, alignment);
    unsafe { bind(READ_FRAMEBUFFER, read) };
    frame
}

fn integer(host: &Host, parameter: u32) -> io::Result<u32> {
    let mut value = 0;
    gl!(
        host,
        c"glGetIntegerv",
        (u32, *mut i32),
        parameter,
        &mut value
    );
    Ok(value as u32)
}
