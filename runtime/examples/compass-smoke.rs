//! The original Compass app shows the heading locationd works out from the host's magnetometer,
//! and turns its dial as the field turns.
use portquarry_runtime::{DisplayFrame, Firmware, Process};
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const COMPASS: &str = "/Applications/Compass.app/Compass";
/// The middle of the dial on the 640 × 960 screen.
const CENTER: (f32, f32) = (320.0, 545.0);

fn main() -> io::Result<()> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output] = arguments.as_slice() else {
        return Err(io::Error::other("usage: compass-smoke FIRMWARE_ROOT OUTPUT"));
    };
    let output = Path::new(output);
    fs::create_dir_all(output)?;
    let temporary = tempfile::tempdir_in(output)?;
    let mut firmware = Firmware::read(Path::new(root))?;
    firmware.mount_user_data(&temporary.path().join("device"))?;
    let image = firmware.executable(Path::new(COMPASS))?;
    let entry = image.entry.ok_or_else(|| io::Error::other("Compass has no entry point"))?;
    let mut app = Process::load_from_firmware(firmware, &image, &[COMPASS.as_bytes(), b"-RegisterForSystemEvents", b"YES"], &[])?;
    app.start_ios6_window_server(entry, 120_000_000, &mut io::sink(), &mut io::stderr(), false)?;
    // Lying face up, in a field 20 µT strong across the ground and 40 µT down.
    app.set_acceleration([0.0, 0.0, -1.0]);
    let mut last = None;
    let deadline = Instant::now() + Duration::from_secs(60);
    while app.magnetometer_interval().is_none() && Instant::now() < deadline {
        if let Some(frame) = render(&mut app)? {
            last = Some(frame);
        }
    }
    if app.magnetometer_interval().is_none_or(|interval| interval > Duration::from_millis(100)) {
        return Err(io::Error::other("Compass never asked for headings, so the host magnetometer stays off"));
    }
    println!("PASS: Compass asked for headings, which turns on the host magnetometer");
    let mut seen = Vec::new();
    for (heading, name) in [(0.0f32, "north"), (90.0, "east"), (225.0, "southwest")] {
        // The top of the device points `heading` degrees clockwise from north, so north lies
        // that far counterclockwise from the top.
        let (sin, cos) = heading.to_radians().sin_cos();
        app.set_magnetic_field([-20.0 * sin, 20.0 * cos, -40.0]);
        let deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < deadline {
            if let Some(frame) = render(&mut app)? {
                last = Some(frame);
            }
        }
        let frame = last.as_ref().ok_or_else(|| io::Error::other("Compass drew nothing"))?;
        save(output, &format!("compass-{name}"), frame)?;
        let marker = north_marker(frame).ok_or_else(|| io::Error::other(format!("no north marker on the dial facing {name}")))?;
        // Screen y grows downward: a marker straight up is at 0°, to the left at 90°.
        let angle = (CENTER.0 - marker.0).atan2(CENTER.1 - marker.1).to_degrees().rem_euclid(360.0);
        let error = (angle - heading).rem_euclid(360.0);
        if error.min(360.0 - error) > 8.0 {
            return Err(io::Error::other(format!("facing {name}, the dial's north is at {angle:.0}°, not {heading:.0}°")));
        }
        let text = heading_text(frame);
        if seen.contains(&text) {
            return Err(io::Error::other(format!("the heading text didn't change facing {name}")));
        }
        seen.push(text);
    }
    println!("PASS: Compass turned its dial to north, east and southwest as the field turned");
    Ok(())
}

fn render(app: &mut Process) -> io::Result<Option<DisplayFrame>> {
    match app.run_to_uikit_frame(4_000_000_000, Duration::from_millis(500), &mut io::sink(), &mut io::stderr(), false) {
        Ok(frame) => Ok(Some(frame)),
        Err(error) if error.kind() == io::ErrorKind::TimedOut => Ok(None),
        Err(error) => Err(error),
    }
}

/// The middle of the red north marker on the dial.
fn north_marker(frame: &DisplayFrame) -> Option<(f32, f32)> {
    let (mut x_sum, mut y_sum, mut count) = (0.0, 0.0, 0.0);
    for y in 280..820 {
        for x in 60..580 {
            let [r, g, b] = frame.rgb_pixel(x, y);
            let (dx, dy) = (x as f32 - CENTER.0, y as f32 - CENTER.1);
            if r > 170 && g < 70 && b < 70 && dx.hypot(dy) < 250.0 {
                x_sum += x as f32;
                y_sum += y as f32;
                count += 1.0;
            }
        }
    }
    (count > 300.0).then(|| (x_sum / count, y_sum / count))
}

/// The heading in degrees and the direction, above the dial.
fn heading_text(frame: &DisplayFrame) -> Vec<bool> {
    (140..240)
        .flat_map(|y| (120..520).map(move |x| (x, y)))
        .map(|(x, y)| frame.rgb_pixel(x, y).iter().all(|&channel| channel > 200))
        .collect()
}

fn save(output: &Path, name: &str, frame: &DisplayFrame) -> io::Result<()> {
    let mut file = fs::File::create(output.join(format!("{name}.ppm")))?;
    write!(file, "P6\n{} {}\n255\n", frame.width, frame.height)?;
    file.write_all(&frame.rgb_bytes())
}
