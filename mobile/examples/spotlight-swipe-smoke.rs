//! Types on the original Spotlight search page, then leaves it with a swipe and with the Home
//! button, and checks that the first Home page is shown in place each time. Input goes through
//! the same inbox as on a phone.

mod common;

use common::{shows_home, Device};
use portquarry_runtime::TouchPhase;
use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

/// "n" and "o" on the search page's keyboard.
const KEYS: [(f32, f32); 2] = [(224.0, 403.0), (272.0, 295.0)];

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
