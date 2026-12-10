//! Picks Simplified Chinese in the original Settings app. SpringBoard must relaunch in that
//! language, as it does on a phone, and still show the imported apps on its second page.
//! Usage: language-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY APP.ipa...

mod common;

use common::{shows_home, Device, SETTINGS};
use portquarry_mobile::ScreenFrame;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output, apps @ ..] = args.as_slice() else {
        return Err(io::Error::other("usage: language-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY APP.ipa..."));
    };
    if apps.is_empty() {
        return Err(io::Error::other("give at least one .ipa to import"));
    }
    let apps: Vec<PathBuf> = apps.iter().map(PathBuf::from).collect();
    let output = Path::new(output);
    fs::create_dir_all(output)?;
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let mut device = Device::unlocked_with(Path::new(root), output, scratch.path(), &apps)?;
    let english_home = device.frame.clone().unwrap();

    next_page(&mut device)?;
    let imported = device.frame.clone().unwrap();
    device.save("imported-english")?;
    previous_page(&mut device)?;

    // Settings > General > International > Language > 简体中文 > Done.
    device.tap(SETTINGS)?;
    device.wait("Settings", 30, |frame| !shows_home(frame))?;
    device.run(Duration::from_secs(4))?;
    for (point, scroll) in [((160.0, 360.0), true), ((160.0, 316.0), false), ((160.0, 97.0), true)] {
        device.tap(point)?;
        device.run(Duration::from_secs(2))?;
        if scroll {
            // The General list flicks to International; the language list is dragged without
            // momentum, which leaves 简体中文 in its second row from the bottom.
            let end = (160.0, if point.1 == 97.0 { 120.0 } else { 100.0 });
            // Small steps and a still finger: where scrolling starts and where it stops
            // vary by less than a row.
            let language_list = point.1 == 97.0;
            device.drag((160.0, 420.0), end, if language_list { 100 } else { 20 })?;
            device.run(Duration::from_millis(if language_list { 600 } else { 200 }))?;
            device.touch(portquarry_runtime::TouchPhase::Up, end);
            device.run(Duration::from_secs(2))?;
        }
    }
    device.save("languages")?;
    device.tap((160.0, 422.0))?;
    device.run(Duration::from_secs(1))?;
    device.tap((289.0, 41.0))?;

    let preferences = scratch.path().join("data/mobile/Library/Preferences/.GlobalPreferences.plist");
    let relaunch = device.wait("SpringBoard in the new language", 60, |frame| {
        shows_home(frame) && differs(frame, &english_home, (480, 700, 620, 750))
    })?;
    device.run(Duration::from_secs(3))?;
    device.save("home-chinese")?;
    let languages = plist::Value::from_file(&preferences).map_err(io::Error::other)?;
    let first = languages
        .as_dictionary()
        .and_then(|preferences| preferences.get("AppleLanguages"))
        .and_then(plist::Value::as_array)
        .and_then(|languages| languages.first())
        .and_then(plist::Value::as_string);
    if first != Some("zh-Hans") {
        return Err(io::Error::other(format!("the first guest language is {first:?}")));
    }
    println!("PASS: SpringBoard relaunched in zh-Hans {} ms after Done", relaunch.as_millis());

    next_page(&mut device)?;
    device.save("imported-chinese")?;
    let frame = device.frame.as_ref().unwrap();
    // The icons, without their labels, which are now in Chinese.
    for (index, left) in [36, 188, 340, 492].into_iter().enumerate().skip(2).take(apps.len()) {
        if differs(frame, &imported, (left, 70, left + 110, 180)) {
            return Err(io::Error::other(format!("imported app {index} is missing after the relaunch")));
        }
    }
    println!("PASS: the imported apps are still on the second Home screen page");
    Ok(())
}

fn next_page(device: &mut Device) -> io::Result<()> {
    device.drag((280.0, 250.0), (40.0, 250.0), 20)?;
    device.run(Duration::from_millis(200))?;
    device.touch(portquarry_runtime::TouchPhase::Up, (40.0, 250.0));
    device.run(Duration::from_secs(2))
}

fn previous_page(device: &mut Device) -> io::Result<()> {
    device.drag((40.0, 250.0), (280.0, 250.0), 20)?;
    device.run(Duration::from_millis(200))?;
    device.touch(portquarry_runtime::TouchPhase::Up, (280.0, 250.0));
    device.wait("the first Home screen page", 10, shows_home)?;
    device.run(Duration::from_secs(1))
}

/// Whether more than a few pixels of the region (left, top, right, bottom) differ.
fn differs(frame: &ScreenFrame, other: &ScreenFrame, (left, top, right, bottom): (usize, usize, usize, usize)) -> bool {
    let mut changed = 0;
    for y in top..bottom {
        for x in left..right {
            let (a, b) = (frame.rgb_pixel(x, y), other.rgb_pixel(x, y));
            if a.iter().zip(b).any(|(&a, b)| a.abs_diff(b) > 24) {
                changed += 1;
            }
        }
    }
    changed > (right - left) * (bottom - top) / 50
}
