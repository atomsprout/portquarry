//! Opens About and changes the date and time through the original Settings app.
//! Usage: settings-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY

mod common;

use common::{shows_home, Device, SETTINGS};
use portquarry_mobile::ScreenFrame;
use portquarry_runtime::TouchPhase;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output] = args.as_slice() else {
        return Err(io::Error::other(
            "usage: settings-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY",
        ));
    };
    let output = Path::new(output);
    fs::create_dir_all(output)?;
    let scratch = tempfile::Builder::new()
        .prefix("device-")
        .tempdir_in(output)?;
    let scratch_path = std::env::var_os("PQ_SETTINGS_SCRATCH")
        .map(PathBuf::from)
        .unwrap_or_else(|| scratch.path().to_path_buf());
    let mut device = Device::unlocked(Path::new(root), output, &scratch_path)?;

    // Reproduce the state an interrupted or older checkpointd write leaves behind:
    // a cache that has PhotoVideosSupported but no asset-format specifications.
    // Opening Settings must regenerate it before About asks PhotoLibraryServices
    // for its format table.
    let checkpoint = scratch_path.join("data/mobile/Library/Caches/Checkpoint.plist");
    if std::env::var_os("PQ_SETTINGS_BAD_MTIME").is_some() {
        fs::OpenOptions::new()
            .write(true)
            .open(&checkpoint)?
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1))?;
    } else {
        fs::create_dir_all(checkpoint.parent().unwrap())?;
        let mut incomplete = plist::Dictionary::new();
        incomplete.insert(
            "PhotoVideosSupported".into(),
            plist::Value::Boolean(true),
        );
        plist::Value::Dictionary(incomplete)
            .to_file_binary(&checkpoint)
            .map_err(io::Error::other)?;
    }

    device.tap(SETTINGS)?;
    device.wait("Settings", 30, |frame| !shows_home(frame))?;
    device.run(Duration::from_secs(4))?;
    tap(&mut device, (160.0, 360.0))?;
    device.run(Duration::from_secs(3))?;
    tap(&mut device, (160.0, 97.0))?;
    // About draws light cells in both places. On the frozen General page the first
    // point is in the blue selection, and the second is in the gap between groups.
    device.wait("the About page", 10, |frame| {
        [(540, 193), (480, 420)]
            .into_iter()
            .all(|(x, y)| frame.rgb_pixel(x, y).iter().all(|&channel| channel > 235))
    })?;
    device.save("about")?;
    let repaired = plist::Value::from_file(&checkpoint)
        .map_err(io::Error::other)?
        .into_dictionary()
        .ok_or_else(|| io::Error::other("the checkpoint cache is not a dictionary"))?;
    if !repaired
        .get("ImageSpecifications")
        .and_then(plist::Value::as_array)
        .is_some_and(|specifications| !specifications.is_empty())
    {
        return Err(io::Error::other(
            "the incomplete checkpoint cache was not repaired",
        ));
    }
    println!("PASS: About opened after the incomplete checkpoint cache was repaired");

    tap(&mut device, (44.0, 40.0))?;
    device.drag((160.0, 420.0), (160.0, 100.0), 20)?;
    device.touch(TouchPhase::Up, (160.0, 100.0));
    device.run(Duration::from_secs(2))?;
    tap(&mut device, (160.0, 228.0))?;
    let automatic_switch = (273.0, 162.0);
    if !automatic_time(device.frame.as_ref().unwrap()) {
        tap(&mut device, automatic_switch)?;
        device.wait("automatic time on", 10, automatic_time)?;
    }
    tap(&mut device, automatic_switch)?;
    device.wait("the manual date and time row", 10, |frame| {
        !automatic_time(frame)
            && frame
                .rgb_pixel(540, 500)
                .iter()
                .all(|&channel| channel > 235)
    })?;
    tap(&mut device, (160.0, 250.0))?;
    tap(&mut device, (160.0, 141.0))?;
    device.save("date-before")?;
    tap(&mut device, (260.0, 329.0))?; // One year earlier.
    let offset_file = scratch_path.join("data/.portquarry-clock-offset");
    let offset = || -> io::Result<i64> {
        fs::read_to_string(&offset_file)?
            .split_whitespace()
            .next()
            .ok_or_else(|| io::Error::other("missing clock offset"))?
            .parse()
            .map_err(io::Error::other)
    };
    let date_offset = offset()?;
    if !(-367 * 86_400_000_000..-364 * 86_400_000_000).contains(&date_offset) {
        return Err(io::Error::other(format!(
            "unexpected clock offset after changing the year: {date_offset}"
        )));
    }
    device.save("date-after")?;

    tap(&mut device, (160.0, 185.0))?;
    let clock = status_clock(device.frame.as_ref().unwrap());
    tap(&mut device, (110.0, 417.0))?; // Next hour on the wheel.
    device.wait("the new status bar time", 10, |frame| {
        status_clock(frame) != clock && !shows_home(frame)
    })?;
    if offset()?.abs_diff(date_offset) < 1_800_000_000 {
        return Err(io::Error::other(
            "changing the hour did not update the guest clock",
        ));
    }
    device.save("time-after")?;
    println!("PASS: Changing the year and hour updated the guest clock and status bar");

    tap(&mut device, (44.0, 40.0))?;
    tap(&mut device, automatic_switch)?;
    device.wait("automatic time restored", 10, automatic_time)?;
    if offset()? != 0 {
        return Err(io::Error::other(
            "automatic time did not clear the manual offset",
        ));
    }
    device.save("automatic-time")?;
    println!("PASS: Set Automatically restored the host time");
    Ok(())
}

fn tap(device: &mut Device, point: (f32, f32)) -> io::Result<()> {
    device.tap(point)?;
    device.run(Duration::from_millis(1250))
}

fn automatic_time(frame: &ScreenFrame) -> bool {
    let [red, _, blue] = frame.rgb_pixel(460, 323);
    red < 100 && blue > 150
}

fn status_clock(frame: &ScreenFrame) -> Vec<[u8; 3]> {
    (180..460)
        .flat_map(|x| (6..34).map(move |y| frame.rgb_pixel(x, y)))
        .collect()
}
