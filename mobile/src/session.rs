use portquarry_runtime::{prepare_launch_services, DisplayFrame, Firmware, Process, TouchPhase};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tempfile::TempDir;

pub use portquarry_runtime::DisplayFrame as ScreenFrame;

const GUEST_BUDGET: u64 = 600_000_000;
const HOME_BUDGET: u64 = 4_000_000_000;
const WORKSPACE_LAUNCH_TRANSITION: Duration = Duration::from_millis(600);
const SPRINGBOARD: &str = "/System/Library/CoreServices/SpringBoard.app/SpringBoard";

pub struct GuestSession {
    process: Process,
    foreground: Option<Foreground>,
    _bundles: Vec<TempDir>,
    frames: FrameSource,
    home: bool,
    returning_home: Option<Instant>,
    // SpringBoard can draw the icons before UIKit accepts the next touch.
    settling_home: bool,
    home_frame: Option<DisplayFrame>,
    present_home_frame: bool,
    pending_shortcut: Option<Shortcut>,
}

enum FrameSource {
    UIKit,
    Display,
    Application,
}

struct Foreground {
    process: Process,
    startup_remaining: Option<Duration>,
    launch_transition_until: Option<Instant>,
    snapshot: Option<DisplayFrame>,
    shortcut: bool,
    keep_workspace_running: bool,
}

struct Shortcut {
    identifier: String,
    network: bool,
    url: Option<String>,
}

impl GuestSession {
    pub fn open(firmware_root: &Path, executable: &Path, data: &Path) -> io::Result<Self> {
        Self::open_executable(firmware_root, executable, data, false)
    }

    pub fn open_executable(
        firmware_root: &Path,
        executable: &Path,
        data: &Path,
        network: bool,
    ) -> io::Result<Self> {
        let firmware = Self::mount_firmware(firmware_root, data, network)?;
        Self::launch(firmware, executable, Vec::new(), FrameSource::UIKit, false)
    }

    pub fn open_home(
        firmware_root: &Path,
        data: &Path,
        scratch: &Path,
        applications: &[PathBuf],
        network: bool,
    ) -> io::Result<Self> {
        Self::open_home_with_documents(firmware_root, data, scratch, applications, network, None)
    }

    pub(crate) fn open_home_with_documents(
        firmware_root: &Path,
        data: &Path,
        scratch: &Path,
        applications: &[PathBuf],
        network: bool,
        documents: Option<&Path>,
    ) -> io::Result<Self> {
        let mut firmware = Self::mount_firmware(firmware_root, data, network)?;
        let mut bundles = Vec::new();
        for application in applications {
            match Self::mount_application(&mut firmware, application, scratch, documents) {
                Ok((_, unpacked)) => bundles.extend(unpacked),
                Err(error) => eprintln!("{}: {error}", application.display()),
            }
        }
        Self::launch(
            firmware,
            Path::new(SPRINGBOARD),
            bundles,
            FrameSource::Display,
            false,
        )
    }

    pub fn open_system_app(
        firmware_root: &Path,
        data: &Path,
        identifier: &str,
        network: bool,
        url: Option<&str>,
    ) -> io::Result<Self> {
        let firmware = Self::mount_firmware(firmware_root, data, network)?;
        let executable = firmware.application_executable(identifier)?;
        let mut session =
            Self::launch(firmware, &executable, Vec::new(), FrameSource::UIKit, false)?;
        if let Some(url) = url {
            session.process.queue_open_url(url)?;
        }
        Ok(session)
    }

    pub fn open_application(
        firmware_root: &Path,
        application: &Path,
        scratch: &Path,
        data: &Path,
        network: bool,
        autoplay: bool,
    ) -> io::Result<Self> {
        let mut firmware = Self::mount_firmware(firmware_root, data, network)?;
        let (executable, unpacked) =
            Self::mount_application(&mut firmware, application, scratch, None)?;
        Self::launch_application(firmware, &executable, unpacked, autoplay)
    }

    #[cfg(target_os = "android")]
    pub(crate) fn open_application_file(
        firmware_root: &Path,
        archive: std::fs::File,
        scratch: &Path,
        data: &Path,
        network: bool,
    ) -> io::Result<Self> {
        let mut firmware = Self::mount_firmware(firmware_root, data, network)?;
        let (directory, bundle) = crate::bundle::unpack_file(archive, scratch)?;
        let executable = firmware.mount_application(&bundle)?;
        Self::launch_application(firmware, &executable, Some(directory), false)
    }

    fn launch_application(
        firmware: Firmware,
        executable: &Path,
        unpacked: Option<TempDir>,
        autoplay: bool,
    ) -> io::Result<Self> {
        let frames = if executable.file_name().is_some_and(|name| name == "BuzzBee") {
            FrameSource::Display
        } else {
            FrameSource::Application
        };
        Self::launch(
            firmware,
            executable,
            unpacked.into_iter().collect(),
            frames,
            autoplay,
        )
    }

    fn mount_application(
        firmware: &mut Firmware,
        application: &Path,
        scratch: &Path,
        documents: Option<&Path>,
    ) -> io::Result<(PathBuf, Option<TempDir>)> {
        let (unpacked, bundle) = if application.is_dir() {
            (None, application.to_owned())
        } else {
            let (unpacked, bundle) = crate::bundle::unpack(application, scratch)?;
            (Some(unpacked), bundle)
        };
        let executable = match documents {
            Some(documents) => firmware.mount_managed_application(&bundle, application, documents)?,
            None => firmware.mount_application(&bundle)?,
        };
        Ok((executable, unpacked))
    }

    fn mount_firmware(firmware_root: &Path, data: &Path, network: bool) -> io::Result<Firmware> {
        let mut firmware = Firmware::read(firmware_root)?;
        firmware.mount_user_data(data)?;
        if network {
            firmware.enable_network();
        }
        Ok(firmware)
    }

    fn launch(
        firmware: Firmware,
        executable: &Path,
        bundles: Vec<TempDir>,
        frames: FrameSource,
        autoplay: bool,
    ) -> io::Result<Self> {
        let home = executable == Path::new(SPRINGBOARD);
        let firmware = if home {
            prepare_launch_services(firmware, false)?
        } else {
            firmware
        };
        let image = firmware.executable(executable)?;
        let entry = image
            .entry
            .ok_or_else(|| io::Error::other("guest executable has no entry point"))?;
        let program = executable.as_os_str().as_encoded_bytes();
        let args: &[&[u8]] = if home {
            &[program]
        } else {
            &[program, b"-RegisterForSystemEvents", b"YES"]
        };
        let environment: &[&[u8]] = if autoplay {
            &[b"BUZZBEE_AUTOPLAY=1"]
        } else {
            &[]
        };
        let mut process = Process::load_from_firmware(firmware, &image, args, environment)?;
        process.start_ios6_window_server(
            entry,
            120_000_000,
            &mut io::sink(),
            &mut io::sink(),
            false,
        )?;
        Ok(Self {
            process,
            foreground: None,
            frames,
            _bundles: bundles,
            home,
            returning_home: None,
            settling_home: false,
            home_frame: None,
            present_home_frame: false,
            pending_shortcut: None,
        })
    }

    pub fn touch(&mut self, phase: TouchPhase, x: f32, y: f32) -> bool {
        self.input_process().queue_touch(phase, x, y)
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    pub(crate) fn touch_with_age(
        &mut self,
        phase: TouchPhase,
        x: f32,
        y: f32,
        age: Duration,
    ) -> bool {
        self.input_process().queue_touch_with_age(phase, x, y, age)
    }

    fn input_process(&mut self) -> &mut Process {
        if self.returning_home.is_none() {
            if let Some(app) = self.foreground.as_mut() {
                return &mut app.process;
            }
        }
        &mut self.process
    }

    pub fn wants_camera(&self) -> bool {
        self.returning_home.is_none()
            && self
                .foreground
                .as_ref()
                .map(|app| &app.process)
                .unwrap_or(&self.process)
                .wants_camera()
    }

    #[cfg(any(target_os = "ios", target_os = "android"))]
    pub(crate) fn set_sound(&mut self, enabled: bool) {
        self.process.set_sound(enabled);
        if let Some(app) = &mut self.foreground {
            app.process
                .set_sound(enabled && self.returning_home.is_none());
        }
    }

    pub fn camera_frame(&mut self, pixels: Option<&[u8]>) -> bool {
        let process = self
            .foreground
            .as_mut()
            .map(|app| &mut app.process)
            .unwrap_or(&mut self.process);
        if let Some(pixels) = pixels {
            process.offer_camera_frame(pixels)
        } else {
            process.clear_camera_frame();
            true
        }
    }

    pub fn return_home(&mut self) -> io::Result<bool> {
        self.pending_shortcut = None;
        self.leave_foreground()
    }

    #[cfg(target_os = "ios")]
    pub(crate) fn take_application_removal(&mut self) -> Option<PathBuf> {
        self.process.take_application_removal()
    }

    fn leave_foreground(&mut self) -> io::Result<bool> {
        let Some(app) = self.foreground.as_mut() else {
            #[cfg(target_os = "android")]
            if self.process.coalescing_workspace_home() {
                return Ok(self.home);
            }
            if self.home {
                self.process.press_home_button(None);
            }
            return Ok(self.home);
        };
        if app.shortcut {
            self.foreground = None;
            self.present_home_frame = true;
            return Ok(true);
        }
        if app.startup_remaining.is_some() {
            self.process
                .finish_workspace_launch(&mut app.process, false)?;
            self.foreground = None;
            return Ok(true);
        }
        if self.returning_home.is_none() {
            app.process.set_sound(false);
            #[cfg(target_os = "android")]
            self.process.press_single_workspace_home(app.snapshot.take());
            #[cfg(not(target_os = "android"))]
            self.process.press_home_button(app.snapshot.take());
            self.returning_home = Some(Instant::now() + Duration::from_secs(10));
            self.settling_home = true;
        }
        Ok(true)
    }

    pub fn open_shortcut(&mut self, identifier: &str, network: bool, url: Option<&str>) -> io::Result<bool> {
        if !self.home {
            return Ok(false);
        }
        if self.foreground.as_ref().is_some_and(|app| !app.shortcut) {
            self.leave_foreground()?;
        }
        let shortcut = Shortcut { identifier: identifier.to_owned(), network, url: url.map(str::to_owned) };
        if self.returning_home.is_some() {
            self.pending_shortcut = Some(shortcut);
        } else {
            let keep_workspace_running = self
                .foreground
                .as_ref()
                .is_some_and(|app| app.keep_workspace_running);
            self.launch_shortcut(shortcut, keep_workspace_running)?;
        }
        Ok(true)
    }

    fn launch_shortcut(&mut self, shortcut: Shortcut, keep_workspace_running: bool) -> io::Result<()> {
        let process = self.process.open_system_shortcut(&shortcut.identifier, shortcut.network, shortcut.url.as_deref())?;
        self.foreground = Some(Foreground {
            process,
            startup_remaining: Some(Duration::from_secs(25)),
            launch_transition_until: None,
            snapshot: None,
            shortcut: true,
            keep_workspace_running,
        });
        self.present_home_frame = false;
        Ok(())
    }

    #[cfg(target_os = "ios")]
    pub(crate) fn jit_active(&self) -> bool {
        let visible_app = self.foreground.as_ref().filter(|app| {
            app.startup_remaining.is_none() && self.returning_home.is_none()
        });
        visible_app.map_or(&self.process, |app| &app.process).jit_active()
    }

    pub fn render(&mut self, timeout: Duration) -> io::Result<Option<ScreenFrame>> {
        self.render_with_output(timeout, &mut io::sink(), &mut io::sink())
    }

    pub(crate) fn render_with_output(
        &mut self,
        timeout: Duration,
        stdout: &mut dyn Write,
        stderr: &mut dyn Write,
    ) -> io::Result<Option<ScreenFrame>> {
        if self.returning_home.is_none() {
            if let Some(shortcut) = self.pending_shortcut.take() {
                if let Err(error) = self.launch_shortcut(shortcut, true) {
                    Self::log_application_error(&error.to_string());
                }
            }
        }
        if std::mem::take(&mut self.present_home_frame) && !self.settling_home {
            if let Some(frame) = &self.home_frame {
                return Ok(Some(frame.clone()));
            }
        }
        let budget = if self.home { HOME_BUDGET } else { GUEST_BUDGET };
        if let Some(deadline) = self.returning_home {
            let capture_transition = cfg!(target_os = "android") && self.pending_shortcut.is_none();
            let frame = if capture_transition {
                Self::capture_workspace_frame(&mut self.process, timeout, stdout, stderr)?
            } else {
                self.process.advance_workspace(budget, timeout, stdout, stderr)?;
                None
            };
            if !self.process.workspace_application_active() {
                self.foreground = None;
                self.returning_home = None;
                // After the handoff, present the zoom frames. Only the settled desktop is cached.
                return Ok(frame.and_then(|frame| self.present_workspace_frame(frame)));
            } else if Instant::now() >= deadline {
                self.process.close_workspace_application()?;
                self.foreground = None;
                self.returning_home = None;
            }
            // SpringBoard can draw a desktop frame before it handles the Home event.
            return Ok(None);
        }
        if let Some(app) = self.foreground.as_mut() {
            if let Some(deadline) = app.launch_transition_until {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    app.launch_transition_until = None;
                    return Ok(app.snapshot.clone());
                }
                return Self::capture_workspace_frame(
                    &mut self.process,
                    timeout.min(remaining),
                    stdout,
                    stderr,
                );
            }
        }
        let rendering_app = self.foreground.is_some();
        let rendering_home = self.home && self.foreground.is_none();
        let output = if let Some(app) = self.foreground.as_mut() {
            // SpringBoard's deactivation reply can arrive before its animation has run.
            // Keep advancing that transition behind a shortcut opened during the handoff.
            let workspace_slice = timeout.min(Duration::from_millis(2));
            if app.keep_workspace_running && self.settling_home {
                // Capture the first usable desktop frame even while the shortcut covers it.
                // By the time the user closes the shortcut SpringBoard may be idle.
                match self.process.run_to_display_frame(HOME_BUDGET, workspace_slice, stdout, stderr, false) {
                    Ok(frame) if !self.process.uikit_blocks_interaction() => {
                        self.home_frame = Some(frame);
                        self.settling_home = false;
                    }
                    Ok(_) => (),
                    Err(error) if error.kind() == io::ErrorKind::TimedOut => (),
                    Err(error) => return Err(error),
                }
            } else if app.keep_workspace_running || (!app.shortcut && app.startup_remaining.is_none()) {
                self.process.advance_workspace(
                    HOME_BUDGET,
                    workspace_slice,
                    stdout,
                    stderr,
                )?;
            }
            let capture = if app.process.is_imported_application() {
                Process::run_to_application_frame
            } else {
                Process::run_to_uikit_frame
            };
            let render_start = Instant::now();
            let frame = capture(
                &mut app.process,
                GUEST_BUDGET,
                timeout,
                stdout,
                stderr,
                false,
            );
            match &frame {
                Ok(frame) => {
                    if app.startup_remaining.take().is_some() {
                        self.process
                            .finish_workspace_launch(&mut app.process, true)?;
                        if cfg!(target_os = "android") && !app.shortcut {
                            // The launch acknowledgement starts SpringBoard's zoom. Hold the
                            // app's first frame while the original compositor draws it.
                            app.snapshot = Some(frame.clone());
                            app.launch_transition_until =
                                Some(Instant::now() + WORKSPACE_LAUNCH_TRANSITION);
                            return Ok(None);
                        }
                    }
                }
                Err(error)
                    if error.kind() == io::ErrorKind::TimedOut
                        && app
                            .startup_remaining
                            .is_none_or(|remaining| remaining > render_start.elapsed()) =>
                {
                    // The Android permission dialog and backgrounding pause this worker.
                    // Only time spent running the guest counts toward workspace startup.
                    if let Some(remaining) = &mut app.startup_remaining {
                        *remaining = remaining.saturating_sub(render_start.elapsed());
                    }
                }
                Err(error) => {
                    Self::log_application_error(&error.to_string());
                    self.return_home()?;
                    return Ok(None);
                }
            }
            frame
        } else {
            let capture = match self.frames {
                FrameSource::UIKit => Process::run_to_uikit_frame,
                FrameSource::Display => Process::run_to_display_frame,
                FrameSource::Application => Process::run_to_application_frame,
            };
            capture(&mut self.process, budget, timeout, stdout, stderr, false)
        };
        if self.foreground.is_none() {
            let mut diagnostics = Vec::new();
            self.foreground = self
                .process
                .open_workspace_application(&mut diagnostics)?
                .map(|process| Foreground {
                    process,
                    startup_remaining: Some(Duration::from_secs(25)),
                    launch_transition_until: None,
                    snapshot: None,
                    shortcut: false,
                    keep_workspace_running: false,
                });
            if !diagnostics.is_empty() {
                let message = String::from_utf8_lossy(&diagnostics);
                Self::log_application_error(message.trim_end());
            }
        }
        match output {
            Ok(frame) => {
                if rendering_app {
                    let app = self.foreground.as_mut().unwrap();
                    if !app.shortcut {
                        app.snapshot = Some(frame.clone());
                    }
                } else if rendering_home && self.foreground.is_none() {
                    return Ok(self.present_workspace_frame(frame));
                }
                Ok(Some(frame))
            }
            Err(error) if error.kind() == io::ErrorKind::TimedOut => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn capture_workspace_frame(
        process: &mut Process,
        timeout: Duration,
        stdout: &mut dyn Write,
        stderr: &mut dyn Write,
    ) -> io::Result<Option<DisplayFrame>> {
        match process.run_to_display_frame(HOME_BUDGET, timeout, stdout, stderr, false) {
            Ok(frame) => Ok(Some(frame)),
            Err(error) if error.kind() == io::ErrorKind::TimedOut => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn present_workspace_frame(&mut self, frame: DisplayFrame) -> Option<DisplayFrame> {
        if self.settling_home && self.process.uikit_blocks_interaction() {
            return cfg!(target_os = "android").then_some(frame);
        }
        self.settling_home = false;
        self.home_frame = Some(frame.clone());
        Some(frame)
    }

    fn log_application_error(message: &str) {
        #[cfg(target_os = "android")]
        crate::jni::log_guest_error(message);
        #[cfg(not(target_os = "android"))]
        eprintln!("{message}");
    }
}
