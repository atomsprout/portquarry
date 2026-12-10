//! Opens each given SPY mouse IPA from a fresh Home screen and checks the game gets to its
//! main menu without aborting; 1.1 opens its first level there instead on a first launch.
//! Usage: spymouse-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY APP.ipa...

mod common;

use common::{near, Device};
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
        return Err(io::Error::other("usage: spymouse-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY APP.ipa..."));
    };
    let output = Path::new(output);
    let mut failures = Vec::new();
    for app in apps {
        let app = PathBuf::from(app);
        let name = app.file_stem().unwrap().to_string_lossy().into_owned();
        let directory = output.join(&name);
        fs::create_dir_all(&directory)?;
        match open(Path::new(root), &directory, &app) {
            Ok(time) => println!("PASS: {name} reached its main menu {} s after the tap", time.as_secs()),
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

fn open(root: &Path, output: &Path, app: &Path) -> io::Result<Duration> {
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
    let mut previous: Option<ScreenFrame> = None;
    let mut still_taps = 0;
    while start.elapsed() < Duration::from_secs(150) {
        let frame = device.frame.clone().unwrap();
        // The intro video does not play here and leaves the screen black; a tap skips it.
        // Later versions wait on a still "touch to continue" screen.
        let still = previous.as_ref().is_some_and(|previous| previous.argb == frame.argb);
        if black(&frame) || still && still_taps < 3 {
            still_taps += usize::from(still);
            device.tap((160.0, 240.0))?;
        }
        previous = Some(frame);
        device.run(Duration::from_secs(5))?;
        let frame = device.frame.as_ref().unwrap();
        if same_icon(frame, &home) {
            device.save("failed")?;
            return Err(io::Error::other(format!("the game quit {} s after the tap", start.elapsed().as_secs())));
        }
        if shows_menu(frame) {
            let reached = start.elapsed();
            // It must keep running there.
            device.run(Duration::from_secs(10))?;
            if device.frame.as_ref().is_some_and(|frame| same_icon(frame, &home)) {
                return Err(io::Error::other("the game quit at its main menu"));
            }
            device.save("menu")?;
            return Ok(reached);
        }
    }
    device.save("failed")?;
    Err(io::Error::other("the main menu did not appear"))
}

/// The main menu with its orange settings and help buttons, or in 1.1, whose first launch goes
/// straight into the first level, that level with its orange menu buttons.
fn shows_menu(frame: &ScreenFrame) -> bool {
    const ORANGE: [u8; 3] = [0xff, 0x6c, 0x1b];
    near(frame, 20, 815, ORANGE, 24) && near(frame, 20, 900, ORANGE, 24)
        || near(frame, 620, 934, ORANGE, 24) && near(frame, 612, 26, [0xff, 0xfa, 0xed], 24)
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
