//! Checks that Spotlight leaves the Home screen pages as they were (#53): the reporter saw icons
//! turn nearly transparent, or swap places with their names, on any page after using Spotlight.
//! Saves both Home pages, then goes through the ways in and out of Spotlight several times, and
//! after each compares both pages with the first pictures.
//! Usage: spotlight-icons-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY [APP.ipa ...]

mod common;

use common::{shows_home, slow_down, Device};
use portquarry_mobile::ScreenFrame;
use portquarry_runtime::TouchPhase;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// "n" and "o" on the search page's keyboard.
const KEYS: [(f32, f32); 2] = [(224.0, 403.0), (272.0, 295.0)];
/// The search field's clear button.
const CLEAR: (f32, f32) = (297.0, 43.0);
/// The first row of search results.
const RESULT: (f32, f32) = (160.0, 95.0);
/// The status bar's clock changes; compare below it.
const TOP: usize = 44;

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output, apps @ ..] = args.as_slice() else {
        return Err(io::Error::other("usage: spotlight-icons-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY [APP.ipa ...]"));
    };
    let output = Path::new(output);
    fs::create_dir_all(output)?;
    let apps: Vec<PathBuf> = apps.iter().map(PathBuf::from).collect();
    let rounds: usize = std::env::var("PQ_ROUNDS").ok().and_then(|value| value.parse().ok()).unwrap_or(3);
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let mut device = Device::unlocked_with(Path::new(root), output, scratch.path(), &apps)?;

    let (first, second) = pages(&mut device, "baseline")?;
    // PQ_SLOW_HOST=N gives the guest about 1/N of this Mac, as on a slow phone.
    let slow = std::env::var("PQ_SLOW_HOST").ok().and_then(|factor| factor.parse::<u32>().ok()).filter(|&factor| factor > 1);
    let helper = slow.map(slow_down).transpose()?;
    let mut failures = Vec::new();
    for round in 0..rounds {
        let ways: [(&str, fn(&mut Device) -> io::Result<()>); 5] = [
            ("open and swipe back", |device| {
                open_search(device)?;
                swipe(device, (280.0, 240.0), (40.0, 240.0))
            }),
            ("type and swipe back", |device| {
                open_search(device)?;
                type_query(device)?;
                swipe(device, (280.0, 240.0), (40.0, 240.0))
            }),
            ("type and press Home", |device| {
                open_search(device)?;
                type_query(device)?;
                device.session.return_home()?;
                device.run(Duration::from_millis(800))
            }),
            ("open a search result and press Home", |device| {
                open_search(device)?;
                type_query(device)?;
                device.tap(RESULT)?;
                device.run(Duration::from_secs(4))?;
                device.session.return_home()?;
                device.run(Duration::from_millis(1500))
            }),
            ("Home from page 2 twice", |device| {
                swipe(device, (280.0, 240.0), (40.0, 240.0))?;
                device.session.return_home()?;
                device.run(Duration::from_millis(1500))?;
                device.session.return_home()?;
                device.run(Duration::from_millis(2000))?;
                device.session.return_home()?;
                device.run(Duration::from_millis(800))
            }),
        ];
        for (index, (name, way)) in ways.into_iter().enumerate() {
            way(&mut device)?;
            device.wait(&format!("the Home screen after {name}"), 10, shows_home)?;
            device.run(Duration::from_secs(1))?;
            let tag = format!("r{round}-{index}");
            let (now_first, now_second) = pages(&mut device, &tag)?;
            let a = differing(&first, &now_first);
            let b = differing(&second, &now_second);
            println!("round {round} {name}: page 1 differs in {a} pixels, page 2 in {b}");
            if a > 400 || b > 400 {
                failures.push(format!("{name} (round {round}): page 1 {a}, page 2 {b} pixels differ; see {tag}-*.ppm"));
            }
        }
    }
    if let Some(mut helper) = helper {
        // The helper continues this process before it exits.
        Command::new("kill").arg(helper.id().to_string()).status()?;
        helper.wait()?;
    }
    if !failures.is_empty() {
        return Err(io::Error::other(format!("Home pages changed after Spotlight:\n{}", failures.join("\n"))));
    }
    println!("PASS: both Home pages stayed the same through {rounds} rounds of Spotlight");
    Ok(())
}

/// Pictures of the first and second Home pages; ends on the first.
fn pages(device: &mut Device, tag: &str) -> io::Result<(ScreenFrame, ScreenFrame)> {
    device.run(Duration::from_millis(500))?;
    device.save(&format!("{tag}-page1"))?;
    let first = device.frame.clone().unwrap();
    swipe(device, (280.0, 240.0), (40.0, 240.0))?;
    device.run(Duration::from_millis(1200))?;
    device.save(&format!("{tag}-page2"))?;
    let second = device.frame.clone().unwrap();
    swipe(device, (40.0, 240.0), (280.0, 240.0))?;
    device.wait("the first Home page", 10, shows_home)?;
    device.run(Duration::from_millis(800))?;
    Ok((first, second))
}

fn differing(a: &ScreenFrame, b: &ScreenFrame) -> usize {
    let mut count = 0;
    for y in TOP..a.height.min(b.height) as usize {
        for x in 0..a.width.min(b.width) as usize {
            let (p, q) = (a.rgb_pixel(x, y), b.rgb_pixel(x, y));
            if p.iter().zip(q).any(|(&u, v)| u.abs_diff(v) > 40) {
                count += 1;
            }
        }
    }
    count
}

fn open_search(device: &mut Device) -> io::Result<()> {
    swipe(device, (40.0, 240.0), (280.0, 240.0))?;
    device.wait("the search page", 10, |frame| !shows_home(frame))?;
    device.run(Duration::from_secs(2))
}

/// Clears the last search, which the page keeps without its keyboard, then types.
fn type_query(device: &mut Device) -> io::Result<()> {
    if !shows_keyboard(device.frame.as_ref().unwrap()) {
        device.tap(CLEAR)?;
        device.run(Duration::from_millis(1000))?;
    }
    for key in KEYS {
        device.tap(key)?;
        device.run(Duration::from_millis(1000))?;
    }
    Ok(())
}

fn swipe(device: &mut Device, from: (f32, f32), to: (f32, f32)) -> io::Result<()> {
    device.drag(from, to, 12)?;
    device.touch(TouchPhase::Up, to);
    device.run(Duration::from_millis(800))
}

/// Whether the keyboard is up: at the left edge, below the results, the wallpaper is dark.
fn shows_keyboard(frame: &ScreenFrame) -> bool {
    let [r, g, b] = frame.rgb_pixel(4, 760);
    r > 110 && g > 110 && b > 110
}
