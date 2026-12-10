//! Writes SoundProbe's tap sound: a fifth of a second of a fading 660 Hz tone, as a 16-bit mono
//! WAV file at 22,050 Hz. The build converts it to the CAF and AIFF files the app also plays.
//! Usage: tone OUTPUT.wav

use std::f64::consts::TAU;

fn main() -> std::io::Result<()> {
    let path = std::env::args_os().nth(1).expect("usage: tone OUTPUT.wav");
    const RATE: u32 = 22_050;
    let frames = RATE / 5;
    let samples: Vec<u8> = (0..frames)
        .flat_map(|frame| {
            let time = f64::from(frame) / f64::from(RATE);
            let fade = 1.0 - f64::from(frame) / f64::from(frames);
            ((TAU * 660.0 * time).sin() * fade * 12_000.0) as i16
        }.to_le_bytes())
        .collect();
    let mut file = b"RIFF".to_vec();
    file.extend((36 + samples.len() as u32).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16u32.to_le_bytes());
    file.extend(1u16.to_le_bytes()); // PCM
    file.extend(1u16.to_le_bytes()); // mono
    file.extend(RATE.to_le_bytes());
    file.extend((RATE * 2).to_le_bytes());
    file.extend(2u16.to_le_bytes());
    file.extend(16u16.to_le_bytes());
    file.extend(b"data");
    file.extend((samples.len() as u32).to_le_bytes());
    file.extend(samples);
    std::fs::write(path, file)
}
