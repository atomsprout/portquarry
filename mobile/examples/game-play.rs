//! Plays one imported app step by step, for a person or an agent that looks at screenshots.
//! Usage: game-play FIRMWARE_ROOT OUTPUT_DIRECTORY APP.ipa
//!
//! The app is opened from its icon. Commands are then read one line at a time from the named
//! pipe OUTPUT_DIRECTORY/commands; the guest runs only while a command is carried out and stands
//! still between commands. After every command the screen is saved as OUTPUT_DIRECTORY/screen.png
//! (and as shots/NNNN.png), and the line "ID result" is written to OUTPUT_DIRECTORY/done.
//!
//! A line is "ID COMMAND ARGUMENTS", with points in the 320 x 480 screen (or 480 x 320 once the
//! picture has been turned):
//!   tap X Y                  touch for 0.1 s
//!   hold X Y MS              touch for MS milliseconds
//!   swipe X1 Y1 X2 Y2 MS     drag from one point to the other in MS milliseconds
//!   wait MS                  let the app run
//!   turn none|cw|ccw         turn the saved pictures (and the points) for a landscape app
//!   quit
//!
//! The guest's clock is the host's, so an app sees the time between commands pass at once.

mod common;

use common::Device;
use portquarry_runtime::TouchPhase;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter};
use std::path::Path;
use std::time::Duration;

/// The first imported app's icon: the third slot of the second page, after Stocks and Utilities.
const ICON: (f32, f32) = (198.0, 62.0);

#[derive(Clone, Copy, PartialEq)]
enum Turn {
    None,
    Clockwise,
    Counterclockwise,
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output, package] = args.as_slice() else {
        return Err(io::Error::other("usage: game-play FIRMWARE_ROOT OUTPUT_DIRECTORY APP.ipa"));
    };
    let (root, output, package) = (Path::new(root), Path::new(output), Path::new(package));
    fs::create_dir_all(output.join("shots"))?;
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let network = std::env::var_os("SURVEY_NETWORK").is_some_and(|value| value == "1");
    let mut device =
        Device::unlocked_with_network(root, output, scratch.path(), &[package.to_owned()], None, network)?;
    device.drag((280.0, 250.0), (40.0, 250.0), 20)?;
    device.run(Duration::from_millis(200))?;
    device.touch(TouchPhase::Up, (40.0, 250.0));
    device.run(Duration::from_secs(2))?;
    device.tap(ICON)?;
    device.run(Duration::from_secs(10))?;

    let mut turn = Turn::None;
    let mut count = 0;
    save(&device, turn, &mut count)?;
    fs::write(output.join("done"), "0 ready\n")?;
    let pipe = output.join("commands");
    loop {
        // A pipe ends when its writer closes it; the next writer opens it again.
        for line in BufReader::new(File::open(&pipe)?).lines() {
            let line = line?;
            let mut words = line.split_whitespace();
            let (Some(id), Some(command)) = (words.next(), words.next()) else { continue };
            let numbers: Vec<f32> = words.clone().filter_map(|word| word.parse().ok()).collect();
            let point = |x: f32, y: f32| match turn {
                Turn::None => (x, y),
                Turn::Clockwise => (y, 480.0 - x),
                Turn::Counterclockwise => (320.0 - y, x),
            };
            let outcome = match (command, numbers.as_slice()) {
                ("tap", [x, y]) => device.tap(point(*x, *y)).and_then(|()| device.run(Duration::from_millis(400))),
                ("hold", [x, y, time]) => {
                    let at = point(*x, *y);
                    device.touch(TouchPhase::Down, at);
                    let held = device.run(Duration::from_millis(*time as u64));
                    device.touch(TouchPhase::Up, at);
                    held.and_then(|()| device.run(Duration::from_millis(300)))
                }
                ("swipe", [x1, y1, x2, y2, time]) => {
                    let (from, to) = (point(*x1, *y1), point(*x2, *y2));
                    let steps = ((*time / 16.0) as u32).clamp(2, 600);
                    let dragged = device.drag(from, to, steps);
                    device.touch(TouchPhase::Up, to);
                    dragged.and_then(|()| device.run(Duration::from_millis(300)))
                }
                ("wait", [time]) => device.run(Duration::from_millis((*time as u64).min(120_000))),
                ("turn", _) => {
                    turn = match words.next() {
                        Some("cw") => Turn::Clockwise,
                        Some("ccw") => Turn::Counterclockwise,
                        _ => Turn::None,
                    };
                    Ok(())
                }
                ("quit", _) => {
                    fs::write(output.join("done"), format!("{id} quit\n"))?;
                    return Ok(());
                }
                _ => Err(io::Error::other("unknown command or wrong arguments")),
            };
            let report = match outcome {
                Ok(()) => {
                    save(&device, turn, &mut count)?;
                    format!("{id} ok shots/{count:04}.png\n")
                }
                Err(error) => format!("{id} error: {error}\n"),
            };
            fs::write(output.join("done"), report)?;
        }
    }
}

fn save(device: &Device, turn: Turn, count: &mut u32) -> io::Result<()> {
    let Some(frame) = &device.frame else { return Ok(()) };
    let (width, height) = (frame.width as usize, frame.height as usize);
    let source = frame.rgb_bytes();
    let (out_width, out_height) = if turn == Turn::None { (width, height) } else { (height, width) };
    let mut pixels = vec![0; source.len()];
    for y in 0..out_height {
        for x in 0..out_width {
            let (from_x, from_y) = match turn {
                Turn::None => (x, y),
                Turn::Clockwise => (y, height - 1 - x),
                Turn::Counterclockwise => (width - 1 - y, x),
            };
            let (from, to) = ((from_y * width + from_x) * 3, (y * out_width + x) * 3);
            pixels[to..to + 3].copy_from_slice(&source[from..from + 3]);
        }
    }
    *count += 1;
    let numbered = device.output.join(format!("shots/{count:04}.png"));
    let file = BufWriter::new(File::create(&numbered)?);
    let mut encoder = png::Encoder::new(file, out_width as u32, out_height as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(io::Error::other)?;
    writer.write_image_data(&pixels).map_err(io::Error::other)?;
    writer.finish().map_err(io::Error::other)?;
    fs::copy(numbered, device.output.join("screen.png")).map(|_| ())
}
