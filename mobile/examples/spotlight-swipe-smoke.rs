//! Types on the original Spotlight search page, then leaves it with a swipe and with the Home
//! button, and checks that the first Home page is shown in place each time. Input goes through
//! the same inbox as on a phone. Typing "abc", which no app matches, lists the Search Web and
//! Search Wikipedia group once.

mod common;

use common::{shows_home, Device};
use portquarry_mobile::ScreenFrame;
use portquarry_runtime::TouchPhase;
use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

/// "n" and "o" on the search page's keyboard.
const KEYS: [(f32, f32); 2] = [(224.0, 403.0), (272.0, 295.0)];
/// "a", "b" and "c".
const ABC: [(f32, f32); 3] = [(32.0, 349.0), (192.0, 403.0), (128.0, 403.0)];
const DELETE: (f32, f32) = (299.0, 403.0);

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output] = args.as_slice() else {
        return Err(io::Error::other("usage: spotlight-swipe-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY"));
    };
    let output = Path::new(output);
    fs::create_dir_all(output)?;
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let mut device = Device::unlocked(Path::new(root), output, scratch.path())?;

    open_search(&mut device)?;
    swipe(&mut device, (280.0, 240.0), (40.0, 240.0))?;
    device.wait("the Home screen after swiping back from an empty search", 10, shows_home)?;
    println!("PASS: swiped back from the empty search page");

    open_search(&mut device)?;
    for key in ABC {
        device.tap(key)?;
        device.run(Duration::from_millis(1000))?;
    }
    // Each letter is a new query; the group must not pile up after the queries end.
    device.wait("the Search Web group", 10, |frame| safari_icon(frame, 0))?;
    device.run(Duration::from_secs(3))?;
    device.save("search-abc")?;
    let frame = device.frame.as_ref().unwrap();
    if !safari_icon(frame, 0) || safari_icon(frame, 1) {
        return Err(io::Error::other("searching for \"abc\" did not list the Search Web group once"));
    }
    println!("PASS: searching for \"abc\" listed the Search Web group once");
    for _ in ABC {
        device.tap(DELETE)?;
        device.run(Duration::from_millis(1000))?;
    }
    type_query(&mut device)?;
    device.save("search-typed")?;
    swipe(&mut device, (280.0, 240.0), (40.0, 240.0))?;
    device.wait("the Home screen after swiping back from a typed search", 10, shows_home)?;
    device.save("home-after-swipe")?;
    println!("PASS: swiped back to the first Home page after typing in search");

    // Home on the search page scrolls to the first page while the keyboard goes away.
    open_search(&mut device)?;
    type_query(&mut device)?;
    device.session.return_home()?;
    device.wait("the Home screen after pressing Home on a typed search", 10, shows_home)?;
    device.save("home-after-button")?;
    println!("PASS: Home went back to the first Home page after typing in search");
    Ok(())
}

fn open_search(device: &mut Device) -> io::Result<()> {
    swipe(device, (40.0, 240.0), (280.0, 240.0))?;
    device.wait("the search page", 10, |frame| !shows_home(frame))?;
    device.run(Duration::from_secs(2))
}

fn type_query(device: &mut Device) -> io::Result<()> {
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

/// Whether the list's group `index` starts with Safari's icon, as a Search Web group does. Each
/// group of two rows is 176 pixels high.
fn safari_icon(frame: &ScreenFrame, index: usize) -> bool {
    let top = 145 + index * 176;
    let mut blue = 0;
    for y in top..top + 55 {
        for x in 26..84 {
            let [r, _, b] = frame.rgb_pixel(x, y);
            blue += usize::from(b > 200 && r < 140);
        }
    }
    blue > 1000
}
