//! Opens a new note in the original Notes with a second keyboard added after English, switches
//! to it with the globe key, and reads back the saved title. The keyboard smokes share it.

#[allow(dead_code)]
#[path = "notes_screen.rs"]
mod notes_screen;

use portquarry_runtime::{DisplayFrame, Firmware, Process, TouchPhase};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const NOTES: &str = "/Applications/MobileNotes.app/MobileNotes";

pub struct NotesKeyboard {
    app: Process,
    output: PathBuf,
    name: &'static str,
    database: PathBuf,
    _temporary: tempfile::TempDir,
}

impl NotesKeyboard {
    /// Starts Notes with `keyboard` (an AppleKeyboards identifier) after English, opens a new
    /// note and switches to that keyboard. Frames are saved to `output` as `name-*.ppm`.
    pub fn open(name: &'static str, keyboard: &str) -> io::Result<Self> {
        let arguments: Vec<_> = std::env::args_os().skip(1).collect();
        let [root, output] = arguments.as_slice() else {
            return Err(io::Error::other(format!(
                "usage: {name}-smoke FIRMWARE_ROOT OUTPUT"
            )));
        };
        let (root, output) = (Path::new(root), Path::new(output));
        fs::create_dir_all(output)?;
        let temporary = tempfile::tempdir_in(output)?;
        let data = temporary.path().join("device");
        let mut firmware = Firmware::read(root)?;
        firmware.mount_user_data(&data)?;
        add_keyboard(&data, keyboard)?;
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
        let mut notes = Self {
            app,
            output: output.to_owned(),
            name,
            database: data.join("mobile/Library/Notes/notes.sqlite"),
            _temporary: temporary,
        };
        notes.save("list", Duration::from_secs(45))?;
        notes.render_for(Duration::from_secs(6))?;

        notes.tap(300.0, 41.0)?;
        let keyboard = notes.expect_frame(Duration::from_secs(30), |frame| {
            notes_screen::keyboard_visible(|x, y| frame.rgb_pixel(x, y))
        })?;
        notes.save_frame("keyboard", &keyboard)?;
        // The globe key switches from English to the added keyboard.
        notes.tap(58.0, 457.0)?;
        notes.render_for(Duration::from_secs(6))?;
        notes.save("switched", Duration::from_secs(20))?;
        // The first switch explains the globe key in an alert; OK dismisses it.
        notes.tap(160.0, 322.0)?;
        notes.render_for(Duration::from_secs(3))?;
        Ok(notes)
    }

    /// Taps a letter key; holding one could offer accents or tones, so it is released quickly.
    pub fn key(&mut self, x: f32, y: f32) -> io::Result<()> {
        self.press(x, y, Duration::from_millis(100))?;
        self.render_for(Duration::from_secs(3))
    }

    pub fn tap(&mut self, x: f32, y: f32) -> io::Result<()> {
        self.press(x, y, Duration::from_millis(500))
    }

    pub fn render_for(&mut self, duration: Duration) -> io::Result<()> {
        let deadline = Instant::now() + duration;
        while Instant::now() < deadline {
            self.render()?;
        }
        Ok(())
    }

    /// Saves the next frame as `name-step.ppm`.
    pub fn save(&mut self, step: &str, timeout: Duration) -> io::Result<()> {
        let frame = self.expect_frame(timeout, |_| true)?;
        self.save_frame(step, &frame)
    }

    /// Taps Done, which ends editing and saves the note, then waits for a title that passes
    /// `expected` and returns it.
    pub fn finish(mut self, expected: impl Fn(&str) -> bool) -> io::Result<String> {
        self.render_for(Duration::from_secs(4))?;
        self.save("committed", Duration::from_secs(20))?;
        self.tap(290.0, 41.0)?;
        self.render_for(Duration::from_secs(6))?;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let title = saved_title(&self.database)?;
            match title {
                Some(title) if expected(&title) => return Ok(title),
                Some(title) if Instant::now() >= deadline => {
                    return Err(io::Error::other(format!(
                        "Notes saved {title:?}, which the {} keyboard did not type",
                        self.name
                    )));
                }
                None if Instant::now() >= deadline => {
                    return Err(io::Error::other("Notes did not save the note"));
                }
                _ => {}
            }
            self.render()?;
        }
    }

    fn render(&mut self) -> io::Result<Option<DisplayFrame>> {
        match self.app.run_to_uikit_frame(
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

    fn expect_frame(
        &mut self,
        timeout: Duration,
        expected: impl Fn(&DisplayFrame) -> bool,
    ) -> io::Result<DisplayFrame> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(frame) = self.render()?.filter(&expected) {
                return Ok(frame);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Notes did not draw the expected frame",
        ))
    }

    fn press(&mut self, x: f32, y: f32, hold: Duration) -> io::Result<()> {
        if !self.app.queue_touch(TouchPhase::Down, x, y) {
            return Err(io::Error::other("Notes did not accept touch down"));
        }
        self.render_for(hold)?;
        if !self.app.queue_touch(TouchPhase::Up, x, y) {
            return Err(io::Error::other("Notes did not accept touch up"));
        }
        Ok(())
    }

    fn save_frame(&self, step: &str, frame: &DisplayFrame) -> io::Result<()> {
        let path = self.output.join(format!("{}-{step}.ppm", self.name));
        let mut file = fs::File::create(path)?;
        write!(file, "P6\n{} {}\n255\n", frame.width, frame.height)?;
        file.write_all(&frame.rgb_bytes())
    }
}

/// Adds `keyboard` after English, as Settings > General > Keyboard > Keyboards does.
fn add_keyboard(data: &Path, keyboard: &str) -> io::Result<()> {
    let path = data.join("mobile/Library/Preferences/.GlobalPreferences.plist");
    let keyboards = format!(r#"["en_US@hw=US;sw=QWERTY", "{keyboard}"]"#);
    for (key, kind, value) in [
        ("AppleKeyboards", "-json", keyboards.as_str()),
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
