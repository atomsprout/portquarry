//! Plays games whose sound goes through a RemoteIO audio unit, as Where's My Water's FMOD does,
//! and checks what their render callbacks give the host: slices must come steadily, at the
//! rate the unit's stream format asks for, and carry sound. Each IPA is played on a fresh Home
//! screen and must stay open. With PQ_HOST_AUDIO_UNAVAILABLE=1 no host output opens, as on a
//! phone whose audio another app holds: the slices must still be rendered on time.
//! Usage: remoteio-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY Game.ipa...

mod common;

use common::{shows_home, Device};
use portquarry_mobile::ScreenFrame;
use portquarry_runtime::{record_audio, take_audio_events, AudioPath, TouchPhase};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The game's icon on the second Home screen page, after Stocks and Utilities.
const ICON: (f32, f32) = (198.0, 62.0);
/// RemoteIO renders 1,024 frames at a time; even at 8 kHz that is about eight slices a second.
const LEAST_SLICES_PER_SECOND: f64 = 8.0;
/// The longest gap between two slices: a few slices' time, as when the guest is briefly busy.
const LONGEST_GAP: Duration = Duration::from_millis(400);

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output, games @ ..] = args.as_slice() else {
        return Err(io::Error::other("usage: remoteio-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY Game.ipa..."));
    };
    if games.is_empty() {
        return Err(io::Error::other("give at least one .ipa"));
    }
    let host = if std::env::var_os("PQ_HOST_AUDIO_UNAVAILABLE").is_some() {
        "without host audio"
    } else {
        "with host audio"
    };
    let mut failures = Vec::new();
    for game in games {
        let game = PathBuf::from(game);
        let name = game.file_stem().unwrap().to_string_lossy().into_owned();
        let directory = Path::new(output).join(&name);
        fs::create_dir_all(&directory)?;
        match play(Path::new(root), &directory, &game) {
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

fn play(root: &Path, output: &Path, game: &Path) -> io::Result<String> {
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let mut device = Device::unlocked_with(root, output, scratch.path(), &[game.to_owned()])?;
    device.drag((280.0, 250.0), (40.0, 250.0), 20)?;
    device.run(Duration::from_millis(200))?;
    device.touch(TouchPhase::Up, (40.0, 250.0));
    device.run(Duration::from_secs(2))?;
    let page = device.frame.clone().ok_or_else(|| io::Error::other("no Home screen frame"))?;
    take_audio_events();
    record_audio(true);
    device.tap(ICON)?;

    // Let the game load, then measure while tapping through its menus.
    device.run(Duration::from_secs(15))?;
    take_audio_events();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(30) {
        device.tap((160.0, 300.0))?;
        device.run(Duration::from_secs(3))?;
        if device.frame.as_ref().is_some_and(|frame| same(frame, &page)) {
            device.save("game")?;
            return Err(io::Error::other("the game fell back to the Home screen"));
        }
    }
    let seconds = start.elapsed().as_secs_f64();
    device.save("game")?;
    record_audio(false);
    let slices: Vec<_> = take_audio_events()
        .into_iter()
        .filter(|event| event.path == AudioPath::RemoteIoRender)
        .collect();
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
    Ok(format!(
        "in {seconds:.0} s the render callback filled {} slices ({rate:.1} a second, never more than {} ms apart), {audible} with sound",
        slices.len(),
        longest.as_millis()
    ))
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
