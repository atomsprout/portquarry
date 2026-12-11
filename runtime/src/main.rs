use portquarry_runtime::macho::{FileType, Image};
use portquarry_runtime::{Firmware, Process, TouchPhase};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

#[derive(Clone, Copy)]
enum Startup<'a> {
    Normal,
    Entry(u32),
    OpenAl(u32),
    WindowServer {
        entry: u32,
        stop: bool,
    },
    Frame {
        entry: u32,
        output: &'a Path,
        uikit: bool,
        taps: &'a [(f32, f32)],
    },
}

fn main() -> ExitCode {
    match command() {
        Ok(status) => ExitCode::from(status),
        Err(error) => {
            eprintln!("portquarry-runtime: {error}");
            ExitCode::FAILURE
        }
    }
}

fn command() -> io::Result<u8> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [command, args @ ..] = args.as_slice() else {
        return Err(usage());
    };
    if command == "run-firmware" {
        let (network, args) = match args {
            [flag, rest @ ..] if flag == "--network" => (true, rest),
            _ => (false, args),
        };
        let (url, args) = match args {
            [flag, url, rest @ ..] if flag == "--open-url" => {
                (Some(url.to_str().ok_or_else(usage)?), rest)
            }
            _ => (None, args),
        };
        let (capture, args) = match args {
            [flag, path, rest @ ..]
                if flag == "--capture-frame" || flag == "--capture-uikit-frame" =>
            {
                (
                    Some((Path::new(path), flag == "--capture-uikit-frame")),
                    rest,
                )
            }
            _ => (None, args),
        };
        let mut taps = Vec::new();
        let mut args = args;
        if capture.is_some_and(|(_, uikit)| uikit) {
            let coordinate = |value: &std::ffi::OsStr| {
                value
                    .to_str()
                    .and_then(|text| text.parse::<f32>().ok())
                    .ok_or_else(usage)
            };
            while let [flag, x, y, rest @ ..] = args {
                if flag != "--tap" {
                    break;
                }
                taps.push((coordinate(x)?, coordinate(y)?));
                args = rest;
            }
        }
        let (startup, args) = match args {
            [flag, rest @ ..]
                if flag == "--stop-at-entry"
                    || flag == "--openal"
                    || flag == "--window-server"
                    || flag == "--stop-at-window-server" =>
            {
                (Some(flag), rest)
            }
            _ => (None, args),
        };
        let (data, args) = match args {
            [flag, directory, rest @ ..] if flag == "--data" => (Some(Path::new(directory)), rest),
            _ => (None, args),
        };
        let (image_path, bundle, args) = match args {
            [flag, image, rest @ ..] if flag == "--image" => (Some(Path::new(image)), None, rest),
            [flag, bundle, rest @ ..] if flag == "--bundle" => {
                (None, Some(Path::new(bundle)), rest)
            }
            _ => (None, None, args),
        };
        let [path, guest_args @ ..] = args else {
            return Err(usage());
        };
        let mut firmware = Firmware::read(Path::new(path))?;
        if network {
            firmware.enable_network();
        }
        if let Some(data) = data {
            firmware.mount_user_data(data)?;
        }
        let installed;
        let (executable, rest) = if let Some(bundle) = bundle {
            installed = firmware.mount_application(bundle)?;
            (installed.as_path(), guest_args)
        } else {
            let [executable, rest @ ..] = guest_args else {
                return Err(usage());
            };
            (Path::new(executable), rest)
        };
        let image = match image_path {
            Some(image) => Image::read(image)?,
            None => firmware.executable(executable)?,
        };
        let startup = if let Some((output, uikit)) = capture {
            if startup.is_some() {
                return Err(usage());
            }
            let entry = image
                .entry
                .ok_or_else(|| io::Error::other("no ARM executable entry"))?;
            Startup::Frame {
                entry,
                output,
                uikit,
                taps: &taps,
            }
        } else {
            match startup {
                Some(flag) => {
                    let entry = image
                        .entry
                        .ok_or_else(|| io::Error::other("no ARM executable entry"))?;
                    if flag == "--stop-at-entry" {
                        Startup::Entry(entry)
                    } else if flag == "--openal" {
                        Startup::OpenAl(entry)
                    } else {
                        Startup::WindowServer {
                            entry,
                            stop: flag == "--stop-at-window-server",
                        }
                    }
                }
                None => Startup::Normal,
            }
        };
        let argv: Vec<_> = std::iter::once(executable.as_os_str())
            .chain(rest.iter().map(|arg| arg.as_os_str()))
            .map(|value| value.as_encoded_bytes())
            .collect();
        let mut process = Process::load_from_firmware(firmware, &image, &argv, &[])?;
        if let Some(url) = url {
            process.queue_open_url(url)?;
        }
        let status = run(process, startup)?;
        let blocked = portquarry_runtime::blocked_network_attempts();
        if blocked != 0 {
            eprintln!("portquarry-runtime: Guest network access is off; the app tried to use the network {blocked} times");
        }
        return Ok(status);
    }
    let [path, guest_args @ ..] = args else {
        return Err(usage());
    };
    if command != "run" && (command != "inspect" || !guest_args.is_empty()) {
        return Err(usage());
    }
    let path = Path::new(path);
    let image = Image::read(path)
        .map_err(|error| io::Error::other(format!("{}: {error}", path.display())))?;
    if command == "inspect" {
        let mut stdout = io::stdout().lock();
        let file_type = match image.file_type {
            FileType::Executable => "MH_EXECUTE",
            FileType::DynamicLinker => "MH_DYLINKER",
        };
        writeln!(stdout, "{} ({file_type})", path.display())?;
        if let Some(entry) = image.entry {
            writeln!(stdout, "  entry {entry:#010x}")?;
        }
        if let Some(dyld) = &image.interpreter {
            writeln!(stdout, "  interpreter {dyld}")?;
        }
        for segment in &image.segments {
            writeln!(
                stdout,
                "  {:<12} {:#010x} size={:#x} file={:#x} prot={}",
                segment.name,
                segment.address,
                segment.size,
                segment.file.len(),
                segment.protection
            )?;
        }
        return Ok(0);
    }
    let argv: Vec<_> = args.iter().map(|value| value.as_encoded_bytes()).collect();
    run(Process::load(&image, &argv, &[])?, Startup::Normal)
}

fn run(mut guest: Process, startup: Startup<'_>) -> io::Result<u8> {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let trace = std::env::var_os("PQ_TRACE").is_some();
    if let Startup::OpenAl(entry) = startup {
        guest.start_ios6_openal(entry, 120_000_000, &mut stdout, &mut stderr, trace)?;
    }
    if let Startup::Frame {
        entry,
        output,
        uikit,
        taps,
    } = startup
    {
        guest.start_ios6_window_server(entry, 120_000_000, &mut stdout, &mut stderr, trace)?;
        let limit = if uikit { 4_000_000_000 } else { 600_000_000 };
        let timeout = Duration::from_secs(45);
        let mut frame = if uikit {
            guest.run_to_uikit_frame(limit, timeout, &mut stdout, &mut stderr, trace)?
        } else {
            guest.run_to_display_frame(limit, timeout, &mut stdout, &mut stderr, trace)?
        };
        for &(x, y) in taps {
            if !guest.queue_touch(TouchPhase::Down, x, y)
                || !guest.queue_touch(TouchPhase::Up, x, y)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "tap must be inside the guest's 320 × 480 point display",
                ));
            }
            frame = guest.run_to_uikit_frame(limit, timeout, &mut stdout, &mut stderr, trace)?;
        }
        let mut file = BufWriter::new(File::create(output)?);
        write!(file, "P6\n{} {}\n255\n", frame.width, frame.height)?;
        file.write_all(&frame.rgb_bytes())?;
        file.flush()?;
        writeln!(stdout, "wrote iOS display frame to {}", output.display())?;
        return Ok(0);
    }
    if let Startup::WindowServer { entry, stop } = startup {
        guest.start_ios6_window_server(entry, 120_000_000, &mut stdout, &mut stderr, trace)?;
        if stop {
            stdout.flush()?;
            return Ok(0);
        }
    }
    let stop_at = match startup {
        Startup::Entry(entry) => Some(entry),
        _ => None,
    };
    let status = guest.run(120_000_000, &mut stdout, &mut stderr, trace, stop_at)?;
    stdout.flush()?;
    Ok(status)
}

fn usage() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "usage: portquarry-runtime inspect MACH-O | run MACH-O [ARG ...] | run-firmware [--network] [--open-url URL] [--stop-at-entry | --openal | --window-server | --stop-at-window-server | --capture-frame OUTPUT.ppm | --capture-uikit-frame OUTPUT.ppm [--tap X Y ...]] [--data DIRECTORY] [--image MACH-O] ROOT /EXECUTABLE [ARG ...] | run-firmware [--network] [--open-url URL] [STARTUP OPTION] [--data DIRECTORY] --bundle APP ROOT [ARG ...]",
    )
}
