//! Picks United Kingdom as the Region Format in the original Settings app. The Home screen,
//! which keeps running, must hear it as on a phone and show its clock in 24-hour time.
//! Usage: region-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY

mod common;

use common::{shows_home, Device, SETTINGS};
use portquarry_mobile::ScreenFrame;
use portquarry_runtime::TouchPhase;
use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output] = args.as_slice() else {
        return Err(io::Error::other("usage: region-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY"));
    };
    let output = Path::new(output);
    fs::create_dir_all(output)?;
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let mut device = Device::unlocked(Path::new(root), output, scratch.path())?;
    if !twelve_hour_clock(device.frame.as_ref().unwrap()) {
        device.save("home-before")?;
        return Err(io::Error::other("the Home screen's clock is not in 12-hour time to begin with"));
    }

    // Settings > General > International > Region Format > United Kingdom. The region list
    // opens scrolled to United States, with United Kingdom right above it.
    device.tap(SETTINGS)?;
    device.wait("Settings", 30, |frame| !shows_home(frame))?;
    device.run(Duration::from_secs(4))?;
    device.tap((160.0, 360.0))?;
    device.run(Duration::from_secs(2))?;
    device.drag((160.0, 420.0), (160.0, 100.0), 20)?;
    device.run(Duration::from_millis(200))?;
    device.touch(TouchPhase::Up, (160.0, 100.0));
    device.run(Duration::from_secs(2))?;
    for point in [(160.0, 316.0), (160.0, 233.0)] {
        device.tap(point)?;
        device.run(Duration::from_secs(3))?;
    }
    device.save("regions")?;
    device.tap((160.0, 228.0))?;
    device.run(Duration::from_secs(3))?;
    device.save("region-picked")?;

    let preferences = scratch.path().join("data/mobile/Library/Preferences/.GlobalPreferences.plist");
    let preferences = plist::Value::from_file(&preferences).map_err(io::Error::other)?;
    let locale = preferences
        .as_dictionary()
        .and_then(|preferences| preferences.get("AppleLocale"))
        .and_then(plist::Value::as_string);
    if locale != Some("en_GB") {
        return Err(io::Error::other(format!("the guest region format is {locale:?}")));
    }
    println!("PASS: Settings saved the en_GB region format");

    device.home()?;
    device.wait("the Home screen's clock in 24-hour time", 10, |frame| {
        shows_home(frame) && !twelve_hour_clock(frame)
    })?;
    device.save("home-after")?;
    println!("PASS: the running Home screen shows its clock in the new region's 24-hour time");
    Ok(())
}

/// Whether the Home screen's status bar clock has AM or PM after it, which makes it wider:
/// "1:31 PM" is about 100 pixels wide, "13:31" about 65.
fn twelve_hour_clock(frame: &ScreenFrame) -> bool {
    let columns: Vec<_> = (180..460)
        .filter(|&x| (6..34).any(|y| frame.rgb_pixel(x, y).iter().all(|&value| value > 200)))
        .collect();
    match (columns.first(), columns.last()) {
        (Some(first), Some(last)) => last - first > 85,
        _ => false,
    }
}
