//! Expand OES compressed palettes for hosts that only take ordinary texture pixels.

use super::{symbol, Context, Host, MAX_TRANSFER, RGBA, UNSIGNED_BYTE};
use std::io;

const RGB: u32 = 0x1907;
const FIRST_FORMAT: u32 = 0x8b90;
pub(super) const FORMATS: std::ops::Range<u32> = FIRST_FORMAT..FIRST_FORMAT + 10;

pub(super) struct Format {
    four_bit: bool,
    components: u32,
    kind: u32,
    entry_bytes: usize,
}

pub(super) struct Level {
    width: usize,
    height: usize,
    end: usize,
}

impl Format {
    pub(super) fn from_gl(token: u32) -> Option<Self> {
        if !FORMATS.contains(&token) {
            return None;
        }
        let index = token - FIRST_FORMAT;
        let (components, kind, entry_bytes) = match index % 5 {
            0 => (RGB, UNSIGNED_BYTE, 3),
            1 => (RGBA, UNSIGNED_BYTE, 4),
            2 => (RGB, 0x8363, 2),  // RGB565
            3 => (RGBA, 0x8033, 2), // RGBA4444
            _ => (RGBA, 0x8034, 2), // RGB5_A1
        };
        Some(Self {
            four_bit: index < 5,
            components,
            kind,
            entry_bytes,
        })
    }

    fn palette_bytes(&self) -> usize {
        let entries = if self.four_bit { 16 } else { 256 };
        entries * self.entry_bytes
    }

    pub(super) fn levels(
        &self,
        level: i32,
        mut width: usize,
        mut height: usize,
        length: usize,
    ) -> Option<Vec<Level>> {
        // The nonpositive level argument encodes how many levels follow the shared palette.
        let count = usize::try_from(1i32.checked_sub(level)?).ok()?;
        if count == 0 || count > width.max(height).ilog2() as usize + 1 {
            return None;
        }
        let mut end = self.palette_bytes();
        let mut levels = Vec::with_capacity(count);
        for _ in 0..count {
            let pixels = width * height;
            if pixels * self.entry_bytes > MAX_TRANSFER {
                return None;
            }
            end += if self.four_bit {
                pixels.div_ceil(2)
            } else {
                pixels
            };
            levels.push(Level { width, height, end });
            width = (width / 2).max(1);
            height = (height / 2).max(1);
        }
        (end == length).then_some(levels)
    }

    fn expand(&self, palette: &[u8], indices: &[u8], pixels: usize) -> Vec<u8> {
        let mut data = Vec::with_capacity(pixels * self.entry_bytes);
        for pixel in 0..pixels {
            let index = if self.four_bit {
                // The first texel is in the high nibble.
                (indices[pixel / 2] >> (4 * (1 - pixel % 2))) & 0xf
            } else {
                indices[pixel]
            };
            let start = index as usize * self.entry_bytes;
            data.extend_from_slice(&palette[start..start + self.entry_bytes]);
        }
        data
    }

    pub(super) fn upload(
        &self,
        context: &mut Context,
        host: &Host,
        target: u32,
        source: &[u8],
        levels: Vec<Level>,
    ) -> io::Result<()> {
        let palette = &source[..self.palette_bytes()];
        let mut start = palette.len();
        gl!(host, c"glPixelStorei", (u32, i32), 0x0cf5, 1);
        let upload = (|| {
            for (level, Level { width, height, end }) in levels.into_iter().enumerate() {
                let data = self.expand(palette, &source[start..end], width * height);
                start = end;
                gl!(
                    host,
                    c"glTexImage2D",
                    (u32, i32, i32, i32, i32, i32, u32, u32, *const u8),
                    target,
                    level as i32,
                    self.components as i32,
                    width as i32,
                    height as i32,
                    0,
                    self.components,
                    self.kind,
                    data.as_ptr()
                );
                context.sampling.image(host, target, level as u32)?;
            }
            Ok(())
        })();
        gl!(
            host,
            c"glPixelStorei",
            (u32, i32),
            0x0cf5,
            context.unpack_alignment as i32
        );
        upload
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette4_reads_high_nibbles_first_and_keeps_the_last_mip() {
        let format = Format::from_gl(0x8b90).unwrap();
        let palette: Vec<_> = (0..48).collect();
        assert_eq!(format.expand(&palette, &[0x21], 2), [6, 7, 8, 3, 4, 5]);
        assert_eq!(format.expand(&palette, &[0xf0], 1), [45, 46, 47]);
        assert!(format.levels(-1, 2, 2, 50).is_none());
        let levels = format.levels(-1, 2, 2, 51).unwrap();
        assert_eq!(
            (levels[1].width, levels[1].height, levels[1].end),
            (1, 1, 51)
        );
    }
}
