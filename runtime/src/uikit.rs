//! The run-loop observer for the verified iPhone3,1 iOS 6.0 cache.

use crate::guest_call::GuestStack;
use pqcpu::{cpu::Cpu, mem::PAGE_SIZE, native};
use std::io;

pub(crate) const MAKE_KEY_AND_VISIBLE: u32 = 0x34e2a194;
pub(crate) const APPLICATION_MAIN: u32 = 0x34de0ea0;
pub(crate) const INSTALL_RETURN: u32 = 0x2e;
pub(crate) const MAIN_RUN_LOOP: u32 = 0x1c; // r0 just after CFRunLoopGetMain
pub(crate) const OBSERVER_ENTRY: u32 = 0x48;
pub(crate) const BITMAP_READY: u32 = 0xb2;
pub(crate) const ALL_WINDOWS_BITMAP_READY: u32 = 0xbe;
pub(crate) const FIRST_WINDOW: u32 = 0x8c;
pub(crate) const NEXT_WINDOW: u32 = 0x8e;
pub(crate) const WINDOW_LAYER: u32 = 0x98;
pub(crate) const ADVANCE_WINDOW: u32 = 0xa8;
pub(crate) const WINDOWS_RENDERED: u32 = 0xae;
pub(crate) const RENDER_WINDOW: u32 = 0x11c;
// A breakpoint at the end of the observer page, beyond its emitted code.
pub(crate) const PREFERENCES_RETURN: u32 = PAGE_SIZE - 2;
pub(crate) const LIFECYCLE_RETURN: u32 = PAGE_SIZE - 4;
pub(crate) const LIFECYCLE_TRAMPOLINE: u32 = 0x200;
pub(crate) const PREFERENCES_WRITES: [u32; 3] = [
    0x321dd5d8, // CFPreferencesSetAppValue
    0x321dd69c, // CFPreferencesSetValue (the shared cache entry)
    0x32246b40, // CFPreferencesSetMultiple
];

pub(crate) fn call_save_preferences(cpu: &mut Cpu, return_address: u32) -> io::Result<()> {
    const CF_PREFERENCES_APP_SYNCHRONIZE: u32 = 0x321d1f0d;
    const CURRENT_APPLICATION: u32 = 0x3997fbec;
    let mut application = [0; 4];
    if !cpu.mem.read_raw(CURRENT_APPLICATION, &mut application) {
        return Err(io::Error::other("cannot read the guest preferences domain"));
    }
    GuestStack::from_cpu(cpu)?.call(
        cpu,
        CF_PREFERENCES_APP_SYNCHRONIZE,
        &[u32::from_le_bytes(application)],
        return_address,
    )
}

/// Whether `layer`, a CALayer, is in the layer tree of `window`, a UIWindow, as far as the
/// model tree in memory shows; layers being changed in an open transaction count as inside.
/// Offsets are those of 10A403: `UIView`'s layer ivar, `CALayer`'s `CA::Layer`, and its
/// superlayer and owning CALayer.
pub(crate) fn window_contains_layer(cpu: &Cpu, window: u32, layer: u32) -> bool {
    const VIEW_LAYER_IVAR: u32 = 0x39ee_dd5c;
    const LAYER_IVAR: u32 = 0x397a_78d0;
    let word = |address: u32| {
        let mut bytes = [0; 4];
        cpu.mem.read_raw(address, &mut bytes).then(|| u32::from_le_bytes(bytes))
    };
    let walk = || -> Option<bool> {
        let window_layer = word(window.checked_add(word(VIEW_LAYER_IVAR)?)?)?;
        let mut node = word(layer.checked_add(word(LAYER_IVAR)?)?.checked_add(8)?)?;
        for _ in 0..64 {
            if node == 0 {
                return Some(false);
            }
            if word(node + 4)? & 0x18000 != 0 || word(node + 0xc)? == window_layer {
                return Some(true);
            }
            node = word(node + 8)?;
        }
        Some(true)
    };
    walk().unwrap_or(true)
}

/// The `CGBitmapInfo` of `context`, a bitmap CGContext, read as `CGBitmapContextGetBitmapInfo`
/// in 10A403 does: the context's type tag, its kind and its bitmap context data.
///
/// UIKit's image contexts are not all in one layout. For an app linked before iOS 6,
/// `UIGraphicsBeginImageContextWithOptions` makes a translucent context
/// `kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Little`, whose words hold red in the top
/// byte and alpha in the bottom one, rather than the `kCGImageAlphaPremultipliedFirst` of apps
/// linked on or after iOS 6.
pub(crate) fn bitmap_context_info(cpu: &Cpu, context: u32) -> Option<u32> {
    const CONTEXT_TYPE: u32 = u32::from_be_bytes(*b"CTXT");
    const BITMAP_CONTEXT: u32 = 4;
    let word = |address: u32| {
        let mut bytes = [0; 4];
        cpu.mem.read_raw(address, &mut bytes).then(|| u32::from_le_bytes(bytes))
    };
    if context == 0
        || word(context.checked_add(8)?)? != CONTEXT_TYPE
        || word(context.checked_add(16)?)? != BITMAP_CONTEXT
    {
        return None;
    }
    word(word(context.checked_add(20)?)?.checked_add(24)?)
}

/// UIKit's `_UIApp` pointer and its interaction-suppression count in 10A403.
pub(crate) fn blocks_interaction(cpu: &Cpu) -> bool {
    let word = |address| {
        let mut bytes = [0; 4];
        cpu.mem
            .read_raw(address, &mut bytes)
            .then(|| u32::from_le_bytes(bytes))
    };
    word(crate::lifecycle::APPLICATION)
        .and_then(|app| app.checked_add(0x58))
        .and_then(word)
        .is_some_and(|flags| (flags >> 17) & 0xf != 0)
}

pub(crate) fn install_compositor_routines(cpu: &mut Cpu, optimize_notes: bool) {
    let routines = [
        (0x314b972c, native::SPAN_NEAREST),
        (0x314ba13c, native::SPAN_BILINEAR_OPAQUE),
        (0x314bdddc, native::SPAN_SOURCE_OVER),
        (0x314b9f9c, native::SPAN_NEAREST_OPAQUE),
        (0x314b98c4, native::SPAN_BILINEAR),
        (0x314b6990, native::SPAN_FILL),
        (0x314b5398, native::TEXTURE_SPAN),
        (0x314b5b30, native::MODULATE),
        (0x314bc478, native::GRAY_BILINEAR),
        (0x314b7762, native::EDGE_SETUP),
        (0x314b781c, native::EDGE_STEP),
        (0x314b6cee, native::SPAN_OFFSET),
        (0x314b6d30, native::SPAN_OFFSET),
        (0x314b7920, native::EDGE_START_FIRST),
        (0x314b7a3a, native::EDGE_START_SECOND),
        (0x314b6f22, native::WORD_FILL),
        (0x3149fe7e, native::PLANE_DISTANCES),
        (0x31410858, native::COPY_128),
        (0x31423ac0, native::EMIT_QUAD_TRANSLATE),
        (0x31423640, native::EMIT_QUAD),
        (0x3144c4b4, native::EMIT_QUAD_SIMPLE),
        (0x314492dc, native::SHAPE_COPY),
        (0x31448f2c, native::SHAPE_SUBTRACT),
        (0x3141fbda, native::SHAPE_INTERSECT),
        (0x3144ba42, native::PATTERN_TILE),
        (0x314a0110, native::MIX_VERTEX),
        (0x314b7ea4, native::DRAW_POLYGON),
        (0x314b7bf8, native::SCAN_CONVERT),
        (0x3149f9e2, native::CLIP_GATHER),
        (0x314b789c, native::EDGE_ADVANCE),
        (0x314b78a0, native::EDGE_ADVANCE_ENTRY),
        (0x3141c480, native::SET_EXTERIOR),
        (0x31426240, native::BOUNDS_UNION),
        (0x314626b4, native::BOUNDS_UNION_INT),
        (0x3141faa8, native::SHAPE_FROM_BOUNDS),
        (0x314b7678, native::ROW_SETUP),
        (0x314b780c, native::ROW_END),
        (0x32cc4384, native::BITMAP_ARGB),
        (0x32d5f838, native::BITMAP_RGB),
    ];
    // Notes uses these routines repeatedly to build and draw the keyboard.
    let notes_routines = [
        (0x363d4f7c, native::IMAGE_CHANNELS),
        (0x32ca3904, native::BITMAP_SOURCE_OVER),
        #[cfg(any(target_os = "android", feature = "bitmap-accel"))]
        (0x32ce_b8b4, native::BITMAP_GRAY),
    ];
    let notes_routines: &[_] = if optimize_notes { &notes_routines } else { &[] };
    {
        let addr = 0x32ca_bcf0;
        let mut signature = [0; 10];
        if cpu.mem.read_raw(addr, &mut signature)
            && signature == [0xf0, 0xb5, 0x03, 0xaf, 0x2d, 0xe9, 0x00, 0x0d, 0x85, 0xb0]
        {
            cpu.natives.insert(addr, native::BITMAP_RECTANGLE_FILL);
            cpu.mark(addr);
        }
    }
    #[cfg(any(target_os = "android", feature = "bitmap-accel"))]
    {
        let address = 0x32ce_a24c;
        let mut signature = [0; 16];
        if cpu.mem.read_raw(address, &mut signature)
            && signature
                == [0xf0, 0xb5, 0x03, 0xaf, 0x2d, 0xe9, 0x00, 0x0d,
                    0x89, 0xb0, 0x1b, 0x1a, 0xfe, 0x69, 0xd7, 0xf8]
        {
            cpu.natives.insert(address, native::TILED_SOURCE_OVER);
            cpu.mark(address);
        }
    }
    for (address, routine) in routines.into_iter().chain(notes_routines.iter().copied()) {
        cpu.natives.insert(address, routine);
        cpu.mark(address);
    }
}

pub(crate) fn observer_code(stub: u32, all_windows: bool) -> Vec<u8> {
    // CFRunLoopObserverCreate and CFRunLoopAddObserver install a callback in the main run loop.
    let installer = [
        0xb082u16, 0x4c0b, 0x9400, 0x2000, 0x9001, 0x2120, 0x2201, 0x2300, 0x4c08, 0x47a0, 0x4605,
        0xb14d, 0x4c07, 0x47a0, 0x4629, 0x4a08, 0x6812, 0x4c06, 0x47a0, 0x4628, 0x4c06, 0x47a0,
        0xb002, 0xbe01,
    ];
    let installer_literals = [
        (stub + OBSERVER_ENTRY) | 1,
        0x321a1bd1,
        0x321a7abd,
        0x321a1cad,
        0x3997f3a4,
        0x321962ad,
    ];
    let observer = [
        // Find the key window and its CALayer.
        0xb5f0u16, 0xb081, 0x481b, 0x491c, 0x4c1c, 0x47a0, 0x4604, 0xb37c, 0x491b, 0x4d1c, 0x47a8,
        0xb358, 0x491d, 0x4d1e, 0x47a8, 0x4605, 0xb335,
        // UIGraphicsBeginImageContextWithOptions at 320 × 480 points and scale 2.
        0x481d, 0x491d, 0x2200, 0x4b1d, 0x4f1e, 0x47b8, 0x4f1e, 0x47b8, 0x4606, 0xb1d6,
        // Render the key window and status bar layers into the guest's CGContext.
        0x4628, 0x491d, 0x4632, 0x4f1d, 0x47b8, 0x4620, 0x4911, 0x4f11, 0x47b8, 0xb138, 0x4911,
        0x4f11, 0x47b8, 0xb118, 0x4917, 0x4632, 0x4f17, 0x47b8,
        // Expose the bitmap pointer in r5 and row stride in r7 before ending the image context.
        0x4630, 0x4f16, 0x47b8, 0x4605, 0x4630, 0x4f15, 0x47b8, 0x4607, 0xbf00, 0x4f0f, 0x47b8,
        0xb001, 0xbdf0,
    ];
    let observer_literals = [
        0x39ee570cu32,
        0x35202431,
        0x34d8e605,
        0x352020ea,
        0x34e363e5,
        0x35204de4,
        0x34f5c61d,
        0x3520471d,
        0x34d90c25,
        0x43a00000,
        0x43f00000,
        0x40000000,
        0x34db4319,
        0x34d96e39,
        0x34db46c5,
        0x3520dfc4,
        0x314415e9,
        0x32ccc1c1,
        0x32ccc201,
    ];
    let mut code: Vec<_> = installer.into_iter().flat_map(u16::to_le_bytes).collect();
    code.extend(installer_literals.into_iter().flat_map(u32::to_le_bytes));
    debug_assert_eq!(code.len(), OBSERVER_ENTRY as usize);
    if all_windows {
        all_windows_observer(&mut code);
        window_renderer(&mut code);
    } else {
        code.extend(observer.into_iter().flat_map(u16::to_le_bytes));
        code.extend(observer_literals.into_iter().flat_map(u32::to_le_bytes));
    }
    debug_assert!(code.len() <= LIFECYCLE_TRAMPOLINE as usize);
    code.resize(LIFECYCLE_TRAMPOLINE as usize, 0);
    code.extend(crate::lifecycle::trampoline());
    code
}

fn all_windows_observer(code: &mut Vec<u8>) {
    let instructions = [
        // Require an existing application and key window.
        0xb5f0u16, 0xb083, 0x481e, 0x491f, 0x4c1f, 0x47a0, 0xb3b0, 0x491f, 0x4c1f, 0x47a0, 0xb390,
        // Read the visible windows, including UIKit's alert and keyboard windows.
        0x481f, 0x491f, 0x2201, 0x2301, 0x4c1f, 0x47a0, 0x4604, 0xb354, 0x4b1e, 0x4798, 0x4605,
        0xb335,
        // Allocate a 640 × 960 graphics context and render each window, back to front.
        0x481d, 0x491d, 0x2200, 0xf04f, 0x4380, 0x4f1c, 0x47b8, 0x4f1c, 0x47b8, 0x4606, 0xb1ce,
        0x2700, 0x4620, 0x4639, 0x4b1a, 0x4798, 0xb138, 0x4919, 0x4b1a, 0x4798, 0xb118, 0x4919,
        0x4632, 0x4b19, 0x4798, 0x3701, 0x42af, 0xd3ef,
        // Expose the bitmap in r5 and its row stride in r7 before closing the context.
        0x4630, 0x4b17, 0x4798, 0x4605, 0x4630, 0x4b16, 0x4798, 0x4607, 0xbf00, 0x4b15, 0x4798,
        0xb003, 0xbdf0,
    ];
    let literals = [
        0x39ee570cu32,
        0x35202431,
        0x34d8e605, // UIApplication sharedApplication.
        0x352020ea,
        0x34e363e5, // UIApplication keyWindow.
        0x39ee589c,
        0x352016c0,
        0x34d9e285, // UIWindow allWindowsIncludingInternalWindows.
        0x351fa164, // CFArrayGetCount.
        0x43a00000,
        0x43f00000, // Logical width and height in points.
        0x34db4319,
        0x34d96e39, // UIGraphicsBeginImageContextWithOptions and GetCurrentContext.
        0x351fa184, // CFArrayGetValueAtIndex.
        0x3520471d,
        0x34d90c25, // UIView layer.
        0x3520dfc4,
        0x314415e9, // CALayer renderInContext:.
        0x32ccc1c1,
        0x32ccc201, // CGBitmapContextGetData and GetBytesPerRow.
        0x34db46c5, // UIGraphicsEndImageContext.
    ];
    debug_assert_eq!(instructions[((FIRST_WINDOW - OBSERVER_ENTRY) / 2) as usize], 0x2700);
    debug_assert_eq!(instructions[((NEXT_WINDOW - OBSERVER_ENTRY) / 2) as usize], 0x4620);
    debug_assert_eq!(instructions[((WINDOW_LAYER - OBSERVER_ENTRY) / 2) as usize], 0x4919);
    debug_assert_eq!(instructions[((ADVANCE_WINDOW - OBSERVER_ENTRY) / 2) as usize], 0x3701);
    debug_assert_eq!(instructions[((WINDOWS_RENDERED - OBSERVER_ENTRY) / 2) as usize], 0x4630);
    debug_assert_eq!(
        instructions[(ALL_WINDOWS_BITMAP_READY - OBSERVER_ENTRY) as usize / 2],
        0xbf00
    );
    code.extend(instructions.into_iter().flat_map(u16::to_le_bytes));
    code.extend(literals.into_iter().flat_map(u32::to_le_bytes));
}

fn window_renderer(code: &mut Vec<u8>) {
    debug_assert_eq!(code.len(), RENDER_WINDOW as usize);
    let instructions = [
        // r0 is the UIWindow and r1 is the capture context. Get the window's layer.
        0xb5f0u16, 0xb089, 0x460c, 0x4605, 0x4929, 0x4b2a, 0x4798, 0x2800, 0xd04c, 0x9002,
        // Convert the origin and unit axes to screen points using a nil destination window.
        0x4e28, 0x4f29, 0x2000, 0x9000, 0x9001, 0xa803, 0x4629, 0x463a, 0x2300, 0x47b0,
        0x2000, 0x9000, 0x9001, 0xa805, 0x4629, 0x463a, 0xf04f, 0x537e, 0x47b0,
        0xf04f, 0x507e, 0x9000, 0x2000, 0x9001, 0xa807, 0x4629, 0x463a, 0x2300, 0x47b0,
        // Save the CGContext state and form an affine transform from the three points.
        0x4620, 0x4b1b, 0x4798, 0xed9d, 0x0a03, 0xeddd, 0x0a04, 0xed9d, 0x1a05, 0xeddd,
        0x1a06, 0xed9d, 0x2a07, 0xeddd, 0x2a08, 0xee31, 0x1a40, 0xee71, 0x1ae0, 0xee32,
        0x2a40, 0xee72, 0x2ae0, 0x9d02, 0xedcd, 0x2a00, 0xed8d, 0x0a01, 0xedcd, 0x0a02,
        0xee11, 0x1a10, 0xee11, 0x2a90, 0xee12, 0x3a10, 0x4620, 0x4e0a, 0x47b0,
        // Render in screen coordinates and restore the context for the next window.
        0x4628, 0x490a, 0x4622, 0x4b0a, 0x4798, 0x4620, 0x4b09, 0x4798, 0xb009, 0xbdf0,
    ];
    let literals = [
        0x3520471du32, // UIView layer selector.
        0x31a225a1, // objc_msgSend.
        0x31a22681, // objc_msgSend_stret.
        0x35209ce9, // UIWindow convertPoint:toWindow: selector.
        0x32ca3f6d, // CGContextSaveGState.
        0x32c9e041, // CGContextConcatCTM.
        0x3520dfc4, // CALayer renderInContext: selector.
        0x314415e9, // CALayer renderInContext: entry point.
        0x32ca7991, // CGContextRestoreGState.
    ];
    code.extend(instructions.into_iter().flat_map(u16::to_le_bytes));
    code.extend(literals.into_iter().flat_map(u32::to_le_bytes));
}
