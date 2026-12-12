use super::{symbol, words, Context, Host, Operation as Hook};
use pqcpu::mem::Memory;
use std::io;

#[derive(Clone, Copy)]
pub(super) enum Operation {
    AlphaFunc,
    /// A function whose arguments from `first` on are 16.16 fixed point, done as its float twin.
    FixedPoint(&'static Operation, usize),
    ColorFixed,
    FixedVector(&'static Operation),
    PointSize,
    ColorBytes,
    DepthRange,
    Fog,
    FogFixed,
    FogVector,
    GetFloat,
    Light,
    LightModel,
    LightModelVector,
    LightVector,
    LineWidth,
    Material,
    MaterialVector,
    Normal,
    PolygonOffset,
    Frustum,
    MultMatrix,
    PopMatrix,
    PushMatrix,
    Rotate,
    Scale,
    ShadeModel,
    TextureEnvironment,
    TextureEnvironmentVector,
    Translate,
}

pub(super) const HOOKS: &[(u32, Hook)] = &[
    (0x36a60004, Hook::Fixed(Operation::AlphaFunc)),
    (0x36a601e4, Hook::Fixed(Operation::ColorBytes)),
    (0x36a6037c, Hook::Fixed(Operation::DepthRange)),
    (0x36a604ac, Hook::Fixed(Operation::Fog)),
    (0x36a604ec, Hook::Fixed(Operation::FogFixed)),
    (0x36a60678, Hook::Fixed(Operation::GetFloat)),
    (0x36a6098c, Hook::Fixed(Operation::Light)),
    (0x36a609b4, Hook::Fixed(Operation::LightVector)),
    (0x36a60914, Hook::Fixed(Operation::LightModel)),
    (0x36a60954, Hook::Fixed(Operation::LightModelVector)),
    (0x36a60a14, Hook::Fixed(Operation::LineWidth)),
    (0x36a60abc, Hook::Fixed(Operation::Material)),
    (0x36a60b04, Hook::Fixed(Operation::MaterialVector)),
    (0x36a60b98, Hook::Fixed(Operation::Normal)),
    (0x36a60cf8, Hook::Fixed(Operation::PolygonOffset)),
    (0x36a604d0, Hook::Fixed(Operation::FogVector)),
    (0x36a60540, Hook::Fixed(Operation::Frustum)),
    (0x36a60b60, Hook::Fixed(Operation::MultMatrix)),
    (0x36a60d3c, Hook::Fixed(Operation::PopMatrix)),
    (0x36a60d54, Hook::Fixed(Operation::PushMatrix)),
    (0x36a60da8, Hook::Fixed(Operation::Rotate)),
    (0x36a60e20, Hook::Fixed(Operation::Scale)),
    (0x36a60ea4, Hook::Fixed(Operation::ShadeModel)),
    (0x36a60f48, Hook::Fixed(Operation::TextureEnvironment)),
    (0x36a60f70, Hook::Fixed(Operation::TextureEnvironmentVector)),
    (0x36a61178, Hook::Fixed(Operation::Translate)),
    (0x36a60028, Hook::Fixed(Operation::FixedPoint(&Operation::AlphaFunc, 1))),
    (0x36a60210, Hook::Fixed(Operation::ColorFixed)),
    (0x36a603a4, Hook::Fixed(Operation::FixedPoint(&Operation::DepthRange, 0))),
    (0x36a60508, Hook::Fixed(Operation::FixedVector(&Operation::FogVector))),
    (0x36a6059c, Hook::Fixed(Operation::FixedPoint(&Operation::Frustum, 0))),
    (0x36a60938, Hook::Fixed(Operation::FixedPoint(&Operation::LightModel, 1))),
    (0x36a60970, Hook::Fixed(Operation::FixedVector(&Operation::LightModelVector))),
    (0x36a609d4, Hook::Fixed(Operation::FixedPoint(&Operation::Light, 2))),
    (0x36a609f4, Hook::Fixed(Operation::FixedVector(&Operation::LightVector))),
    (0x36a60a34, Hook::Fixed(Operation::FixedPoint(&Operation::LineWidth, 0))),
    (0x36a60ae4, Hook::Fixed(Operation::FixedPoint(&Operation::Material, 2))),
    (0x36a60b24, Hook::Fixed(Operation::FixedVector(&Operation::MaterialVector))),
    (0x36a60b7c, Hook::Fixed(Operation::FixedVector(&Operation::MultMatrix))),
    (0x36a60bd0, Hook::Fixed(Operation::FixedPoint(&Operation::Normal, 0))),
    (0x36a60cbc, Hook::Fixed(Operation::PointSize)),
    (0x36a60cdc, Hook::Fixed(Operation::FixedPoint(&Operation::PointSize, 0))),
    (0x36a60d20, Hook::Fixed(Operation::FixedPoint(&Operation::PolygonOffset, 0))),
    (0x36a60df4, Hook::Fixed(Operation::FixedPoint(&Operation::Rotate, 0))),
    (0x36a60e58, Hook::Fixed(Operation::FixedPoint(&Operation::Scale, 0))),
    (0x36a60fd0, Hook::Fixed(Operation::FixedPoint(&Operation::TextureEnvironment, 2))),
    (0x36a60ff0, Hook::Fixed(Operation::FixedVector(&Operation::TextureEnvironmentVector))),
    (0x36a611b0, Hook::Fixed(Operation::FixedPoint(&Operation::Translate, 0))),
];

pub(super) fn call(
    context: &mut Context,
    host: &Host,
    operation: Operation,
    [a, b, c, d]: [u32; 4],
    stack: u32,
    memory: &mut Memory,
) -> io::Result<u32> {
    use Operation::*;
    if context.host_index != 0 {
        return Ok(context.reject());
    }
    let float = |fixed: u32| (fixed as i32 as f32 / 65536.0).to_bits();
    match operation {
        FixedPoint(twin, first) => {
            // The texture environment's mode, sources and operands are enums, which the float
            // function takes as numbers; only its scales and colours are fixed point.
            let enumerated = matches!(twin, TextureEnvironment) && !matches!(b, 0x8573 | 0x0d1c);
            let convert = |value: u32| if enumerated { (value as f32).to_bits() } else { float(value) };
            let mut parts = [a, b, c, d];
            for part in &mut parts[first..] {
                *part = convert(*part);
            }
            if matches!(twin, Frustum) {
                // Its last two arguments are on the stack, where the float twin reads them.
                let Some([near, far]) = words(memory, stack) else {
                    return Ok(context.reject());
                };
                let [left, right, bottom, top] = parts.map(f32::from_bits);
                let (near, far) = (f32::from_bits(float(near)), f32::from_bits(float(far)));
                if cfg!(target_os = "macos") {
                    gl!(host, c"glFrustum", (f64, f64, f64, f64, f64, f64),
                        left.into(), right.into(), bottom.into(), top.into(), near.into(), far.into());
                } else {
                    gl!(host, c"glFrustumf", (f32, f32, f32, f32, f32, f32), left, right, bottom, top, near, far);
                }
                return Ok(0);
            }
            return call(context, host, *twin, parts, stack, memory);
        }
        FixedVector(twin) => {
            let (parameter, address) = match twin {
                MultMatrix => (0, a),
                LightModelVector | FogVector => (a, b),
                _ => (b, c),
            };
            let count = match (twin, parameter) {
                (MultMatrix, _) => 16,
                (LightVector, 0x1204) => 3,
                (LightVector, 0x1200..=0x1203) => 4,
                (LightModelVector, 0x0b53) => 4,
                (MaterialVector, 0x1200..=0x1202 | 0x1600 | 0x1602) => 4,
                (TextureEnvironmentVector, 0x2201) => 4,
                (FogVector, 0x0b66) => 4,
                _ => 1,
            };
            let mut bytes = [0u8; 64];
            if !memory.read_raw(address, &mut bytes[..count * 4]) {
                return Ok(context.reject());
            }
            // Single values that are enums stay numbers: the fog mode, the two-sided light
            // model and the texture environment's mode.
            let enumerated = count == 1
                && matches!((twin, parameter), (FogVector, 0x0b65) | (LightModelVector, 0x0b52) | (TextureEnvironmentVector, 0x2200));
            let values: Vec<f32> = bytes[..count * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|value| u32::from_le_bytes(*value))
                .map(|value| if enumerated { value as f32 } else { f32::from_bits(float(value)) })
                .collect();
            match twin {
                MultMatrix => gl!(host, c"glMultMatrixf", (*const f32), values.as_ptr()),
                LightVector => gl!(host, c"glLightfv", (u32, u32, *const f32), a, b, values.as_ptr()),
                MaterialVector => gl!(host, c"glMaterialfv", (u32, u32, *const f32), a, b, values.as_ptr()),
                TextureEnvironmentVector => gl!(host, c"glTexEnvfv", (u32, u32, *const f32), a, b, values.as_ptr()),
                FogVector => gl!(host, c"glFogfv", (u32, *const f32), a, values.as_ptr()),
                _ => gl!(host, c"glLightModelfv", (u32, *const f32), a, values.as_ptr()),
            }
        }
        ColorFixed => {
            let [red, green, blue, alpha] = [a, b, c, d].map(|value| f32::from_bits(float(value)));
            gl!(host, c"glColor4f", (f32, f32, f32, f32), red, green, blue, alpha);
        }
        PointSize => gl!(host, c"glPointSize", (f32), f32::from_bits(a)),
        AlphaFunc => gl!(host, c"glAlphaFunc", (u32, f32), a, f32::from_bits(b)),
        ColorBytes => gl!(
            host,
            c"glColor4ub",
            (u8, u8, u8, u8),
            a as u8,
            b as u8,
            c as u8,
            d as u8
        ),
        DepthRange => {
            let (near, far) = (f32::from_bits(a), f32::from_bits(b));
            if cfg!(target_os = "macos") {
                gl!(host, c"glDepthRange", (f64, f64), near.into(), far.into());
            } else {
                gl!(host, c"glDepthRangef", (f32, f32), near, far);
            }
        }
        Fog => gl!(host, c"glFogf", (u32, f32), a, f32::from_bits(b)),
        FogFixed => {
            // GL_FOG_MODE takes an enum. The other fog parameters are 16.16 fixed point.
            let value = if a == 0x0b65 { b as f32 } else { b as i32 as f32 / 65536.0 };
            gl!(host, c"glFogf", (u32, f32), a, value);
        }
        GetFloat => {
            // Games read the matrices back, as Minecraft PE does to cull chunks outside the view.
            let count = match a {
                0x0ba6..=0x0ba8 => 16,                  // Modelview, projection and texture matrices.
                0x0b00 | 0x0b66 | 0x0c22 => 4,          // Current color, fog color, clear color.
                0x0b70 | 0x846d | 0x846e | 0x0b12 => 2, // Depth range, point and line size ranges.
                0x0b21 | 0x0b62..=0x0b64 | 0x0b73 | 0x8038 | 0x2a00 | 0x0b11 => 1,
                _ => return Ok(context.reject()),
            };
            let mut values = [0f32; 16];
            gl!(host, c"glGetFloatv", (u32, *mut f32), a, values.as_mut_ptr());
            let bytes: Vec<u8> = values[..count].iter().flat_map(|value| value.to_le_bytes()).collect();
            if !memory.write_raw(b, &bytes) {
                return Ok(context.reject());
            }
        }
        Light => gl!(host, c"glLightf", (u32, u32, f32), a, b, f32::from_bits(c)),
        LightModel => gl!(host, c"glLightModelf", (u32, f32), a, f32::from_bits(b)),
        Material => gl!(host, c"glMaterialf", (u32, u32, f32), a, b, f32::from_bits(c)),
        LightVector | LightModelVector | MaterialVector | TextureEnvironmentVector => {
            let (target, parameter, address) = match operation {
                LightModelVector => (0, a, b),
                _ => (a, b, c),
            };
            let count = match (operation, parameter) {
                // Spot direction is three floats. Colors, positions and the
                // texture environment color are four.
                (LightVector, 0x1204) => 3,
                (LightVector, 0x1200..=0x1203) => 4,
                (LightModelVector, 0x0b53) => 4,
                (MaterialVector, 0x1200..=0x1202 | 0x1600 | 0x1602) => 4,
                (TextureEnvironmentVector, 0x2201) => 4,
                _ => 1,
            };
            let mut bytes = [0u8; 16];
            if !memory.read_raw(address, &mut bytes[..count * 4]) {
                return Ok(context.reject());
            }
            let values = bytes.as_chunks::<4>().0.iter().map(|value| f32::from_le_bytes(*value));
            let values: Vec<f32> = values.collect();
            match operation {
                LightVector => gl!(host, c"glLightfv", (u32, u32, *const f32), target, parameter, values.as_ptr()),
                MaterialVector => gl!(host, c"glMaterialfv", (u32, u32, *const f32), target, parameter, values.as_ptr()),
                TextureEnvironmentVector => gl!(host, c"glTexEnvfv", (u32, u32, *const f32), target, parameter, values.as_ptr()),
                _ => gl!(host, c"glLightModelfv", (u32, *const f32), parameter, values.as_ptr()),
            }
        }
        LineWidth => gl!(host, c"glLineWidth", (f32), f32::from_bits(a)),
        Normal => gl!(
            host,
            c"glNormal3f",
            (f32, f32, f32),
            f32::from_bits(a),
            f32::from_bits(b),
            f32::from_bits(c)
        ),
        PolygonOffset => gl!(
            host,
            c"glPolygonOffset",
            (f32, f32),
            f32::from_bits(a),
            f32::from_bits(b)
        ),
        FogVector => {
            // GL_FOG_COLOR takes four floats. The other fog parameters take one.
            let value = if a == 0x0b66 {
                words::<4>(memory, b)
            } else {
                words::<1>(memory, b).map(|[value]| [value, 0, 0, 0])
            };
            let Some(value) = value.map(|value| value.map(f32::from_bits)) else {
                return Ok(context.reject());
            };
            gl!(host, c"glFogfv", (u32, *const f32), a, value.as_ptr());
        }
        Frustum => {
            let Some([e, f]) = words(memory, stack) else {
                return Ok(context.reject());
            };
            let [a, b, c, d, e, f] = [a, b, c, d, e, f].map(f32::from_bits);
            if cfg!(target_os = "macos") {
                gl!(
                    host,
                    c"glFrustum",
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
                    c"glFrustumf",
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
        MultMatrix => {
            let Some(matrix) = words::<16>(memory, a).map(|matrix| matrix.map(f32::from_bits))
            else {
                return Ok(context.reject());
            };
            gl!(host, c"glMultMatrixf", (*const f32), matrix.as_ptr());
        }
        PopMatrix => gl!(host, c"glPopMatrix", ()),
        PushMatrix => gl!(host, c"glPushMatrix", ()),
        Rotate => gl!(
            host,
            c"glRotatef",
            (f32, f32, f32, f32),
            f32::from_bits(a),
            f32::from_bits(b),
            f32::from_bits(c),
            f32::from_bits(d)
        ),
        ShadeModel => gl!(host, c"glShadeModel", (u32), a),
        TextureEnvironment => gl!(host, c"glTexEnvf", (u32, u32, f32), a, b, f32::from_bits(c)),
        Scale | Translate => {
            let name = match operation {
                Scale => c"glScalef",
                _ => c"glTranslatef",
            };
            let apply: unsafe extern "C" fn(f32, f32, f32) = symbol(host, name)?;
            unsafe { apply(f32::from_bits(a), f32::from_bits(b), f32::from_bits(c)) };
        }
    }
    Ok(0)
}
