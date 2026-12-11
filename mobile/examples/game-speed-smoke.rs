//! Checks that a game moves at its real speed (#66). Flappy Bird 1.2 advances its world by a
//! fixed 15 ms each time its CADisplayLink fires, and its title screen ground then scrolls by
//! 4 pixels. The guest's display link must fire once per vsync of a 60 Hz clock that keeps wall
//! time, and each frame the host shows must be a new step of the game: before the fix the host
//! spent every other frame on the same picture and the game ran at half speed at 60 fps.
//! Usage: game-speed-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY FlappyBird-1.2.ipa
//!
//! The session is paced as the iOS and Android hosts pace it: one frame per 1/60 s at most.
//! With PQ_SLOW_HOST=N the guest gets about 1/N of this Mac, as on a slow phone; the game may
//! then step fewer than 60 times a second, but every frame shown must still be a new step.

mod common;

use common::slow_down;
use portquarry_mobile::{GuestSession, ScreenFrame};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

/// The row through the title screen's striped ground, whose pattern repeats every 54 pixels.
const GROUND: usize = 822;
const PERIOD: usize = 54;
/// Pixels the ground moves per game step, and the steps a second at 60 Hz.
const STEP: usize = 4;
const RATE: f64 = 60.0;
const FRAME: Duration = Duration::from_nanos(1_000_000_000 / 60);

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output, game] = args.as_slice() else {
        return Err(io::Error::other("usage: game-speed-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY FlappyBird-1.2.ipa"));
    };
    let output = Path::new(output);
    std::fs::create_dir_all(output)?;
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let mut session =
        GuestSession::open_application(Path::new(root), Path::new(game), scratch.path(), &scratch.path().join("data"), false, false)?;
    let slow = std::env::var("PQ_SLOW_HOST").ok().and_then(|factor| factor.parse::<u32>().ok()).filter(|&factor| factor > 1);
    let mut host = Host { session: &mut session, deadline: Instant::now(), frame: None };

    let wait = Duration::from_secs(if slow.is_some() { 900 } else { 90 });
    let start = Instant::now();
    while !host.frame.as_ref().is_some_and(shows_ground) {
        if start.elapsed() > wait {
            host.save(&output.join("failed.ppm"))?;
            return Err(io::Error::other("timed out waiting for Flappy Bird's title screen"));
        }
        host.render()?;
    }
    // Let the game settle after loading before measuring.
    let settle = Instant::now();
    while settle.elapsed() < Duration::from_secs(3) {
        host.render()?;
    }

    let helper = slow.map(slow_down).transpose()?;
    let measure = Duration::from_secs(if slow.is_some() { 40 } else { 8 });
    let mut previous = ground(host.frame.as_ref().unwrap());
    let (mut frames, mut still, mut moved) = (0usize, 0usize, 0usize);
    let start = Instant::now();
    while start.elapsed() < measure {
        if let Some(frame) = host.render()? {
            let row = ground(&frame);
            let shift = shift(&previous, &row);
            previous = row;
            frames += 1;
            moved += shift;
            if shift == 0 {
                still += 1;
            }
        }
    }
    let elapsed = start.elapsed().as_secs_f64();
    if let Some(mut helper) = helper {
        // The helper continues this process before it exits.
        Command::new("kill").arg(helper.id().to_string()).status()?;
        helper.wait()?;
    }
    host.save(&output.join("flappy-bird.ppm"))?;

    let steps = moved as f64 / STEP as f64 / elapsed;
    let shown = frames as f64 / elapsed;
    println!(
        "Flappy Bird: {shown:.1} frames/s shown, {steps:.1} game steps/s ({:.0}% of real speed), {still} of {frames} frames repeated",
        steps / RATE * 100.0
    );
    let mut failures = Vec::new();
    if frames < 20 {
        failures.push(format!("only {frames} frames in {elapsed:.0} s"));
    }
    // A few frames can repeat when a step lands on a host frame boundary.
    if still * 10 > frames {
        failures.push(format!("{still} of {frames} frames showed no new game step"));
    }
    if slow.is_none() && steps < RATE * 0.9 {
        failures.push(format!("the game stepped {steps:.1} times a second instead of {RATE}"));
    }
    if failures.is_empty() {
        if slow.is_some() {
            println!("PASS: every frame of Flappy Bird shown on the slow host is a new game step");
        } else {
            println!("PASS: Flappy Bird moves at its real speed");
        }
        Ok(())
    } else {
        Err(io::Error::other(failures.join("; ")))
    }
}

/// Drives the session as the iOS and Android hosts do: a frame at most every 1/60 s, with the
/// guest stopped while the host waits.
struct Host<'a> {
    session: &'a mut GuestSession,
    deadline: Instant,
    frame: Option<ScreenFrame>,
}

impl Host<'_> {
    fn render(&mut self) -> io::Result<Option<ScreenFrame>> {
        let frame = self.session.render(Duration::from_millis(20))?;
        if let Some(frame) = &frame {
            let now = Instant::now();
            self.deadline = (self.deadline + FRAME).max(now.checked_sub(FRAME * 3).unwrap_or(now));
            std::thread::sleep(self.deadline.saturating_duration_since(now));
            self.frame = Some(frame.clone());
        }
        Ok(frame)
    }

    fn save(&self, path: &Path) -> io::Result<()> {
        let Some(frame) = &self.frame else { return Ok(()) };
        let mut file = BufWriter::new(File::create(path)?);
        writeln!(file, "P6\n{} {}\n255", frame.width, frame.height)?;
        file.write_all(&frame.rgb_bytes())?;
        file.flush()
    }
}

fn ground(frame: &ScreenFrame) -> Vec<u8> {
    (0..640).map(|x| frame.rgb_pixel(x, GROUND)[1]).collect()
}

/// How far the ground moved left from `before` to `after`, modulo its period.
fn shift(before: &[u8], after: &[u8]) -> usize {
    (0..PERIOD)
        .min_by_key(|&offset| (100..500).map(|x| u32::from(before[x + offset].abs_diff(after[x]))).sum::<u32>())
        .unwrap()
}

/// The striped ground: it repeats every 54 pixels, and half a period away it doesn't.
fn shows_ground(frame: &ScreenFrame) -> bool {
    let row = ground(frame);
    let error = |offset: usize| (100..500).map(|x| u32::from(row[x + offset].abs_diff(row[x]))).sum::<u32>();
    error(PERIOD) < 400 && error(PERIOD / 2) > 4000
}
