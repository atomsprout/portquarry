//! Add an event in the original iOS 6 Calendar and a reminder in Reminders. Both talk to the
//! original calaccessd, which keeps them in the same database.

#[path = "common/notes_screen.rs"]
#[allow(dead_code)]
mod notes_screen;

use portquarry_runtime::{DisplayFrame, Firmware, Process, TouchPhase};
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const CALENDAR: &str = "/Applications/MobileCal.app/MobileCal";
const REMINDERS: &str = "/Applications/Reminders.app/Reminders";

fn main() -> io::Result<()> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, output] = arguments.as_slice() else {
        return Err(io::Error::other("usage: calendar-smoke FIRMWARE_ROOT OUTPUT"));
    };
    let (root, output) = (Path::new(root), Path::new(output));
    fs::create_dir_all(output)?;
    let temporary = tempfile::tempdir_in(output)?;
    let device = temporary.path().join("device");

    let mut app = launch(root, &device, CALENDAR)?;
    let opened = expect_frame(&mut app, Duration::from_secs(60), |frame| {
        // The add button's white plus on the blue navigation bar.
        count(frame, [570, 60, 620, 110], |[r, g, b]| r > 230 && g > 230 && b > 230) > 150
    })?;
    save_frame(output, "calendar-open", &opened)?;
    render_for(&mut app, Duration::from_secs(3))?;
    tap(&mut app, 296.0, 41.0)?;
    // A new event starts at the next full hour, which is tomorrow from 23:00 on.
    let tomorrow = local_hour() == 23;
    let sheet = expect_frame(&mut app, Duration::from_secs(60), |frame| {
        // The sheet's grey-blue grouped background along the left edge.
        count(frame, [0, 180, 20, 900], |[r, _, b]| b > r + 8 && r > 170 && r < 225) > 8000
    })?;
    save_frame(output, "calendar-add", &sheet)?;
    render_for(&mut app, Duration::from_secs(2))?;
    // The Title field usually has focus already. Tapping it brings the keyboard up if not.
    tap(&mut app, 160.0, 96.0)?;
    expect_frame(&mut app, Duration::from_secs(30), shows_keyboard)?;
    println!("PASS: Calendar opened Add Event with the keyboard");
    type_hi(&mut app)?;
    render_for(&mut app, Duration::from_secs(2))?;
    tap(&mut app, 296.0, 41.0)?;
    if tomorrow {
        expect_frame(&mut app, Duration::from_secs(60), |frame| !shows_keyboard(frame))?;
        render_for(&mut app, Duration::from_secs(2))?;
        // The day view's next-day arrow.
        tap(&mut app, 293.0, 87.0)?;
    }
    let saved = expect_frame(&mut app, Duration::from_secs(60), |frame| {
        // The new event's light blue block in the day view.
        !shows_keyboard(frame)
            && count(frame, [110, 220, 640, 860], |[r, g, b]| {
                b > 200 && r > 120 && r < 200 && g > 160 && g < 230
            }) > 3000
    })?;
    save_frame(output, "calendar-saved", &saved)?;
    println!("PASS: Calendar saved the new event through calaccessd");
    drop(app);

    let mut app = launch(root, &device, REMINDERS)?;
    let opened = expect_frame(&mut app, Duration::from_secs(60), |frame| {
        // The red "Reminders" title on the paper.
        count(frame, [30, 170, 340, 230], |[r, g, b]| r > 150 && g < 90 && b < 110) > 200
    })?;
    save_frame(output, "reminders-open", &opened)?;
    render_for(&mut app, Duration::from_secs(3))?;
    tap(&mut app, 294.0, 94.0)?;
    let editing = expect_frame(&mut app, Duration::from_secs(60), shows_keyboard)?;
    save_frame(output, "reminders-add", &editing)?;
    type_hi(&mut app)?;
    render_for(&mut app, Duration::from_secs(2))?;
    tap(&mut app, 288.0, 456.0)?;
    let saved = expect_frame(&mut app, Duration::from_secs(60), |frame| {
        // "Hi" in dark text on the first line.
        count(frame, [56, 260, 160, 320], |[r, g, b]| r < 90 && g < 90 && b < 90) > 60
    })?;
    save_frame(output, "reminders-saved", &saved)?;
    println!("PASS: Reminders saved the new reminder through calaccessd");
    Ok(())
}

fn launch(root: &Path, device: &Path, executable: &str) -> io::Result<Process> {
    let mut firmware = Firmware::read(root)?;
    firmware.mount_user_data(device)?;
    let image = firmware.executable(Path::new(executable))?;
    let entry = image
        .entry
        .ok_or_else(|| io::Error::other(format!("{executable} has no entry point")))?;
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
    Ok(app)
}

fn type_hi(app: &mut Process) -> io::Result<()> {
    render_for(app, Duration::from_secs(1))?;
    tap(app, 192.0, 349.0)?;
    render_for(app, Duration::from_millis(500))?;
    tap(app, 240.0, 295.0)
}

fn count(
    frame: &DisplayFrame,
    [x0, y0, x1, y1]: [usize; 4],
    accept: impl Fn([u8; 3]) -> bool,
) -> usize {
    (y0..y1)
        .flat_map(|y| (x0..x1).map(move |x| (x, y)))
        .filter(|&(x, y)| accept(frame.rgb_pixel(x, y)))
        .count()
}

fn render(app: &mut Process) -> io::Result<Option<DisplayFrame>> {
    match app.run_to_uikit_frame(
        4_000_000_000,
        Duration::from_millis(500),
        &mut io::sink(),
        &mut io::stderr(),
        false,
    ) {
        Ok(frame) => Ok(Some(frame)),
        Err(error) if error.kind() == io::ErrorKind::TimedOut => Ok(None),
        Err(error) => Err(error),
    }
}

fn render_for(app: &mut Process, duration: Duration) -> io::Result<()> {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        render(app)?;
    }
    Ok(())
}

fn expect_frame(
    app: &mut Process,
    timeout: Duration,
    expected: impl Fn(&DisplayFrame) -> bool,
) -> io::Result<DisplayFrame> {
    let deadline = Instant::now() + timeout;
    let mut last = None;
    while Instant::now() < deadline {
        if let Some(frame) = render(app)? {
            if expected(&frame) {
                return Ok(frame);
            }
            last = Some(frame);
        }
    }
    if let Some(frame) = &last {
        let _ = save_frame(Path::new("."), "calendar-smoke-last", frame);
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        format!("the app did not draw the expected frame (last frame: {})", last.is_some()),
    ))
}

fn tap(app: &mut Process, x: f32, y: f32) -> io::Result<()> {
    if !app.queue_touch(TouchPhase::Down, x, y) {
        return Err(io::Error::other("the app did not accept touch down"));
    }
    render_for(app, Duration::from_millis(150))?;
    if !app.queue_touch(TouchPhase::Up, x, y) {
        return Err(io::Error::other("the app did not accept touch up"));
    }
    Ok(())
}

/// The host's local hour, which is the guest's: the guest follows the host's time zone.
fn local_hour() -> i32 {
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    let mut local = unsafe { std::mem::zeroed::<libc::tm>() };
    if unsafe { libc::localtime_r(&now, &mut local) }.is_null() {
        return 0;
    }
    local.tm_hour
}

fn shows_keyboard(frame: &DisplayFrame) -> bool {
    notes_screen::keyboard_visible(|x, y| frame.rgb_pixel(x, y))
}

fn save_frame(output: &Path, name: &str, frame: &DisplayFrame) -> io::Result<()> {
    let mut file = fs::File::create(output.join(format!("{name}.ppm")))?;
    write!(file, "P6\n{} {}\n255\n", frame.width, frame.height)?;
    file.write_all(&frame.rgb_bytes())
}
