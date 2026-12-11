//! The host's Guest network access setting shows in iOS 6 as Wi-Fi: with it off the status bar
//! has no Wi-Fi bars; turned on while iOS 6 runs, SpringBoard's status bar gains Wi-Fi bars,
//! Settings names the joined network and the Wi-Fi page checks it; turned off again, the bars
//! and the check go. Neither an idle boot nor Settings makes a blocked network attempt that the
//! host would tell the user about.
mod common;

use common::{shows_home, shows_settings, Device, SETTINGS};
use portquarry_mobile::ScreenFrame;
use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

const WIFI_ROW: (f32, f32) = (160.0, 150.0);

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output] = args.as_slice() else {
        return Err(io::Error::other("usage: network-status-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY"));
    };
    let output = Path::new(output);
    fs::create_dir_all(output)?;
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let mut device = Device::unlocked_with_network(Path::new(root), output, scratch.path(), &[], None, false)?;
    device.run(Duration::from_secs(3))?;
    expect(&device, "home-offline", "the Home screen offline shows Wi-Fi bars", |frame| !home_wifi_bars(frame))?;
    no_blocked_attempts("an idle boot")?;

    device.session.set_network(true);
    let waited = device.wait("Wi-Fi bars on the Home screen", 20, home_wifi_bars)?;
    device.save("home-online")?;
    println!("Wi-Fi bars appeared {} ms after Guest network access was turned on", waited.as_millis());

    device.tap(SETTINGS)?;
    device.wait("Settings", 30, shows_settings)?;
    device.run(Duration::from_secs(2))?;
    expect(&device, "settings-online", "Settings names no joined network", |frame| {
        wifi_bars(frame) && joined_network_named(frame)
    })?;
    device.tap(WIFI_ROW)?;
    device.wait("the joined network's check", 20, joined_network_checked)?;
    device.save("wifi-online")?;

    device.session.set_network(false);
    device.wait("the Wi-Fi page without the joined network", 20, |frame| {
        !wifi_bars(frame) && !joined_network_checked(frame)
    })?;
    device.run(Duration::from_secs(2))?; // The list of networks folds away.
    expect(&device, "wifi-offline", "the Wi-Fi page still checks a network", |frame| {
        !wifi_bars(frame) && !joined_network_checked(frame)
    })?;
    if shows_home(device.frame.as_ref().unwrap()) {
        return Err(io::Error::other("Settings closed"));
    }
    no_blocked_attempts("Settings")?;
    println!("PASS: Wi-Fi follows Guest network access in the status bar and Settings");
    Ok(())
}

fn no_blocked_attempts(what: &str) -> io::Result<()> {
    match portquarry_runtime::blocked_network_attempts() {
        0 => Ok(()),
        blocked => Err(io::Error::other(format!("{what} made {blocked} blocked network attempts"))),
    }
}

fn expect(device: &Device, name: &str, failure: &str, check: impl Fn(&ScreenFrame) -> bool) -> io::Result<()> {
    device.save(name)?;
    match &device.frame {
        Some(frame) if check(frame) => Ok(()),
        _ => Err(io::Error::other(format!("{failure}; see {name}.ppm"))),
    }
}

/// The light grey Wi-Fi bars after SpringBoard's "Searching…".
fn home_wifi_bars(frame: &ScreenFrame) -> bool {
    white(frame, 165..215)
}

/// The Wi-Fi bars at the left of an app's status bar, which has no carrier.
fn wifi_bars(frame: &ScreenFrame) -> bool {
    white(frame, 8..48)
}

fn white(frame: &ScreenFrame, columns: std::ops::Range<usize>) -> bool {
    let area = columns.flat_map(|x| (2..36).map(move |y| (x, y)));
    area.filter(|&(x, y)| frame.rgb_pixel(x, y).iter().all(|&value| value >= 180)).count() > 40
}

/// The Wi-Fi row's blue value reaches far left of where "Off" would be.
fn joined_network_named(frame: &ScreenFrame) -> bool {
    (300..440).any(|x| (270..296).any(|y| blue(frame.rgb_pixel(x, y))))
}

/// The check beside the first network on the Wi-Fi page, wherever the list has moved.
fn joined_network_checked(frame: &ScreenFrame) -> bool {
    (36..70).any(|x| (300..400).any(|y| blue(frame.rgb_pixel(x, y))))
}

fn blue([red, green, blue]: [u8; 3]) -> bool {
    blue > 120 && blue > red.saturating_add(50) && blue > green.saturating_add(20)
}
