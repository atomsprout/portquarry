//! At 10% SpringBoard shows its Low Battery alert. Dismissing it and then opening apps must leave
//! SpringBoard running (#64): it tells backboardd it has no alert application any more.

mod common;

use common::{near, shows_home, shows_settings, Device, SETTINGS};
use portquarry_mobile::ScreenFrame;
use portquarry_runtime::{BatteryState, HostBattery};
use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

const NOTES: (f32, f32) = (46.0, 238.0);
/// The alert's Dismiss button.
const DISMISS: (f32, f32) = (160.0, 282.0);

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output] = args.as_slice() else {
        return Err(io::Error::other("usage: low-battery-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY"));
    };
    let output = Path::new(output);
    fs::create_dir_all(output)?;
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let mut device = Device::unlocked(Path::new(root), output, scratch.path())?;

    device.session.touch_inbox().post_battery(HostBattery::new(10, BatteryState::Unplugged));
    device.wait("the Low Battery alert", 15, shows_alert)?;
    device.run(Duration::from_secs(1))?;
    device.save("alert")?;
    device.tap(DISMISS)?;
    device.wait("the Home screen without the alert", 10, shows_home)?;
    device.run(Duration::from_secs(2))?;
    println!("PASS: the Low Battery alert was shown and dismissed");

    device.tap(SETTINGS)?;
    device.wait("Settings", 30, shows_settings)?;
    device.run(Duration::from_secs(2))?;
    device.save("settings")?;
    device.home()?;
    device.tap(NOTES)?;
    device.wait("Notes", 30, |frame| !shows_home(frame))?;
    device.run(Duration::from_secs(2))?;
    device.save("notes")?;
    device.home()?;
    println!("PASS: apps opened after the Low Battery alert");
    Ok(())
}

/// The alert's dark blue box covers the middle of the Home screen.
fn shows_alert(frame: &ScreenFrame) -> bool {
    !shows_home(frame) && near(frame, 320, 520, [0x18, 0x28, 0x50], 40) && near(frame, 100, 470, [0x18, 0x28, 0x50], 40)
}
