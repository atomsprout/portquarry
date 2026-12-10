use crate::Firmware;
use flate2::read::{DeflateDecoder, ZlibDecoder};
use plist::{Dictionary, Value};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;

const CACHE: &str = "/var/mobile/Library/Caches/com.apple.IconsCache";
const SYSTEM_VERSION: &str = "/System/Library/CoreServices/SystemVersion.plist";
const WIDTH: usize = 118;
const HEIGHT: usize = 120;
const STRIDE: usize = 512;
const OFFSET: usize = 64;
const PIXEL_SIZE: usize = 4;
const ROW_BYTES: usize = WIDTH * PIXEL_SIZE;
const FORMAT: u32 = 0x2002; // 32-bit little-endian, premultiplied alpha first.
const MAX_IMAGE: u64 = 1024 * 1024;
const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// UIKit's Retina variants: 15 and 25 are the Home screen icon, 16 the small icon Spotlight shows.
const LARGE_VARIANTS: [u32; 2] = [15, 25];
const SMALL_VARIANT: u32 = 16;
const SMALL: usize = 58;
const SMALL_STRIDE: usize = 256;

pub(crate) fn prepare(firmware: &Firmware) -> io::Result<()> {
    let cache = Path::new(CACHE);
    fs::create_dir_all(firmware.writable(cache, true)?)?;
    let version = fs::read(firmware.resolve(Path::new(SYSTEM_VERSION))?)?;
    write_missing(firmware, &cache.join("__system_version_info__"), &version)?;

    for (id, info) in firmware.application_inventory()? {
        if Path::new(&id).file_name() != Some(OsStr::new(&id)) || id.contains('\0') {
            continue;
        }
        let Some(info) = info.as_dictionary() else {
            continue;
        };
        if !cached(firmware, cache, &id, "defaultRole") {
            if let Some(bitmap) = application_bitmap(firmware, info) {
                write_role(firmware, cache, &id, "defaultRole", &bitmap)?;
            }
        }
        for (role, name) in alternate_icons(firmware, info) {
            if !cached(firmware, cache, &id, &role) {
                if let Some(bitmap) = read_bitmap(firmware, info, &name) {
                    write_role(firmware, cache, &id, &role, &bitmap)?;
                }
            }
        }
    }
    Ok(())
}

fn role_targets(cache: &Path, id: &str, role: &str) -> ([std::path::PathBuf; 2], std::path::PathBuf) {
    let target = |variant| cache.join(format!("{id}_{role}-defaultIcon-{variant}"));
    (LARGE_VARIANTS.map(target), target(SMALL_VARIANT))
}

fn cached(firmware: &Firmware, cache: &Path, id: &str, role: &str) -> bool {
    let (large, small) = role_targets(cache, id, role);
    let present = large
        .iter()
        .chain([&small])
        .all(|path| firmware.resolve(path).is_ok_and(|file| file.is_file()));
    present
}

fn write_role(firmware: &Firmware, cache: &Path, id: &str, role: &str, bitmap: &[u8]) -> io::Result<()> {
    let (large, small) = role_targets(cache, id, role);
    for target in &large {
        write_missing(firmware, target, bitmap)?;
    }
    write_missing(firmware, &small, &small_bitmap(bitmap))
}

/// Icons a stock app draws in another role, named after the role: Weather shows
/// `Icon-Celsius@2x.png` in the Celsius role where the region format measures in Celsius.
/// SpringBoard reads them from the cache like the default icon, and draws a blank icon when
/// the cache has none. A role has a small icon beside it, which tells it from other images.
fn alternate_icons(firmware: &Firmware, info: &Dictionary) -> Vec<(String, String)> {
    if info.get("ApplicationType").and_then(Value::as_string) == Some("User") {
        return Vec::new();
    }
    let Some(path) = info.get("Path").and_then(Value::as_string) else {
        return Vec::new();
    };
    let Ok(entries) = firmware.resolve(Path::new(path)).and_then(fs::read_dir) else {
        return Vec::new();
    };
    let names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    role_icons(&names)
}

/// The roles among a bundle's file names, with the icon of each.
fn role_icons(names: &[String]) -> Vec<(String, String)> {
    let mut roles: Vec<_> = names
        .iter()
        .filter_map(|name| {
            let role = name.strip_prefix("Icon-")?.strip_suffix("@2x.png")?;
            let plain = role.chars().all(|c| c.is_ascii_alphanumeric());
            let small = format!("Icon-Small-{role}@2x.png");
            (plain && role != "Small" && role.parse::<u32>().is_err() && names.contains(&small))
                .then(|| (role.to_owned(), name.clone()))
        })
        .collect();
    roles.sort();
    roles
}

fn read_bitmap(firmware: &Firmware, info: &Dictionary, name: &str) -> Option<Vec<u8>> {
    let path = Path::new(info.get("Path")?.as_string()?).join(name);
    let file = File::open(firmware.resolve(&path).ok()?).ok()?;
    let mut image = Vec::new();
    file.take(MAX_IMAGE + 1).read_to_end(&mut image).ok()?;
    if image.len() as u64 > MAX_IMAGE {
        return None;
    }
    bitmap(&image, false)
}

fn application_bitmap(firmware: &Firmware, info: &Dictionary) -> Option<Vec<u8>> {
    let path = Path::new(info.get("Path")?.as_string()?);
    let imported = info.get("ApplicationType")?.as_string()? == "User";
    let assets: HashMap<_, _> = firmware
        .resolve(path)
        .ok()?
        .read_dir()
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            Some((name.to_ascii_lowercase(), name))
        })
        .collect();
    let mut candidates = [
        "icon@2x~iphone.png",
        "icon@2x.png",
        "icon-57@2x.png",
        "icon-celsius@2x.png",
    ]
    .map(str::to_owned)
    .to_vec();
    let declared = info
        .get("CFBundleIcons")
        .and_then(Value::as_dictionary)
        .and_then(|icons| icons.get("CFBundlePrimaryIcon"))
        .and_then(Value::as_dictionary)
        .and_then(|icon| icon.get("CFBundleIconFiles"))
        .and_then(Value::as_array);
    if let Some(declared) = declared {
        for name in declared.iter().filter_map(Value::as_string) {
            let stem = name.to_ascii_lowercase();
            let stem = stem.strip_suffix(".png").unwrap_or(&stem);
            if stem.ends_with("@2x~iphone") && Path::new(stem).file_name() == Some(OsStr::new(stem))
            {
                candidates.push(format!("{stem}.png"));
            }
        }
    }
    if imported {
        let mut names: Vec<_> = info
            .get("CFBundleIconFiles")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_string)
            .collect();
        names.extend(info.get("CFBundleIconFile").and_then(Value::as_string));
        names.push("Icon.png");
        let mut primary: Vec<_> = declared
            .into_iter()
            .flatten()
            .filter_map(Value::as_string)
            .collect();
        primary.sort_by_key(|name| {
            if name.contains("57") {
                0
            } else if name.contains("60") {
                1
            } else {
                2
            }
        });
        names.extend(primary);
        for name in names {
            let stem = name.to_ascii_lowercase();
            let stem = stem.strip_suffix(".png").unwrap_or(&stem);
            if Path::new(stem).file_name() == Some(OsStr::new(stem)) {
                candidates.extend([format!("{stem}@2x.png"), format!("{stem}.png")]);
            }
        }
    }
    candidates
        .iter()
        .filter_map(|name| assets.get(name))
        .find_map(|name| {
            let path = firmware.resolve(&path.join(name)).ok()?;
            let file = File::open(path).ok()?;
            let mut image = Vec::new();
            file.take(MAX_IMAGE + 1).read_to_end(&mut image).ok()?;
            if image.len() as u64 > MAX_IMAGE {
                return None;
            }
            bitmap(&image, imported)
        })
}

fn write_missing(firmware: &Firmware, path: &Path, bytes: &[u8]) -> io::Result<()> {
    let target = firmware.writable(path, false)?;
    if target.symlink_metadata().is_ok() {
        return Ok(());
    }
    let mut temporary = tempfile::NamedTempFile::new_in(target.parent().unwrap())?;
    temporary.write_all(bytes)?;
    match temporary.persist_noclobber(target) {
        Ok(_) => Ok(()),
        Err(failure) if failure.error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(failure) => Err(failure.error),
    }
}

fn bitmap(image: &[u8], imported: bool) -> Option<Vec<u8>> {
    let mut chunks = image.strip_prefix(SIGNATURE)?;
    let mut cgbi = false;
    let mut dimensions = None;
    let mut end = false;
    let mut compressed = Vec::new();
    while chunks.len() >= 12 {
        let length = u32::from_be_bytes(chunks[..4].try_into().ok()?) as usize;
        let (chunk, rest) = chunks.split_at_checked(12usize.checked_add(length)?)?;
        let data = &chunk[8..8 + length];
        match &chunk[4..8] {
            b"CgBI" => cgbi = true,
            b"IHDR" if data.len() == 13 && data[8] == 8 && data[10..12] == [0, 0] && data[12] <= 1 => {
                let width = u32::from_be_bytes(data[..4].try_into().ok()?) as usize;
                let height = u32::from_be_bytes(data[4..8].try_into().ok()?) as usize;
                // Palette and Adam7-interlaced icons of imported apps go through the png crate.
                if imported && !cgbi && (data[9] == 3 || data[12] == 1) {
                    return decoded_bitmap(image, width, height);
                }
                if data[12] != 0 {
                    return None;
                }
                let channels = match data[9] {
                    2 => 3,
                    6 => 4,
                    _ => return None,
                };
                dimensions = Some((width, height, channels));
            }
            b"IDAT" => compressed.extend_from_slice(data),
            b"IEND" => {
                end = true;
                break;
            }
            _ => (),
        }
        chunks = rest;
    }
    let (width, height, channels) = dimensions?;
    let stock = (width, height) == (WIDTH, HEIGHT);
    let square_icon = imported && is_square_icon(width, height);
    if !end || !stock && !square_icon || cgbi && channels != 4 || !imported && !cgbi {
        return None;
    }
    let mut deflate;
    let mut zlib;
    let source: &mut dyn Read = if cgbi {
        deflate = DeflateDecoder::new(compressed.as_slice());
        &mut deflate
    } else {
        zlib = ZlibDecoder::new(compressed.as_slice());
        &mut zlib
    };
    let row_size = width * channels;
    let mut image = Vec::with_capacity(height * row_size);
    let mut previous = vec![0; row_size];
    let mut input = vec![0; row_size + 1];
    for _ in 0..height {
        source.read_exact(&mut input).ok()?;
        unfilter(&mut input, &previous, channels)?;
        previous.copy_from_slice(&input[1..]);
        image.extend_from_slice(&previous);
    }
    if source.read(&mut [0]).ok()? != 0 {
        return None;
    }
    let mut pixels = empty_cache_bitmap();
    if stock && cgbi {
        for (output, row) in pixels[OFFSET..]
            .chunks_exact_mut(STRIDE)
            .zip(image.chunks_exact(ROW_BYTES))
        {
            output[..ROW_BYTES].copy_from_slice(row);
        }
    } else {
        draw_icon(
            &mut pixels,
            &image,
            (width, height, channels),
            cgbi,
            square_icon,
        );
    }
    Some(pixels)
}

fn decoded_bitmap(image: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    let square = is_square_icon(width, height);
    if !square && (width, height) != (WIDTH, HEIGHT) {
        return None;
    }
    let mut decoder = png::Decoder::new(io::Cursor::new(image));
    decoder.set_transformations(png::Transformations::EXPAND);
    decoder.set_limits(png::Limits {
        bytes: MAX_IMAGE as usize,
    });
    let mut reader = decoder.read_info().ok()?;
    let mut source = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut source).ok()?;
    reader.finish().ok()?;
    if (frame.width as usize, frame.height as usize) != (width, height) {
        return None;
    }
    let channels = match frame.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        _ => return None,
    };
    let mut pixels = empty_cache_bitmap();
    draw_icon(&mut pixels, &source, (width, height, channels), false, square);
    Some(pixels)
}

fn is_square_icon(width: usize, height: usize) -> bool {
    width == height && matches!(width, 57 | 114 | 120)
}

/// The Home icon's 114-pixel square, reduced by area averaging of its premultiplied pixels.
fn small_bitmap(large: &[u8]) -> Vec<u8> {
    const SOURCE: usize = 114;
    const LEFT: usize = 2;
    const TOP: usize = 1;
    let mut pixels = vec![0; OFFSET + SMALL_STRIDE * SMALL];
    let words = [OFFSET, SMALL, SMALL, SMALL_STRIDE, 8, 32, FORMAT as usize];
    for (word, position) in words.into_iter().zip(pixels.chunks_exact_mut(4)) {
        position.copy_from_slice(&(word as u32).to_le_bytes());
    }
    for y in 0..SMALL {
        for x in 0..SMALL {
            let [x0, x1, y0, y1] = [x, x + 1, y, y + 1].map(|edge| edge * SOURCE / SMALL);
            let mut sum = [0u32; PIXEL_SIZE];
            for source_y in y0..y1.max(y0 + 1) {
                for source_x in x0..x1.max(x0 + 1) {
                    let start = OFFSET + (TOP + source_y) * STRIDE + (LEFT + source_x) * PIXEL_SIZE;
                    for (total, &value) in sum.iter_mut().zip(&large[start..start + PIXEL_SIZE]) {
                        *total += u32::from(value);
                    }
                }
            }
            let count = ((x1.max(x0 + 1) - x0) * (y1.max(y0 + 1) - y0)) as u32;
            let target = OFFSET + y * SMALL_STRIDE + x * PIXEL_SIZE;
            for (output, total) in pixels[target..target + PIXEL_SIZE].iter_mut().zip(sum) {
                *output = ((total + count / 2) / count) as u8;
            }
        }
    }
    pixels
}

fn empty_cache_bitmap() -> Vec<u8> {
    let mut pixels = vec![0; OFFSET + STRIDE * HEIGHT];
    let words = [
        OFFSET as u32,
        WIDTH as u32,
        HEIGHT as u32,
        STRIDE as u32,
        8,
        32,
        FORMAT,
    ];
    for (word, position) in words.into_iter().zip(pixels.chunks_exact_mut(4)) {
        position.copy_from_slice(&word.to_le_bytes());
    }
    pixels
}

fn draw_icon(
    pixels: &mut [u8],
    image: &[u8],
    (width, height, channels): (usize, usize, usize),
    cgbi: bool,
    square: bool,
) {
    let (left, top, drawn_width, drawn_height) = if square {
        (2, 1, 114, 114)
    } else {
        (0, 0, WIDTH, HEIGHT)
    };
    for y in 0..drawn_height {
        for x in 0..drawn_width {
            if square && outside_corner(x, y, drawn_width) {
                continue;
            }
            let source_x = x * width / drawn_width;
            let source_y = y * height / drawn_height;
            let source = (source_y * width + source_x) * channels;
            let input = &image[source..source + channels];
            let alpha = input.get(3).copied().unwrap_or(255);
            let premultiply = |value| ((u16::from(value) * u16::from(alpha) + 127) / 255) as u8;
            let pixel = if cgbi {
                [input[0], input[1], input[2], alpha]
            } else {
                [
                    premultiply(input[2]),
                    premultiply(input[1]),
                    premultiply(input[0]),
                    alpha,
                ]
            };
            let target = OFFSET + (top + y) * STRIDE + (left + x) * PIXEL_SIZE;
            pixels[target..target + PIXEL_SIZE].copy_from_slice(&pixel);
        }
    }
}

fn outside_corner(x: usize, y: usize, size: usize) -> bool {
    const RADIUS: usize = 20;
    let distance = |position| RADIUS.saturating_sub(position);
    let dx = distance(x.min(size - 1 - x));
    let dy = distance(y.min(size - 1 - y));
    dx * dx + dy * dy > RADIUS * RADIUS
}

fn unfilter(input: &mut [u8], previous: &[u8], channels: usize) -> Option<()> {
    let (filter, row) = input.split_first_mut()?;
    if *filter > 4 {
        return None;
    }
    for index in 0..row.len() {
        let left = index.checked_sub(channels).map_or(0, |column| row[column]);
        let above = previous[index];
        let add = match *filter {
            0 => 0,
            1 => left,
            2 => above,
            3 => ((u16::from(left) + u16::from(above)) / 2) as u8,
            4 => {
                let corner = index
                    .checked_sub(channels)
                    .map_or(0, |column| previous[column]);
                paeth(left, above, corner)
            }
            _ => unreachable!(),
        };
        row[index] = row[index].wrapping_add(add);
    }
    Some(())
}

fn paeth(left: u8, above: u8, corner: u8) -> u8 {
    let (a, b, c) = (i16::from(left), i16::from(above), i16::from(corner));
    let prediction = a + b - c;
    let (a_distance, b_distance, c_distance) = (
        (prediction - a).abs(),
        (prediction - b).abs(),
        (prediction - c).abs(),
    );
    if a_distance <= b_distance && a_distance <= c_distance {
        left
    } else if b_distance <= c_distance {
        above
    } else {
        corner
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weather_has_a_celsius_role() {
        let names = [
            "Icon-Celsius@2x.png",
            "Icon-Small-Celsius@2x.png",
            "Icon-Small@2x.png",
            "Icon-72@2x.png",
            "Icon-Small-72@2x.png",
            "Icon-Lonely@2x.png",
            "icon@2x.png",
        ]
        .map(String::from);
        assert_eq!(
            role_icons(&names),
            [("Celsius".to_owned(), "Icon-Celsius@2x.png".to_owned())]
        );
    }

    #[test]
    fn an_indexed_app_icon_keeps_its_palette_and_alpha_in_the_cache() {
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, 57, 57);
        encoder.set_color(png::ColorType::Indexed);
        encoder.set_palette(vec![240, 84, 18, 30, 60, 180]);
        encoder.set_trns(vec![128]);
        let mut indices = vec![0; 57 * 57];
        indices[28 * 57 + 29] = 1;
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&indices)
            .unwrap();

        let cache = bitmap(&png, true).unwrap();
        let pixel = |x, y| {
            let start = OFFSET + y * STRIDE + x * PIXEL_SIZE;
            &cache[start..start + PIXEL_SIZE]
        };
        assert_eq!(pixel(58, 57), &[9, 42, 120, 128]);
        assert_eq!(pixel(60, 57), &[180, 60, 30, 255]);
        assert_eq!(pixel(2, 1), &[0; 4]);

        let small = small_bitmap(&cache);
        let small_pixel = |x, y| {
            let start = OFFSET + y * SMALL_STRIDE + x * PIXEL_SIZE;
            &small[start..start + PIXEL_SIZE]
        };
        assert_eq!(&small[4..12], &[58, 0, 0, 0, 58, 0, 0, 0]);
        assert_eq!(small_pixel(29, 28), &[9, 42, 120, 128]);
        assert_eq!(small_pixel(0, 0), &[0; 4]);
    }

    /// Writes an 8-bit RGBA PNG, with Adam7 interlacing when asked, without filtering.
    fn rgba_png(pixels: &[u8], size: usize, interlaced: bool) -> Vec<u8> {
        use flate2::{write::ZlibEncoder, Compression};
        const PASSES: [(usize, usize, usize, usize); 7] =
            [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)];
        let passes: &[_] = if interlaced { &PASSES } else { &[(0, 0, 1, 1)] };
        let mut raw = Vec::new();
        for &(x0, y0, dx, dy) in passes {
            for y in (y0..size).step_by(dy) {
                if x0 >= size {
                    continue;
                }
                raw.push(0);
                for x in (x0..size).step_by(dx) {
                    raw.extend_from_slice(&pixels[(y * size + x) * 4..][..4]);
                }
            }
        }
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::default());
        zlib.write_all(&raw).unwrap();
        let compressed = zlib.finish().unwrap();
        let mut header = Vec::new();
        header.extend((size as u32).to_be_bytes());
        header.extend((size as u32).to_be_bytes());
        header.extend([8, 6, 0, 0, u8::from(interlaced)]);
        let mut png = SIGNATURE.to_vec();
        for (kind, data) in [(&b"IHDR"[..], header.as_slice()), (b"IDAT", &compressed), (b"IEND", &[])] {
            png.extend((data.len() as u32).to_be_bytes());
            let mut chunk = kind.to_vec();
            chunk.extend_from_slice(data);
            png.extend_from_slice(&chunk);
            png.extend(crc32(&chunk).to_be_bytes());
        }
        png
    }

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 { 0xedb8_8320 ^ (crc >> 1) } else { crc >> 1 };
            }
        }
        !crc
    }

    #[test]
    fn an_interlaced_app_icon_matches_its_progressive_copy() {
        let size = 57;
        let pixels: Vec<u8> = (0..size * size)
            .flat_map(|index| [(index * 7) as u8, (index * 3) as u8, (index / 13) as u8, 255])
            .collect();
        let progressive = bitmap(&rgba_png(&pixels, size, false), true).unwrap();
        let interlaced = bitmap(&rgba_png(&pixels, size, true), true).unwrap();
        assert!(interlaced == progressive, "the interlaced icon decodes differently");
        // System icons stay on the strict path.
        assert!(bitmap(&rgba_png(&pixels, size, true), false).is_none());
    }
}
