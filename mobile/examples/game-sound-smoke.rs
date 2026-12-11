//! Plays games and checks the sound they give the host. Each IPA is played on a fresh Home
//! screen and must stay open.
//!
//! - Games whose sound goes through a RemoteIO audio unit, as Where's My Water's FMOD does: the
//!   render callback must fill slices steadily, at the rate the unit's stream format asks for,
//!   and some of them must carry sound. A game that decodes its music with AudioQueue offline
//!   rendering, as FMOD does its MP3s, must get sound back from those renders, and the slices must
//!   carry sound nearly all the time while the music plays. The guest must never log that it
//!   couldn't reach the AudioQueue server.
//! - Minecraft PE 0.3.3 (#67), recognised by "mcpe" or "minecraft" in the file name: it opens a
//!   new world and walks, and its OpenAL footsteps must reach the host's OpenAL with sound in them.
//!
//! With PQ_HOST_AUDIO_UNAVAILABLE=1 no host output opens, as on a phone whose audio another app
//! holds: the RemoteIO slices must still be rendered on time and Minecraft's footsteps must still
//! play, silently.
//! Usage: game-sound-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY Game.ipa...

mod common;

use common::{shows_home, Device};
use portquarry_mobile::ScreenFrame;
use portquarry_runtime::{record_audio, take_audio_events, AudioEvent, AudioPath, TouchPhase};
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The game's icon on the second Home screen page, after Stocks and Utilities.
const ICON: (f32, f32) = (198.0, 62.0);
/// RemoteIO renders 1,024 frames at a time; even at 8 kHz that is about eight slices a second.
const LEAST_SLICES_PER_SECOND: f64 = 8.0;
/// The longest gap between two slices: a few slices' time, as when the guest is briefly busy.
const LONGEST_GAP: Duration = Duration::from_millis(400);
/// The share of slices with sound while music plays throughout; effects alone leave gaps.
const LEAST_AUDIBLE_SHARE: f64 = 0.8;
/// What the guest logs when AudioQueue calls go to the absent AudioQueue server.
const NO_SERVER: &str = "AudioQueueServer";
/// Footsteps Minecraft must play in its half minute of walking; it plays about one a second.
const LEAST_FOOTSTEPS: usize = 5;

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output, games @ ..] = args.as_slice() else {
        return Err(io::Error::other("usage: game-sound-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY Game.ipa..."));
    };
    if games.is_empty() {
        return Err(io::Error::other("give at least one .ipa"));
    }
    let host_audio = std::env::var_os("PQ_HOST_AUDIO_UNAVAILABLE").is_none();
    let host = if host_audio { "with host audio" } else { "without host audio" };
    let mut failures = Vec::new();
    for game in games {
        let game = PathBuf::from(game);
        let name = game.file_stem().unwrap().to_string_lossy().into_owned();
        let directory = Path::new(output).join(&name);
        fs::create_dir_all(&directory)?;
        let lower = name.to_lowercase();
        let minecraft = lower.contains("mcpe") || lower.contains("minecraft");
        match play(Path::new(root), &directory, &game, minecraft, host_audio) {
            Ok(summary) => println!("PASS: {name} {host}: {summary}"),
            Err(error) => {
                println!("FAIL: {name} {host}: {error}");
                failures.push(name);
            }
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(io::Error::other(format!("failed: {}", failures.join(", "))))
    }
}

fn play(root: &Path, output: &Path, game: &Path, minecraft: bool, host_audio: bool) -> io::Result<String> {
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let mut device = Device::unlocked_with(root, output, scratch.path(), &[game.to_owned()])?;
    let log = output.join("guest.log");
    device.log = Some(BufWriter::new(File::create(&log)?));
    device.drag((280.0, 250.0), (40.0, 250.0), 20)?;
    device.run(Duration::from_millis(200))?;
    device.touch(TouchPhase::Up, (40.0, 250.0));
    device.run(Duration::from_secs(2))?;
    let page = device.frame.clone().ok_or_else(|| io::Error::other("no Home screen frame"))?;
    take_audio_events();
    record_audio(true);
    device.tap(ICON)?;
    let result = if minecraft {
        walk_in_minecraft(&mut device, &page, host_audio)
    } else {
        render_through_remote_io(&mut device, &page)
    };
    device.save("game")?;
    record_audio(false);
    if let Some(mut log) = device.log.take() {
        log.flush()?;
    }
    let logged = String::from_utf8_lossy(&fs::read(&log)?).into_owned();
    if let Some(line) = logged.lines().find(|line| line.contains(NO_SERVER)) {
        let sound = match result {
            Ok(summary) => summary,
            Err(error) => error.to_string(),
        };
        return Err(io::Error::other(format!("the guest logged {line:?}; {sound}")));
    }
    result
}

fn render_through_remote_io(device: &mut Device, page: &ScreenFrame) -> io::Result<String> {
    // Let the game load, then measure while tapping through its menus.
    device.run(Duration::from_secs(15))?;
    take_audio_events();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(30) {
        device.tap((160.0, 300.0))?;
        device.run(Duration::from_secs(3))?;
        stayed_open(device, page)?;
    }
    let seconds = start.elapsed().as_secs_f64();
    let events = take_audio_events();
    let renders: Vec<_> = events.iter().filter(|event| event.path == AudioPath::QueueOfflineRender).collect();
    let slices: Vec<_> = events.iter().filter(|event| event.path == AudioPath::RemoteIoRender).collect();
    let audible = slices.iter().filter(|event| event.audible).count();
    let longest = slices
        .windows(2)
        .map(|pair| pair[1].at.duration_since(pair[0].at))
        .max()
        .unwrap_or(Duration::MAX);
    let rate = slices.len() as f64 / seconds;
    if rate < LEAST_SLICES_PER_SECOND || longest > LONGEST_GAP {
        return Err(io::Error::other(format!(
            "in {seconds:.0} s the render callback filled {} slices, once {} ms apart",
            slices.len(),
            longest.as_millis()
        )));
    }
    if audible == 0 {
        return Err(io::Error::other(format!("all {} rendered slices were silent", slices.len())));
    }
    let mut summary = format!(
        "in {seconds:.0} s the render callback filled {} slices ({rate:.1} a second, never more than {} ms apart), {audible} with sound",
        slices.len(),
        longest.as_millis()
    );
    if !renders.is_empty() {
        // Music decoded offline: it must have sound in it and keep the output sounding.
        let decoded = renders.iter().filter(|event| event.audible).count();
        let share = audible as f64 / slices.len() as f64;
        summary += &format!(
            "; {} offline renders decoded {} KB, {decoded} with sound; {:.0}% of slices had sound",
            renders.len(),
            renders.iter().map(|event| u64::from(event.bytes)).sum::<u64>() / 1024,
            share * 100.0
        );
        if decoded == 0 || share < LEAST_AUDIBLE_SHARE {
            return Err(io::Error::other(summary));
        }
    }
    Ok(summary)
}

/// Minecraft PE 0.3.3 in landscape: Start Game, Create new, then Start! on the new world's page.
fn walk_in_minecraft(device: &mut Device, page: &ScreenFrame, host_audio: bool) -> io::Result<String> {
    device.run(Duration::from_secs(15))?;
    for point in [(160.0, 300.0), (160.0, 300.0), (295.0, 435.0)] {
        device.tap(point)?;
        device.run(Duration::from_secs(5))?;
        stayed_open(device, page)?;
    }
    // Generating the world takes a while; then the item bar appears: grey slots in a black
    // frame. The view itself depends on where the random world puts the player.
    device.wait("the new world", 300, |frame| {
        (0..5).map(|slot| 360 + slot * 80).all(|y| {
            let black = |x| frame.rgb_pixel(x, y).iter().all(|&channel| channel < 16);
            let [red, green, blue] = frame.rgb_pixel(6, y);
            let grey = (60..=140).contains(&red) && red.abs_diff(green) < 10 && red.abs_diff(blue) < 10;
            black(2) && black(85) && grey
        })
    })?;
    device.run(Duration::from_secs(3))?;
    take_audio_events();
    // Hold each arrow of the movement pad in turn; walking on grass plays footsteps.
    let start = Instant::now();
    for arrow in [(136.0, 80.0), (83.0, 29.0), (32.0, 80.0), (83.0, 131.0)].into_iter().cycle() {
        if start.elapsed() > Duration::from_secs(30) {
            break;
        }
        device.touch(TouchPhase::Down, arrow);
        device.run(Duration::from_secs(3))?;
        device.touch(TouchPhase::Up, arrow);
        device.run(Duration::from_millis(500))?;
        stayed_open(device, page)?;
    }
    let plays: Vec<AudioEvent> = take_audio_events()
        .into_iter()
        .filter(|event| event.path == AudioPath::OpenAlPlay)
        .collect();
    // A play the host's OpenAL took is recorded as audible; the silent device's are not.
    let heard = plays.iter().filter(|event| event.audible).count();
    let needed = if host_audio { heard } else { plays.len() };
    if needed < LEAST_FOOTSTEPS {
        return Err(io::Error::other(format!(
            "walking played {} OpenAL sounds, {heard} of them on the host",
            plays.len()
        )));
    }
    Ok(format!("walking played {} OpenAL footsteps, {heard} of them on the host's OpenAL", plays.len()))
}

fn stayed_open(device: &Device, page: &ScreenFrame) -> io::Result<()> {
    if device.frame.as_ref().is_some_and(|frame| same(frame, page)) {
        return Err(io::Error::other("the game fell back to the Home screen"));
    }
    Ok(())
}

/// Whether the frame shows the second Home screen page again, as game-launch-smoke tells.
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
