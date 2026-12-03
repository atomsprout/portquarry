use super::{symbol, words, Context, Host, Operation as Hook};
use pqcpu::mem::Memory;
use std::io;

#[derive(Clone, Copy)]
pub(super) enum Operation {
    AlphaFunc,
    ColorBytes,
    Fog,
    FogVector,
    Frustum,
    MultMatrix,
    PopMatrix,
    PushMatrix,
    Rotate,
    Scale,
    ShadeModel,
    TextureEnvironment,
    Translate,
}

pub(super) const HOOKS: &[(u32, Hook)] = &[
    (0x36a60004, Hook::Fixed(Operation::AlphaFunc)),
    (0x36a601e4, Hook::Fixed(Operation::ColorBytes)),
    (0x36a604ac, Hook::Fixed(Operation::Fog)),
    (0x36a604d0, Hook::Fixed(Operation::FogVector)),
    (0x36a60540, Hook::Fixed(Operation::Frustum)),
    (0x36a60b60, Hook::Fixed(Operation::MultMatrix)),
    (0x36a60d3c, Hook::Fixed(Operation::PopMatrix)),
    (0x36a60d54, Hook::Fixed(Operation::PushMatrix)),
    (0x36a60da8, Hook::Fixed(Operation::Rotate)),
    (0x36a60e20, Hook::Fixed(Operation::Scale)),
    (0x36a60ea4, Hook::Fixed(Operation::ShadeModel)),
    (0x36a60f48, Hook::Fixed(Operation::TextureEnvironment)),
    (0x36a61178, Hook::Fixed(Operation::Translate)),
];

pub(super) fn call(
    context: &mut Context,
    host: &Host,
    operation: Operation,
    [a, b, c, d]: [u32; 4],
    stack: u32,
    memory: &Memory,
) -> io::Result<u32> {
    use Operation::*;
    if context.host_index != 0 {
        return Ok(context.reject());
    }
    match operation {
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
        Fog => gl!(host, c"glFogf", (u32, f32), a, f32::from_bits(b)),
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
