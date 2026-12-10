//! Open one original iOS 6 app, play scripted touches, and save frames.
//! Usage: app-probe FIRMWARE_ROOT OUTPUT EXECUTABLE "wait:5;tap:160,200;shot:name;swipe:x1,y1,x2,y2;field:x,y,z;accel:x,y,z"

use portquarry_runtime::{DisplayFrame, Firmware, Process, TouchPhase};
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::time::{Duration, Instant};

fn main() -> io::Result<()> {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let [root, output, executable, script] = arguments.as_slice() else {
        return Err(io::Error::other(
            "usage: app-probe FIRMWARE_ROOT OUTPUT EXECUTABLE SCRIPT",
        ));
    };
    let output = Path::new(output);
    fs::create_dir_all(output)?;
    let data = output.join("device");
    let mut firmware = Firmware::read(Path::new(root))?;
    firmware.mount_user_data(&data)?;
    let image = firmware.executable(Path::new(executable))?;
    let entry = image
        .entry
        .ok_or_else(|| io::Error::other("no entry point"))?;
    let mut app = Process::load_from_firmware(
        firmware,
        &image,
        &[executable.as_bytes(), b"-RegisterForSystemEvents", b"YES"],
        &[],
    )?;
    app.start_ios6_window_server(
        entry,
        120_000_000,
        &mut io::sink(),
        &mut io::stderr(),
        false,
    )?;
    let mut last = None;
    let started = Instant::now();
    for step in script.split(';') {
        let (command, value) = step.split_once(':').unwrap_or((step, ""));
        let numbers: Vec<f32> = value
            .split(',')
            .filter_map(|n| n.trim().parse().ok())
            .collect();
        eprintln!("PROBE {:7.2} {step}", started.elapsed().as_secs_f32());
        match command {
            "wait" => run_for(&mut app, Duration::from_secs_f32(numbers[0]), &mut last)?,
            "tap" => {
                app.queue_touch(TouchPhase::Down, numbers[0], numbers[1]);
                run_for(&mut app, Duration::from_millis(150), &mut last)?;
                app.queue_touch(TouchPhase::Up, numbers[0], numbers[1]);
            }
            "swipe" => {
                app.queue_touch(TouchPhase::Down, numbers[0], numbers[1]);
                for step in 1..=20 {
                    let t = step as f32 / 20.0;
                    run_for(&mut app, Duration::from_millis(16), &mut last)?;
                    app.queue_touch(
                        TouchPhase::Move,
                        numbers[0] + (numbers[2] - numbers[0]) * t,
                        numbers[1] + (numbers[3] - numbers[1]) * t,
                    );
                }
                app.queue_touch(TouchPhase::Up, numbers[2], numbers[3]);
            }
            "field" => app.set_magnetic_field([numbers[0], numbers[1], numbers[2]]),
            "accel" => app.set_acceleration([numbers[0], numbers[1], numbers[2]]),
            "shot" => {
                if let Some(frame) = &last {
                    save(&output.join(format!("{value}.ppm")), frame)?;
                }
            }
            _ => return Err(io::Error::other(format!("unknown step {step}"))),
        }
    }
    Ok(())
}

fn run_for(
    app: &mut Process,
    duration: Duration,
    last: &mut Option<DisplayFrame>,
) -> io::Result<()> {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        match app.run_to_uikit_frame(
            4_000_000_000,
            deadline
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(5)),
            &mut io::sink(),
            &mut io::stderr(),
            false,
        ) {
            Ok(frame) => *last = Some(frame),
            Err(error) if error.kind() == io::ErrorKind::TimedOut => (),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn save(path: &Path, frame: &DisplayFrame) -> io::Result<()> {
    let mut file = BufWriter::new(File::create(path)?);
    writeln!(file, "P6\n{} {}\n255", frame.width, frame.height)?;
    file.write_all(&frame.rgb_bytes())?;
    file.flush()
}
