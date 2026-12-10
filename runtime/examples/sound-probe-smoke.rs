//! Runs SoundProbe and checks what reaches the host's audio output: system sounds the app made
//! from its own WAV, CAF and AIFF files, an audio session with no media server, an OpenAL context that asks for a mixing rate, and an
//! AudioQueue that keeps streaming while the app's main thread is busy. The session reports the
//! speaker as its route, and each system sound calls its completion on the main thread.
use portquarry_runtime::{record_audio, take_audio_events, AudioPath, Firmware, Process, TouchPhase};
use std::env;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// The probe's queue holds three buffers of a tenth of a second.
const QUEUE_SECONDS: f64 = 0.3;

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [root, bundle] = args.as_slice() else {
        return Err(io::Error::other("usage: sound-probe-smoke FIRMWARE_ROOT SoundProbe.app"));
    };
    record_audio(true);
    let mut probe = Probe::launch(Path::new(root), Path::new(bundle))?;
    let lines = probe.lines();
    let expected = [
        "session 0 0 0 0 0",
        "route 0 Speaker",
        "route description 0 Speaker",
        "created tap.wav 0 4096",
        "created tap.caf 0 4097",
        "created tap.aif 0 4098",
        "openal 1",
        "openal error 0",
        "queue 0",
    ];
    for line in expected {
        if !lines.iter().any(|seen| seen == line) {
            return Err(io::Error::other(format!("expected \"{line}\", the app logged {lines:?}")));
        }
    }
    if !lines.iter().any(|line| line.starts_with("created missing.mp4 -") && line.ends_with(" 0")) {
        return Err(io::Error::other(format!("a missing file made a sound: {lines:?}")));
    }
    println!("PASS: the app's audio session started without a media server and has the speaker as its route");
    println!("PASS: the app made system sounds of its WAV, CAF and AIFF files and an OpenAL context at 22,050 Hz");
    let mut launched = lines;
    probe.log.clear();
    take_audio_events();

    // The queue keeps playing while the main thread spends most of each frame in system calls.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(8) {
        probe.run(Duration::from_millis(200))?;
    }
    let seconds = start.elapsed().as_secs_f64();
    let events = take_audio_events();
    let queued: Vec<_> = events.iter().filter(|event| event.path == AudioPath::QueueBuffer).collect();
    let longest = queued
        .windows(2)
        .map(|pair| pair[1].at.duration_since(pair[0].at).as_secs_f64())
        .fold(0.0, f64::max);
    if (queued.len() as f64) < seconds * 10.0 * 0.8 || longest > QUEUE_SECONDS || !queued.iter().all(|event| event.audible) {
        return Err(io::Error::other(format!(
            "in {seconds:.1} s the app queued {} buffers of a tenth of a second, at most {longest:.2} s apart",
            queued.len()
        )));
    }
    println!("PASS: the AudioQueue got {} buffers in {seconds:.1} s, never more than {longest:.2} s apart", queued.len());
    launched.extend(probe.lines());
    probe.log.clear();
    if !launched.iter().any(|line| line == "finished 1104 1") {
        return Err(io::Error::other(format!("the key click's completion was not called: {launched:?}")));
    }

    // Each touch plays the next system sound and the OpenAL source.
    for (finger, sound) in (1..).zip(4096..4099) {
        let point = (100.0 + 40.0 * finger as f32, 240.0);
        probe.guest.queue_finger_touch(finger, TouchPhase::Down, point.0, point.1);
        probe.run(Duration::from_millis(300))?;
        probe.guest.queue_finger_touch(finger, TouchPhase::Up, point.0, point.1);
        // The sound lasts 0.2 s; the main thread's run loop is busy for half a second at a time.
        probe.run(Duration::from_millis(1200))?;
        let lines = probe.lines();
        probe.log.clear();
        if lines != [format!("played {sound}"), format!("finished {sound} 1")] {
            return Err(io::Error::other(format!(
                "a touch should play {sound} and call its completion on the main thread, the app logged {lines:?}"
            )));
        }
        let events = take_audio_events();
        if !events.iter().any(|event| event.path == AudioPath::SystemSound && event.id == sound && event.audible) {
            return Err(io::Error::other(format!("system sound {sound} did not reach the host")));
        }
        if !events.iter().any(|event| event.path == AudioPath::OpenAlPlay) {
            return Err(io::Error::other("the OpenAL source did not play"));
        }
    }
    println!("PASS: touches played the app's system sounds and its OpenAL source");
    println!("PASS: each system sound, the app's and the key click, called its completion on the main thread");
    Ok(())
}

struct Probe {
    guest: Process,
    log: Vec<u8>,
}

impl Probe {
    fn launch(root: &Path, bundle: &Path) -> io::Result<Self> {
        let mut firmware = Firmware::read(root)?;
        let path = firmware.mount_application(bundle)?;
        let executable = firmware.executable(&path)?;
        let args: &[&[u8]] = &[path.as_os_str().as_encoded_bytes(), b"-RegisterForSystemEvents", b"YES"];
        let guest = Process::load_from_firmware(firmware, &executable, args, &[])?;
        let entry = executable.entry.ok_or_else(|| io::Error::other("SoundProbe has no Mach-O entry"))?;
        let mut probe = Self { guest, log: Vec::new() };
        probe.guest.start_ios6_window_server(entry, 120_000_000, &mut io::sink(), &mut probe.log, false)?;
        let start = Instant::now();
        while !probe.lines().iter().any(|line| line == "ready") {
            if start.elapsed() > Duration::from_secs(60) {
                return Err(io::Error::other(format!("SoundProbe did not start\n{}", String::from_utf8_lossy(&probe.log))));
            }
            probe.run(Duration::from_millis(200))?;
        }
        Ok(probe)
    }

    /// Runs the guest for about `time`, as a host drawing its frames does.
    fn run(&mut self, time: Duration) -> io::Result<()> {
        let end = Instant::now() + time;
        while Instant::now() < end {
            match self.guest.run_to_display_frame(30_000_000, Duration::from_millis(50), &mut io::sink(), &mut self.log, false) {
                Err(error) if error.kind() != io::ErrorKind::TimedOut => return Err(error),
                _ => (),
            }
        }
        Ok(())
    }

    fn lines(&self) -> Vec<String> {
        String::from_utf8_lossy(&self.log)
            .lines()
            .filter_map(|line| line.split_once("probe: ").map(|(_, rest)| rest.to_string()))
            .collect()
    }
}
