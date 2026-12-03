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

pub(crate) fn prepare(firmware: &Firmware) -> io::Result<()> {
    let cache = Path::new(CACHE);
    fs::create_dir_all(firmware.writable(cache, true)?)?;
    let version = fs::read(firmware.resolve(Path::new(SYSTEM_VERSION))?)?;
    write_missing(firmware, &cache.join("__system_version_info__"), &version)?;

    for (id, info) in firmware.application_inventory()? {
        if Path::new(&id).file_name() != Some(OsStr::new(&id)) || id.contains('\0') {
            continue;
        }
        let targets =
            [15, 25].map(|role| cache.join(format!("{id}_defaultRole-defaultIcon-{role}")));
        if targets
            .iter()
            .all(|path| firmware.resolve(path).is_ok_and(|file| file.is_file()))
        {
            continue;
        }
        let Some(info) = info.as_dictionary() else {
            continue;
        };
        if let Some(bitmap) = application_bitmap(firmware, info) {
            for target in &targets {
                write_missing(firmware, target, &bitmap)?;
            }
        }
    }
    Ok(())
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
            b"IHDR" if data.len() == 13 && data[8] == 8 && data[10..] == [0, 0, 0] => {
                let width = u32::from_be_bytes(data[..4].try_into().ok()?) as usize;
                let height = u32::from_be_bytes(data[4..8].try_into().ok()?) as usize;
                let channels = match data[9] {
                    2 => 3,
                    3 if imported && !cgbi => return indexed_bitmap(image, width, height),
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

fn indexed_bitmap(image: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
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
    }
}
