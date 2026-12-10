//! Adds an imported app to a running Home screen, the way installd does on a device, and opens
//! it from its new icon. Usage: live-install-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY APP.ipa
//! The first page is full with the stock icons, so the new icon goes to the second page, after
//! Stocks and Utilities.

mod common;

use common::{shows_home, Device};
use portquarry_mobile::ScreenFrame;
use portquarry_runtime::TouchPhase;
use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

const NEW_ICON: (f32, f32) = (198.0, 62.0);
/// The delete button at the top left of that icon while the icons jiggle.
const CLOSE_BOX: (f32, f32) = (171.0, 35.0);

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output, application] = args.as_slice() else {
        return Err(io::Error::other("usage: live-install-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY APP.ipa"));
    };
    let output = Path::new(output);
    fs::create_dir_all(output)?;
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let mut device = Device::unlocked(Path::new(root), output, scratch.path())?;
    device.drag((280.0, 240.0), (40.0, 240.0), 12)?;
    device.touch(TouchPhase::Up, (40.0, 240.0));
    device.run(Duration::from_secs(2))?;
    device.save("before")?;
    let before = device.frame.clone().unwrap();

    // Imported like the apps do: a copy in Documents/Apps, which the Home screen may delete.
    let documents = output.join("Documents");
    fs::create_dir_all(documents.join("Apps"))?;
    let source = documents.join("Apps").join(Path::new(application).file_name().unwrap());
    fs::copy(application, &source)?;
    let identifier = device.session.install_application(&source, scratch.path(), Some(&documents))?;
    println!("installed {identifier}");
    let appeared = device.wait("the new icon", 20, |frame| !shows_icon(frame, &before))?;
    device.run(Duration::from_secs(2))?;
    device.save("installed")?;
    let installed = device.frame.clone().unwrap();
    println!("PASS: the icon appeared {} ms after the install", appeared.as_millis());

    device.tap(NEW_ICON)?;
    device.wait("the new app", 60, |frame| !shows_home(frame))?;
    device.run(Duration::from_secs(20))?;
    device.save("opened")?;
    println!("PASS: the new app opened from its icon");

    // Home brings back the second page, with the new icon on it.
    device.session.return_home()?;
    device.wait("the second Home screen page", 15, |frame| shows_icon(frame, &installed))?;
    device.run(Duration::from_secs(2))?;
    // Hold the icon until the icons jiggle, then tap its delete button.
    device.touch(TouchPhase::Down, NEW_ICON);
    device.run(Duration::from_secs(3))?;
    device.touch(TouchPhase::Up, NEW_ICON);
    device.run(Duration::from_secs(2))?;
    device.save("editing")?;
    device.tap(CLOSE_BOX)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    let requested = loop {
        device.run(Duration::from_millis(100))?;
        if let Some(requested) = device.session.take_application_removal() {
            break requested;
        }
        if Instant::now() > deadline {
            device.save("failed")?;
            return Err(io::Error::other("the delete button did not ask to remove the app"));
        }
    };
    if requested.canonicalize()? != source.canonicalize()? {
        return Err(io::Error::other(format!("asked to remove {}", requested.display())));
    }
    println!("PASS: the delete button asked to remove {identifier}");
    fs::remove_file(&source)?;
    if !device.session.uninstall_imported_application(&requested)? {
        return Err(io::Error::other("the app was not mounted"));
    }
    device.wait("the icon to go away", 20, |frame| !shows_icon(frame, &installed))?;
    device.run(Duration::from_secs(2))?;
    device.save("removed")?;
    println!("PASS: the icon went away after the removal");
    Ok(())
}

/// Whether the new icon's slot looks as it does in `reference`.
fn shows_icon(frame: &ScreenFrame, reference: &ScreenFrame) -> bool {
    let (x, y) = ((NEW_ICON.0 * 2.0) as usize, (NEW_ICON.1 * 2.0) as usize);
    (0..5).all(|step| frame.rgb_pixel(x + step * 6, y) == reference.rgb_pixel(x + step * 6, y))
}
