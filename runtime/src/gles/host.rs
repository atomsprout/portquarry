use libloading::Library;
use std::ffi::{c_void, CStr};
use std::io;
use std::ptr;

type Handle = *mut c_void;

/// Live offscreen contexts use the same host backend as the corresponding mobile application.
pub(super) struct Host {
    graphics: Library,
    platform: platform::Backend,
    current: Handle,
    api: u32,
}

impl Host {
    pub(super) fn open(api: u32) -> io::Result<Self> {
        let name = if cfg!(target_os = "android") && api == 2 {
            "libGLESv2.so"
        } else {
            platform::GRAPHICS
        };
        let graphics = unsafe { Library::new(name) }.map_err(io::Error::other)?;
        let platform = platform::Backend::open(&graphics, api)?;
        Ok(Self {
            graphics,
            platform,
            current: ptr::null_mut(),
            api,
        })
    }

    pub(super) fn create_context(&self, shared: Handle) -> Option<Handle> {
        self.platform.create(&self.graphics, self.api, shared)
    }

    pub(super) fn make_current(&mut self, context: Handle) -> bool {
        if self.current == context {
            return true;
        }
        if !self.platform.activate(&self.graphics, context) {
            return false;
        }
        self.current = context;
        true
    }

    pub(super) fn clear_current_context(&mut self, context: Handle) {
        if self.current == context {
            self.make_current(ptr::null_mut());
        }
    }

    pub(super) fn destroy_context(&mut self, context: Handle) {
        self.clear_current_context(context);
        self.platform.destroy(&self.graphics, context);
    }

    pub(super) fn symbol<T: Copy>(&self, name: &CStr) -> Option<T> {
        unsafe { self.graphics.get::<T>(name.to_bytes_with_nul()) }
            .ok()
            .map(|symbol| *symbol)
    }

    pub(super) fn supports_npot(&self) -> bool {
        if cfg!(target_os = "macos") {
            return true; // The desktop backend uses OpenGL 2.1 or later.
        }
        type GetString = unsafe extern "C" fn(u32) -> *const std::ffi::c_char;
        let Some(get_string) = self.symbol::<GetString>(c"glGetString") else {
            return false;
        };
        let extensions = unsafe { get_string(0x1f03) }; // GL_EXTENSIONS
        !extensions.is_null()
            && unsafe { CStr::from_ptr(extensions) }.to_bytes().split(|&byte| byte == b' ').any(
                |name| matches!(name, b"GL_APPLE_texture_2D_limited_npot" | b"GL_OES_texture_npot"),
            )
    }

    pub(super) fn framebuffer_symbol<T: Copy>(&self, extension: &CStr, gles: &CStr) -> Option<T> {
        if cfg!(target_os = "macos") {
            return self.symbol(extension);
        }
        if self.api == 1 {
            return self.symbol(gles);
        }
        let core = gles.to_bytes().strip_suffix(b"OES")?;
        let mut name = [0; 64];
        name.get_mut(..core.len())?.copy_from_slice(core);
        self.symbol(CStr::from_bytes_until_nul(&name).ok()?)
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;

    pub(super) const GRAPHICS: &str = "/System/Library/Frameworks/OpenGL.framework/OpenGL";
    pub(super) struct Backend;

    impl Backend {
        pub(super) fn open(_: &Library, _: u32) -> io::Result<Self> {
            Ok(Self)
        }

        pub(super) fn create(&self, library: &Library, _: u32, shared: Handle) -> Option<Handle> {
            type Choose = unsafe extern "C" fn(*const i32, *mut Handle, *mut i32) -> i32;
            type Create = unsafe extern "C" fn(Handle, Handle, *mut Handle) -> i32;
            type Destroy = unsafe extern "C" fn(Handle) -> i32;
            unsafe {
                let choose = library.get::<Choose>(b"CGLChoosePixelFormat\0").ok()?;
                let create = library.get::<Create>(b"CGLCreateContext\0").ok()?;
                let destroy = library.get::<Destroy>(b"CGLDestroyPixelFormat\0").ok()?;
                let mut pixel_format = ptr::null_mut();
                let mut count = 0;
                let attributes = [99, 0x1000, 0]; // kCGLPFAOpenGLProfile, kCGLOGLPVersion_Legacy
                if choose(attributes.as_ptr(), &mut pixel_format, &mut count) != 0
                    || pixel_format.is_null()
                {
                    // A headless process may have no CoreGraphics display connection.
                    let offline = [96, 99, 0x1000, 0]; // kCGLPFAAllowOfflineRenderers
                    if choose(offline.as_ptr(), &mut pixel_format, &mut count) != 0
                        || pixel_format.is_null()
                    {
                        return None;
                    }
                }
                let mut context = ptr::null_mut();
                let status = create(pixel_format, shared, &mut context);
                destroy(pixel_format);
                (status == 0 && !context.is_null()).then_some(context)
            }
        }

        pub(super) fn activate(&self, library: &Library, context: Handle) -> bool {
            unsafe { library.get::<unsafe extern "C" fn(Handle) -> i32>(b"CGLSetCurrentContext\0") }
                .is_ok_and(|activate| unsafe { activate(context) == 0 })
        }

        pub(super) fn destroy(&self, library: &Library, context: Handle) {
            if let Ok(destroy) = unsafe {
                library.get::<unsafe extern "C" fn(Handle) -> i32>(b"CGLDestroyContext\0")
            } {
                unsafe { destroy(context) };
            }
        }
    }
}

#[cfg(target_os = "ios")]
mod platform {
    use super::*;

    pub(super) const GRAPHICS: &str = "/System/Library/Frameworks/OpenGLES.framework/OpenGLES";

    pub(super) struct Backend {
        objc: Library,
        class: Handle,
        alloc: Handle,
        init: Handle,
        init_shared: Handle,
        sharegroup: Handle,
        current: Handle,
        release: Handle,
    }

    impl Backend {
        pub(super) fn open(_: &Library, _: u32) -> io::Result<Self> {
            type Resolve = unsafe extern "C" fn(*const libc::c_char) -> Handle;
            let objc =
                unsafe { Library::new("/usr/lib/libobjc.A.dylib") }.map_err(io::Error::other)?;
            let result = unsafe {
                let get_class = objc
                    .get::<Resolve>(b"objc_getClass\0")
                    .map_err(io::Error::other)?;
                let register = objc
                    .get::<Resolve>(b"sel_registerName\0")
                    .map_err(io::Error::other)?;
                let class = get_class(c"EAGLContext".as_ptr());
                (
                    class,
                    register(c"alloc".as_ptr()),
                    register(c"initWithAPI:".as_ptr()),
                    register(c"initWithAPI:sharegroup:".as_ptr()),
                    register(c"sharegroup".as_ptr()),
                    register(c"setCurrentContext:".as_ptr()),
                    register(c"release".as_ptr()),
                )
            };
            let (class, alloc, init, init_shared, sharegroup, current, release) = result;
            if class.is_null() {
                return Err(io::Error::other("the host has no EAGLContext class"));
            }
            Ok(Self {
                objc,
                class,
                alloc,
                init,
                init_shared,
                sharegroup,
                current,
                release,
            })
        }

        pub(super) fn create(&self, _: &Library, api: u32, shared: Handle) -> Option<Handle> {
            unsafe {
                let allocate = self
                    .objc
                    .get::<unsafe extern "C" fn(Handle, Handle) -> Handle>(b"objc_msgSend\0")
                    .ok()?;
                let group = if shared.is_null() {
                    ptr::null_mut()
                } else {
                    let group = allocate(shared, self.sharegroup);
                    if group.is_null() {
                        return None;
                    }
                    group
                };
                let allocated = allocate(self.class, self.alloc);
                if allocated.is_null() {
                    return None;
                }
                let context = if group.is_null() {
                    let initialize = self
                        .objc
                        .get::<unsafe extern "C" fn(Handle, Handle, u64) -> Handle>(
                            b"objc_msgSend\0",
                        )
                        .ok()?;
                    initialize(allocated, self.init, u64::from(api))
                } else {
                    let initialize = self
                        .objc
                        .get::<unsafe extern "C" fn(Handle, Handle, u64, Handle) -> Handle>(
                            b"objc_msgSend\0",
                        )
                        .ok()?;
                    initialize(allocated, self.init_shared, u64::from(api), group)
                };
                (!context.is_null()).then_some(context)
            }
        }

        pub(super) fn activate(&self, _: &Library, context: Handle) -> bool {
            unsafe {
                self.objc
                    .get::<unsafe extern "C" fn(Handle, Handle, Handle) -> bool>(b"objc_msgSend\0")
            }
            .is_ok_and(|activate| unsafe { activate(self.class, self.current, context) })
        }

        pub(super) fn destroy(&self, _: &Library, context: Handle) {
            if let Ok(release) = unsafe {
                self.objc
                    .get::<unsafe extern "C" fn(Handle, Handle)>(b"objc_msgSend\0")
            } {
                unsafe { release(context, self.release) };
            }
        }
    }
}

#[cfg(target_os = "android")]
mod platform {
    use super::*;

    pub(super) const GRAPHICS: &str = "libGLESv1_CM.so";
    const NONE: i32 = 0x3038;

    pub(super) struct Backend {
        egl: Library,
        display: Handle,
        config: Handle,
        surface: Handle,
    }

    impl Backend {
        pub(super) fn open(_: &Library, api: u32) -> io::Result<Self> {
            type GetDisplay = unsafe extern "C" fn(Handle) -> Handle;
            type Initialize = unsafe extern "C" fn(Handle, *mut i32, *mut i32) -> u32;
            type ChooseConfig =
                unsafe extern "C" fn(Handle, *const i32, *mut Handle, i32, *mut i32) -> u32;
            type CreateSurface = unsafe extern "C" fn(Handle, Handle, *const i32) -> Handle;
            let egl = unsafe { Library::new("libEGL.so") }.map_err(io::Error::other)?;
            let mut backend = Self {
                egl,
                display: ptr::null_mut(),
                config: ptr::null_mut(),
                surface: ptr::null_mut(),
            };
            unsafe {
                let display = backend
                    .egl
                    .get::<GetDisplay>(b"eglGetDisplay\0")
                    .map_err(io::Error::other)?;
                let initialize = backend
                    .egl
                    .get::<Initialize>(b"eglInitialize\0")
                    .map_err(io::Error::other)?;
                let choose = backend
                    .egl
                    .get::<ChooseConfig>(b"eglChooseConfig\0")
                    .map_err(io::Error::other)?;
                let surface = backend
                    .egl
                    .get::<CreateSurface>(b"eglCreatePbufferSurface\0")
                    .map_err(io::Error::other)?;
                backend.display = display(ptr::null_mut());
                if backend.display.is_null()
                    || initialize(backend.display, ptr::null_mut(), ptr::null_mut()) == 0
                {
                    backend.display = ptr::null_mut();
                    return Err(io::Error::other("cannot initialize the host EGL display"));
                }
                let renderable = if api == 2 { 4 } else { 1 };
                let attributes = [
                    0x3033, 1, 0x3040, renderable, 0x3024, 8, 0x3023, 8, 0x3022, 8, 0x3021, 8, NONE,
                ];
                let mut count = 0;
                if choose(
                    backend.display,
                    attributes.as_ptr(),
                    &mut backend.config,
                    1,
                    &mut count,
                ) == 0
                    || count == 0
                {
                    return Err(io::Error::other(format!(
                        "no EGL configuration for OpenGL ES {api}"
                    )));
                }
                let (width, height) = super::super::drawable_extent(api);
                let extent = [0x3057, width, 0x3056, height, NONE]; // EGL_WIDTH, EGL_HEIGHT
                backend.surface = surface(backend.display, backend.config, extent.as_ptr());
                if backend.surface.is_null() {
                    return Err(io::Error::other("cannot create the host EGL pixel buffer"));
                }
            }
            Ok(backend)
        }

        pub(super) fn create(&self, _: &Library, api: u32, shared: Handle) -> Option<Handle> {
            type Create = unsafe extern "C" fn(Handle, Handle, Handle, *const i32) -> Handle;
            unsafe {
                let create = self.egl.get::<Create>(b"eglCreateContext\0").ok()?;
                let attributes = [0x3098, api as i32, NONE]; // EGL_CONTEXT_CLIENT_VERSION
                let context = create(self.display, self.config, shared, attributes.as_ptr());
                (!context.is_null()).then_some(context)
            }
        }

        pub(super) fn activate(&self, _: &Library, context: Handle) -> bool {
            type Current = unsafe extern "C" fn(Handle, Handle, Handle, Handle) -> u32;
            unsafe {
                let Ok(current) = self.egl.get::<Current>(b"eglMakeCurrent\0") else {
                    return false;
                };
                let surface = if context.is_null() {
                    ptr::null_mut()
                } else {
                    self.surface
                };
                current(self.display, surface, surface, context) != 0
            }
        }

        pub(super) fn destroy(&self, _: &Library, context: Handle) {
            if let Ok(destroy) = unsafe {
                self.egl
                    .get::<unsafe extern "C" fn(Handle, Handle) -> u32>(b"eglDestroyContext\0")
            } {
                unsafe { destroy(self.display, context) };
            }
        }
    }

    impl Drop for Backend {
        fn drop(&mut self) {
            unsafe {
                if !self.surface.is_null() {
                    if let Ok(destroy) = self
                        .egl
                        .get::<unsafe extern "C" fn(Handle, Handle) -> u32>(b"eglDestroySurface\0")
                    {
                        destroy(self.display, self.surface);
                    }
                }
                // Android's UI may be using the same display on its rendering thread.
                if let Ok(release) = self
                    .egl
                    .get::<unsafe extern "C" fn() -> u32>(b"eglReleaseThread\0")
                {
                    release();
                }
            }
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "android")))]
mod platform {
    use super::*;

    pub(super) const GRAPHICS: &str = "libGLESv1_CM.so";
    pub(super) struct Backend;

    impl Backend {
        pub(super) fn open(_: &Library, _: u32) -> io::Result<Self> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "no OpenGL ES backend for this host",
            ))
        }
        pub(super) fn create(&self, _: &Library, _: u32, _: Handle) -> Option<Handle> {
            None
        }
        pub(super) fn activate(&self, _: &Library, _: Handle) -> bool {
            false
        }
        pub(super) fn destroy(&self, _: &Library, _: Handle) {}
    }
}
