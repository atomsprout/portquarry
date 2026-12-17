pub(crate) mod browser;
use crate::bundle;
use portquarry_runtime::{
    application_data_home, application_data_name, is_application_backup_path,
    prepare_application_data_library, with_unmounted_data_volume,
};
use std::ffi::{CStr, OsStr};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

const DATA_DIRECTORIES: [&CStr; 2] = [c"Documents", c"Library"];

pub(crate) fn details(
    application: &Path,
    volume: &Path,
    storage: &Path,
) -> io::Result<[String; 6]> {
    let info = bundle::details(application)?;
    let value = |key| {
        info.get(key)
            .and_then(plist::Value::as_string)
            .filter(|value| !value.is_empty())
    };
    let name = value("CFBundleDisplayName")
        .or_else(|| value("CFBundleName"))
        .or_else(|| application.file_stem().and_then(|name| name.to_str()))
        .unwrap_or("App");
    let identifier = value("CFBundleIdentifier")
        .ok_or_else(|| io::Error::other("The app has no bundle identifier"))?;
    let version = value("CFBundleShortVersionString").or_else(|| value("CFBundleVersion"));
    let minimum = value("MinimumOSVersion");
    let size = match application_data_home(volume, identifier)? {
        Some(home) => {
            let home = open_directory(&home)?;
            DATA_DIRECTORIES
                .iter()
                .try_fold(0u64, |total, name| {
                    let size = match child_directory(home.as_raw_fd(), name, false)? {
                        Some(directory) => {
                            visit(directory, Path::new(file_name(name)), None, false)?
                        }
                        None => 0,
                    };
                    Ok::<_, io::Error>(total.saturating_add(size))
                })?
                .to_string()
        }
        None => String::new(),
    };
    let import_ready = export_folder(storage, identifier, false)
        .and_then(|folder| directory(&folder))
        .unwrap_or(false);
    Ok([
        name.to_owned(),
        identifier.to_owned(),
        version.unwrap_or("").to_owned(),
        minimum.unwrap_or("").to_owned(),
        size,
        import_ready.to_string(),
    ])
}

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Export = 0,
    Import = 1,
    Clear = 2,
}

impl TryFrom<u32> for Action {
    type Error = io::Error;

    fn try_from(action: u32) -> io::Result<Self> {
        match action {
            0 => Ok(Self::Export),
            1 => Ok(Self::Import),
            2 => Ok(Self::Clear),
            _ => Err(io::Error::other("Unknown app data action")),
        }
    }
}

/// Import and Clear require the host to have closed the guest.
pub(crate) fn change(
    action: Action,
    volume: &Path,
    storage: &Path,
    identifier: &str,
) -> io::Result<Option<PathBuf>> {
    if !matches!(action, Action::Export) {
        return with_unmounted_data_volume(volume, |volume| {
            let home = existing_home(volume, identifier)?;
            if matches!(action, Action::Import) {
                let folder = open_import(storage, identifier)?;
                replace_data(&home, Some(&folder))?;
            } else {
                replace_data(&home, None)?;
            }
            Ok(None)
        });
    }

    let home = open_directory(&existing_home(volume, identifier)?)?;
    let folder = export_folder(storage, identifier, true)?;
    let parent = folder.parent().unwrap();
    let staging = tempfile::tempdir_in(parent)?;
    let name = application_data_name(identifier)?;
    let staged_export = staging.path().join(name);
    fs::create_dir(&staged_export)?;
    for name in DATA_DIRECTORIES {
        if let Some(directory) = child_directory(home.as_raw_fd(), name, false)? {
            visit(
                directory,
                Path::new(file_name(name)),
                Some(&staged_export),
                false,
            )?;
        }
    }
    replace(parent, staging.path(), &[name])?;
    Ok(Some(folder))
}

fn existing_home(volume: &Path, identifier: &str) -> io::Result<PathBuf> {
    application_data_home(volume, identifier)?.ok_or_else(|| io::Error::other("No data yet"))
}

fn storage_root(storage: &Path) -> io::Result<PathBuf> {
    if storage.as_os_str().is_empty() {
        return Err(io::Error::other("App data storage is unavailable"));
    }
    storage.canonicalize()
}

fn export_folder(storage: &Path, identifier: &str, create: bool) -> io::Result<PathBuf> {
    // Platform paths can start with a system alias. Below that root App Data must be a real folder.
    let parent = storage_root(storage)?.join("App Data");
    if create {
        match fs::create_dir(&parent) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
    }
    directory(&parent)?;
    Ok(parent.join(application_data_name(identifier)?))
}

fn directory(path: &Path) -> io::Result<bool> {
    match metadata(path)? {
        Some(entry) if entry.is_dir() => Ok(true),
        Some(_) => Err(io::Error::other(format!(
            "Expected a folder at {}",
            path.display()
        ))),
        None => Ok(false),
    }
}

fn metadata(path: &Path) -> io::Result<Option<Metadata>> {
    match path.symlink_metadata() {
        Ok(entry) => Ok(Some(entry)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn open_import(storage: &Path, identifier: &str) -> io::Result<File> {
    let missing = || io::Error::other("The app data folder does not exist");
    let storage = open_directory(&storage_root(storage)?)?;
    let parent = child_directory(storage.as_raw_fd(), c"App Data", true)?.ok_or_else(missing)?;
    let name =
        std::ffi::CString::new(application_data_name(identifier)?).map_err(io::Error::other)?;
    child_directory(parent.as_raw_fd(), &name, true)?.ok_or_else(missing)
}

fn replace_data(home: &Path, source: Option<&File>) -> io::Result<()> {
    let staging = tempfile::tempdir_in(home)?;
    let mut replacements = Vec::new();
    for name in DATA_DIRECTORIES {
        let name_str = name.to_str().unwrap();
        let output = staging.path().join(name_str);
        if let Some(source) = source {
            let Some(directory) = child_directory(source.as_raw_fd(), name, true)? else {
                continue;
            };
            visit(directory, Path::new(name_str), Some(staging.path()), true)?;
        } else {
            fs::create_dir(&output)?;
        }
        if name == c"Library" {
            prepare_application_data_library(&output)?;
        }
        replacements.push(name_str);
    }
    if replacements.is_empty() {
        return Err(io::Error::other(
            "The app data folder has no Documents or Library folder",
        ));
    }
    replace(home, staging.path(), &replacements)
}

/// Stages copies before moving the old directories aside. A failed rename restores them.
fn replace(base: &Path, staging: &Path, names: &[&str]) -> io::Result<()> {
    let backup = tempfile::tempdir_in(base)?;
    let mut moved = Vec::new();
    let mut installed = Vec::new();
    let result = (|| {
        for &name in names {
            if metadata(&base.join(name))?.is_some() {
                fs::rename(base.join(name), backup.path().join(name))?;
                moved.push(name);
            }
            fs::rename(staging.join(name), base.join(name))?;
            installed.push(name);
        }
        Ok::<_, io::Error>(())
    })();
    if let Err(error) = result {
        let mut restored = true;
        for name in installed.into_iter().rev() {
            restored &= fs::rename(base.join(name), staging.join(name)).is_ok();
        }
        for name in moved.into_iter().rev() {
            restored &= fs::rename(backup.path().join(name), base.join(name)).is_ok();
        }
        if !restored {
            return Err(io::Error::other(format!(
                "{}; previous data saved in {}",
                error,
                backup.keep().display()
            )));
        }
        return Err(error);
    }
    Ok(())
}

fn open_directory(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(path)
}

fn file_name(name: &CStr) -> &OsStr {
    OsStr::from_bytes(name.to_bytes())
}

fn open_child(parent: RawFd, name: &CStr, importing: bool) -> io::Result<Option<File>> {
    // Resolve one component at a time from an open directory. A concurrent rename
    // of a source folder cannot redirect the copy through a link.
    let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    let fd = unsafe { libc::openat(parent, name.as_ptr(), flags) };
    if fd >= 0 {
        return Ok(Some(unsafe { File::from_raw_fd(fd) }));
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ENOENT) => Ok(None),
        Some(libc::ELOOP) if !importing => Ok(None),
        Some(libc::ELOOP) => Err(io::Error::other(format!(
            "App data contains a link named {}",
            name.to_string_lossy()
        ))),
        _ => Err(error),
    }
}

fn child_directory(parent: RawFd, name: &CStr, importing: bool) -> io::Result<Option<File>> {
    match open_child(parent, name, importing)? {
        Some(entry) if entry.metadata()?.is_dir() => Ok(Some(entry)),
        Some(_) if importing => Err(io::Error::other(format!(
            "Expected a folder named {}",
            name.to_string_lossy()
        ))),
        _ => Ok(None),
    }
}

struct Directory(*mut libc::DIR);

impl Directory {
    fn open(file: File) -> io::Result<Self> {
        let pointer = unsafe { libc::fdopendir(file.as_raw_fd()) };
        if pointer.is_null() {
            return Err(io::Error::last_os_error());
        }
        // closedir owns the descriptor after fdopendir succeeds.
        let _ = file.into_raw_fd();
        Ok(Self(pointer))
    }

    fn next(&mut self) -> io::Result<Option<&CStr>> {
        // readdir signals both EOF and errors with a null pointer.
        unsafe {
            #[cfg(target_vendor = "apple")]
            let errno = libc::__error();
            #[cfg(target_os = "android")]
            let errno = libc::__errno();
            #[cfg(target_os = "linux")]
            let errno = libc::__errno_location();
            *errno = 0;
            let entry = libc::readdir(self.0);
            if entry.is_null() {
                return if *errno == 0 {
                    Ok(None)
                } else {
                    Err(io::Error::last_os_error())
                };
            }
            Ok(Some(CStr::from_ptr((*entry).d_name.as_ptr())))
        }
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        unsafe { libc::closedir(self.0) };
    }
}

fn visit(
    mut source: File,
    relative: &Path,
    destination: Option<&Path>,
    importing: bool,
) -> io::Result<u64> {
    let entry = source.metadata()?;
    if entry.is_dir() {
        if let Some(destination) = destination {
            fs::create_dir(destination.join(relative))?;
        }
        let parent = source.as_raw_fd();
        let mut directory = Directory::open(source)?;
        let mut size = 0u64;
        while let Some(name) = directory.next()? {
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            let name_path = Path::new(file_name(name));
            let mut parts = name_path.components();
            if !matches!(parts.next(), Some(Component::Normal(_))) || parts.next().is_some() {
                return Err(io::Error::other("Invalid app data path"));
            }
            let relative = relative.join(name_path);
            if is_application_backup_path(&relative) {
                match open_child(parent, name, importing)? {
                    Some(child) => {
                        size = size.saturating_add(visit(child, &relative, destination, importing)?)
                    }
                    None if importing => {
                        return Err(io::Error::other("The backup changed during import"))
                    }
                    None => (),
                }
            }
        }
        return Ok(size);
    }
    if !entry.is_file() {
        if importing {
            return Err(io::Error::other(format!(
                "Unsupported app data entry at {}",
                relative.display()
            )));
        }
        return Ok(0);
    }
    if let Some(destination) = destination {
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(destination.join(relative))?;
        io::copy(&mut source, &mut output)?;
    }
    Ok(entry.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;
    use zip::{write::SimpleFileOptions, ZipWriter};

    const ID: &str = "com.example.game";
    const GLOBAL: &str = "Library/Preferences/.GlobalPreferences.plist";
    const PEOPLE: &str = "Library/Preferences/com.apple.PeoplePicker.plist";

    struct Data {
        root: TempDir,
        volume: PathBuf,
        home: PathBuf,
        export: PathBuf,
    }

    impl Data {
        fn new() -> io::Result<Self> {
            let root = tempfile::tempdir()?;
            let volume = root.path().join("volume");
            let home = volume.join("mobile/Applications").join(ID);
            let export = root.path().canonicalize()?.join("App Data").join(ID);
            fs::create_dir_all(home.join("Documents"))?;
            fs::create_dir_all(home.join("tmp"))?;
            fs::create_dir_all(volume.join("mobile/Library/Preferences"))?;
            prepare_application_data_library(&home.join("Library"))?;
            Ok(Self {
                root,
                volume,
                home,
                export,
            })
        }

        fn change(&self, action: Action) -> io::Result<Option<PathBuf>> {
            change(action, &self.volume, self.root.path(), ID)
        }
    }

    fn info(short_version: bool) -> plist::Value {
        let mut info = plist::Dictionary::new();
        for (key, value) in [
            ("CFBundleDisplayName", "Game"),
            ("CFBundleName", "Internal Name"),
            ("CFBundleIdentifier", ID),
            ("CFBundleVersion", "14"),
            ("MinimumOSVersion", "5.1"),
        ] {
            info.insert(key.to_owned(), plist::Value::String(value.to_owned()));
        }
        if short_version {
            info.insert(
                "CFBundleShortVersionString".to_owned(),
                plist::Value::String("1.2".to_owned()),
            );
        }
        plist::Value::Dictionary(info)
    }

    #[test]
    fn reads_ipa_and_app_info_and_distinguishes_empty_from_missing_data() -> io::Result<()> {
        let data = Data::new()?;
        let ipa = data.root.path().join("Game.ipa");
        let mut zip = ZipWriter::new(File::create(&ipa)?);
        let mut binary = Vec::new();
        info(true)
            .to_writer_binary(&mut binary)
            .map_err(io::Error::other)?;
        for (name, bytes) in [
            (
                "Payload/Game.app/PlugIns/Other.app/Info.plist",
                b"nested" as &[u8],
            ),
            ("Payload/Game.app/Info.plist", &binary),
        ] {
            zip.start_file(name, SimpleFileOptions::default())?;
            zip.write_all(bytes)?;
        }
        zip.finish()?;
        let storage = data.root.path();
        assert_eq!(
            details(&ipa, &data.volume, storage)?,
            ["Game", ID, "1.2", "5.1", "0", "false"]
        );

        let app = storage.join("Game.app");
        fs::create_dir(&app)?;
        info(false)
            .to_file_xml(app.join("Info.plist"))
            .map_err(io::Error::other)?;
        assert_eq!(
            details(&app, &storage.join("missing"), storage)?,
            ["Game", ID, "14", "5.1", "", "false"]
        );
        Ok(())
    }

    #[test]
    fn export_counts_only_app_data_and_replaces_the_previous_export() -> io::Result<()> {
        let data = Data::new()?;
        let app = data.root.path().join("Game.app");
        fs::create_dir(&app)?;
        info(false)
            .to_file_xml(app.join("Info.plist"))
            .map_err(io::Error::other)?;
        fs::write(data.home.join("Documents/save"), b"abc")?;
        fs::write(data.home.join("Library/Caches/cache"), b"1234")?;
        fs::write(data.home.join("tmp/scratch"), b"temporary")?;
        fs::write(data.volume.join("mobile").join(GLOBAL), b"device")?;
        symlink(data.home.join("tmp"), data.home.join("Documents/linked"))?;

        assert_eq!(details(&app, &data.volume, data.root.path())?[4], "7");
        assert_eq!(data.change(Action::Export)?, Some(data.export.clone()));
        assert_eq!(fs::read(data.export.join("Documents/save"))?, b"abc");
        assert_eq!(fs::read(data.export.join("Library/Caches/cache"))?, b"1234");
        for path in [GLOBAL, PEOPLE, "Documents/linked", "tmp"] {
            assert!(data.export.join(path).symlink_metadata().is_err());
        }
        fs::remove_file(data.home.join("Documents/save"))?;
        data.change(Action::Export)?;
        assert!(!data.export.join("Documents/save").exists());
        assert_eq!(details(&app, &data.volume, data.root.path())?[5], "true");
        Ok(())
    }

    #[test]
    fn partial_import_and_clear_restore_device_links_and_keep_tmp() -> io::Result<()> {
        let data = Data::new()?;
        fs::write(data.home.join("Documents/save"), b"keep")?;
        fs::write(data.home.join("Library/Caches/stale"), b"old")?;
        fs::write(data.home.join("tmp/scratch"), b"temporary")?;
        fs::write(data.volume.join("mobile").join(GLOBAL), b"device")?;
        fs::create_dir_all(data.export.join("Library/Preferences"))?;
        fs::write(data.export.join(GLOBAL), b"foreign")?;
        fs::write(
            data.export.join("Library/Preferences/game.plist"),
            b"settings",
        )?;

        data.change(Action::Import)?;
        assert_eq!(fs::read(data.home.join("Documents/save"))?, b"keep");
        assert_eq!(fs::read(data.home.join(GLOBAL))?, b"device");
        assert!(data.home.join(PEOPLE).is_symlink());
        assert!(!data.home.join("Library/Caches/stale").exists());
        assert_eq!(
            fs::read(data.home.join("Library/Preferences/game.plist"))?,
            b"settings"
        );

        data.change(Action::Clear)?;
        assert_eq!(fs::read_dir(data.home.join("Documents"))?.count(), 0);
        assert_eq!(fs::read_dir(data.home.join("Library/Caches"))?.count(), 0);
        assert_eq!(
            fs::read_dir(data.home.join("Library/Preferences"))?.count(),
            2
        );
        assert_eq!(fs::read(data.home.join(GLOBAL))?, b"device");
        assert_eq!(fs::read(data.home.join("tmp/scratch"))?, b"temporary");
        Ok(())
    }

    #[test]
    fn rejects_linked_imports_and_never_writes_through_a_container_link() -> io::Result<()> {
        let data = Data::new()?;
        assert!(data.change(Action::Import).is_err());
        let outside = data.root.path().join("outside");
        fs::create_dir(&outside)?;
        fs::write(outside.join("save"), b"outside")?;
        fs::write(data.home.join("Documents/save"), b"old")?;
        fs::create_dir_all(data.export.join("Documents"))?;
        fs::write(data.export.join("Documents/save"), b"new")?;
        symlink(&outside, data.export.join("Library"))?;
        assert!(data.change(Action::Import).is_err());
        assert_eq!(fs::read(data.home.join("Documents/save"))?, b"old");

        fs::remove_file(data.export.join("Library"))?;
        symlink(&outside, data.export.join("Documents/nested"))?;
        assert!(data.change(Action::Import).is_err());
        assert_eq!(fs::read(data.home.join("Documents/save"))?, b"old");

        fs::remove_file(data.export.join("Documents/nested"))?;
        fs::remove_dir_all(data.home.join("Documents"))?;
        symlink(&outside, data.home.join("Documents"))?;
        data.change(Action::Import)?;
        assert_eq!(fs::read(outside.join("save"))?, b"outside");
        assert_eq!(fs::read(data.home.join("Documents/save"))?, b"new");
        assert!(change(Action::Clear, &data.volume, data.root.path(), "../outside").is_err());
        Ok(())
    }

    #[test]
    fn a_publish_error_restores_each_old_directory() -> io::Result<()> {
        let data = Data::new()?;
        fs::write(data.home.join("Documents/save"), b"keep")?;
        fs::write(data.home.join("Library/Caches/cache"), b"keep")?;
        let staging = tempfile::tempdir_in(&data.home)?;
        fs::create_dir(staging.path().join("Documents"))?;
        assert!(replace(&data.home, staging.path(), &["Documents", "Library"]).is_err());
        assert_eq!(fs::read(data.home.join("Documents/save"))?, b"keep");
        assert_eq!(fs::read(data.home.join("Library/Caches/cache"))?, b"keep");
        Ok(())
    }

    #[test]
    fn shared_and_linked_homes_cannot_be_changed() -> io::Result<()> {
        let data = Data::new()?;
        fs::write(
            data.volume.join(".portquarry-applications"),
            format!(
                r#"<?xml version="1.0"?><plist version="1.0"><dict><key>SharedHome</key><array><string>{ID}</string></array><key>Sources</key><dict/></dict></plist>"#
            ),
        )?;
        assert!(application_data_home(&data.volume, ID)?.is_none());
        assert!(data.change(Action::Clear).is_err());
        fs::remove_dir_all(&data.home)?;
        symlink(data.root.path(), &data.home)?;
        assert!(data.change(Action::Clear).is_err());
        Ok(())
    }
    #[test]
    fn file_browser_roundtrip_conflicts_and_links() -> io::Result<()> {
        let d = Data::new()?;
        let call =
            |op, path, other| browser::command(op, &d.volume, d.root.path(), ID, path, other);
        fs::write(d.home.join("Documents/save"), b"progress")?;
        call("mkdir", "Documents/nested", "")?;
        call("copy", "Documents/nested/save", "Documents/save")?;
        assert!(call("move", "Documents/save", "Documents/nested/save").is_err());
        call("move", "Documents/nested/new", "Documents/nested/save")?;
        let rows = call("list", "Documents/nested", "")?;
        assert_eq!(&rows[0..3], ["f", "new", "8"]);
        let out = d.root.path().join("out");
        call("export", "Documents/nested/new", out.to_str().unwrap())?;
        call("delete", "Documents/nested", "")?;
        call("import", "Documents/again", out.to_str().unwrap())?;
        assert_eq!(fs::read(d.home.join("Documents/again"))?, b"progress");
        symlink(d.root.path(), d.home.join("Documents/link"))?;
        for path in [
            "Documents/link/out",
            "Documents/../Library",
            "/tmp/out",
            "Documents",
            "Library/Preferences",
            GLOBAL,
        ] {
            assert!(call("delete", path, "").is_err(), "{path}");
        }
        assert!(call("mkdir", "Documents/link/new", "").is_err());
        assert!(call("list", "Documents/link", "").is_err());
        assert_eq!(fs::read(out)?, b"progress");
        Ok(())
    }

    #[test]
    fn named_snapshots_keep_multiple_saves_and_reject_partial_restore() -> io::Result<()> {
        let d = Data::new()?;
        let call = |op, path| browser::command(op, &d.volume, d.root.path(), ID, path, "");
        let save = d.home.join("Documents/save");
        fs::write(&save, b"one")?;
        call("backup", "First")?;
        fs::write(&save, b"two")?;
        assert!(call("backup", "First").is_err());
        call("backup", "Second")?;
        assert_eq!(call("backups", "")?.len(), 8);
        call("restore", "First")?;
        assert_eq!(fs::read(&save)?, b"one");
        fs::remove_dir_all(
            d.root
                .path()
                .join("Backups")
                .join(ID)
                .join("Second/Library"),
        )?;
        let remaining = call("backups", "")?;
        assert_eq!(remaining.len(), 4);
        assert_eq!(remaining[1], "First");
        assert!(call("restore", "Second").is_err());
        assert_eq!(fs::read(save)?, b"one");
        Ok(())
    }

    #[test]
    fn offline_resources_stage_before_publish() -> io::Result<()> {
        let d = Data::new()?;
        let archive = d.root.path().join("resources.zip");
        let run = |name: &str| -> io::Result<_> {
            let mut zip = ZipWriter::new(File::create(&archive)?);
            for item in ["cache/level", name] {
                zip.start_file(item, SimpleFileOptions::default())?;
                zip.write_all(b"content")?;
            }
            zip.finish()?;
            browser::command(
                "unzip",
                &d.volume,
                d.root.path(),
                ID,
                "Documents",
                archive.to_str().unwrap(),
            )
        };
        let folder = d.home.join("Documents");
        fs::write(folder.join("save"), b"old")?;
        assert!(run("save").is_err());
        assert!(run("../other").is_err());
        assert!(!folder.join("cache").exists());
        run("more")?;
        assert_eq!(fs::read(folder.join("save"))?, b"old");
        assert_eq!(fs::read(folder.join("cache/level"))?, b"content");
        Ok(())
    }

    #[test]
    fn firmware_is_read_only_and_system_edits_stay_in_media() -> io::Result<()> {
        let d = Data::new()?;
        let firmware = d.root.path().join("firmware");
        fs::create_dir(&firmware)?;
        fs::write(firmware.join("test"), b"firmware")?;
        fs::create_dir_all(d.volume.join("mobile/Media"))?;
        symlink(&firmware, d.volume.join("mobile/Media/link"))?;
        let call = |id, op, path| browser::command(op, &d.volume, &firmware, id, path, "");
        assert_eq!(call("/firmware", "list", "")?[1], "test");
        assert!(call("/firmware", "delete", "test").is_err());
        assert!(call("/data", "delete", "mobile/Media/link/test").is_err());
        assert!(call("/data", "delete", "mobile/Applications").is_err());
        assert!(call("/data", "list", "../firmware").is_err());
        call("/data", "mkdir", "mobile/Media/new")?;
        assert_eq!(call("/data", "list", "mobile/Media")?[1], "new");
        assert_eq!(fs::read(firmware.join("test"))?, b"firmware");
        Ok(())
    }
}
