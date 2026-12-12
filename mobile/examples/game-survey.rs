//! Surveys many imported apps: opens each one afresh on its own Home screen, watches it for a
//! while and writes what happened to OUTPUT_DIRECTORY/report.md, with screenshots and guest logs.
//! Usage: game-survey FIRMWARE_ROOT OUTPUT_DIRECTORY APP.ipa|DIRECTORY...
//!        game-survey check APP.ipa|DIRECTORY...
//!
//! `check` only reads the packages and says which can run here: built for iOS 6 or earlier, with
//! an ARMv7 or ARMv6 program that is not encrypted. The survey skips the others.
//!
//! A survey tells whether an app opens, stays open, draws something that moves and asks for
//! sound. It cannot tell whether the app plays well: look at the screenshots for that.

mod common;

use common::{shows_home, Device};
use portquarry_mobile::ScreenFrame;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The first imported app's icon: the third slot of the second page, after Stocks and Utilities.
const ICON: (f32, f32) = (198.0, 62.0);
/// How long an app is watched after it opens, and how much of that before it is tapped.
const WATCH: Duration = Duration::from_secs(75);
const UNTOUCHED: Duration = Duration::from_secs(60);
/// A run that takes longer than this is stopped and reported.
const RUN_LIMIT: Duration = Duration::from_secs(900);

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [mode, packages @ ..] if mode == "check" && !packages.is_empty() => check(&collect(packages)?),
        [mode, root, output, package] if mode == "one" => one(Path::new(root), Path::new(output), Path::new(package)),
        [root, output, packages @ ..] if !packages.is_empty() => {
            survey(Path::new(root), Path::new(output), &collect(packages)?)
        }
        _ => Err(io::Error::other(
            "usage: game-survey FIRMWARE_ROOT OUTPUT_DIRECTORY APP.ipa|DIRECTORY...\n       game-survey check APP.ipa|DIRECTORY...",
        )),
    }
}

/// The .ipa files named, and those directly inside the directories named, in name order.
fn collect(arguments: &[std::ffi::OsString]) -> io::Result<Vec<PathBuf>> {
    let mut packages = Vec::new();
    for argument in arguments {
        let path = PathBuf::from(argument);
        if path.is_dir() {
            let mut inside: Vec<_> = fs::read_dir(&path)?
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|path| path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("ipa")))
                .collect();
            inside.sort();
            packages.extend(inside);
        } else {
            packages.push(path);
        }
    }
    if packages.is_empty() {
        return Err(io::Error::other("no .ipa files found"));
    }
    Ok(packages)
}

/// What a package says about itself.
struct Package {
    name: String,
    version: String,
    minimum_os: String,
    /// The processor slices of its program, as "armv7 arm64"; a trailing `*` marks an encrypted one.
    slices: String,
    megabytes: u64,
    /// Why it cannot run here, if it cannot.
    unusable: Option<String>,
}

fn inspect(path: &Path) -> io::Result<Package> {
    let megabytes = fs::metadata(path)?.len() / (1 << 20);
    let mut archive = zip::ZipArchive::new(File::open(path)?).map_err(io::Error::other)?;
    let plist_name = archive
        .file_names()
        .filter_map(|name| name.ok().map(|name| name.into_owned()))
        .find(|name| {
            let parts: Vec<_> = name.split('/').collect();
            parts.len() == 3 && parts[0] == "Payload" && parts[1].ends_with(".app") && parts[2] == "Info.plist"
        })
        .ok_or_else(|| io::Error::other("no Payload/*.app/Info.plist"))?;
    let mut bytes = Vec::new();
    archive.by_name(&plist_name).map_err(io::Error::other)?.read_to_end(&mut bytes)?;
    let info = plist::Value::from_reader(io::Cursor::new(bytes)).map_err(io::Error::other)?;
    let info = info.as_dictionary().ok_or_else(|| io::Error::other("Info.plist is not a dictionary"))?;
    let text = |key: &str| info.get(key).and_then(plist::Value::as_string).unwrap_or("").to_owned();
    let name = [text("CFBundleDisplayName"), text("CFBundleName"), text("CFBundleExecutable")]
        .into_iter()
        .find(|name| !name.is_empty())
        .unwrap_or_default();
    let version = match (text("CFBundleShortVersionString"), text("CFBundleVersion")) {
        (short, _) if !short.is_empty() => short,
        (_, build) => build,
    };
    let minimum_os = text("MinimumOSVersion");
    let program = plist_name.replace("Info.plist", &text("CFBundleExecutable"));
    let mut bytes = Vec::new();
    archive
        .by_name(&program)
        .map_err(|_| io::Error::other("the program named in Info.plist is missing"))?
        .read_to_end(&mut bytes)?;
    let slices = slices(&bytes);
    let major: u32 = minimum_os.split('.').next().and_then(|major| major.parse().ok()).unwrap_or(0);
    let minor: u32 = minimum_os.split('.').nth(1).and_then(|minor| minor.parse().ok()).unwrap_or(0);
    let runnable: Vec<_> = slices.iter().filter(|slice| matches!(slice.name, "armv7" | "armv6")).collect();
    // UIDeviceFamily lists 1 for iPhone and 2 for iPad; without it an app is for iPhone.
    let families: Vec<u64> = info
        .get("UIDeviceFamily")
        .and_then(plist::Value::as_array)
        .map(|families| {
            families
                .iter()
                .filter_map(|family| {
                    family.as_unsigned_integer().or_else(|| family.as_string().and_then(|family| family.parse().ok()))
                })
                .collect()
        })
        .unwrap_or_default();
    let unusable = if !families.is_empty() && !families.contains(&1) {
        Some("for iPad only".to_owned())
    } else if (major, minor) > (6, 0) {
        Some(format!("needs iOS {minimum_os}"))
    } else if runnable.is_empty() {
        Some("no ARMv7 or ARMv6 program".to_owned())
    } else if runnable.iter().all(|slice| slice.encrypted) {
        Some("encrypted (not decrypted from the App Store copy)".to_owned())
    } else {
        None
    };
    let slices = slices
        .iter()
        .map(|slice| format!("{}{}", slice.name, if slice.encrypted { "*" } else { "" }))
        .collect::<Vec<_>>()
        .join(" ");
    Ok(Package { name, version, minimum_os, slices, megabytes, unusable })
}

struct Slice {
    name: &'static str,
    encrypted: bool,
}

/// The processor slices of a Mach-O program, thin or universal.
fn slices(program: &[u8]) -> Vec<Slice> {
    let be = |at: usize| program.get(at..at + 4).map(|word| u32::from_be_bytes(word.try_into().unwrap()));
    if be(0) == Some(0xcafe_babe) {
        let count = be(4).unwrap_or(0).min(16) as usize;
        return (0..count)
            .filter_map(|index| {
                let entry = 8 + index * 20;
                let (offset, size) = (be(entry + 8)? as usize, be(entry + 12)? as usize);
                slice(program.get(offset..offset.checked_add(size)?)?)
            })
            .collect();
    }
    slice(program).into_iter().collect()
}

fn slice(image: &[u8]) -> Option<Slice> {
    let le = |at: usize| image.get(at..at + 4).map(|word| u32::from_le_bytes(word.try_into().unwrap()));
    let header = match le(0)? {
        0xfeed_face => 28,
        0xfeed_facf => 32,
        _ => return None,
    };
    let name = match (le(4)?, le(8)? & 0xff_ffff) {
        (12, 6) => "armv6",
        (12, 9) => "armv7",
        (12, 11) => "armv7s",
        (12, _) => "arm",
        (0x0100_000c, _) => "arm64",
        _ => "other",
    };
    let mut encrypted = false;
    let mut at = header;
    for _ in 0..le(16)? {
        let (command, size) = (le(at)?, le(at + 4)? as usize);
        // LC_ENCRYPTION_INFO and LC_ENCRYPTION_INFO_64: cryptoff, cryptsize, cryptid.
        if matches!(command, 0x21 | 0x2c) {
            encrypted |= le(at + 16)? != 0;
        }
        at = at.checked_add(size.max(8))?;
    }
    Some(Slice { name, encrypted })
}

fn check(packages: &[PathBuf]) -> io::Result<()> {
    let mut usable = 0;
    for path in packages {
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        match inspect(path) {
            Ok(package) => {
                let verdict = package.unusable.clone().unwrap_or_else(|| "ok".to_owned());
                usable += usize::from(package.unusable.is_none());
                println!(
                    "{verdict}: {file}: {} {}, iOS {} or later, {}, {} MB",
                    package.name, package.version, package.minimum_os, package.slices, package.megabytes
                );
            }
            Err(error) => println!("unreadable ({error}): {file}"),
        }
    }
    println!("{usable} of {} can run here", packages.len());
    Ok(())
}

/// Runs each package in a process of its own, so one that takes the runtime down does not end
/// the survey, and writes the report as it goes.
fn survey(root: &Path, output: &Path, packages: &[PathBuf]) -> io::Result<()> {
    fs::create_dir_all(output)?;
    let mut rows = Vec::new();
    for (index, path) in packages.iter().enumerate() {
        let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        eprintln!("[{}/{}] {stem}", index + 1, packages.len());
        let package = inspect(path);
        let folder = output.join(&stem);
        let outcome = match &package {
            Err(error) => format!("skipped: unreadable ({error})"),
            Ok(Package { unusable: Some(why), .. }) => format!("skipped: {why}"),
            Ok(_) => {
                fs::create_dir_all(&folder)?;
                run_one(root, &folder, path)?
            }
        };
        let log = fs::read(folder.join("guest.log")).map(|log| String::from_utf8_lossy(&log).into_owned());
        let missing = log
            .as_deref()
            .ok()
            .and_then(|log| log.lines().find_map(|line| line.split_once("functions that are not translated: ")))
            .map(|(_, functions)| functions.trim().to_owned())
            .unwrap_or_default();
        let (name, version, minimum, slices) = match &package {
            Ok(package) => {
                (package.name.clone(), package.version.clone(), package.minimum_os.clone(), package.slices.clone())
            }
            Err(_) => (stem.clone(), String::new(), String::new(), String::new()),
        };
        let fields: Vec<_> = outcome.split('\t').collect();
        let field = |index: usize| fields.get(index).copied().unwrap_or("").to_owned();
        let shots = ["end", "tapped"]
            .iter()
            .filter(|shot| folder.join(format!("{shot}.png")).exists())
            .map(|shot| format!("[{shot}]({stem}/{shot}.png)"))
            .collect::<Vec<_>>()
            .join(" ");
        rows.push([name, version, minimum, slices, field(0), field(1), missing, shots]);
        report(output, &rows)?;
    }
    eprintln!("report: {}", output.join("report.md").display());
    Ok(())
}

/// Starts this program again for one package and returns its result line: the verdict the
/// and the sound it played, separated by tabs.
fn run_one(root: &Path, folder: &Path, package: &Path) -> io::Result<String> {
    let mut child = Command::new(std::env::current_exe()?)
        .args(["one".as_ref(), root.as_os_str(), folder.as_os_str(), package.as_os_str()])
        .env("PQ_GUEST_LOG", folder.join("guest.log"))
        .stdout(Stdio::piped())
        .stderr(File::create(folder.join("survey.log"))?)
        .spawn()?;
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if start.elapsed() > RUN_LIMIT {
            child.kill()?;
            child.wait()?;
            break None;
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let mut printed = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        stdout.read_to_string(&mut printed)?;
    }
    if let Some(result) = printed.lines().find_map(|line| line.strip_prefix("RESULT\t")) {
        return Ok(result.to_owned());
    }
    Ok(match status {
        None => format!("test stopped after {} s", RUN_LIMIT.as_secs()),
        Some(status) => {
            let log = fs::read_to_string(folder.join("survey.log")).unwrap_or_default();
            let last = log.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("").trim();
            format!("test failed ({status}): {}", last.chars().take(160).collect::<String>())
        }
    })
}

fn report(output: &Path, rows: &[[String; 8]]) -> io::Result<()> {
    let mut file = BufWriter::new(File::create(output.join("report.md"))?);
    writeln!(file, "# Game survey\n")?;
    writeln!(
        file,
        "Each app was opened afresh from the Home screen and left alone for {} s on this Mac; the result and the \
         \"end\" picture are from then. Two taps in the middle of the screen followed (\"tapped\" picture).",
        UNTOUCHED.as_secs()
    )?;
    writeln!(file, "\"running\" means the picture kept changing; it does not mean the app plays well.\n")?;
    writeln!(file, "| App | Version | Minimum iOS | Program | Result | Sound played | GL functions not translated | Pictures |")?;
    writeln!(file, "|---|---|---|---|---|---|---|---|")?;
    for row in rows {
        let cells: Vec<_> = row.iter().map(|cell| cell.replace('|', "/")).collect();
        writeln!(file, "| {} |", cells.join(" | "))?;
    }
    let count = |start: &str| rows.iter().filter(|row| row[4].starts_with(start)).count();
    writeln!(
        file,
        "\n{} apps: {} running, {} still picture, {} blank, {} quit, {} did not open, {} skipped, {} test problems.",
        rows.len(),
        count("running"),
        count("still picture"),
        count("blank"),
        count("quit"),
        count("did not open"),
        count("skipped"),
        count("test "),
    )?;
    file.flush()
}

/// Opens one package on a new Home screen and prints the result line.
fn one(root: &Path, folder: &Path, package: &Path) -> io::Result<()> {
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(folder)?;
    // Counting starts with the first call.
    portquarry_runtime::audio_summary();
    // SURVEY_NETWORK=1 gives the apps this Mac's network connection, as on a phone that is online.
    let network = std::env::var_os("SURVEY_NETWORK").is_some_and(|value| value == "1");
    let mut device =
        Device::unlocked_with_network(root, folder, scratch.path(), &[package.to_owned()], None, network)?;
    device.drag((280.0, 250.0), (40.0, 250.0), 20)?;
    device.run(Duration::from_millis(200))?;
    device.touch(portquarry_runtime::TouchPhase::Up, (40.0, 250.0));
    device.run(Duration::from_secs(2))?;
    let page = device.frame.clone().ok_or_else(|| io::Error::other("no Home screen frame"))?;
    save(&device, "home")?;
    // What SpringBoard itself played, such as the unlock sound, is not the app's.
    let before = portquarry_runtime::audio_summary();

    device.tap(ICON)?;
    let mut drew = false;
    for _ in 0..480 {
        device.run(Duration::from_millis(250))?;
        if device.frame.as_ref().is_some_and(|frame| !same(frame, &page)) {
            drew = true;
            break;
        }
    }
    if !drew {
        save(&device, "end")?;
        return result("did not open: the Home screen stayed", &before);
    }

    let watch = Instant::now();
    let mut quit = None;
    let mut back = 0;
    let mut early = false;
    let mut judged = None;
    let mut tapped = 0;
    let mut last = print(device.frame.as_ref().unwrap());
    // Changes of the picture in the 30 s before the taps, when loading screens are usually over.
    let mut changes = 0;
    while watch.elapsed() < WATCH {
        device.run(Duration::from_millis(250))?;
        let Some(frame) = device.frame.as_ref() else { continue };
        // The zoom back to the Home screen passes through pictures that are neither.
        back = if same(frame, &page) { back + 1 } else { 0 };
        if back >= 4 {
            quit = Some(watch.elapsed());
            break;
        }
        let now = print(frame);
        if now != last && watch.elapsed() > UNTOUCHED - Duration::from_secs(30) && judged.is_none() {
            changes += 1;
        }
        last = now;
        if !early && watch.elapsed() > Duration::from_secs(20) {
            early = true;
            save(&device, "early")?;
        }
        // The app is judged as it is by itself. Two taps in the middle afterwards get past
        // "tap to start" screens and splash movies, but may as well press a menu button.
        if judged.is_none() && watch.elapsed() > UNTOUCHED {
            save(&device, "end")?;
            let frame = device.frame.as_ref().unwrap();
            judged = Some(if blank(frame) {
                "blank: one colour fills the screen"
            } else if changes < 3 {
                "still picture"
            } else {
                "running"
            });
        }
        if judged.is_some() && tapped < 2 && watch.elapsed() > UNTOUCHED + Duration::from_secs(1 + tapped * 4) {
            tapped += 1;
            device.tap((160.0, 240.0))?;
        }
    }
    save(&device, if judged.is_some() { "tapped" } else { "end" })?;
    let verdict = match (quit, judged) {
        (Some(after), None) => format!("quit: back on the Home screen after {} s", after.as_secs()),
        (Some(_), Some(judged)) => format!("{judged}, then quit after the taps"),
        (None, judged) => judged.unwrap_or("still picture").to_owned(),
    };
    result(&verdict, &before)
}

fn result(verdict: &str, before: &str) -> io::Result<()> {
    let played = played_since(before, &portquarry_runtime::audio_summary());
    println!("RESULT\t{verdict}\t{}", if played.is_empty() { "none" } else { &played });
    Ok(())
}

/// `now` without what `before` already counted; both as `audio_summary` writes them.
fn played_since(before: &str, now: &str) -> String {
    // "OpenAL plays 12 (9 audible)" -> ("OpenAL plays", 12, 9)
    fn parts(entry: &str) -> Option<(&str, u64, u64)> {
        let (rest, audible) = entry.trim().strip_suffix(" audible)")?.rsplit_once(" (")?;
        let (name, events) = rest.rsplit_once(' ')?;
        Some((name, events.parse().ok()?, audible.parse().ok()?))
    }
    let before: Vec<_> = before.split(", ").filter_map(parts).collect();
    now.split(", ")
        .filter_map(parts)
        .filter_map(|(name, events, audible)| {
            let (earlier, earlier_audible) =
                before.iter().find(|entry| entry.0 == name).map_or((0, 0), |entry| (entry.1, entry.2));
            (events > earlier).then(|| format!("{name} {} ({} audible)", events - earlier, audible - earlier_audible))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Whether the frame is the Home screen page the app was opened from.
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

/// A coarse copy of the picture: equal for frames that look alike.
fn print(frame: &ScreenFrame) -> Vec<u8> {
    let mut print = Vec::new();
    for y in (8..frame.height as usize).step_by(16) {
        for x in (8..frame.width as usize).step_by(16) {
            print.extend(frame.rgb_pixel(x, y).map(|value| value >> 4));
        }
    }
    print
}

fn blank(frame: &ScreenFrame) -> bool {
    let first = frame.rgb_pixel(8, 8);
    (8..frame.height as usize).step_by(8).all(|y| {
        (8..frame.width as usize)
            .step_by(8)
            .all(|x| frame.rgb_pixel(x, y).iter().zip(first).all(|(&value, first)| value.abs_diff(first) <= 6))
    })
}

fn save(device: &Device, name: &str) -> io::Result<()> {
    let Some(frame) = &device.frame else { return Ok(()) };
    let file = BufWriter::new(File::create(device.output.join(format!("{name}.png")))?);
    let mut encoder = png::Encoder::new(file, frame.width, frame.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(io::Error::other)?;
    writer.write_image_data(&frame.rgb_bytes()).map_err(io::Error::other)?;
    writer.finish().map_err(io::Error::other)
}
