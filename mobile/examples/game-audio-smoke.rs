//! Plays SPY mouse 1.0.1 (issue #55) and checks its sound: its effects go through OpenAL, which
//! it opens with a context asking for a 22,050 Hz mix, and its music streams MP3 through an
//! AudioQueue while the game draws without pause. The effects must play when the game makes
//! them and the music must keep its queue fed.
//! Usage: game-audio-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY SPYmouse-1.0.1.ipa

mod common;

use common::Device;
use portquarry_runtime::{record_audio, take_audio_events, AudioPath, TouchPhase};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// SPY mouse on the second Home screen page, after Stocks and Utilities.
const ICON: (f32, f32) = (198.0, 62.0);
/// The most time between two music buffers: the game queues about two a second.
const LONGEST_GAP: Duration = Duration::from_millis(1200);

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output, game] = args.as_slice() else {
        return Err(io::Error::other("usage: game-audio-smoke FIRMWARE_ROOT OUTPUT_DIRECTORY SPYmouse-1.0.1.ipa"));
    };
    let output = Path::new(output);
    fs::create_dir_all(output)?;
    let scratch = tempfile::Builder::new().prefix("device-").tempdir_in(output)?;
    let mut device = Device::unlocked_with(Path::new(root), output, scratch.path(), &[PathBuf::from(game)])?;
    device.drag((280.0, 250.0), (40.0, 250.0), 20)?;
    device.run(Duration::from_millis(200))?;
    device.touch(TouchPhase::Up, (40.0, 250.0));
    device.run(Duration::from_secs(2))?;
    record_audio(true);
    device.tap(ICON)?;

    // The intro movie can't play and leaves a black screen until a tap. Further taps go through
    // the tutorial, which makes sound effects; the menu music plays throughout.
    device.run(Duration::from_secs(15))?;
    let start = Instant::now();
    let mut taps = 0;
    while start.elapsed() < Duration::from_secs(40) {
        device.tap((160.0, 240.0))?;
        taps += 1;
        device.run(Duration::from_secs(4))?;
    }
    device.save("game")?;
    let events = take_audio_events();
    let effects = events.iter().filter(|event| event.path == AudioPath::OpenAlPlay).count();
    if effects == 0 {
        return Err(io::Error::other(format!("{taps} taps made no OpenAL sound effect")));
    }
    println!("PASS: {taps} taps made {effects} OpenAL sound effects");

    let music: Vec<_> = events
        .iter()
        .filter(|event| event.path == AudioPath::QueueBuffer && event.at >= start)
        .map(|event| event.at)
        .collect();
    let longest = music.windows(2).map(|pair| pair[1] - pair[0]).max().unwrap_or(Duration::MAX);
    let seconds = start.elapsed().as_secs_f64();
    if (music.len() as f64) < seconds || longest > LONGEST_GAP {
        return Err(io::Error::other(format!(
            "in {seconds:.0} s the music got {} buffers, at most {} ms apart",
            music.len(),
            longest.as_millis()
        )));
    }
    println!(
        "PASS: the music got {} buffers in {seconds:.0} s, never more than {} ms apart",
        music.len(),
        longest.as_millis()
    );
    Ok(())
}
