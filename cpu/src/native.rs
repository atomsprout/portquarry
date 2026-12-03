//! Native equivalents of a few guest routines.
//!
//! The original software compositor spends most of a frame in short pixel loops. When the
//! host has registered the entry address of one of them, the interpreter runs the same
//! arithmetic here instead of decoding the loop instruction by instruction. Every routine
//! is a transcription of the guest code and is checked against it with random inputs.
//!
//! Some of them stand for a whole guest function and return to its caller. Others stand for
//! one loop in the middle of a function: they leave every register and flag as the loop
//! would and continue at the instruction after it.

use crate::cpu::Cpu;
use crate::mem::{Fault, CODE, PAGE_SHIFT, PROT_R, PROT_W, WATCH};
use std::ops::Range;

pub const SPAN_NEAREST: u32 = 1;
pub const SPAN_BILINEAR_OPAQUE: u32 = 2;
pub const SPAN_SOURCE_OVER: u32 = 3;
pub const SPAN_NEAREST_OPAQUE: u32 = 4;
pub const SPAN_BILINEAR: u32 = 5;
pub const EDGE_SETUP: u32 = 6;
pub const EDGE_STEP: u32 = 7;
pub const SPAN_OFFSET: u32 = 8;
pub const SPAN_FILL: u32 = 9;
pub const TEXTURE_SPAN: u32 = 10;
pub const ROW_SETUP: u32 = 11;
pub const ROW_END: u32 = 12;
pub const MODULATE: u32 = 13;
pub const GRAY_BILINEAR: u32 = 14;
pub const SYSTEM_SOUND_SILENT: u32 = 15;
pub const SYSTEM_SOUND_UNAVAILABLE: u32 = 16;
pub const SYSTEM_SOUND_CREATE_UNAVAILABLE: u32 = 17;
pub const BITMAP_ARGB: u32 = 18;
pub const BITMAP_RGB: u32 = 19;
pub const IMAGE_CHANNELS: u32 = 20;
pub const BITMAP_SOURCE_OVER: u32 = 21;
pub const GUEST_MEMMOVE: u32 = 25;
pub const GUEST_MEMCMP: u32 = 26;
#[cfg(target_os = "android")]
pub const TILED_SOURCE_OVER: u32 = 24;
pub const BITMAP_RECTANGLE_FILL: u32 = 22;
#[cfg(target_os = "android")]
pub const BITMAP_GRAY: u32 = 23;
#[cfg(target_os = "android")]
pub const LAST: u32 = TILED_SOURCE_OVER;
#[cfg(not(target_os = "android"))]
pub const LAST: u32 = BITMAP_RECTANGLE_FILL;

/// Where the guest goes on after a native routine.
pub enum Next {
    /// To the caller, as the routine's own `pop {..., pc}` would.
    Return,
    /// To this address in the same function.
    Continue(u32),
}

/// The callers verify the iPhone3,1 10A403 shared cache before installing these.
pub fn install_guest_libc(cpu: &mut Cpu) {
    let routines = [
        (0x362f_11c6, GUEST_MEMMOVE, [0x80, 0xb5, 0x6f, 0x46, 0x43, 0x1a, 0x00, 0xf0, 0x4f, 0x81, 0x84, 0x46]),
        (0x362d_614c, GUEST_MEMCMP, [0x80, 0xb5, 0x6f, 0x46, 0x40, 0xea, 0x01, 0x0c, 0x1c, 0xf0, 0x03, 0x0f]),
    ];
    for (entry, native, expected) in routines {
        let flags = cpu.mem.entry((entry >> PAGE_SHIFT) as usize);
        let mut bytes = [0; 12];
        if flags & (crate::mem::PROT_X | PROT_W | WATCH) == crate::mem::PROT_X
            && cpu.mem.read_raw(entry, &mut bytes) && bytes == expected
        {
            cpu.natives.insert(entry, native);
            cpu.mark(entry);
        }
    }
}

/// Runs routine `id` with the guest's registers as arguments. Returns `None` when it could not
/// complete, in which case the guest code runs as usual: the span routines only write their
/// output span, so starting over is harmless, and the loops check their memory before they
/// change anything.
pub fn call(cpu: &mut Cpu, id: u32) -> Option<Next> {
    let done = match id {
        SPAN_NEAREST => span_sampler(cpu, Sampler::Nearest(0)),
        SPAN_NEAREST_OPAQUE => span_sampler(cpu, Sampler::Nearest(0xff00_0000)),
        SPAN_BILINEAR_OPAQUE => span_sampler(cpu, Sampler::Bilinear(true)),
        SPAN_BILINEAR => span_sampler(cpu, Sampler::Bilinear(false)),
        SPAN_SOURCE_OVER => span_source_over(cpu),
        EDGE_SETUP => return edge_setup(cpu).ok().flatten(),
        EDGE_STEP => return edge_step(cpu).ok().flatten(),
        SPAN_OFFSET => return span_offset(cpu).ok().flatten(),
        SPAN_FILL => return span_fill(cpu).ok().flatten(),
        TEXTURE_SPAN => return texture_span(cpu).ok().flatten(),
        ROW_SETUP => return row_setup(cpu).ok().flatten(),
        ROW_END => return row_end(cpu).ok().flatten(),
        MODULATE => return modulate(cpu).ok().flatten(),
        GRAY_BILINEAR => return gray_bilinear(cpu).ok().flatten(),
        #[cfg(not(target_os = "android"))]
        BITMAP_ARGB => return bitmap_draw::<false>(cpu).ok().flatten(),
        #[cfg(not(target_os = "android"))]
        BITMAP_RGB => return bitmap_draw::<true>(cpu).ok().flatten(),
        #[cfg(target_os = "android")]
        BITMAP_ARGB => return bitmap_draw::<ARGB_BYTES>(cpu).ok().flatten(),
        #[cfg(target_os = "android")]
        BITMAP_RGB => return bitmap_draw::<RGB_BYTES>(cpu).ok().flatten(),
        BITMAP_RECTANGLE_FILL => return crate::rectangle_fill::fill_rectangle(cpu).then_some(Next::Return),
        #[cfg(target_os = "android")]
        BITMAP_GRAY => return bitmap_draw::<GRAY_BYTES>(cpu).ok().flatten(),
        IMAGE_CHANNELS => return image_channels(cpu).ok().flatten(),
        #[cfg(target_os = "android")]
        TILED_SOURCE_OVER => return tiled_source_over(cpu).ok().flatten(),
        BITMAP_SOURCE_OVER => return bitmap_source_over(cpu).ok().flatten(),
        GUEST_MEMMOVE => return crate::guest_bytes::move_bytes(cpu).then_some(Next::Return),
        GUEST_MEMCMP => return crate::guest_bytes::compare_bytes(cpu).then_some(Next::Return),
        SYSTEM_SOUND_SILENT => {
            cpu.st.r[0] = 0;
            return Some(Next::Return);
        }
        SYSTEM_SOUND_UNAVAILABLE | SYSTEM_SOUND_CREATE_UNAVAILABLE => {
            if id == SYSTEM_SOUND_CREATE_UNAVAILABLE {
                let _ = cpu.mem.write32(cpu.st.r[1], 0);
            }
            cpu.st.r[0] = (-1500i32) as u32; // kAudioServicesSystemSoundUnspecifiedError
            return Some(Next::Return);
        }
        _ => return None,
    };
    done.ok().map(|_| Next::Return)
}

#[inline(always)]
fn clamp(value: i32, limit: i32) -> i32 {
    let low = if value <= 0 { 0 } else { value };
    if low >= limit {
        limit
    } else {
        low
    }
}

#[inline(always)]
fn even(word: u32) -> u32 {
    word & 0x00ff_00ff
}

/// The green byte with an opaque alpha above it, as the guest packs the odd bytes of a texel.
#[inline(always)]
fn odd_opaque(word: u32) -> u32 {
    (word >> 8 & 0xff) | 0x00ff_0000
}

/// The green and alpha bytes of a texel, packed like the even ones.
#[inline(always)]
fn odd(word: u32) -> u32 {
    word >> 8 & 0x00ff_00ff
}

#[inline(always)]
fn bitmap_scale(word: u32, factor: u32) -> u32 {
    let pair = |channels: u32| {
        let product = channels * factor;
        even((product + even(product >> 8) + 0x0001_0001) >> 8)
    };
    pair(even(word)) | pair(odd(word)) << 8
}

fn bitmap_range(start: i64, end: i64) -> Option<Range<u64>> {
    (0 <= start && start < end && end <= 1i64 << 32).then_some(start as u64..end as u64)
}

fn bitmap_access(cpu: &Cpu, range: &Range<u64>, access: usize) -> bool {
    let first = range.start >> PAGE_SHIFT;
    let last = (range.end - 1) >> PAGE_SHIFT;
    let mask = access | WATCH | if access & PROT_W != 0 { CODE } else { 0 };
    (first..=last).all(|page| cpu.mem.entry(page as usize) & mask == access)
}

fn bitmap_overlaps(a: &Range<u64>, b: &Range<u64>) -> bool {
    a.start < b.end && b.start < a.end
}

struct BitmapRows {
    address: u32,
    stride: u32,
}

impl BitmapRows {
    fn from_vimage(cpu: &mut Cpu, address: u32) -> Result<Self, Fault> {
        Ok(Self {
            address: cpu.mem.read32(address)?,
            stride: cpu.mem.read32(address.wrapping_add(12))?,
        })
    }

    fn range(&self, width: u32, height: u32) -> Option<Range<u64>> {
        if self.stride < width * 4 {
            return None;
        }
        let start = i64::from(self.address);
        let end = start + i64::from(height - 1) * i64::from(self.stride) + i64::from(width * 4);
        bitmap_range(start, end)
    }

    fn row(&self, y: u32) -> u32 {
        self.address + y * self.stride
    }

    fn pair_usable(&self, output: &Self, cpu: &Cpu, width: u32, height: u32, access: usize) -> bool {
        if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
            return false;
        }
        let (Some(input), Some(destination)) = (self.range(width, height), output.range(width, height))
        else {
            return false;
        };
        // Leave partially overlapping buffers to the guest's traversal order.
        let in_place = self.address == output.address && self.stride == output.stride;
        (in_place || !bitmap_overlaps(&input, &destination))
            && bitmap_access(cpu, &input, PROT_R)
            && bitmap_access(cpu, &destination, access)
    }
}

/// vImage replaces the selected ARGB8888 channels with constant bytes.
fn image_channels(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let [constant, input, output, channels] = std::array::from_fn(|index| cpu.st.r[index]);
    if channels > 0xf {
        return Ok(None);
    }
    let height = cpu.mem.read32(output.wrapping_add(4))?;
    let width = cpu.mem.read32(output.wrapping_add(8))?;
    if cpu.mem.read32(input.wrapping_add(4))? < height
        || cpu.mem.read32(input.wrapping_add(8))? < width
    {
        return Ok(None);
    }
    let input = BitmapRows::from_vimage(cpu, input)?;
    let output = BitmapRows::from_vimage(cpu, output)?;
    let keep = u32::from_le_bytes(std::array::from_fn(|index| {
        if channels & (8 >> index) == 0 {
            0xff
        } else {
            0
        }
    }));
    let replacement = cpu.mem.read32(constant)? & !keep;
    if !input.pair_usable(&output, cpu, width, height, PROT_W) {
        return Ok(None);
    }
    for y in 0..height {
        let source = input.row(y);
        let destination = output.row(y);
        for offset in (0..width * 4).step_by(4) {
            let pixel = cpu.mem.read32(source + offset)?;
            cpu.mem.write32(destination + offset, (pixel & keep) | replacement)?;
        }
    }
    cpu.st.r[0] = 0;
    Ok(Some(Next::Return))
}

/// CoreGraphics composites a premultiplied ARGB bitmap over another bitmap.
fn bitmap_source_over(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let [input, input_stride, output, output_stride] = std::array::from_fn(|index| cpu.st.r[index]);
    let input = BitmapRows {
        address: input,
        stride: input_stride,
    };
    let output = BitmapRows {
        address: output,
        stride: output_stride,
    };
    let sp = cpu.st.r[13];
    let width = cpu.mem.read32(sp)?;
    let height = cpu.mem.read32(sp.wrapping_add(4))?;
    let force_opaque = if cpu.mem.read32(sp.wrapping_add(8))? == 0 {
        0xff00_0000
    } else {
        0
    };
    if !input.pair_usable(&output, cpu, width, height, PROT_R | PROT_W) {
        return Ok(None);
    }
    for y in 0..height {
        let source = input.row(y);
        let destination = output.row(y);
        for start in (0..width).step_by(4) {
            let mut pixels = [0; 4];
            let pixels = &mut pixels[..(width - start).min(4) as usize];
            for (index, pixel) in pixels.iter_mut().enumerate() {
                *pixel = cpu.mem.read32(source + (start + index as u32) * 4)?;
            }
            // The guest skips wholly transparent groups of four and transparent tail pixels.
            if pixels.len() == 4 && pixels.iter().all(|pixel| pixel >> 24 == 0) {
                continue;
            }
            let grouped = pixels.len() == 4;
            for (index, &pixel) in pixels.iter().enumerate() {
                let alpha = pixel >> 24;
                if !grouped && alpha == 0 {
                    continue;
                }
                let address = destination + (start + index as u32) * 4;
                let blended = if alpha == 255 {
                    pixel
                } else {
                    pixel.wrapping_add(bitmap_scale(cpu.mem.read32(address)?, 255 - alpha))
                };
                cpu.mem.write32(address, blended | force_opaque)?;
            }
        }
    }
    Ok(Some(Next::Return))
}

/// The tiled premultiplied-ARGB source-over compositor in CoreGraphics 10A403.
#[cfg(target_os = "android")]
fn tiled_source_over(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    use crate::mem::FLAG_MASK;

    let [width, height, destination, pitch] = std::array::from_fn(|index| cpu.st.r[index]);
    let sp = cpu.st.r[13];
    let Some(stack) = bitmap_range(i64::from(sp) - 0x44, i64::from(sp) + 0x18) else {
        return Ok(None);
    };
    if !sp.is_multiple_of(4)
        || !destination.is_multiple_of(4)
        || !(1..=4096).contains(&width)
        || !(1..=4096).contains(&height)
        || !(width..=16384).contains(&pitch)
        || !bitmap_access(cpu, &stack, PROT_R | PROT_W)
    {
        return Ok(None);
    }
    let tile_width = cpu.mem.read32(sp)?;
    let tile_height = cpu.mem.read32(sp + 4)?;
    let source = cpu.mem.read32(sp + 8)?;
    let tile_pitch = cpu.mem.read32(sp + 12)?;
    let offset_x = cpu.mem.read32(sp + 16)?;
    let offset_y = cpu.mem.read32(sp + 20)?;
    if !source.is_multiple_of(4)
        || !(1..=4096).contains(&tile_width)
        || !(1..=4096).contains(&tile_height)
        || !(tile_width..=16384).contains(&tile_pitch)
        || offset_x >= tile_width
        || offset_y >= tile_height
    {
        return Ok(None);
    }
    let bounds = |base: u32, pitch: u32, rows: u32, columns: u32| {
        let bytes = (i64::from(rows - 1) * i64::from(pitch) + i64::from(columns)) * 4;
        (bytes <= 16 * 1024 * 1024)
            .then(|| bitmap_range(i64::from(base), i64::from(base) + bytes))
            .flatten()
    };
    let (Some(input), Some(output)) = (
        bounds(source, tile_pitch, tile_height, tile_width),
        bounds(destination, pitch, height, width),
    ) else {
        return Ok(None);
    };
    if !bitmap_access(cpu, &input, PROT_R)
        || !bitmap_access(cpu, &output, PROT_R | PROT_W)
        || bitmap_overlaps(&input, &output)
        || bitmap_overlaps(&input, &stack)
        || bitmap_overlaps(&output, &stack)
    {
        return Ok(None);
    }
    // Distinct guest page addresses can still map the same host backing through map_ptr.
    let page_indices = |bytes: &Range<u64>| {
        ((bytes.start >> PAGE_SHIFT) as usize)..=(((bytes.end - 1) >> PAGE_SHIFT) as usize)
    };
    let backing = |page| cpu.mem.entry(page) & !FLAG_MASK;
    let stack_pages: Vec<usize> = page_indices(&stack).map(backing).collect();
    let mut source_pages: Vec<usize> = page_indices(&input).map(backing).collect();
    if source_pages.iter().any(|page| stack_pages.contains(page)) {
        return Ok(None);
    }
    source_pages.sort_unstable();
    if page_indices(&output)
        .map(backing)
        .any(|page| stack_pages.contains(&page) || source_pages.binary_search(&page).is_ok())
    {
        return Ok(None);
    }

    let blend = |cpu: &mut Cpu, target, color: u32| -> Result<(), Fault> {
        let alpha = color >> 24;
        let pixel = if alpha == 255 {
            color
        } else {
            color.wrapping_add(bitmap_scale(cpu.mem.read32(target)?, 255 - alpha))
        };
        cpu.mem.write32(target, pixel)
    };
    let mut offset_y = offset_y;
    let mut final_x = offset_x;
    for row in 0..height {
        let source = source + offset_y * tile_pitch * 4;
        let output = destination + row * pitch * 4;
        let mut x = offset_x;
        let next_x = |x| if x + 1 == tile_width { 0 } else { x + 1 };
        for column in (0..width & !1).step_by(2) {
            let first = cpu.mem.read32(source + x * 4)?;
            x = next_x(x);
            let second = cpu.mem.read32(source + x * 4)?;
            x = next_x(x);
            if (first | second) >> 24 != 0 {
                blend(cpu, output + column * 4, first)?;
                blend(cpu, output + (column + 1) * 4, second)?;
            }
        }
        if width & 1 != 0 {
            let last = cpu.mem.read32(source + x * 4)?;
            if last >> 24 != 0 {
                blend(cpu, output + (width - 1) * 4, last)?;
            }
            x = next_x(x);
        }
        final_x = x;
        offset_y = if offset_y + 1 == tile_height {
            0
        } else {
            offset_y + 1
        };
    }
    cpu.st.r[0] = tile_height;
    cpu.st.r[1] = 0;
    cpu.st.r[2] = destination.wrapping_add(height * pitch * 4);
    cpu.st.r[12] = final_x;
    (cpu.st.n, cpu.st.z, cpu.st.c, cpu.st.v) = (false, true, true, false);
    Ok(Some(Next::Return))
}

// Shared lookup tables in the iPhone3,1 10A403 CoreGraphics text segment.
const BITMAP_MASKS: u32 = 0x32dc_45f0;
const BITMAP_VERTICAL_WEIGHTS: u32 = 0x32dc_4630;

#[derive(Clone, Copy)]
struct BitmapSample {
    offset: i64,
    neighbor: i64,
    shift: u32,
    mask: u32,
}

impl BitmapSample {
    fn new(cpu: &mut Cpu, offset: i64, step: i64, weight: u32) -> Result<Self, Fault> {
        let shift = weight & 7;
        let neighbor = if shift == 0 {
            0
        } else if weight & 8 == 0 {
            step
        } else {
            -step
        };
        let mask = if shift == 0 {
            0
        } else {
            cpu.mem.read32(BITMAP_MASKS + shift * 4)?
        };
        Ok(Self {
            offset,
            neighbor,
            shift,
            mask,
        })
    }

    #[inline(always)]
    fn mix(self, base: u32, next: u32) -> u32 {
        base.wrapping_add((next & self.mask) >> self.shift)
            .wrapping_sub((base & self.mask) >> self.shift)
    }
}

fn bitmap_extents(samples: &[BitmapSample]) -> (i64, i64) {
    samples
        .iter()
        .fold((i64::MAX, i64::MIN), |(min, max), sample| {
            (
                min.min(sample.offset + sample.neighbor.min(0)),
                max.max(sample.offset + sample.neighbor.max(0)),
            )
        })
}

#[cfg(target_os = "android")]
const ARGB_BYTES: u8 = 4;
#[cfg(target_os = "android")]
const RGB_BYTES: u8 = 3;
#[cfg(target_os = "android")]
const GRAY_BYTES: u8 = 1;

#[inline(always)]
fn bitmap_pixel<
    #[cfg(target_os = "android")] const PIXEL_BYTES: u8,
    #[cfg(not(target_os = "android"))] const RGB: bool,
>(
    cpu: &mut Cpu,
    address: i64,
) -> Result<u32, Fault> {
    let address = address as u32;
    #[cfg(target_os = "android")]
    if PIXEL_BYTES == GRAY_BYTES {
        return Ok(u32::from(cpu.mem.read8(address)?));
    }
    #[cfg(target_os = "android")]
    let rgb = PIXEL_BYTES == RGB_BYTES;
    #[cfg(not(target_os = "android"))]
    let rgb = RGB;
    if rgb {
        let r = cpu.mem.read8(address)?;
        let g = cpu.mem.read8(address + 1)?;
        let b = cpu.mem.read8(address + 2)?;
        Ok(u32::from_be_bytes([r, g, b, 0]))
    } else {
        cpu.mem.read32(address)
    }
}

/// CoreGraphics has clipped the destination and prepared the horizontal sample offsets.
/// The RGB, ARGB and grayscale routines use the same geometry and opacity arithmetic.
fn bitmap_draw<
    #[cfg(target_os = "android")] const PIXEL_BYTES: u8,
    #[cfg(not(target_os = "android"))] const RGB: bool,
>(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    #[cfg(target_os = "android")]
    let (rgb, gray) = (PIXEL_BYTES == RGB_BYTES, PIXEL_BYTES == GRAY_BYTES);
    #[cfg(not(target_os = "android"))]
    let (rgb, gray) = (RGB, false);
    let [image, draw, x, y] = std::array::from_fn(|index| cpu.st.r[index]);
    let sp = cpu.st.r[13];
    if gray
        && (image.checked_add(0x67).is_none()
            || draw.checked_add(0x47).is_none()
            || !sp.is_multiple_of(4))
    {
        return Ok(None);
    }
    let width = cpu.mem.read32(sp)?;
    let height = cpu.mem.read32(sp.wrapping_add(4))?;
    if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
        return Ok(None);
    }

    let filtered = cpu.mem.read32(image.wrapping_add(0x64))? != 0;
    let copy = cpu.mem.read32(draw)? == 1;
    let opacity = u32::from(cpu.mem.read8(draw.wrapping_add(8))?);
    let output = cpu.mem.read32(draw.wrapping_add(0xc))?;
    let pitch = cpu.mem.read32(draw.wrapping_add(0x10))?;
    let y_origin = cpu.mem.read32(draw.wrapping_add(0x18))?;
    let y_shift = cpu.mem.read32(draw.wrapping_add(0x20))?;
    let y_step = cpu.mem.read32(draw.wrapping_add(0x28))?;
    let stride = i64::from(cpu.mem.read32(draw.wrapping_add(0x40))? as i32);
    let columns = cpu.mem.read32(draw.wrapping_add(0x44))?;
    let input = cpu.mem.read32(image.wrapping_add(0x1c))?;
    let alpha = if (rgb || gray) || cpu.mem.read32(image.wrapping_add(0x20))? == 0 {
        0xff00_0000
    } else {
        0
    };
    if y_shift > 31 || pitch < width || pitch > 16384 {
        return Ok(None);
    }

    let first_y = i64::from(y_origin.wrapping_add(y.wrapping_mul(y_step)) as i32);
    let y_step = i64::from(y_step as i32);
    let last_y = first_y + i64::from(height - 1) * y_step;
    if i32::try_from(last_y).is_err() {
        return Ok(None);
    }
    let (y_min, y_max, x_step) = if filtered {
        (
            cpu.mem.read32(draw.wrapping_add(0x30))? as i32,
            cpu.mem.read32(draw.wrapping_add(0x38))? as i32,
            i64::from(cpu.mem.read32(draw.wrapping_add(0x3c))? as i32),
        )
    } else {
        (0, 0, 0)
    };
    let mut rows = Vec::with_capacity(height as usize);
    for row in 0..height {
        let v = (first_y + i64::from(row) * y_step) as i32;
        let weight = if filtered && (v.wrapping_sub(y_min) | y_max.wrapping_sub(v)) >= 0 {
            let fraction = if y_shift < 4 {
                0
            } else {
                (v as u32 >> (y_shift - 4)) & 15
            };
            u32::from(cpu.mem.read8(BITMAP_VERTICAL_WEIGHTS + fraction)?)
        } else {
            0
        };
        rows.push(BitmapSample::new(
            cpu,
            i64::from(v >> y_shift) * stride,
            stride,
            weight,
        )?);
    }
    let column_start = i64::from(columns) + i64::from(x as i32) * 4;
    let Some(column_range) = bitmap_range(column_start, column_start + i64::from(width) * 4) else {
        return Ok(None);
    };
    if !bitmap_access(cpu, &column_range, PROT_R) {
        return Ok(None);
    }
    let mut samples = Vec::with_capacity(width as usize);
    for index in 0..width {
        let column = cpu.mem.read32(column_start as u32 + index * 4)?;
        let weight = if filtered { column & 15 } else { 0 };
        samples.push(BitmapSample::new(
            cpu,
            i64::from(column as i32 >> 4),
            x_step,
            weight,
        )?);
    }

    let (top, bottom) = bitmap_extents(&rows);
    let (left, right) = bitmap_extents(&samples);
    let input_start = i64::from(input) + top + left;
    let input_end = i64::from(input) + bottom + right + if gray { 1 } else if rgb { 3 } else { 4 };
    let output_end =
        i64::from(output) + (i64::from(height - 1) * i64::from(pitch) + i64::from(width)) * 4;
    let (Some(input_range), Some(output_range), Some(stack)) = (
        bitmap_range(input_start, input_end),
        bitmap_range(i64::from(output), output_end),
        bitmap_range(
            i64::from(sp) - if rgb { 0x88 } else { 0x7c },
            i64::from(sp) + 8,
        ),
    ) else {
        return Ok(None);
    };
    // Decline before changing pixels if the operation can fault or if arguments alias output.
    if !bitmap_access(cpu, &input_range, PROT_R)
        || !bitmap_access(cpu, &output_range, PROT_R | PROT_W)
        || (gray && !bitmap_access(cpu, &stack, PROT_R | PROT_W))
        || [&input_range, &column_range, &stack]
            .into_iter()
            .any(|range| bitmap_overlaps(range, &output_range))
        || bitmap_overlaps(&input_range, &stack)
        || bitmap_overlaps(&column_range, &stack)
        || [
            u64::from(image)..u64::from(image) + 0x68,
            u64::from(draw)..u64::from(draw) + 0x48,
        ]
        .iter()
        .any(|range| bitmap_overlaps(range, &output_range) || bitmap_overlaps(range, &stack))
    {
        return Ok(None);
    }

    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    if PIXEL_BYTES == ARGB_BYTES
        && !filtered
        && !copy
        && alpha == 0
        && argb_linear_over::draw(
            cpu, &input_range, &output_range, &rows, &samples, pitch, opacity,
        )
    {
        return Ok(Some(Next::Return));
    }

    for (index, row) in rows.into_iter().enumerate() {
        let source = i64::from(input) + row.offset;
        let mut target = output + index as u32 * pitch * 4;
        for &column in &samples {
            #[cfg(target_os = "android")]
            let read = bitmap_pixel::<PIXEL_BYTES>;
            #[cfg(not(target_os = "android"))]
            let read = bitmap_pixel::<RGB>;
            let sample = |cpu: &mut Cpu, address| {
                let base = read(cpu, address)?;
                if row.shift == 0 {
                    Ok(base)
                } else {
                    Ok(row.mix(base, read(cpu, address + row.neighbor)?))
                }
            };
            let address = source + column.offset;
            let mut pixel = sample(cpu, address)?;
            if column.shift != 0 {
                pixel = column.mix(pixel, sample(cpu, address + column.neighbor)?);
            }
            #[cfg(target_os = "android")]
            if gray {
                pixel = pixel | pixel << 8 | pixel << 16;
            }
            if rgb {
                pixel >>= 8;
            }
            pixel |= alpha;
            if opacity != 255 {
                pixel = pixel.wrapping_sub(bitmap_scale(pixel, 255 - opacity));
            }
            let pixel_alpha = pixel >> 24;
            if copy || pixel_alpha == 255 {
                cpu.mem.write32(target, pixel)?;
            } else if pixel_alpha != 0 {
                let below = cpu.mem.read32(target)?;
                cpu.mem.write32(
                    target,
                    pixel.wrapping_add(bitmap_scale(below, 255 - pixel_alpha)),
                )?;
            }
            target = target.wrapping_add(4);
        }
    }
    Ok(Some(Next::Return))
}

#[cfg(all(target_arch = "aarch64", any(target_os = "android", test)))]
mod argb_linear_over {
    use super::{bitmap_scale, BitmapSample, Cpu, Range};
    use crate::mem::{FLAG_MASK, PAGE_SHIFT, PAGE_SIZE};
    use core::arch::aarch64::*;

    pub(super) fn draw(
        cpu: &mut Cpu,
        input: &Range<u64>,
        output: &Range<u64>,
        rows: &[BitmapSample],
        columns: &[BitmapSample],
        pitch: u32,
        opacity: u32,
    ) -> bool {
        let row_bytes = columns.len() as i64 * 4;
        let size = rows.len() as u64 * row_bytes as u64;
        if size < 16_384
            || columns.len() != pitch as usize
            || input.end - input.start != size
            || output.end - output.start != size
            || (input.start | output.start) & 3 != 0
            || !(1..255).contains(&opacity)
            || cpu.side
            || !cpu.link.is_null()
            || cpu.mem.write_log.is_some()
        {
            return false;
        }
        let linear = |samples: &[BitmapSample], step: i64| {
            samples.iter().enumerate().all(|(index, sample)| {
                sample.shift == 0 && sample.offset == samples[0].offset + index as i64 * step
            })
        };
        if !linear(columns, 4) || !linear(rows, row_bytes) {
            return false;
        }
        // The caller verified protections and non-overlapping guest ranges. Owned
        // pages cannot alias distinct owned pages. Shared and borrowed mappings
        // keep the original path, and each raw operation stays inside one page.
        let owned = |range: &Range<u64>| {
            ((range.start >> PAGE_SHIFT)..=((range.end - 1) >> PAGE_SHIFT)).all(|page| {
                cpu.mem.host_page((page << PAGE_SHIFT) as u32).is_some_and(|(_, owned)| owned)
            })
        };
        if !owned(input) || !owned(output) {
            return false;
        }
        let offset_mask = FLAG_MASK as u64;
        let mut consumed = 0;
        while consumed < size {
            let source = input.start + consumed;
            let destination = output.start + consumed;
            let source_offset = source & offset_mask;
            let destination_offset = destination & offset_mask;
            let bytes = (size - consumed)
                .min(u64::from(PAGE_SIZE) - source_offset.max(destination_offset));
            let page = |address| cpu.mem.entry((address >> PAGE_SHIFT) as usize) & !FLAG_MASK;
            let source = (page(source) + source_offset as usize) as *const u8;
            let destination = (page(destination) + destination_offset as usize) as *mut u8;
            // Both 4-byte-aligned regions fit in their validated owned guest pages.
            unsafe { blend(source, destination, bytes as usize, opacity) };
            consumed += bytes;
        }
        true
    }

    #[inline(always)]
    unsafe fn blend(source: *const u8, destination: *mut u8, bytes: usize, opacity: u32) {
        let alpha_lanes = vld1q_u8([3, 3, 3, 3, 7, 7, 7, 7, 11, 11, 11, 11, 15, 15, 15, 15].as_ptr());
        let inverse_opacity = vdupq_n_u8((255 - opacity) as u8);
        let zero = vdupq_n_u32(0);
        let ones = vdupq_n_u16(1);
        let scale = |value, factor| {
            let low = vmull_u8(vget_low_u8(value), vget_low_u8(factor));
            let high = vmull_high_u8(value, factor);
            let round_down = |p| vaddq_u16(vaddq_u16(p, vshrq_n_u16::<8>(p)), ones);
            vshrn_high_n_u16::<8>(vshrn_n_u16::<8>(round_down(low)), round_down(high))
        };
        let vector_bytes = bytes & !15;
        for offset in (0..vector_bytes).step_by(16) {
            let src = vld1q_u8(source.add(offset));
            let src_words = vreinterpretq_u32_u8(src);
            let source_alpha = vshrq_n_u32::<24>(src_words);
            if vmaxvq_u32(source_alpha) == 0 {
                continue;
            }
            // For nonzero opacity the original rounded-up source scale keeps a
            // nonzero alpha nonzero. Transparent lanes must retain the full dst
            // word even if the otherwise transparent source has nonzero colors.
            let source_scale = vreinterpretq_u32_u8(scale(src, inverse_opacity));
            let pixel = vsubq_u32(src_words, source_scale);
            let pixel_alpha = vqtbl1q_u8(vreinterpretq_u8_u32(pixel), alpha_lanes);
            let dst = vld1q_u8(destination.add(offset));
            let below = vreinterpretq_u32_u8(scale(dst, vmvnq_u8(pixel_alpha)));
            let over = vaddq_u32(pixel, below);
            let kept = vbslq_u32(vceqq_u32(source_alpha, zero), vreinterpretq_u32_u8(dst), over);
            vst1q_u8(destination.add(offset), vreinterpretq_u8_u32(kept));
        }
        for offset in (vector_bytes..bytes).step_by(4) {
            let pixel = u32::from_le(source.add(offset).cast::<u32>().read_unaligned());
            let pixel = pixel.wrapping_sub(bitmap_scale(pixel, 255 - opacity));
            let alpha = pixel >> 24;
            if alpha != 0 {
                let target = destination.add(offset).cast::<u32>();
                let below = u32::from_le(target.read_unaligned());
                target.write_unaligned(pixel.wrapping_add(bitmap_scale(below, 255 - alpha)).to_le());
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Texture {
    base: u32,
    stride: u32,
    max_x: i32,
    max_y: i32,
    u: i32,
    du: i32,
    v: i32,
    dv: i32,
}

/// The four samplers the guest has for 32-bit textures.
#[derive(Clone, Copy)]
enum Sampler {
    /// One texel per pixel; the value is OR-ed into every texel: zero, or the opaque byte for
    /// sources without alpha.
    Nearest(u32),
    /// Four texels blended by the fractions of the coordinates. One routine takes the texels'
    /// alpha as opaque, the other blends it like a colour.
    Bilinear(bool),
}

impl Sampler {
    /// The sampler whose guest code starts at `address`.
    fn at(address: u32) -> Option<Sampler> {
        match address & !1 {
            0x314b_972c => Some(Sampler::Nearest(0)),
            0x314b_9f9c => Some(Sampler::Nearest(0xff00_0000)),
            0x314b_a13c => Some(Sampler::Bilinear(true)),
            0x314b_98c4 => Some(Sampler::Bilinear(false)),
            _ => None,
        }
    }

    /// Hands `count` pixels to `put`, in order.
    #[inline(always)]
    fn run(self, cpu: &mut Cpu, texture: Texture, count: u32, put: impl FnMut(&mut Cpu, u32, u32) -> Result<(), Fault>) -> Result<(), Fault> {
        match self {
            Sampler::Nearest(alpha) => nearest(cpu, texture, count, alpha, put),
            Sampler::Bilinear(opaque) => bilinear(cpu, texture, count, opaque, put),
        }
    }
}

/// The image a sampler's state points to, and the coordinates the state holds in 16.16 fixed point.
fn texture(cpu: &mut Cpu, state: u32) -> Result<Texture, Fault> {
    let image = cpu.mem.read32(state)?;
    let mut texture = image_of(cpu, image)?;
    texture.u = cpu.mem.read32(state.wrapping_add(0x20))? as i32;
    texture.du = cpu.mem.read32(state.wrapping_add(0x24))? as i32;
    texture.v = cpu.mem.read32(state.wrapping_add(0x28))? as i32;
    texture.dv = cpu.mem.read32(state.wrapping_add(0x2c))? as i32;
    Ok(texture)
}

fn image_of(cpu: &mut Cpu, image: u32) -> Result<Texture, Fault> {
    Ok(Texture {
        base: cpu.mem.read32(image)?,
        stride: cpu.mem.read32(image.wrapping_add(4))?,
        max_x: cpu.mem.read32(image.wrapping_add(0x10))? as i32,
        max_y: cpu.mem.read32(image.wrapping_add(0x14))? as i32,
        u: 0,
        du: 0,
        v: 0,
        dv: 0,
    })
}

impl Texture {
    #[inline(always)]
    fn texel(&self, cpu: &mut Cpu, row: u32, x: i32) -> Result<u32, Fault> {
        cpu.mem.read32(self.base.wrapping_add(row).wrapping_add(((x >> 16) as u32) << 2))
    }

    #[inline(always)]
    fn row(&self, y: i32) -> u32 {
        ((y >> 16) as u32).wrapping_mul(self.stride)
    }
}

/// `span(state, count, output)`: a sampler writing straight to its output span.
fn span_sampler(cpu: &mut Cpu, sampler: Sampler) -> Result<(), Fault> {
    let (state, count, output) = (cpu.st.r[0], cpu.st.r[1], cpu.st.r[2]);
    if count == 0 {
        return Ok(());
    }
    let texture = texture(cpu, state)?;
    sampler.run(cpu, texture, count, |cpu, index, pixel| cpu.mem.write32(output.wrapping_add(index << 2), pixel))
}

#[inline(always)]
fn nearest(cpu: &mut Cpu, mut t: Texture, count: u32, alpha: u32, mut put: impl FnMut(&mut Cpu, u32, u32) -> Result<(), Fault>) -> Result<(), Fault> {
    for index in 0..count {
        let row = t.row(clamp(t.v, t.max_y));
        let texel = t.texel(cpu, row, clamp(t.u, t.max_x))?;
        put(cpu, index, texel | alpha)?;
        t.u = t.u.wrapping_add(t.du);
        t.v = t.v.wrapping_add(t.dv);
    }
    Ok(())
}

#[inline(always)]
fn bilinear(cpu: &mut Cpu, t: Texture, count: u32, opaque: bool, mut put: impl FnMut(&mut Cpu, u32, u32) -> Result<(), Fault>) -> Result<(), Fault> {
    let odd_of = if opaque { odd_opaque } else { odd };
    let mut u = t.u.wrapping_sub(0x8000);
    let mut v = t.v.wrapping_sub(0x8000);
    for index in 0..count {
        let y0 = clamp(v, t.max_y);
        let y1 = clamp(v.wrapping_add(0x10000), t.max_y);
        let x0 = clamp(u, t.max_x);
        let x1 = clamp(u.wrapping_add(0x10000), t.max_x);
        let (row0, row1) = (t.row(y0), t.row(y1));
        let p01 = t.texel(cpu, row0, x1)?;
        let p11 = t.texel(cpu, row1, x1)?;
        let p10 = t.texel(cpu, row1, x0)?;
        let p00 = t.texel(cpu, row0, x0)?;
        let fy = (y0 as u32) >> 8 & 0xff;
        let fx = (x0 as u32) >> 8 & 0xff;
        // Each step is `a + ((b - a) * fraction >> 8)` on two packed channels, without carries
        // being kept apart; the guest masks afterwards, and so does this.
        let lerp = |a: u32, b: u32, f: u32| a.wrapping_add(b.wrapping_sub(a).wrapping_mul(f) >> 8);
        let even_right = even(lerp(even(p01), even(p11), fy));
        let even_left = even(lerp(even(p00), even(p10), fy));
        let odd_left = even(lerp(odd_of(p00), odd_of(p10), fy));
        let odd_right = even(lerp(odd_of(p01), odd_of(p11), fy));
        let low = even(lerp(even_left, even_right, fx));
        let high = (odd_right.wrapping_sub(odd_left).wrapping_mul(fx).wrapping_add(odd_left << 8)) & !0x00ff_00ff;
        put(cpu, index, low | high)?;
        u = u.wrapping_add(t.du);
        v = v.wrapping_add(t.dv);
    }
    Ok(())
}

/// Premultiplied source-over of one pixel.
#[inline(always)]
fn source_over(below: u32, above: u32) -> u32 {
    let keep = 0x100u32.wrapping_sub(above >> 24);
    let low = even(below).wrapping_mul(keep) >> 8 & 0x00ff_00ff;
    let high = (below >> 8 & 0x00ff_00ff).wrapping_mul(keep) & !0x00ff_00ff;
    above.wrapping_add(low | high)
}

/// `span(output, under, over, count)`: premultiplied source-over.
fn span_source_over(cpu: &mut Cpu) -> Result<(), Fault> {
    let (mut output, mut under, mut over, mut count) = (cpu.st.r[0], cpu.st.r[1], cpu.st.r[2], cpu.st.r[3]);
    let blend = source_over;
    // The guest handles two pixels at a time and reads both before it writes either.
    while count > 1 {
        let (above0, above1) = (cpu.mem.read32(over)?, cpu.mem.read32(over.wrapping_add(4))?);
        let (below0, below1) = (cpu.mem.read32(under)?, cpu.mem.read32(under.wrapping_add(4))?);
        cpu.mem.write32(output, blend(below0, above0))?;
        cpu.mem.write32(output.wrapping_add(4), blend(below1, above1))?;
        output = output.wrapping_add(8);
        under = under.wrapping_add(8);
        over = over.wrapping_add(8);
        count -= 2;
    }
    if count == 1 {
        let above = cpu.mem.read32(over)?;
        let below = cpu.mem.read32(under)?;
        cpu.mem.write32(output, blend(below, above))?;
    }
    Ok(())
}

// The polygon rasterizer keeps up to 32 interpolated values per edge and names the ones in use
// with a bit mask. Its loops walk the mask one bit at a time, also over the unused positions,
// and the compiler placed the scalar arithmetic in Advanced SIMD registers, so every operation
// works on two lanes of which only the lower one carries a value. The upper lanes are computed
// here as well, so the registers end up exactly as the guest code leaves them.

/// Number of times a loop of the form `do { ...; mask >>= 1 } while mask != 0` runs.
#[inline(always)]
fn mask_steps(mask: u32) -> u32 {
    (32 - mask.leading_zeros()).max(1)
}

/// Whether `count` words from `address` can be read and written. Probing the first and the last
/// word is enough for these arrays, which are shorter than a page.
fn writable(cpu: &mut Cpu, address: u32, count: u32) -> bool {
    let last = address.wrapping_add((count - 1) * 4);
    for probe in [address, last] {
        match cpu.mem.read32(probe) {
            Ok(value) if cpu.mem.write32(probe, value).is_ok() => {}
            _ => return false,
        }
    }
    true
}

#[inline(always)]
fn low(register: u64, word: u32) -> u64 {
    register & !0xffff_ffff | word as u64
}

/// Leaves the flags as `cmp` leaves them for equal operands, which is how these loops end.
fn flags_equal(cpu: &mut Cpu) {
    cpu.st.n = false;
    cpu.st.z = true;
    cpu.st.c = true;
    cpu.st.v = false;
}

/// The loop at 0x314b7762: for every value in use, the slope between two edge ends and the
/// value where the edge crosses the centre of the scanline.
///
/// r4 mask, r2 and r3 the two ends, lr the slopes, r0 the values; d0 holds the reciprocal of the
/// edge's height and d16 the distance to the scanline.
fn edge_setup(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let st = &cpu.st;
    let (mut mask, mut end, mut start, mut slopes, mut values) = (st.r[4], st.r[2], st.r[3], st.r[14], st.r[0]);
    let (d0, mut d1, mut d2, d16, mut d17) = (st.d[0], st.d[1], st.d[2], st.d[16], st.d[17]);
    let steps = mask_steps(mask);
    for array in [end, start, slopes, values] {
        if !writable(cpu, array, steps) {
            return Ok(None);
        }
    }
    loop {
        if mask & 1 != 0 {
            d1 = low(d1, cpu.mem.read32(start)?);
            d2 = low(d2, cpu.mem.read32(end)?);
            d17 = crate::simd::float_pair(d2, d1, |x, y| x - y);
            d1 = crate::simd::float_pair(d17, d0, |x, y| x * y);
            cpu.mem.write32(slopes, d1 as u32)?;
            d17 = crate::simd::float_pair(d1, d16, |x, y| x * y);
            d1 = low(d1, cpu.mem.read32(start)?);
            d1 = crate::simd::float_pair(d1, d17, |x, y| x + y);
            cpu.mem.write32(values, d1 as u32)?;
        }
        slopes = slopes.wrapping_add(4);
        values = values.wrapping_add(4);
        end = end.wrapping_add(4);
        start = start.wrapping_add(4);
        mask >>= 1;
        if mask == 0 {
            break;
        }
    }
    let st = &mut cpu.st;
    (st.r[4], st.r[5], st.r[9]) = (0, 0, 0);
    (st.r[2], st.r[3], st.r[14], st.r[0]) = (end, start, slopes, values);
    (st.d[1], st.d[2], st.d[17]) = (d1, d2, d17);
    flags_equal(cpu);
    Ok(Some(Next::Continue(0x314b_77ae)))
}

/// One pass of `values[i] += slopes[i]` over the values in use.
fn add_slopes(cpu: &mut Cpu, mut mask: u32, mut slopes: u32, mut values: u32, d0: &mut u64, d1: &mut u64) -> Result<(u32, u32), Fault> {
    loop {
        if mask & 1 != 0 {
            *d0 = low(*d0, cpu.mem.read32(slopes)?);
            *d1 = low(*d1, cpu.mem.read32(values)?);
            *d0 = crate::simd::float_pair(*d1, *d0, |x, y| x + y);
            cpu.mem.write32(values, *d0 as u32)?;
        }
        slopes = slopes.wrapping_add(4);
        values = values.wrapping_add(4);
        mask >>= 1;
        if mask == 0 {
            return Ok((slopes, values));
        }
    }
}

/// Whether every word of `count` words from `address` can be read (and written, when `write`):
/// probing the first and last word is enough for a span inside one surface.
fn span_usable(cpu: &mut Cpu, address: u32, count: u32, write: bool) -> bool {
    let last = address.wrapping_add((count - 1).wrapping_mul(4));
    for probe in [address, last] {
        match cpu.mem.read32(probe) {
            Ok(value) if !write || cpu.mem.write32(probe, value).is_ok() => {}
            _ => return false,
        }
    }
    true
}

/// `modulate(output, input, color, count)` at 0x314b5b30: every pixel of a span multiplied by a
/// premultiplied colour, channel by channel, as `(channel * (c + 1)) >> 8`. This is how the
/// compositor applies a layer's opacity, which animations such as the zoom between an app and
/// the Home screen change on every frame.
fn modulate(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let (mut output, mut input, color, count) = (cpu.st.r[0], cpu.st.r[1], cpu.st.r[2], cpu.st.r[3]);
    if count == 0 {
        return Ok(Some(Next::Return));
    }
    if !span_usable(cpu, input, count, false) || !span_usable(cpu, output, count, true) {
        return Ok(None);
    }
    for _ in 0..count {
        let pixel = cpu.mem.read32(input)?;
        cpu.mem.write32(output, tinted(pixel, color))?;
        input = input.wrapping_add(4);
        output = output.wrapping_add(4);
    }
    Ok(Some(Next::Return))
}

/// One pixel as `modulate` computes it: each channel times its channel of `color` plus one, over 256.
#[inline(always)]
fn tinted(pixel: u32, color: u32) -> u32 {
    let b = (pixel & 0xff).wrapping_mul(1 + (color & 0xff));
    let g = (pixel >> 8 & 0xff).wrapping_mul(1 + (color >> 8 & 0xff));
    let r = (pixel >> 16 & 0xff).wrapping_mul(1 + (color >> 16 & 0xff));
    let a = (pixel >> 24).wrapping_mul(1 + (color >> 24));
    (g & !0xff) | b >> 8 | (a << 16 & 0xff00_0000) | (r << 8 & 0xffff_0000)
}

/// `span(state, count, output)` at 0x314bc478: bilinear sampling of an 8-bit grey texture into
/// opaque 32-bit pixels, with the state laid out as for the other samplers. The arithmetic is
/// the guest's: two channels at a time in one word, products wrapping at 32 bits.
fn gray_bilinear(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let (state, count, output) = (cpu.st.r[0], cpu.st.r[1], cpu.st.r[2]);
    if count == 0 {
        return Ok(Some(Next::Return));
    }
    if !span_usable(cpu, output, count, true) {
        return Ok(None);
    }
    let t = texture(cpu, state)?;
    let clamp_to = |value: i32, limit: i32| if value <= 0 { 0 } else if value >= limit { limit } else { value };
    let uxtb16 = |value: u32| value & 0x00ff_00ff;
    let (mut x, mut y) = (t.u.wrapping_sub(0x8000), t.v.wrapping_sub(0x8000));
    let mut out = output;
    for _ in 0..count {
        let x0 = clamp_to(x, t.max_x);
        let y0 = clamp_to(y, t.max_y);
        let row0 = ((y0 >> 16) as u32).wrapping_mul(t.stride);
        let t00 = cpu.mem.read8(t.base.wrapping_add(row0).wrapping_add((x0 >> 16) as u32))? as u32;
        let y1 = clamp_to(y.wrapping_add(0x10000), t.max_y);
        let row1 = ((y1 >> 16) as u32).wrapping_mul(t.stride);
        let t01 = cpu.mem.read8(t.base.wrapping_add(row1).wrapping_add((x0 >> 16) as u32))? as u32;
        let fy = (y0 as u32) >> 8 & 0xff;
        let a = t00 | t00 << 16;
        let b = t01 | t01 << 16;
        let left = uxtb16(a.wrapping_add(b.wrapping_sub(a).wrapping_mul(fy) >> 8));
        let x1 = clamp_to(x.wrapping_add(0x10000), t.max_x);
        let t10 = cpu.mem.read8(t.base.wrapping_add(row0).wrapping_add((x1 >> 16) as u32))? as u32;
        let t11 = cpu.mem.read8(t.base.wrapping_add(row1).wrapping_add((x1 >> 16) as u32))? as u32;
        let c = t10 | t10 << 16;
        let d = t11 | t11 << 16;
        let right = uxtb16(c.wrapping_add(d.wrapping_sub(c).wrapping_mul(fy) >> 8));
        let fx = (x0 as u32) >> 8 & 0xff;
        let low = uxtb16(left.wrapping_add(right.wrapping_sub(left).wrapping_mul(fx) >> 8));
        let high_right = uxtb16((t10 | 0xff_0000).wrapping_add((t11 | 0xff_0000).wrapping_sub(t10 | 0xff_0000).wrapping_mul(fy) >> 8));
        let high_left = uxtb16((t00 | 0xff_0000).wrapping_add((t01 | 0xff_0000).wrapping_sub(t00 | 0xff_0000).wrapping_mul(fy) >> 8));
        let high = high_right.wrapping_sub(high_left).wrapping_mul(fx).wrapping_add(high_left << 8) & !0x00ff_00ff;
        cpu.mem.write32(out, low | high)?;
        out = out.wrapping_add(4);
        x = x.wrapping_add(t.du);
        y = y.wrapping_add(t.dv);
    }
    Ok(Some(Next::Return))
}

// floorf and ceilf of libsystem_m, which the rasterizer calls through stubs for every scanline.
// They work on the bits of the float; the lazy pointers of the stubs are bound in the cache.
const FLOORF_POINTER: u32 = 0x3979_6f84;
const FLOORF: u32 = 0x3665_0338;
const CEILF_POINTER: u32 = 0x3979_6f10;
const CEILF: u32 = 0x3664_e5e8;

/// The result of floorf (or ceilf) at 0x36650338 (0x3664e5e8), computed as their instructions do.
fn libm_round(x: u32, ceil: bool) -> u32 {
    let above_one = (x & 0x7fff_ffff).wrapping_sub(0x3f80_0000);
    if (above_one as i32) < 0 {
        // |x| < 1: zero with the sign of x, or one away from it.
        let sign = x & 0x8000_0000;
        return if ceil {
            if (x as i32) >= 0x80_0000 { 0x3f80_0000 } else { sign }
        } else if x >= 0x8080_0000 {
            sign | 0x3f80_0000
        } else {
            sign
        };
    }
    // Clear the fraction bits below the binary point, after adding them up when rounding away from zero.
    let amount = above_one >> 23;
    let fraction = if amount >= 32 { 0 } else { 0x007f_ffffu32 >> amount };
    let keep = if amount >= 32 { 0xffff_ffff } else { (0xff80_0000u32 as i32 >> amount) as u32 };
    let negative = (x as i32) < 0;
    let rounded = if negative != ceil { x.wrapping_add(fraction) } else { x };
    rounded & keep
}

#[inline(always)]
fn pair(word: u32) -> u64 {
    (word as u64) << 32 | word as u64
}

/// Sets the flags as `cmp a, b` does.
fn compare(cpu: &mut Cpu, a: u32, b: u32) {
    let (result, borrow) = a.overflowing_sub(b);
    let st = &mut cpu.st;
    (st.n, st.z, st.c, st.v) = ((result as i32) < 0, result == 0, !borrow, ((a ^ b) & (a ^ result)) >> 31 != 0);
}

fn set_fpscr_flags(cpu: &mut Cpu, flags: u32) {
    cpu.st.fpscr = (cpu.st.fpscr & 0x0fff_ffff) | flags << 28;
}

/// One scanline of the rasterizer at 0x314b7678, up to its call of the span routine at 0x314b7808.
///
/// The two edges of the polygon cross the scanline at the values in sp+0x250 and sp+0x2a0; d10
/// widens them by the pixel's extent. floorf and ceilf of the crossings, clamped to the layer
/// (from the state in sp+0x40), give the first and last pixel. The interpolated values are set up
/// for the first pixel (the loop at 0x314b7762) and the arguments of the span routine are laid
/// out. An empty scanline, and a layer with the flag at +0xa4 set, take other paths, which are
/// left to the guest code.
fn row_setup(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    use crate::simd::{float_pair, neon_to_s32, s32_to_float, vfp_compare32, vfp_div32};
    if cpu.mem.read32(FLOORF_POINTER)? != FLOORF || cpu.mem.read32(CEILF_POINTER)? != CEILF {
        return Ok(None);
    }
    let st = cpu.st;
    let sp = st.r[13];
    let layer = cpu.mem.read32(sp.wrapping_add(0x40))?;
    if cpu.mem.read8(layer.wrapping_add(0xa4))? & 1 != 0 {
        return Ok(None);
    }
    // 0x314b7678: which crossing is further right.
    let (first, second) = (sp.wrapping_add(0x250), sp.wrapping_add(0x2a0));
    let right_of = vfp_compare32(&st, cpu.mem.read32(second)?, cpu.mem.read32(first)?) == 0x2;
    let (high, low_end) = if right_of { (second, first) } else { (first, second) };
    let d12 = low(st.d[12], cpu.mem.read32(high)?);
    let d2 = float_pair(d12, st.d[10], |x, y| x + y);
    let d11 = low(st.d[11], cpu.mem.read32(low_end)?);
    let widened = float_pair(d11, st.d[10], |x, y| x + y);
    let floor = libm_round(d2 as u32, false);
    let ceil = libm_round(widened as u32, true);
    let d13 = pair(floor);
    let d0 = pair(neon_to_s32(floor));
    let d1 = pair(neon_to_s32(ceil));
    let left = d0 as u32;
    let limit_low = cpu.mem.read32(layer.wrapping_add(0x94))?;
    let d16 = pair(s32_to_float(left));
    let limit_high = cpu.mem.read32(layer.wrapping_add(0x9c))?;
    let right = d1 as u32;
    let d0 = float_pair(d12, d16, |x, y| x - y);
    let whole = vfp_compare32(&st, d0 as u32, st.d[8] as u32);
    let last = left.wrapping_sub((whole == 0x6) as u32);
    let last = if (last as i32) < (limit_high as i32) { last } else { limit_high.wrapping_sub(1) };
    let start = if (right as i32) < (limit_low as i32) { limit_low } else { right };
    if !writable(cpu, sp, 0x14) {
        return Ok(None);
    }
    if (start as i32) > (last as i32) {
        return Ok(None); // nothing of this scanline is inside the layer: rare, left to the guest code
    }
    // 0x314b7714: the reciprocal of the scanline's extent and the values in use.
    let span_state = cpu.mem.read32(sp.wrapping_add(0x60))?;
    let one_side = cpu.mem.read8(span_state.wrapping_add(0x30))? & 1 == 0;
    let mask = cpu.mem.read32(sp.wrapping_add(if one_side { 0x28 } else { 0x24 }))?;
    let d1 = float_pair(d12, d11, |x, y| x - y);
    let extent = vfp_compare32(&st, d1 as u32, 0);
    let d0 = if extent == 0x6 { st.d[9] } else { low(st.d[9], vfp_div32(&st, st.d[9] as u32, d1 as u32)) };
    let d16 = float_pair(pair(s32_to_float(start)), st.d[8], |x, y| x + y);
    let (slopes, values) = (sp.wrapping_add(0x110), sp.wrapping_add(0x160));
    if mask != 0 {
        let steps = mask_steps(mask);
        for array in [high, low_end, slopes, values] {
            if !writable(cpu, array, steps) {
                return Ok(None);
            }
        }
    }
    cpu.mem.write32(sp.wrapping_add(0x48), high)?;
    cpu.mem.write32(sp.wrapping_add(0x4c), low_end)?;
    cpu.mem.write32(sp.wrapping_add(0x38), last)?;
    cpu.mem.write32(sp.wrapping_add(0x3c), start)?;
    {
        let st = &mut cpu.st;
        (st.d[0], st.d[1], st.d[2], st.d[11], st.d[12], st.d[13], st.d[16]) = (d0, d1, d2, d11, d12, d13, d16);
        (st.r[3], st.r[14]) = (last, 0x314b_76c9);
    }
    if mask != 0 {
        let st = &mut cpu.st;
        st.d[16] = float_pair(d16, d11, |x, y| x - y);
        (st.r[2], st.r[3], st.r[14], st.r[0], st.r[4]) = (high, low_end, slopes, values, mask);
        if edge_setup(cpu)?.is_none() {
            return Ok(None); // not reached: its arrays were checked above
        }
    }
    // 0x314b77ae, then 0x314b77ee: the span routine's arguments.
    for (offset, value) in [(0, values), (4, slopes), (8, 0), (0xc, 0), (0x10, mask)] {
        cpu.mem.write32(sp.wrapping_add(offset), value)?;
    }
    let first_offset = 1u32.wrapping_sub(start);
    let count = first_offset.wrapping_add(last);
    let st = &mut cpu.st;
    (st.r[0], st.r[1], st.r[2], st.r[3], st.r[4], st.r[5], st.r[12]) = (span_state, start, st.r[10], count, 0, start, values);
    set_fpscr_flags(cpu, extent);
    let (sum, carry) = first_offset.overflowing_add(last);
    let st = &mut cpu.st;
    (st.n, st.z, st.c, st.v) = ((sum as i32) < 0, sum == 0, carry, (!(first_offset ^ last) & (first_offset ^ sum)) >> 31 != 0);
    Ok(Some(Next::Continue(0x314b_7808)))
}

/// The end of a scanline, at 0x314b780c after the span routine: the edges move down (the loops
/// at 0x314b781c), the next scanline is counted, and the guest goes on with it at 0x314b7678 or
/// wherever the rasterizer's checks lead.
fn row_end(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let saved = cpu.st;
    let sp = saved.r[13];
    let mask = cpu.mem.read32(sp.wrapping_add(0x2c))?;
    let [edges, span_state, pending, claimed, band_end, last_row] =
        [0x58, 0x60, 0x5c, 0x50, 0x6c, 0x68].map(|offset| cpu.mem.read32(sp.wrapping_add(offset)));
    let (edges, span_state, pending, claimed, band_end, last_row) = (edges?, span_state?, pending?, claimed?, band_end?, last_row?);
    cpu.st.r[5] = mask;
    if mask != 0 {
        let st = &mut cpu.st;
        (st.r[2], st.r[3], st.r[4], st.r[9]) = (sp.wrapping_add(0x2a0), sp.wrapping_add(0x200), mask, mask);
        if edge_step(cpu)?.is_none() {
            cpu.st = saved;
            return Ok(None);
        }
    }
    // 0x314b7884
    let st = &mut cpu.st;
    let row = st.r[10].wrapping_add(1);
    (st.r[1], st.r[4], st.r[9], st.r[10], st.r[12]) = (span_state, pending, claimed, row, edges);
    let (r6, r8) = (st.r[6], st.r[8]);
    let signed = |a: u32| a as i32;
    st.r[0] = band_end;
    let next = if signed(row) >= signed(band_end) {
        compare(cpu, row, band_end);
        0x314b_789c
    } else {
        compare(cpu, row, claimed);
        if signed(row) >= signed(claimed) {
            0x314b_789c
        } else {
            // 0x314b7ae8
            cpu.st.r[0] = last_row;
            compare(cpu, row, last_row);
            if signed(row) >= signed(last_row) {
                0x314b_789c
            } else {
                compare(cpu, row, r6);
                if signed(row) >= signed(r6) {
                    0x314b_7af4
                } else {
                    compare(cpu, row, r8);
                    if signed(row) >= signed(r8) { 0x314b_7678 } else { 0x314b_7b34 }
                }
            }
        }
    };
    Ok(Some(Next::Continue(next)))
}

/// The two loops from 0x314b781c to 0x314b7884: both edges move down one scanline.
///
/// r4 mask for the first edge (r3 slopes, r2 values); r9 mask for the second, whose arrays are
/// in the function's frame.
fn edge_step(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let st = &cpu.st;
    let (first, second, sp) = (st.r[4], st.r[9], st.r[13]);
    let (slopes, values) = (st.r[3], st.r[2]);
    let (other_slopes, other_values) = (sp.wrapping_add(0x1b0), sp.wrapping_add(0x250));
    let (mut d0, mut d1) = (st.d[0], st.d[1]);
    for (array, mask) in [(slopes, first), (values, first), (other_slopes, second), (other_values, second)] {
        if !writable(cpu, array, mask_steps(mask)) {
            return Ok(None);
        }
    }
    add_slopes(cpu, first, slopes, values, &mut d0, &mut d1)?;
    let (slopes_end, values_end) = add_slopes(cpu, second, other_slopes, other_values, &mut d0, &mut d1)?;
    let st = &mut cpu.st;
    (st.r[2], st.r[3], st.r[4], st.r[14]) = (0, 0, 0, 0);
    st.r[5] = second;
    (st.r[0], st.r[1]) = (slopes_end, values_end);
    (st.d[0], st.d[1]) = (d0, d1);
    flags_equal(cpu);
    Ok(Some(Next::Continue(0x314b_7884)))
}

/// The loops at 0x314b6cee and 0x314b6d30: `values[i] += slopes[i] * distance` for the values
/// in use, with the distance in d16. r6 mask, r2 slopes, r3 values; r1 is zero.
fn span_offset(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let st = &cpu.st;
    let (mut mask, mut slopes, mut values) = (st.r[6], st.r[2], st.r[3]);
    let (mut d0, mut d1, d16, mut d17) = (st.d[0], st.d[1], st.d[16], st.d[17]);
    let steps = mask_steps(mask);
    if st.r[1] != 0 || !writable(cpu, slopes, steps) || !writable(cpu, values, steps) {
        return Ok(None);
    }
    loop {
        if mask & 1 != 0 {
            d1 = low(d1, cpu.mem.read32(slopes)?);
            d17 = crate::simd::float_pair(d1, d16, |x, y| x * y);
            d0 = low(d0, cpu.mem.read32(values)?);
            d0 = crate::simd::float_pair(d0, d17, |x, y| x + y);
            cpu.mem.write32(values, d0 as u32)?;
        }
        slopes = slopes.wrapping_add(4);
        values = values.wrapping_add(4);
        mask >>= 1;
        if mask == 0 {
            break;
        }
    }
    let after = cpu.st.r[15].wrapping_add(0x30);
    let st = &mut cpu.st;
    (st.r[5], st.r[6]) = (0, 0);
    (st.r[2], st.r[3]) = (slopes, values);
    (st.d[0], st.d[1], st.d[17]) = (d0, d1, d17);
    flags_equal(cpu);
    Ok(Some(Next::Continue(after)))
}

// A layer is drawn one scanline at a time. For each scanline the rasterizer calls the span
// routine at 0x314b6990, which finds the destination pixels, has 0x314b5398 turn the
// interpolated texture coordinates into fixed point and pick a sampler, and then blends the
// sampled pixels over the destination. Around the two pixel loops that is some 350 instructions
// of bookkeeping per scanline. The two routines below do the same work for the cases the
// compositor meets when it draws ordinary layers, and leave every other case to the guest code.

const SOURCE_OVER: u32 = 0x314b_dddc;
/// The span routine draws at most this many pixels before it moves its interpolated values on.
const CHUNK: u32 = 0x100;
/// Longest span the native span routine takes: eight chunks.
const LONGEST: usize = 0x800;

fn less_or_unordered(a: f32, b: f32) -> bool {
    a < b || a.is_nan() || b.is_nan()
}

/// What 0x314b5398 works out before it calls a sampler: the sampler, and the texture
/// coordinates of the first pixel and their steps. `value(cpu, array, index)` reads one
/// interpolated value; array 0 holds the values at the first pixel, 1 their steps per pixel
/// and 2 their steps per scanline.
fn texture_plan(
    cpu: &mut Cpu,
    image: u32,
    pair: u32,
    mask: u32,
    plain: bool,
    count: u32,
    value: &mut impl FnMut(&mut Cpu, u32, u32) -> Result<u32, Fault>,
) -> Result<Option<(Sampler, Texture)>, Fault> {
    use crate::simd::{neon32, neon_to_s32, vfp32};
    let mul = |a: u32, b: u32| neon32(a, b, |x, y| x * y);
    let add = |a: u32, b: u32| neon32(a, b, |x, y| x + y);
    let (first, second) = (8 + pair * 2, 9 + pair * 2);
    let mut texture = image_of(cpu, image)?;
    let other_filter = cpu.mem.read8(image.wrapping_add(0x25))? as u32;
    let mut choice = cpu.mem.read8(image.wrapping_add(0x24))? as u32;
    let width = (cpu.mem.read32(image.wrapping_add(8))? as f32).to_bits();
    let height_word = cpu.mem.read32(image.wrapping_add(0xc))?;
    let height = (height_word as f32).to_bits();
    if choice != other_filter {
        // Two filters: the second one when the texture is drawn larger than it is.
        if mask & 4 != 0 {
            return Ok(None);
        }
        let abs = |word: u32| word & 0x7fff_ffff;
        let across = add(abs(value(cpu, 1, first)?), abs(value(cpu, 2, first)?));
        let down = add(abs(value(cpu, 1, second)?), abs(value(cpu, 2, second)?));
        let scale = mul(add(mul(across, width), mul(down, height)), 0.5f32.to_bits());
        if less_or_unordered(vfp32(&cpu.st, scale), vfp32(&cpu.st, 0x3f7d_70a4)) {
            choice = other_filter;
        }
    }
    let fixed = 65536.0f32.to_bits();
    let v_step_raw = value(cpu, 1, second)?;
    let v = mul(value(cpu, 0, second)?, height);
    let v_step = mul(v_step_raw, height);
    let u_step = mul(value(cpu, 1, first)?, width);
    let u = mul(value(cpu, 0, first)?, width);
    texture.v = neon_to_s32(mul(v, fixed)) as i32;
    texture.dv = neon_to_s32(mul(v_step, fixed)) as i32;
    texture.du = neon_to_s32(mul(u_step, fixed)) as i32;
    texture.u = neon_to_s32(mul(u, fixed)) as i32;
    if vfp32(&cpu.st, v_step_raw) != 0.0 && height_word != 1 {
        choice |= 1;
    }
    if mask & 4 != 0 || !plain {
        choice |= 6;
    } else {
        // The samplers that do not clamp are only used when no pixel leaves the texture.
        let last = count.wrapping_sub(1);
        let v_end = (texture.dv as u32).wrapping_mul(last).wrapping_add(texture.v as u32) as i32;
        let u_end = (texture.du as u32).wrapping_mul(last).wrapping_add(texture.u as u32) as i32;
        let (mut v_low, mut v_high) = if texture.dv < 0 { (v_end, texture.v) } else { (texture.v, v_end) };
        let (mut u_low, mut u_high) = if texture.du < 0 { (u_end, texture.u) } else { (texture.u, u_end) };
        if choice & 8 != 0 {
            v_high = v_high.wrapping_add(0x8000);
            v_low = v_low.wrapping_sub(0x8000);
            u_high = u_high.wrapping_add(0x8000);
            u_low = u_low.wrapping_sub(0x8000);
        }
        let limit = vfp32(&cpu.st, 0x4600_0000);
        let st = &cpu.st;
        // Whether a coordinate is too large for 16.16 fixed point, as the guest tests it.
        let large = |word: u32| {
            let value = vfp32(st, word);
            let size = if less_or_unordered(value, 0.0) { vfp32(st, word ^ 0x8000_0000) } else { value };
            size > limit
        };
        let steps = (last as f32).to_bits();
        let outside = u_low < 0
            || u_high > texture.max_x
            || v_low < 0
            || v_high > texture.max_y
            || large(u)
            || large(v)
            || large(add(u, mul(u_step, steps)))
            || large(add(v, mul(v_step, steps)));
        if outside {
            choice |= 2;
        }
    }
    let table = cpu.mem.read32(image.wrapping_add(0x20))?;
    let routine = cpu.mem.read32(table.wrapping_add(choice << 2))?;
    Ok(Sampler::at(routine).map(|sampler| (sampler, texture)))
}

/// The routine at 0x314b5398: `(image, pair, mask, values, steps, scanline steps, _, plain,
/// count, output)` samples one span of a texture.
fn texture_span(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    let (image, pair, mask, values, sp) = (cpu.st.r[0], cpu.st.r[1], cpu.st.r[2], cpu.st.r[3], cpu.st.r[13]);
    let arrays = [values, cpu.mem.read32(sp)?, cpu.mem.read32(sp.wrapping_add(4))?];
    let plain = cpu.mem.read32(sp.wrapping_add(0xc))? == 0;
    let count = cpu.mem.read32(sp.wrapping_add(0x10))?;
    let output = cpu.mem.read32(sp.wrapping_add(0x14))?;
    if count as i32 <= 0 || pair > 3 {
        return Ok(None);
    }
    let mut value = |cpu: &mut Cpu, array: u32, index: u32| cpu.mem.read32(arrays[array as usize].wrapping_add(index << 2));
    let Some((sampler, texture)) = texture_plan(cpu, image, pair, mask, plain, count, &mut value)? else {
        return Ok(None);
    };
    sampler.run(cpu, texture, count, |cpu, index, pixel| cpu.mem.write32(output.wrapping_add(index << 2), pixel))?;
    Ok(Some(Next::Return))
}

/// The routine at 0x314b6990: `(shape, x, y, count, values, steps, scanline values, scanline
/// steps, mask)` draws one span of a layer into the destination surface.
///
/// Taken here: a textured layer drawn into a 32-bit surface without a separate alpha plane,
/// possibly times a constant colour (its opacity), either copied or blended with source-over;
/// and a solid colour copied into such a surface. Everything else returns `None` before
/// anything has been written.
fn span_fill(cpu: &mut Cpu) -> Result<Option<Next>, Fault> {
    use crate::simd::neon32;
    let (shape, x, y, count, sp) = (cpu.st.r[0], cpu.st.r[1], cpu.st.r[2], cpu.st.r[3], cpu.st.r[13]);
    let mut stack = [0u32; 5];
    for (index, word) in stack.iter_mut().enumerate() {
        *word = cpu.mem.read32(sp.wrapping_add(index as u32 * 4))?;
    }
    let [values, steps, row_values, row_steps, mask] = stack;
    let paint = cpu.mem.read32(shape)?;
    let surface = cpu.mem.read32(paint)?;
    let format = cpu.mem.read32(surface.wrapping_add(4))?;
    let base = cpu.mem.read32(surface.wrapping_add(0xfc))?;
    let plane = cpu.mem.read32(surface.wrapping_add(0x100))?;
    if base == 0 || (plane != 0 && plane != base) || count as i32 <= 0 || count as usize > LONGEST || mask & 0xf0 != 0 {
        return Ok(None);
    }
    let row_bytes = cpu.mem.read32(surface.wrapping_add(0x104))?;
    let pixel_bytes = cpu.mem.read32(surface.wrapping_add(0x110))?;
    let left = cpu.mem.read32(surface.wrapping_add(0x114))?;
    let top = cpu.mem.read32(surface.wrapping_add(0x11c))?;
    let mut output = y.wrapping_sub(top).wrapping_mul(row_bytes).wrapping_add(x.wrapping_sub(left).wrapping_mul(pixel_bytes)).wrapping_add(base);
    if output == 0 || cpu.mem.read32(surface.wrapping_add(0x10c))? != 0x20 || pixel_bytes != 4 {
        return Ok(None);
    }
    let kind = cpu.mem.read32(paint.wrapping_add(0xa8))?;
    let blended = cpu.mem.read8(paint.wrapping_add(0xb4))? & 1 != 0;
    if kind == 0 && !blended {
        // A solid colour, copied: the guest has CoreGraphics fill the span with the shape's colour.
        let color = cpu.mem.read32(shape.wrapping_add(0xc))?;
        if !span_usable(cpu, output, count, true) {
            return Ok(None);
        }
        for index in 0..count {
            cpu.mem.write32(output.wrapping_add(index << 2), color)?;
        }
        return Ok(Some(Next::Return));
    }
    if kind != 1 {
        return Ok(None);
    }
    // The texture times a constant colour (a layer's opacity), or the texture as it is.
    let tint = match cpu.mem.read8(format.wrapping_add(8))? {
        1 => None,
        2 => match cpu.mem.read32(shape.wrapping_add(0xc))? {
            u32::MAX => None,
            color => Some(color),
        },
        _ => return Ok(None),
    };
    let plain = cpu.mem.read8(format.wrapping_add(0xd))? == 0;
    let image = paint.wrapping_add(4);
    if !blended && tint.is_none() {
        // Copied: one sampler call for the whole span, straight into the surface.
        let arrays = [values, steps, row_values];
        let mut value = |cpu: &mut Cpu, array: u32, index: u32| cpu.mem.read32(arrays[array as usize].wrapping_add(index << 2));
        let Some((sampler, texture)) = texture_plan(cpu, image, 0, mask, plain, count, &mut value)? else {
            return Ok(None);
        };
        sampler.run(cpu, texture, count, |cpu, index, pixel| cpu.mem.write32(output.wrapping_add(index << 2), pixel))?;
        return Ok(Some(Next::Return));
    }
    if blended && cpu.mem.read32(paint.wrapping_add(0xac))? & !1 != SOURCE_OVER {
        return Ok(None);
    }
    // Blended, or tinted: up to 256 pixels at a time, and between two chunks every interpolated value in
    // use moves on by its step times the length of the chunk. The values the texture needs are
    // numbers 8 and 9; they are followed here in a copy, so that nothing is written before
    // every chunk is known to have a sampler.
    let mut held = [[0u32; 2]; 3];
    for (array, address) in [values, steps, row_values].into_iter().enumerate() {
        if array == 2 && (cpu.mem.read8(image.wrapping_add(0x24))? == cpu.mem.read8(image.wrapping_add(0x25))? || address == 0) {
            continue;
        }
        for index in 0..2 {
            held[array][index] = cpu.mem.read32(address.wrapping_add((8 + index as u32) << 2))?;
        }
    }
    let row_step_pair = if row_values != 0 && mask != 0 {
        [cpu.mem.read32(row_steps.wrapping_add(8 << 2))?, cpu.mem.read32(row_steps.wrapping_add(9 << 2))?]
    } else {
        [0; 2]
    };
    let two_filters = cpu.mem.read8(image.wrapping_add(0x24))? != cpu.mem.read8(image.wrapping_add(0x25))?;
    if two_filters && row_values == 0 {
        return Ok(None);
    }
    let mut pixels = [0u32; LONGEST];
    let mut done = 0u32;
    while done < count {
        let length = (count - done).min(CHUNK);
        let mut value = |_: &mut Cpu, array: u32, index: u32| Ok(held[array as usize][index as usize - 8]);
        let Some((sampler, texture)) = texture_plan(cpu, image, 0, mask, plain, length, &mut value)? else {
            return Ok(None);
        };
        let chunk = &mut pixels[done as usize..];
        sampler.run(cpu, texture, length, |_, index, pixel| {
            chunk[index as usize] = pixel;
            Ok(())
        })?;
        done += length;
        if done < count {
            let distance = (length as i32 as f32).to_bits();
            for index in 0..2 {
                if mask >> (8 + index) & 1 != 0 {
                    held[0][index] = neon32(held[0][index], neon32(held[1][index], distance, |a, b| a * b), |a, b| a + b);
                    if row_values != 0 {
                        held[2][index] = neon32(held[2][index], neon32(row_step_pair[index], distance, |a, b| a * b), |a, b| a + b);
                    }
                }
            }
        }
    }
    // The surface and the caller's arrays are checked before the first pixel changes, because
    // blending cannot be done twice.
    let bytes = count << 2;
    let mut probe = output;
    loop {
        let word = cpu.mem.read32(probe)?;
        cpu.mem.write32(probe, word)?;
        if probe == output.wrapping_add(bytes - 4) {
            break;
        }
        probe = (probe & !0xfff).wrapping_add(0x1000).min(output.wrapping_add(bytes - 4));
    }
    if count > CHUNK && mask != 0 {
        // Between chunks the guest moves every value in use, not only the texture's.
        let chunks = (count - 1) / CHUNK;
        for (target, source) in [(values, steps), (row_values, row_steps)] {
            if target == 0 {
                continue;
            }
            let mut moved = [0u32; 32];
            let length = mask_steps(mask);
            for index in 0..length {
                moved[index as usize] = cpu.mem.read32(target.wrapping_add(index << 2))?;
            }
            let distance = (CHUNK as f32).to_bits();
            for _ in 0..chunks {
                for index in 0..length {
                    if mask >> index & 1 != 0 {
                        let step = cpu.mem.read32(source.wrapping_add(index << 2))?;
                        moved[index as usize] = neon32(moved[index as usize], neon32(step, distance, |a, b| a * b), |a, b| a + b);
                    }
                }
            }
            if !writable(cpu, target, length) {
                return Ok(None);
            }
            for index in 0..length {
                if mask >> index & 1 != 0 {
                    cpu.mem.write32(target.wrapping_add(index << 2), moved[index as usize])?;
                }
            }
        }
    }
    for pixel in &pixels[..count as usize] {
        let above = match tint {
            Some(color) => tinted(*pixel, color),
            None => *pixel,
        };
        let result = if blended { source_over(cpu.mem.read32(output)?, above) } else { above };
        cpu.mem.write32(output, result)?;
        output = output.wrapping_add(4);
    }
    Ok(Some(Next::Return))
}

#[cfg(all(test, target_arch = "aarch64", not(target_os = "android")))]
mod argb_linear_over_tests {
    use super::*;
    use crate::mem::PAGE_SIZE;

    const IMAGE: u32 = 0x10000;
    const DRAW: u32 = 0x10100;
    const STACK: u32 = 0x10200;
    const COLUMNS: u32 = 0x11000;
    const INPUT: u32 = 0x40000;
    const OUTPUT: u32 = 0x60000;
    const ALIAS: u32 = 0x80000;
    const MAPPED: usize = 10 * PAGE_SIZE as usize;
    const RW: u32 = (PROT_R | PROT_W) as u32;

    fn random(state: &mut u32) -> u8 {
        *state ^= *state << 13;
        *state ^= *state >> 17;
        *state ^= *state << 5;
        *state as u8
    }

    fn samples(count: u32, step: u32) -> Vec<BitmapSample> {
        (0..count)
            .map(|i| BitmapSample {
                offset: i64::from(i * step),
                neighbor: 0,
                shift: 0,
                mask: 0,
            })
            .collect()
    }

    fn ranges(input: u32, output: u32, size: u32) -> (Range<u64>, Range<u64>) {
        let range = |address: u32| u64::from(address)..u64::from(address + size);
        (range(input), range(output))
    }

    fn fixture(width: u32, height: u32, input: u32, output: u32) -> Cpu {
        let mut cpu = Cpu::new();
        assert!(cpu.mem.map(IMAGE, 0x3000, RW));
        // Independent host allocations ensure correctness does not depend on
        // consecutive guest pages having consecutive host backing.
        for base in [INPUT, OUTPUT] {
            for offset in (0..MAPPED as u32).step_by(PAGE_SIZE as usize) {
                assert!(cpu.mem.map(base + offset, PAGE_SIZE as u64, RW));
            }
        }
        for (address, word) in [
            (IMAGE + 0x1c, input),
            (IMAGE + 0x20, 1),
            (DRAW + 0xc, output),
            (DRAW + 0x10, width),
            (DRAW + 0x20, 4),
            (DRAW + 0x28, 16),
            (DRAW + 0x40, width * 4),
            (DRAW + 0x44, COLUMNS),
            (STACK, width),
            (STACK + 4, height),
        ] {
            cpu.mem.write32(address, word).unwrap();
        }
        for x in 0..width {
            cpu.mem.write32(COLUMNS + x * 4, x * 4 << 4).unwrap();
        }
        cpu.st.r[..4].copy_from_slice(&[IMAGE, DRAW, 0, 0]);
        cpu.st.r[13] = STACK;
        cpu
    }

    #[test]
    fn packed_blend_matches_scalar_for_alphas_opacities_and_page_tails() {
        let mut seed = 0xfcae_1b45;
        for (case, width) in [32, 59, 64, 127, 128, 640].into_iter().enumerate() {
            let height = 16_384 / (width * 4) + 2;
            let input = INPUT + 4092;
            let output = OUTPUT + 4080 - case as u32 * 4;
            let size = height * width * 4;
            let rows = samples(height, width * 4);
            let columns = samples(width, 4);
            let mut cpu = fixture(width, height, input, output);
            let mut foreground: Vec<_> = (0..MAPPED).map(|_| random(&mut seed)).collect();
            let original: Vec<_> = (0..MAPPED).map(|_| random(&mut seed)).collect();
            for (index, bytes) in foreground.chunks_exact_mut(4).enumerate() {
                // Include whole transparent vectors, mixed opaque and transparent
                // lanes, wrap-prone malformed pixels, and random premultiplied ones.
                match index % 32 {
                    0..=7 => bytes[3] = 0,
                    8..=12 => bytes.fill(255),
                    13..=19 => {
                        let alpha = bytes[3];
                        bytes[..3].iter_mut().for_each(|byte| *byte = (*byte).min(alpha));
                    }
                    _ => {}
                }
            }
            assert!(cpu.mem.write_raw(INPUT, &foreground));
            let (source, destination) = ranges(input, output, size);
            for opacity in [0u32, 1, 2, 102, 191, 253, 254, 255] {
                cpu.mem.write32(DRAW + 8, opacity).unwrap();
                assert!(cpu.mem.write_raw(OUTPUT, &original));
                let registers = cpu.st.r;
                let flags = cpu.st.cpsr();
                let vectors = cpu.st.d;
                assert!(matches!(bitmap_draw::<false>(&mut cpu), Ok(Some(Next::Return))));
                let mut expected = vec![0; MAPPED];
                assert!(cpu.mem.read_raw(OUTPUT, &mut expected));
                assert!(cpu.mem.write_raw(OUTPUT, &original));
                let used = argb_linear_over::draw(
                    &mut cpu, &source, &destination, &rows, &columns, width, opacity,
                );
                assert_eq!(used, (1..255).contains(&opacity));
                if !used {
                    assert!(matches!(bitmap_draw::<false>(&mut cpu), Ok(Some(Next::Return))));
                }
                let mut actual = vec![0; MAPPED];
                assert!(cpu.mem.read_raw(OUTPUT, &mut actual));
                assert_eq!(expected, actual, "width={width}, opacity={opacity}");
                assert_eq!((cpu.st.r, cpu.st.cpsr(), cpu.st.d), (registers, flags, vectors));
                assert!(cpu.mem.read_raw(INPUT, &mut actual));
                assert_eq!(actual, foreground);
            }
        }
    }

    #[test]
    fn alias_logs_and_non_linear_geometry_never_write() {
        let width = 64;
        let height = 64;
        let size = height * width * 4;
        let rows = samples(height, width * 4);
        let mut columns = samples(width, 4);
        let mut cpu = fixture(width, height, INPUT, OUTPUT);
        let (source, destination) = ranges(INPUT, OUTPUT, size);
        let raw = [0xfe; 128];
        assert!(cpu.mem.write_raw(INPUT, &raw));
        assert!(cpu.mem.write_raw(OUTPUT, &raw));

        cpu.mem.write_log = Some(Vec::new());
        assert!(!argb_linear_over::draw(&mut cpu, &source, &destination, &rows, &columns, width, 102));
        assert!(cpu.mem.write_log.take().unwrap().is_empty());
        columns[6].offset = columns[5].offset;
        assert!(!argb_linear_over::draw(&mut cpu, &source, &destination, &rows, &columns, width, 102));
        columns[6].offset = columns[5].offset + 4;

        for index in 0..4 {
            let page = cpu.mem.host_page(OUTPUT + index * PAGE_SIZE).unwrap().0;
            assert!(cpu.mem.map_ptr(ALIAS + index * PAGE_SIZE, PAGE_SIZE as u64, RW, page as *mut u8));
        }
        let (alias, _) = ranges(ALIAS, OUTPUT, size);
        assert!(!argb_linear_over::draw(&mut cpu, &alias, &destination, &rows, &columns, width, 102));
        assert!(!argb_linear_over::draw(&mut cpu, &destination, &alias, &rows, &columns, width, 102));

        let mut read_back = [0; 128];
        assert!(cpu.mem.read_raw(OUTPUT, &mut read_back));
        assert_eq!(read_back, raw);
        assert!(cpu.mem.protect(OUTPUT + PAGE_SIZE, PAGE_SIZE as u64, PROT_R as u32));
        cpu.mem.write32(DRAW + 8, 191).unwrap();
        assert!(matches!(bitmap_draw::<false>(&mut cpu), Ok(None)));
        assert!(cpu.mem.read_raw(OUTPUT, &mut read_back));
        assert_eq!(read_back, raw);
    }
}
