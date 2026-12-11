//! A guest session driven like a phone, shared by the examples.
#![allow(dead_code)] // Each example uses a part of it.

use portquarry_mobile::{GuestSession, ScreenFrame};
use portquarry_runtime::TouchPhase;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

pub const SETTINGS: (f32, f32) = (274.0, 326.0);

pub struct Device {
    pub session: GuestSession,
    pub frame: Option<ScreenFrame>,
    pub output: PathBuf,
    /// Where the guest's standard output and error go, if anywhere.
    pub log: Option<BufWriter<File>>,
}

impl Device {
    /// Starts the original Home screen on new guest data and unlocks it.
    pub fn unlocked(root: &Path, output: &Path, scratch: &Path) -> io::Result<Self> {
        Self::unlocked_with(root, output, scratch, &[])
    }

    /// Like `unlocked`, with imported apps the host mounts at launch.
    pub fn unlocked_with(root: &Path, output: &Path, scratch: &Path, apps: &[PathBuf]) -> io::Result<Self> {
        Self::unlocked_with_documents(root, output, scratch, apps, None)
    }

    /// Like `unlocked_with`; the apps imported to `documents` can be removed, as in the apps.
    pub fn unlocked_with_documents(
        root: &Path,
        output: &Path,
        scratch: &Path,
        apps: &[PathBuf],
        documents: Option<&Path>,
    ) -> io::Result<Self> {
        Self::unlocked_with_network(root, output, scratch, apps, documents, false)
    }

    /// Like `unlocked_with_documents`, with Guest network access on or off.
    pub fn unlocked_with_network(
        root: &Path,
        output: &Path,
        scratch: &Path,
        apps: &[PathBuf],
        documents: Option<&Path>,
        network: bool,
    ) -> io::Result<Self> {
        if std::env::var_os("PQ_NATIVE_CHECK").is_some() {
            portquarry_runtime::check_native_routines();
        }
        portquarry_runtime::set_uikit_window_server(std::env::var_os("PQ_BITMAP_CAPTURE").is_none());
        let session =
            GuestSession::open_home_with_documents(root, &scratch.join("data"), scratch, apps, network, documents)?;
        // PQ_GUEST_LOG names a file for the guest's standard output and error.
        let log = std::env::var_os("PQ_GUEST_LOG").map(File::create).transpose()?.map(BufWriter::new);
        let mut device = Device { session, frame: None, output: output.to_owned(), log };
        device.wait("the lock screen", 600, |frame| frame.rgb_pixel(60, 860).iter().all(|&value| value > 170))?;
        device.run(Duration::from_secs(2))?;
        device.drag((50.0, 430.0), (250.0, 430.0), 24)?;
        device.touch(TouchPhase::Up, (250.0, 430.0));
        device.wait("the Home screen", 25, shows_home)?;
        device.run(Duration::from_secs(3))?;
        Ok(device)
    }

    /// Runs the guest as a host does and keeps its latest frame.
    pub fn run(&mut self, time: Duration) -> io::Result<()> {
        let end = Instant::now() + time;
        while Instant::now() < end {
            let frame = match self.log.as_mut() {
                Some(log) => {
                    let mut stdout = Vec::new();
                    let mut stderr = Vec::new();
                    let frame = self.session.render_with_output(Duration::from_millis(20), &mut stdout, &mut stderr);
                    log.write_all(&stdout)?;
                    log.write_all(&stderr)?;
                    frame?
                }
                None => self.session.render(Duration::from_millis(20))?,
            };
            if let Some(frame) = frame {
                self.frame = Some(frame);
            }
        }
        Ok(())
    }

    pub fn wait(&mut self, what: &str, seconds: u64, accept: impl Fn(&ScreenFrame) -> bool) -> io::Result<Duration> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(seconds) {
            self.run(Duration::from_millis(20))?;
            if self.frame.as_ref().is_some_and(&accept) {
                return Ok(start.elapsed());
            }
        }
        self.save("failed")?;
        Err(io::Error::other(format!("timed out waiting for {what}")))
    }

    pub fn touch(&self, phase: TouchPhase, (x, y): (f32, f32)) {
        self.session.touch_inbox().post(0, phase, x, y, Duration::ZERO);
    }

    pub fn tap(&mut self, point: (f32, f32)) -> io::Result<()> {
        self.touch(TouchPhase::Down, point);
        self.run(Duration::from_millis(100))?;
        self.touch(TouchPhase::Up, point);
        Ok(())
    }

    pub fn drag(&mut self, from: (f32, f32), to: (f32, f32), steps: u32) -> io::Result<()> {
        self.touch(TouchPhase::Down, from);
        for step in 1..=steps {
            self.run(Duration::from_millis(16))?;
            let part = step as f32 / steps as f32;
            self.touch(TouchPhase::Move, (from.0 + (to.0 - from.0) * part, from.1 + (to.1 - from.1) * part));
        }
        Ok(())
    }

    pub fn home(&mut self) -> io::Result<()> {
        self.session.return_home()?;
        self.wait("the Home screen", 15, shows_home)?;
        self.run(Duration::from_millis(1500))
    }

    /// Presses Home twice in quick succession, which opens the multitasking bar on the Home screen.
    pub fn double_home(&mut self) -> io::Result<()> {
        self.session.return_home()?;
        self.run(Duration::from_millis(200))?;
        self.session.return_home()?;
        self.run(Duration::from_millis(1500))
    }

    pub fn save(&self, name: &str) -> io::Result<()> {
        let Some(frame) = &self.frame else { return Ok(()) };
        let mut file = BufWriter::new(File::create(self.output.join(format!("{name}.ppm")))?);
        writeln!(file, "P6\n{} {}\n255", frame.width, frame.height)?;
        file.write_all(&frame.rgb_bytes())?;
        file.flush()
    }
}

pub fn near(frame: &ScreenFrame, x: usize, y: usize, colour: [u8; 3], tolerance: u8) -> bool {
    frame.rgb_pixel(x, y).iter().zip(colour).all(|(&value, wanted)| value.abs_diff(wanted) <= tolerance)
}

/// The same stock icon colours that the device checks look for.
pub fn shows_home(frame: &ScreenFrame) -> bool {
    near(frame, 85, 120, [0xe1, 0xea, 0xf2], 24)
        && near(frame, 378, 127, [0xc8, 0x81, 0x0e], 35)
        && near(frame, 435, 104, [0xf6, 0xe3, 0x5e], 35)
}

pub fn shows_settings(frame: &ScreenFrame) -> bool {
    near(frame, 278, 86, [0xff; 3], 12) && near(frame, 118, 193, [0; 3], 28) && near(frame, 425, 370, [0xf7; 3], 12)
}

/// Stops this process for most of every 200 ms, so the guest gets about 1/`factor` of the host.
pub fn slow_down(factor: u32) -> io::Result<Child> {
    let running = 0.2 / f64::from(factor);
    let stopped = 0.2 - running;
    let pid = std::process::id();
    Command::new("/bin/sh")
        .arg("-c")
        .arg(format!(
            "trap 'kill -CONT {pid}; exit' TERM; \
             while kill -CONT {pid} 2>/dev/null; do sleep {running:.3}; kill -STOP {pid}; sleep {stopped:.3}; done"
        ))
        .spawn()
}
