//! Picks United Kingdom as the Region Format in the original Settings app. Settings' status
//! bar, which the runtime draws, and the Home screen, which keeps running, must hear it as on
//! a phone and show their clocks in 24-hour time, and Weather its Celsius icon.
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
    if !weather_icon(device.frame.as_ref().unwrap()) {
        device.save("home-before")?;
        return Err(io::Error::other("the Weather icon is blank to begin with"));
    }

    // Settings > General > International > Region Format > United Kingdom. The region list
    // opens scrolled to United States, with United Kingdom right above it.
    device.tap(SETTINGS)?;
    device.wait("Settings", 30, |frame| !shows_home(frame))?;
    device.run(Duration::from_secs(4))?;
    if !twelve_hour_clock(device.frame.as_ref().unwrap()) {
        device.save("settings")?;
        return Err(io::Error::other("Settings' status bar clock is not in 12-hour time with AM or PM"));
    }
    println!("PASS: Settings' status bar shows the time like the Home screen, with AM or PM");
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
    device.wait("Settings' status bar clock in 24-hour time", 10, |frame| !twelve_hour_clock(frame))?;
    device.save("region-picked")?;
    println!("PASS: Settings' status bar changed to the new region's 24-hour time at once");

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
    device.wait("the Weather icon", 10, weather_icon)?;
    println!("PASS: the Weather icon shows its Celsius picture for the new region");
    Ok(())
}

/// Whether the Weather icon, third in the second row, shows the sun of its Fahrenheit or
/// Celsius picture rather than a blank icon.
fn weather_icon(frame: &ScreenFrame) -> bool {
    let sun = (340..454)
        .flat_map(|x| (243..357).map(move |y| (x, y)))
        .filter(|&(x, y)| matches!(frame.rgb_pixel(x, y), [r, g, b] if r > 220 && g > 140 && b < 90))
        .count();
    sun > 800
}

/// Whether the status bar clock has AM or PM after it, which makes it wider:
/// "1:31 PM" is about 100 pixels wide, "13:31" about 65. The Home screen draws it white, an
/// app's blue status bar light grey.
fn twelve_hour_clock(frame: &ScreenFrame) -> bool {
    let columns: Vec<_> = (180..460)
        .filter(|&x| (6..34).any(|y| frame.rgb_pixel(x, y).iter().all(|&value| value > 170)))
        .collect();
    match (columns.first(), columns.last()) {
        (Some(first), Some(last)) => last - first > 85,
        _ => false,
    }
}
