//! Each imported app keeps its data in a container of its own, which goes away with the app, and
//! apps from before containers keep their saves in the shared home.
//! Usage: app-container-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY ContainerProbe.ipa
//!
//! ContainerProbe counts its launches in its preferences and writes them, with its home and
//! temporary folders, to probe.txt in Documents, Library/Caches and tmp.
//! 1. Data from before containers, with the probe's old preferences and a save in the shared
//!    Documents: the probe, mounted when the Home screen starts, keeps using /var/mobile and
//!    counts on from its old preferences. Removing it deletes its preferences and caches.
//! 2. Added again, live, it starts afresh in /var/mobile/Applications/<identifier>, and its data
//!    stays there between launches. Removing it deletes the container; added again, it starts
//!    afresh once more.
//! 3. Deleted by the host while the Home screen isn't running, its container goes away when the
//!    Home screen starts next.

mod common;

use common::{shows_home, Device};
use portquarry_mobile::ScreenFrame;
use portquarry_runtime::TouchPhase;
use std::fs;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

const IDENTIFIER: &str = "dev.portquarry.containerprobe";
/// The third slot of the second page's first row, after Stocks and Utilities.
const ICON: (f32, f32) = (198.0, 62.0);

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output, application] = args.as_slice() else {
        return Err(io::Error::other("usage: app-container-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY ContainerProbe.ipa"));
    };
    let (root, output, application) = (Path::new(root), Path::new(output), Path::new(application));
    fs::create_dir_all(output)?;
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let data = scratch.path().join("data");
    let documents = scratch.path().join("Documents");
    fs::create_dir_all(documents.join("Apps"))?;
    let source = documents.join("Apps/ContainerProbe.ipa");
    let shared = data.join("mobile");
    let container = data.join("mobile/Applications").join(IDENTIFIER);
    let shared_preferences = shared.join(format!("Library/Preferences/{IDENTIFIER}.plist"));
    let shared_caches = shared.join(format!("Library/Caches/{IDENTIFIER}"));

    // Data as an earlier PortQuarry left it: no registry, the probe's data in /var/mobile.
    drop(Device::unlocked(root, output, scratch.path())?);
    fs::remove_file(data.join(".portquarry-applications"))?;
    let mut old = plist::Dictionary::new();
    old.insert("launches".to_owned(), plist::Value::Integer(5.into()));
    plist::Value::Dictionary(old).to_file_binary(&shared_preferences).map_err(io::Error::other)?;
    fs::create_dir_all(&shared_caches)?;
    fs::write(shared_caches.join("Cache.db"), b"old cache")?;
    fs::write(shared.join("Documents/legacy.sav"), b"old save")?;

    fs::copy(application, &source)?;
    let mut device =
        Device::unlocked_with_documents(root, output, scratch.path(), &[source.clone()], Some(&documents))?;
    next_page(&mut device)?;
    open_probe(&mut device, "shared")?;
    let report = wait_for(&mut device, &shared.join("Documents/probe.txt"))?;
    expect(report.starts_with("launch 6\n/var/mobile\n"), format!("the shared-home probe wrote {report:?}"))?;
    expect(launches(&shared_preferences)? == 6, "the shared-home probe did not count on")?;
    expect(!container.exists(), "the shared-home probe got a container")?;
    println!("PASS: the app from before containers kept its home and preferences");

    leave(&mut device)?;
    remove(&mut device, &source)?;
    expect(!shared_preferences.exists(), "the shared-home preferences stayed")?;
    expect(!shared_caches.exists(), "the shared-home caches stayed")?;
    expect(fs::read(shared.join("Documents/legacy.sav"))? == b"old save", "the shared documents changed")?;
    println!("PASS: removing it deleted its preferences and caches and kept the shared documents");

    let home = format!("/var/mobile/Applications/{IDENTIFIER}");
    let fresh = format!("launch 1\n{home}\n{home}/tmp/\n");
    for round in 0..2 {
        install(&mut device, application, &source)?;
        open_probe(&mut device, &format!("container-{round}"))?;
        let report = wait_for(&mut device, &container.join("Documents/probe.txt"))?;
        expect(report.starts_with(&fresh), format!("the probe wrote {report:?} in round {round}"))?;
        for folder in ["Library/Caches", "tmp"] {
            let copy = fs::read_to_string(container.join(folder).join("probe.txt"))?;
            expect(copy == report, format!("{folder}/probe.txt has {copy:?}"))?;
        }
        let preferences = container.join(format!("Library/Preferences/{IDENTIFIER}.plist"));
        expect(launches(&preferences)? == 1, "the probe's preferences are not in its container")?;
        expect(!shared_preferences.exists(), "the probe wrote shared preferences")?;
        println!("PASS: added again, it started afresh in its container (round {round})");
        if round == 0 {
            leave(&mut device)?;
            open_probe(&mut device, "container-again")?;
            let report = wait_for_text(&mut device, &container.join("Documents/probe.txt"), "launch 2\n")?;
            expect(report.starts_with("launch 2\n"), format!("the second launch wrote {report:?}"))?;
            println!("PASS: its data stayed in the container for the next launch");
            leave(&mut device)?;
            remove(&mut device, &source)?;
            expect(!container.exists(), "the container stayed after the removal")?;
            println!("PASS: removing it deleted its container");
        }
    }

    // The host deletes the app while the Home screen is closed.
    leave(&mut device)?;
    drop(device);
    fs::remove_file(&source)?;
    expect(container.exists(), "the container went away early")?;
    drop(Device::unlocked_with_documents(root, output, scratch.path(), &[], Some(&documents))?);
    expect(!container.exists(), "the container of the deleted app stayed")?;
    expect(fs::read(shared.join("Documents/legacy.sav"))? == b"old save", "the shared documents changed")?;
    println!("PASS: the container of an app deleted while Home was closed went away at the next start");
    Ok(())
}

fn expect(condition: bool, failure: impl Into<String>) -> io::Result<()> {
    if condition {
        Ok(())
    } else {
        Err(io::Error::other(failure.into()))
    }
}

fn launches(preferences: &Path) -> io::Result<i64> {
    plist::Value::from_file(preferences)
        .map_err(io::Error::other)?
        .as_dictionary()
        .and_then(|values| values.get("launches")?.as_signed_integer())
        .ok_or_else(|| io::Error::other(format!("{} has no launch count", preferences.display())))
}

fn wait_for(device: &mut Device, file: &Path) -> io::Result<String> {
    wait_for_text(device, file, "")
}

/// The file's text once the probe wrote it, starting with `start`.
fn wait_for_text(device: &mut Device, file: &Path, start: &str) -> io::Result<String> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Ok(text) = fs::read_to_string(file) {
            if text.starts_with(start) {
                return Ok(text);
            }
        }
        if Instant::now() > deadline {
            device.save("failed")?;
            return Err(io::Error::other(format!("{} was not written", file.display())));
        }
        device.run(Duration::from_millis(250))?;
    }
}

fn open_probe(device: &mut Device, name: &str) -> io::Result<()> {
    device.tap(ICON)?;
    device.wait("ContainerProbe", 60, probe_shown)?;
    device.run(Duration::from_secs(1))?;
    device.save(name)
}

/// Home, and the probe ends, so the next tap starts it afresh.
fn leave(device: &mut Device) -> io::Result<()> {
    device.session.return_home()?;
    device.run(Duration::from_secs(4))?;
    device.session.release_suspended();
    device.run(Duration::from_secs(1))
}

/// Imported like the apps do, to the running Home screen.
fn install(device: &mut Device, application: &Path, source: &Path) -> io::Result<()> {
    fs::copy(application, source)?;
    let documents = source.parent().unwrap().parent().unwrap();
    let scratch = documents.parent().unwrap().to_owned();
    let identifier = device.session.install_application(source, &scratch, Some(documents))?;
    expect(identifier == IDENTIFIER, format!("installed {identifier}"))?;
    device.run(Duration::from_secs(4))
}

/// As the apps remove an imported app: the file goes, then the running Home screen hears of it.
fn remove(device: &mut Device, source: &Path) -> io::Result<()> {
    let source = source.canonicalize()?;
    fs::remove_file(&source)?;
    expect(device.session.uninstall_imported_application(&source)?, "the app was not mounted")?;
    device.run(Duration::from_secs(2))
}

/// The probe fills the screen with one colour.
fn probe_shown(frame: &ScreenFrame) -> bool {
    let centre = frame.rgb_pixel(320, 480);
    !shows_home(frame)
        && [(20, 20), (620, 20), (20, 940), (620, 940), (320, 120)]
            .iter()
            .all(|&(x, y)| frame.rgb_pixel(x, y) == centre)
}

fn next_page(device: &mut Device) -> io::Result<()> {
    device.drag((280.0, 250.0), (40.0, 250.0), 20)?;
    device.run(Duration::from_millis(200))?;
    device.touch(TouchPhase::Up, (40.0, 250.0));
    device.run(Duration::from_secs(2))
}
