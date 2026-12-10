//! Type Pinyin on the original iOS 6 Simplified Chinese keyboard and commit a Chinese character in Notes.

#[allow(dead_code)]
#[path = "common/notes_screen.rs"]
mod notes_screen;

use portquarry_runtime::{DisplayFrame, Firmware, Process, TouchPhase};
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const NOTES: &str = "/Applications/MobileNotes.app/MobileNotes";

fn main() -> io::Result<()> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output] = arguments.as_slice() else {
        return Err(io::Error::other("usage: pinyin-smoke FIRMWARE_ROOT OUTPUT"));
    };
    let (root, output) = (Path::new(root), Path::new(output));
    fs::create_dir_all(output)?;
    let temporary = tempfile::tempdir_in(output)?;
    let data = temporary.path().join("device");
    let database = data.join("mobile/Library/Notes/notes.sqlite");
    let mut app = open(root, &data)?;
    let first = next_frame(&mut app, Duration::from_secs(45))?;
    save_frame(output, "pinyin-list", &first)?;
    render_for(&mut app, Duration::from_secs(6))?;

    tap(&mut app, 300.0, 41.0)?;
    let keyboard = expect_frame(&mut app, Duration::from_secs(30), shows_keyboard)?;
    save_frame(output, "pinyin-keyboard", &keyboard)?;
    // The globe key switches from English to Pinyin.
    tap(&mut app, 58.0, 457.0)?;
    render_for(&mut app, Duration::from_secs(4))?;
    let switched = next_frame(&mut app, Duration::from_secs(20))?;
    save_frame(output, "pinyin-switched", &switched)?;
    // The first switch explains the globe key in an alert; OK dismisses it.
    tap(&mut app, 160.0, 322.0)?;
    render_for(&mut app, Duration::from_secs(3))?;
    // n, i on the Pinyin QWERTY layout.
    key(&mut app, 224.0, 403.0)?;
    render_for(&mut app, Duration::from_secs(3))?;
    key(&mut app, 240.0, 295.0)?;
    render_for(&mut app, Duration::from_secs(8))?;
    let composed = next_frame(&mut app, Duration::from_secs(20))?;
    save_frame(output, "pinyin-composed", &composed)?;
    // The space bar commits the first candidate.
    tap(&mut app, 160.0, 457.0)?;
    render_for(&mut app, Duration::from_secs(6))?;
    let committed = next_frame(&mut app, Duration::from_secs(20))?;
    save_frame(output, "pinyin-committed", &committed)?;
    tap(&mut app, 290.0, 41.0)?;
    render_for(&mut app, Duration::from_secs(6))?;

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(title) = saved_title(&database)? {
            if title.chars().any(is_han) {
                println!("PASS: the Pinyin keyboard committed {title} in the original Notes");
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(io::Error::other(format!(
                    "Notes saved {title:?} instead of a Chinese character"
                )));
            }
        } else if Instant::now() >= deadline {
            return Err(io::Error::other("Notes did not save the Pinyin note"));
        }
        render(&mut app)?;
    }
}

fn is_han(c: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&c)
}

fn open(root: &Path, data: &Path) -> io::Result<Process> {
    let mut firmware = Firmware::read(root)?;
    firmware.mount_user_data(data)?;
    enable_pinyin(data)?;
    let image = firmware.executable(Path::new(NOTES))?;
    let entry = image
        .entry
        .ok_or_else(|| io::Error::other("Notes has no entry point"))?;
    let mut app = Process::load_from_firmware(
        firmware,
        &image,
        &[NOTES.as_bytes(), b"-RegisterForSystemEvents", b"YES"],
        &[],
    )?;
    app.start_ios6_window_server(
        entry,
        120_000_000,
        &mut io::sink(),
        &mut io::stderr(),
        false,
    )?;
    Ok(app)
}

fn render(app: &mut Process) -> io::Result<Option<DisplayFrame>> {
    match app.run_to_uikit_frame(
        4_000_000_000,
        Duration::from_millis(500),
        &mut io::sink(),
        &mut io::stderr(),
        false,
    ) {
        Ok(frame) => Ok(Some(frame)),
        Err(error) if error.kind() == io::ErrorKind::TimedOut => Ok(None),
        Err(error) => Err(error),
    }
}

fn next_frame(app: &mut Process, timeout: Duration) -> io::Result<DisplayFrame> {
    expect_frame(app, timeout, |_| true)
}

fn expect_frame(
    app: &mut Process,
    timeout: Duration,
    expected: impl Fn(&DisplayFrame) -> bool,
) -> io::Result<DisplayFrame> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(frame) = render(app)?.filter(&expected) {
            return Ok(frame);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "Notes did not draw the expected frame",
    ))
}

fn render_for(app: &mut Process, duration: Duration) -> io::Result<()> {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        render(app)?;
    }
    Ok(())
}

fn tap(app: &mut Process, x: f32, y: f32) -> io::Result<()> {
    press(app, x, y, Duration::from_millis(500))
}

/// Holding a Pinyin vowel offers its tones, so letters are released quickly.
fn key(app: &mut Process, x: f32, y: f32) -> io::Result<()> {
    press(app, x, y, Duration::from_millis(100))
}

fn press(app: &mut Process, x: f32, y: f32, hold: Duration) -> io::Result<()> {
    if !app.queue_touch(TouchPhase::Down, x, y) {
        return Err(io::Error::other("Notes did not accept touch down"));
    }
    render_for(app, hold)?;
    if !app.queue_touch(TouchPhase::Up, x, y) {
        return Err(io::Error::other("Notes did not accept touch up"));
    }
    Ok(())
}

/// Adds Simplified Chinese Pinyin after English, as Settings > General > Keyboard does.
fn enable_pinyin(data: &Path) -> io::Result<()> {
    let path = data.join("mobile/Library/Preferences/.GlobalPreferences.plist");
    let keyboards = r#"["en_US@hw=US;sw=QWERTY", "zh_Hans-Pinyin@sw=Pinyin;hw=US"]"#;
    for (key, kind, value) in [
        ("AppleKeyboards", "-json", keyboards),
        // UIKit ignores AppleKeyboards and uses the locale defaults until this is set.
        ("AppleKeyboardsExpanded", "-bool", "YES"),
    ] {
        let status = Command::new("plutil")
            .args(["-replace", key, kind, value])
            .arg(&path)
            .status()?;
        if !status.success() {
            return Err(io::Error::other(format!("could not set {key}")));
        }
    }
    Ok(())
}

fn shows_keyboard(frame: &DisplayFrame) -> bool {
    notes_screen::keyboard_visible(|x, y| rgb(frame, x, y))
}

fn rgb(frame: &DisplayFrame, x: usize, y: usize) -> [u8; 3] {
    frame.rgb_pixel(x, y)
}

fn save_frame(output: &Path, name: &str, frame: &DisplayFrame) -> io::Result<()> {
    let mut file = fs::File::create(output.join(format!("{name}.ppm")))?;
    write!(file, "P6\n{} {}\n255\n", frame.width, frame.height)?;
    file.write_all(&frame.rgb_bytes())
}

fn saved_title(database: &Path) -> io::Result<Option<String>> {
    if !database.is_file() {
        return Ok(None);
    }
    let result = Command::new("sqlite3")
        .arg("-readonly")
        .arg(database)
        .arg("SELECT ZTITLE FROM ZNOTE LIMIT 1;")
        .output()?;
    let title = String::from_utf8_lossy(&result.stdout).trim().to_owned();
    Ok((result.status.success() && !title.is_empty()).then_some(title))
}
