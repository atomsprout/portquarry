//! Opens SPY mouse, whose intro is a movie played with MPMoviePlayerViewController, and checks
//! the movie ends by itself: without a tap the game must get past the black movie screen.
//! Usage: intro-video-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY APP.ipa...

mod common;

use common::Device;
use portquarry_mobile::ScreenFrame;
use std::fs::{self, File};
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The first imported icon on the second Home screen page, after Stocks and Utilities.
const ICON: (f32, f32) = (198.0, 62.0);

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output, apps @ ..] = args.as_slice() else {
        return Err(io::Error::other("usage: intro-video-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY APP.ipa..."));
    };
    let output = Path::new(output);
    let mut failures = Vec::new();
    for app in apps {
        let app = PathBuf::from(app);
        let name = app.file_stem().unwrap().to_string_lossy().into_owned();
        let directory = output.join(&name);
        fs::create_dir_all(&directory)?;
        match open(Path::new(root), &directory, &app) {
            Ok(report) => println!("PASS: {name}: {report}"),
            Err(error) => {
                println!("FAIL: {name}: {error}");
                failures.push(name);
            }
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(io::Error::other(format!("failed: {}", failures.join(", "))))
    }
}

fn open(root: &Path, output: &Path, app: &Path) -> io::Result<String> {
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let mut device = Device::unlocked_with(root, output, scratch.path(), &[app.to_owned()])?;
    device.drag((280.0, 250.0), (40.0, 250.0), 20)?;
    device.run(Duration::from_millis(200))?;
    device.touch(portquarry_runtime::TouchPhase::Up, (40.0, 250.0));
    device.run(Duration::from_secs(2))?;
    let home = device.frame.clone().unwrap();
    device.log = Some(BufWriter::new(File::create(output.join("guest.log"))?));
    device.tap(ICON)?;
    device.wait("the game", 60, |frame| !same_icon(frame, &home))?;
    let start = Instant::now();
    // The game shows its splash screen first, then the movie, which without a picture is black.
    let mut splash = false;
    let mut black_since: Option<Duration> = None;
    while start.elapsed() < Duration::from_secs(150) {
        device.run(Duration::from_millis(500))?;
        let frame = device.frame.as_ref().unwrap();
        if same_icon(frame, &home) {
            device.save("failed")?;
            return Err(io::Error::other(format!("the game quit {} s after the tap", start.elapsed().as_secs())));
        }
        let now = start.elapsed();
        if black(frame) {
            if splash {
                black_since.get_or_insert(now);
            }
            continue;
        }
        if !splash {
            splash = true;
            continue;
        }
        if let Some(since) = black_since {
            if now - since >= Duration::from_secs(2) {
                device.save("after")?;
                return Ok(format!(
                    "the movie ended by itself {} s after the tap, {} s after it began",
                    now.as_secs(),
                    (now - since).as_secs()
                ));
            }
            black_since = None;
        }
    }
    device.save("failed")?;
    Err(io::Error::other(match black_since {
        Some(since) => format!("the screen stayed black from {} s after the tap", since.as_secs()),
        None => "the movie screen never appeared".into(),
    }))
}

fn black(frame: &ScreenFrame) -> bool {
    let (width, height) = (frame.width as usize, frame.height as usize);
    (0..height).step_by(37).all(|y| (0..width).step_by(29).all(|x| frame.rgb_pixel(x, y).iter().all(|&value| value < 16)))
}

/// Whether the icon's slot looks as it does on the Home screen in `home`.
fn same_icon(frame: &ScreenFrame, home: &ScreenFrame) -> bool {
    let (x, y) = ((ICON.0 * 2.0) as usize, (ICON.1 * 2.0) as usize);
    (0..8).all(|step| frame.rgb_pixel(x - 20 + step * 6, y) == home.rgb_pixel(x - 20 + step * 6, y))
}
