//! Opens Settings, scrolls it, goes Home and closes it in the multitasking bar as on a phone:
//! double Home, hold the icon until it jiggles, tap its minus badge. The next launch must start
//! afresh at the top of the list instead of resuming the scrolled one.

mod common;

use common::{near, shows_home, shows_settings, Device, SETTINGS};
use portquarry_mobile::ScreenFrame;
use portquarry_runtime::TouchPhase;
use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

/// The first icon of the multitasking bar, the app used last.
const BAR_ICON: (f32, f32) = (45.0, 430.0);
/// Its red minus badge while the icons jiggle.
const MINUS: (f32, f32) = (18.0, 404.0);

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output] = args.as_slice() else {
        return Err(io::Error::other("usage: app-switcher-kill-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY"));
    };
    let output = Path::new(output);
    fs::create_dir_all(output)?;
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let mut device = Device::unlocked(Path::new(root), output, scratch.path())?;

    device.tap(SETTINGS)?;
    device.wait("Settings", 30, shows_settings)?;
    device.run(Duration::from_secs(3))?;
    device.drag((160.0, 400.0), (160.0, 200.0), 30)?;
    device.run(Duration::from_millis(600))?;
    device.touch(TouchPhase::Up, (160.0, 200.0));
    device.run(Duration::from_secs(2))?;
    if device.frame.as_ref().is_some_and(shows_settings) {
        device.save("failed")?;
        return Err(io::Error::other("Settings did not scroll"));
    }
    device.save("scrolled")?;
    device.home()?;

    device.double_home()?;
    device.wait("the multitasking bar with Settings", 5, shows_bar_icon)?;
    device.save("switcher")?;
    device.touch(TouchPhase::Down, BAR_ICON);
    device.run(Duration::from_millis(1500))?;
    device.touch(TouchPhase::Up, BAR_ICON);
    device.wait("the minus badge", 5, shows_minus)?;
    device.save("jiggling")?;
    device.tap(MINUS)?;
    device.wait("an empty multitasking bar", 5, |frame| !shows_bar_icon(frame) && !shows_minus(frame))?;
    device.run(Duration::from_millis(500))?;
    device.save("closed")?;
    println!("PASS: Settings was closed in the multitasking bar");

    device.home()?;
    device.tap(SETTINGS)?;
    device.wait("Settings at the top of its list", 30, shows_settings)?;
    device.run(Duration::from_secs(2))?;
    if !device.frame.as_ref().is_some_and(shows_settings) {
        device.save("failed")?;
        return Err(io::Error::other("Settings did not stay at the top of its list"));
    }
    device.save("reopened")?;
    println!("PASS: Settings started afresh after it was closed");

    // The new process is suspended and resumed as usual.
    device.drag((160.0, 400.0), (160.0, 200.0), 30)?;
    device.run(Duration::from_millis(600))?;
    device.touch(TouchPhase::Up, (160.0, 200.0));
    device.run(Duration::from_secs(2))?;
    device.home()?;
    device.tap(SETTINGS)?;
    device.wait("the scrolled Settings list", 8, |frame| !shows_home(frame) && !shows_settings(frame))?;
    device.run(Duration::from_secs(1))?;
    if device.frame.as_ref().is_some_and(shows_settings) {
        device.save("failed")?;
        return Err(io::Error::other("the new Settings process did not resume"));
    }
    device.home()?;
    println!("PASS: the new Settings process resumed where it was");
    Ok(())
}

/// The Settings gears in the multitasking bar below the raised Home screen.
fn shows_bar_icon(frame: &ScreenFrame) -> bool {
    near(frame, 90, 860, [0xb4; 3], 30) && near(frame, 90, 880, [0x76; 3], 30)
}

fn shows_minus(frame: &ScreenFrame) -> bool {
    near(frame, 36, 796, [0xcf, 0, 0], 40)
}
