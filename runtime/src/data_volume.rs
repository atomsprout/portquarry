use plist::{Dictionary, Value};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{symlink, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

pub(crate) fn initialize(
    source: Option<&Path>,
    destination: &Path,
    legacy: Option<&Path>,
) -> io::Result<()> {
    let legacy = legacy.map(LegacyVolume::open).transpose()?.flatten();
    let staging = tempfile::Builder::new()
        .prefix(".portquarry-data-")
        .tempdir_in(destination.parent().unwrap())?;
    let mut links = Vec::new();
    if let Some(source) = source {
        copy_directory(source, staging.path(), &mut links)?;
    }
    for directory in [
        "mobile/Library/Preferences",
        "mobile/Library/Notes",
        "mobile/Library/SpringBoard",
        "run",
        "tmp",
    ] {
        fs::create_dir_all(staging.path().join(directory))?;
    }
    initialize_preferences(&staging.path().join("mobile/Library/Preferences"))?;
    // Preserve links after creating the default directories so no initialization write follows one.
    for (target, path) in links {
        symlink(target, path)?;
    }
    match legacy {
        Some(legacy) => legacy.apply(staging.path())?,
        // Nothing was installed on a new volume: every imported app gets a container.
        None => crate::app_homes::ApplicationHomes::initialize(staging.path())?,
    }
    match fs::rename(staging.path(), destination) {
        // A concurrent first launch may already have installed its nonempty volume here.
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::AlreadyExists | io::ErrorKind::DirectoryNotEmpty
            ) && destination
                .symlink_metadata()
                .is_ok_and(|entry| entry.is_dir()) =>
        {
            Ok(())
        }
        result => result,
    }
}

struct LegacyVolume {
    _lock: File,
    overlay: PathBuf,
    removed: Vec<PathBuf>,
    wifi_powered: Option<bool>,
    brightness: Option<f32>,
}

impl LegacyVolume {
    fn open(root: &Path) -> io::Result<Option<Self>> {
        let overlay = root.join("private/var");
        for directory in [root, &root.join("private"), &overlay] {
            match directory.symlink_metadata() {
                Ok(entry) if entry.is_dir() => (),
                Ok(_) => return Err(invalid_legacy_volume()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            }
        }
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(libc::O_NOFOLLOW)
            .open(root.join(".portquarry.lock"))?;
        lock_exclusive(&lock)?;
        let state = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(root.join(".portquarry-state.json"));
        let (removed, wifi_powered) = match state {
            Ok(file) if file.metadata()?.is_file() => legacy_state(file)?,
            Ok(_) => return Err(invalid_legacy_volume()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (Vec::new(), None),
            Err(error) => return Err(error),
        };
        Ok(Some(Self {
            _lock: lock,
            overlay,
            removed,
            wifi_powered,
            brightness: crate::brightness::Brightness::saved_level(root)?,
        }))
    }

    fn apply(&self, destination: &Path) -> io::Result<()> {
        for path in &self.removed {
            let parent = destination.join(path.parent().ok_or_else(invalid_legacy_volume)?);
            match parent.canonicalize() {
                Ok(parent) if parent.starts_with(destination) => {
                    remove_entry(
                        &parent.join(path.file_name().ok_or_else(invalid_legacy_volume)?),
                    )?;
                }
                Ok(_) => return Err(invalid_legacy_volume()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error),
            }
        }
        copy_legacy_directory(&self.overlay, destination)?;
        if let Some(powered) = self.wifi_powered {
            crate::wifi_state::WifiState::mount(destination)?.set_power(powered)?;
        }
        if let Some(brightness) = self.brightness {
            crate::brightness::Brightness::mount(destination)?.set_level(brightness)?;
        }
        Ok(())
    }
}

/// Takes an exclusive `flock` on `file`. A session that has just closed, or an app process that
/// was killed but has not finished exiting, can still hold it for a moment, so a held lock is
/// tried again for up to five seconds before its EWOULDBLOCK is returned. Tests wait one second.
pub(crate) fn lock_exclusive(file: &File) -> io::Result<()> {
    let wait = std::time::Duration::from_secs(if cfg!(test) { 1 } else { 5 });
    let deadline = std::time::Instant::now() + wait;
    loop {
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::WouldBlock || std::time::Instant::now() >= deadline {
            return Err(error);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn legacy_state(file: File) -> io::Result<(Vec<PathBuf>, Option<bool>)> {
    let state: serde_json::Value = serde_json::from_reader(file).map_err(io::Error::other)?;
    if state["version"].as_u64() != Some(1) {
        return Err(invalid_legacy_volume());
    }
    let removed = state["removed"]
        .as_array()
        .ok_or_else(invalid_legacy_volume)?;
    let removed = removed
        .iter()
        .map(|value| {
            let path = Path::new(value.as_str().ok_or_else(invalid_legacy_volume)?);
            let guest_path = path
                .strip_prefix("private/var")
                .map_err(|_| invalid_legacy_volume())?;
            if guest_path.as_os_str().is_empty()
                || !guest_path
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
            {
                return Err(invalid_legacy_volume());
            }
            Ok(guest_path.to_path_buf())
        })
        .collect::<io::Result<Vec<_>>>()?;
    let wifi_powered = state
        .get("wifi_powered")
        .and_then(serde_json::Value::as_bool);
    Ok((removed, wifi_powered))
}

fn invalid_legacy_volume() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid legacy guest data volume",
    )
}

fn copy_legacy_directory(source: &Path, destination: &Path) -> io::Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let from = entry.path();
        let to = destination.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if !to
                .symlink_metadata()
                .is_ok_and(|metadata| metadata.is_dir())
            {
                remove_entry(&to)?;
                fs::create_dir(&to)?;
            }
            copy_legacy_directory(&from, &to)?;
        } else if kind.is_file() {
            remove_entry(&to)?;
            fs::copy(&from, &to)?;
        } else if kind.is_symlink() {
            remove_entry(&to)?;
            symlink(fs::read_link(&from)?, to)?;
        }
    }
    Ok(())
}

fn remove_entry(path: &Path) -> io::Result<()> {
    match path.symlink_metadata() {
        Ok(info) if info.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn copy_directory(
    source: &Path,
    destination: &Path,
    links: &mut Vec<(PathBuf, PathBuf)>,
) -> io::Result<()> {
    // Read directory entries from the immutable firmware. Links are copied without traversing them.
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let from = entry.path();
        let to = destination.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            fs::create_dir(&to)?;
            copy_directory(&from, &to, links)?;
        } else if kind.is_file() {
            fs::copy(&from, &to)?;
            let permissions = entry.metadata()?.permissions().mode();
            fs::set_permissions(
                to,
                fs::Permissions::from_mode((permissions & 0o777) | 0o600),
            )?;
        } else if kind.is_symlink() {
            links.push((fs::read_link(&from)?, to));
        }
    }
    Ok(())
}

fn initialize_preferences(preferences: &Path) -> io::Result<()> {
    let springboard: Dictionary = [
        "SBDisableCABlanking",
        "SBDisableIdleSleep",
        "SBDisableMailAutoLaunch",
        "SBDisablePhoneAutoLaunch",
        "SBDisablePhoneRelaunch",
    ]
    .into_iter()
    .map(|key| (key.to_owned(), Value::Boolean(true)))
    .collect();
    let setup: Dictionary = [
        ("SetupDone".to_owned(), Value::Boolean(true)),
        ("SetupVersion".to_owned(), Value::Integer(2.into())),
        ("SetupFinishedAllSteps".to_owned(), Value::Boolean(true)),
    ]
    .into_iter()
    .collect();
    for (filename, defaults) in [
        ("com.apple.purplebuddy.plist", setup),
        ("com.apple.springboard.plist", springboard),
    ] {
        let path = preferences.join(filename);
        // Preserve preferences in firmware exports that already include their own settings.
        match File::create_new(path) {
            Ok(file) => Value::Dictionary(defaults)
                .to_writer_xml(file)
                .map_err(io::Error::other)?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::Firmware;
    use std::fs;
    use std::io::ErrorKind;
    use std::os::unix::fs::symlink;
    use std::path::Path;

    #[test]
    fn copies_existing_overlay_files_and_removals_on_first_native_mount() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().join("firmware-var");
        let legacy = workspace.path().join("legacy");
        let overlay = legacy.join("private/var/mobile/Library/Notes");
        let data = workspace.path().canonicalize().unwrap().join("native-var");
        let stock_notes = root.join("mobile/Library/Notes");
        fs::create_dir_all(&stock_notes).unwrap();
        fs::create_dir_all(&overlay).unwrap();
        fs::write(stock_notes.join("notes.sqlite"), b"firmware database").unwrap();
        fs::write(stock_notes.join("sample"), b"deleted by the user").unwrap();
        fs::write(overlay.join("notes.sqlite"), b"legacy database").unwrap();
        fs::write(overlay.join("notes.sqlite-wal"), b"legacy journal").unwrap();
        fs::write(legacy.join(".portquarry-brightness"), b"0.37\n").unwrap();
        fs::write(
            legacy.join(".portquarry-state.json"),
            r#"{"version":1,"removed":["private/var/mobile/Library/Notes/sample"],"wifi_powered":false}"#,
        )
        .unwrap();

        super::initialize(Some(&root), &data, Some(&legacy)).unwrap();

        let notes = data.join("mobile/Library/Notes");
        assert_eq!(
            fs::read(notes.join("notes.sqlite")).unwrap(),
            b"legacy database"
        );
        assert_eq!(
            fs::read(notes.join("notes.sqlite-wal")).unwrap(),
            b"legacy journal"
        );
        assert!(!notes.join("sample").exists());
        assert_eq!(fs::read(data.join(".portquarry-wifi")).unwrap(), b"off\n");
        assert_eq!(
            crate::brightness::Brightness::saved_level(&data).unwrap(),
            Some(0.37),
        );
        assert!(stock_notes.join("sample").is_file());
        assert_eq!(
            fs::read(overlay.join("notes.sqlite")).unwrap(),
            b"legacy database"
        );
    }

    #[test]
    fn seeds_a_volume_once_and_keeps_firmware_unchanged() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().join("firmware");
        let data = workspace.path().join("data");
        let version = root.join("System/Library/CoreServices");
        let prefs = root.join("private/var/mobile/Library/Preferences");
        fs::create_dir_all(&version).unwrap();
        fs::create_dir_all(&prefs).unwrap();
        fs::write(
            version.join("SystemVersion.plist"),
            "<plist><dict><key>ProductVersion</key><string>6.0</string><key>ProductBuildVersion</key><string>10A403</string></dict></plist>",
        )
        .unwrap();
        fs::write(prefs.join("example"), b"system default").unwrap();
        symlink("example", prefs.join("alias")).unwrap();
        let mut firmware = Firmware::read(&root).unwrap();
        let mut second = Firmware::read(&root).unwrap();
        firmware.mount_user_data(&data).unwrap();
        assert_eq!(
            second.mount_user_data(&data).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );

        let preference = Path::new("/var/mobile/Library/Preferences/alias");
        let writable = firmware.writable(preference, true).unwrap();
        assert_eq!(fs::read(&writable).unwrap(), b"system default");
        fs::write(writable, b"device preference").unwrap();
        let setup = data.join("mobile/Library/Preferences/com.apple.purplebuddy.plist");
        let setup = plist::Value::from_file(setup).unwrap();
        assert_eq!(
            setup.as_dictionary().unwrap()["SetupDone"].as_boolean(),
            Some(true)
        );
        assert_eq!(fs::read(prefs.join("example")).unwrap(), b"system default");

        drop(firmware);
        second.mount_user_data(&data).unwrap();
        assert_eq!(
            fs::read(second.resolve(preference).unwrap()).unwrap(),
            b"device preference"
        );
    }
}

#[cfg(test)]
mod lock_tests {
    use super::lock_exclusive;
    use std::fs::File;
    use std::os::fd::AsRawFd;
    use std::time::Duration;

    #[test]
    fn a_lock_released_soon_is_taken() {
        let path = std::env::temp_dir().join(format!("portquarry-lock-{}", std::process::id()));
        let holder = File::create(&path).unwrap();
        assert_eq!(unsafe { libc::flock(holder.as_raw_fd(), libc::LOCK_EX) }, 0);
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(holder);
        });
        lock_exclusive(&File::open(&path).unwrap()).unwrap();
        release.join().unwrap();
        std::fs::remove_file(&path).unwrap();
    }
}
