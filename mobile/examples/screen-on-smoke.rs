//! An app that turns off UIApplication's idle timer keeps the host's screen on while it is in
//! front, as it keeps an iPhone's screen on; turning it on again or Home lets the host's screen
//! lock again. The hosts poll the same answer each frame through `pq_guest_wants_screen_on` and
//! `nativeGuestWantsScreenOn`. Usage: screen-on-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY ScreenOnProbe.ipa
//!
//! ScreenOnProbe (tests/screen-on-probe) turns the idle timer off at launch and fills the screen
//! with one colour; each tap turns the timer on or off again and changes the colour. It is opened
//! from the second Home screen page, tapped twice, left with Home, opened again (it resumes with
//! the idle timer still off) and left again.

mod common;

use common::{near, shows_home, Device};
use portquarry_mobile::ScreenFrame;
use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// The third slot of the second page's first row, after Stocks and Utilities.
const ICON: (f32, f32) = (198.0, 62.0);
const MIDDLE: (f32, f32) = (160.0, 240.0);
/// ScreenOnProbe's colours: red 0.1, green 0.8 and blue 0.2 while the idle timer is off, and
/// white 0.3 while it is on. The probe links before iOS 6, so UIKit draws its windows into an
/// alpha-last image context; read as alpha-first, the green showed as purple (204, 51, 255).
const GREEN: [u8; 3] = [26, 204, 51];
const GREY: [u8; 3] = [77, 77, 77];

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output, app] = args.as_slice() else {
        return Err(io::Error::other("usage: screen-on-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY ScreenOnProbe.ipa"));
    };
    let output = Path::new(output);
    fs::create_dir_all(output)?;
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let mut device = Device::unlocked_with(Path::new(root), output, scratch.path(), &[app.into()])?;
    check(!wants_screen_on(&device), "the Home screen lets the host's screen lock")?;
    next_page(&mut device)?;
    let page = device.frame.clone().unwrap();

    device.tap(ICON)?;
    device.wait("ScreenOnProbe", 120, |frame| !same(frame, &page) && solid(frame))?;
    device.run(Duration::from_secs(1))?;
    settle(&mut device, true)?;
    device.save("opened")?;
    let timer_off = |frame: &ScreenFrame| solid(frame) && near(frame, 320, 480, GREEN, 8);
    check(timer_off(device.frame.as_ref().unwrap()), "the app shows the green it set")?;
    check(wants_screen_on(&device), "the app that turned off its idle timer keeps the host's screen on")?;

    device.tap(MIDDLE)?;
    device.wait("the idle timer back on", 20, |frame| solid(frame) && near(frame, 320, 480, GREY, 8))?;
    settle(&mut device, false)?;
    check(!wants_screen_on(&device), "turning the idle timer on again lets the host's screen lock")?;
    device.run(Duration::from_secs(1))?;
    device.tap(MIDDLE)?;
    device.wait("the idle timer off again", 20, timer_off)?;
    settle(&mut device, true)?;
    check(wants_screen_on(&device), "turning it off again keeps the host's screen on")?;

    device.session.return_home()?;
    device.wait("the second Home screen page", 120, |frame| same(frame, &page))?;
    settle(&mut device, false)?;
    check(!wants_screen_on(&device), "Home lets the host's screen lock")?;

    device.tap(ICON)?;
    device.wait("ScreenOnProbe again", 120, timer_off)?;
    settle(&mut device, true)?;
    device.save("resumed")?;
    check(wants_screen_on(&device), "the resumed app still keeps the host's screen on")?;
    device.session.return_home()?;
    device.wait("the second Home screen page", 120, |frame| same(frame, &page))?;
    settle(&mut device, false)?;
    check(!wants_screen_on(&device), "Home again lets the host's screen lock")?;
    Ok(())
}

fn wants_screen_on(device: &Device) -> bool {
    device.session.touch_inbox().wants_screen_on()
}

/// Runs until the guest reports `wanted`, for at most five seconds, as a host polls each frame.
fn settle(device: &mut Device, wanted: bool) -> io::Result<()> {
    let start = Instant::now();
    while wants_screen_on(device) != wanted && start.elapsed() < Duration::from_secs(5) {
        device.run(Duration::from_millis(50))?;
    }
    Ok(())
}

fn check(passed: bool, what: &str) -> io::Result<()> {
    if passed {
        println!("PASS: {what}");
        Ok(())
    } else {
        Err(io::Error::other(format!("FAIL: {what}")))
    }
}

/// One colour all over, as ScreenOnProbe shows, rather than the black of its launch.
fn solid(frame: &ScreenFrame) -> bool {
    let middle = frame.rgb_pixel(320, 480);
    middle.iter().any(|&value| value > 40)
        && [(40, 40), (600, 40), (40, 920), (600, 920)].iter().all(|&(x, y)| near(frame, x, y, middle, 8))
}

/// Whether the frame shows the second page as it was: its first row matches, apart from a few pixels.
fn same(frame: &ScreenFrame, page: &ScreenFrame) -> bool {
    let mut changed = 0;
    for y in (60..200).step_by(4) {
        for x in (20..620).step_by(4) {
            let (a, b) = (frame.rgb_pixel(x, y), page.rgb_pixel(x, y));
            if a.iter().zip(b).any(|(&a, b)| a.abs_diff(b) > 24) {
                changed += 1;
            }
        }
    }
    changed < 100 && !shows_home(frame)
}

fn next_page(device: &mut Device) -> io::Result<()> {
    device.drag((280.0, 250.0), (40.0, 250.0), 20)?;
    device.run(Duration::from_millis(200))?;
    device.touch(portquarry_runtime::TouchPhase::Up, (40.0, 250.0));
    device.run(Duration::from_secs(2))
}
