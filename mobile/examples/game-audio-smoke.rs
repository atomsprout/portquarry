//! Plays SPY mouse (issue #55) and checks its sound: its effects go through OpenAL, which it
//! opens with a context asking for a 22,050 Hz mix, and its music streams MP3 through an
//! AudioQueue while the game draws without pause. The effects must play when the game makes
//! them and the music's queue must never run dry. Each IPA is played on a fresh Home screen.
//! Usage: game-audio-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY SPYmouse.ipa...

mod common;

use common::Device;
use portquarry_runtime::{record_audio, take_audio_events, AudioPath, TouchPhase};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// SPY mouse on the second Home screen page, after Stocks and Utilities.
const ICON: (f32, f32) = (198.0, 62.0);
/// The longest the music may run out of queued buffers: a moment between tracks.
const LONGEST_SILENCE: Duration = Duration::from_millis(300);

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output, games @ ..] = args.as_slice() else {
        return Err(io::Error::other("usage: game-audio-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY SPYmouse.ipa..."));
    };
    let mut failures = Vec::new();
    for game in games {
        let game = PathBuf::from(game);
        let name = game.file_stem().unwrap().to_string_lossy().into_owned();
        let directory = Path::new(output).join(&name);
        fs::create_dir_all(&directory)?;
        if let Err(error) = play(Path::new(root), &directory, &game, &name) {
            println!("FAIL: {name}: {error}");
            failures.push(name);
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(io::Error::other(format!("failed: {}", failures.join(", "))))
    }
}

fn play(root: &Path, output: &Path, game: &Path, name: &str) -> io::Result<()> {
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let mut device = Device::unlocked_with(root, output, scratch.path(), &[game.to_owned()])?;
    device.drag((280.0, 250.0), (40.0, 250.0), 20)?;
    device.run(Duration::from_millis(200))?;
    device.touch(TouchPhase::Up, (40.0, 250.0));
    device.run(Duration::from_secs(2))?;
    take_audio_events();
    record_audio(true);
    device.tap(ICON)?;

    // The intro movie can't play and leaves a black screen until a tap. Further taps go through
    // the tutorial or the first level, which make sound effects; the music plays throughout.
    device.run(Duration::from_secs(15))?;
    let start = Instant::now();
    let mut taps = 0;
    while start.elapsed() < Duration::from_secs(40) {
        device.tap((160.0, 240.0))?;
        taps += 1;
        device.run(Duration::from_secs(4))?;
    }
    device.save("game")?;
    record_audio(false);
    let events = take_audio_events();
    let effects = events.iter().filter(|event| event.path == AudioPath::OpenAlPlay).count();
    if effects == 0 {
        return Err(io::Error::other(format!("{taps} taps made no OpenAL sound effect")));
    }
    println!("PASS: {name}: {taps} taps made {effects} OpenAL sound effects");

    // A queue the game refills too late plays all it has and falls silent until the next buffer.
    let mut waiting: HashMap<u32, (usize, Option<Instant>)> = HashMap::new();
    let mut longest = Duration::ZERO;
    let mut buffers = 0;
    for event in &events {
        let (queued, empty) = waiting.entry(event.id).or_default();
        match event.path {
            AudioPath::QueueBuffer => {
                if let Some(since) = empty.take().filter(|_| event.at >= start) {
                    longest = longest.max(event.at - since);
                }
                *queued += 1;
                buffers += usize::from(event.at >= start);
            }
            AudioPath::QueueBufferPlayed => {
                *queued = queued.saturating_sub(1);
                if *queued == 0 {
                    *empty = Some(event.at);
                }
            }
            _ => (),
        }
    }
    let seconds = start.elapsed().as_secs_f64();
    if (buffers as f64) < seconds || longest > LONGEST_SILENCE {
        return Err(io::Error::other(format!(
            "in {seconds:.0} s the music got {buffers} buffers and once ran dry for {} ms",
            longest.as_millis()
        )));
    }
    println!(
        "PASS: {name}: the music got {buffers} buffers in {seconds:.0} s and never ran dry for more than {} ms",
        longest.as_millis()
    );
    Ok(())
}
