//! The homes of imported apps on the guest data volume.
//!
//! On iOS each App Store app has a home of its own, /var/mobile/Applications/<container>, with
//! Documents, Library/Preferences, Library/Caches and tmp in it, and deleting the app deletes it.
//! Here the container is named after the bundle identifier, and the app starts with HOME,
//! CFFIXED_USER_HOME and TMPDIR pointing into it, as SpringBoard starts it on a device.
//!
//! PortQuarry used to start every imported app with /var/mobile as its home, so their saves are
//! mixed there. Apps installed then keep that shared home: the first Home screen on a data volume
//! without the registry below records each app it mounts without a container as using the shared
//! home. Apps added later get a container, and so does a shared-home app once it is removed and
//! added again. Removing an app deletes its container; for a shared-home app only its preferences
//! and caches can be told apart from the other apps', so its documents stay.
//!
//! The registry is `.portquarry-applications` at the root of the volume (the guest's
//! /private/var), a property list with `SharedHome`, the identifiers of the apps that keep
//! /var/mobile, and `Sources`, the file each removable app was imported from, relative to the
//! host's documents, so an app deleted while the Home screen was not running is cleaned up the
//! next time it starts. A new volume gets an empty registry, so all its apps get containers.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::symlink;
use std::path::{Component, Path, PathBuf};

const REGISTRY: &str = ".portquarry-applications";
/// The containers, relative to the volume.
const CONTAINERS: &str = "mobile/Applications";
const GUEST_CONTAINERS: &str = "/var/mobile/Applications";
const SHARED_PREFERENCES: &str = "mobile/Library/Preferences";
const SHARED_CACHES: &str = "mobile/Library/Caches";
const CONTAINER_DIRECTORIES: [&str; 5] =
    ["Documents", "Library", "Library/Preferences", "Library/Caches", "tmp"];
/// Preferences that apps read from their own Library/Preferences but that belong to the device,
/// linked to /var/mobile's copies as in iOS 6 containers.
const LINKED_PREFERENCES: [&str; 2] = [".GlobalPreferences.plist", "com.apple.PeoplePicker.plist"];

/// Paths relative to an IPA's Container that belong to the app, excluding device links.
pub fn is_application_backup_path(path: &Path) -> bool {
    if let Ok(preference) = path.strip_prefix("Library/Preferences") {
        return !LINKED_PREFERENCES.iter().any(|name| preference.starts_with(name));
    }
    path.starts_with("Documents") || path.starts_with("Library")
}

pub(crate) struct ApplicationHomes {
    volume: PathBuf,
    /// No registry yet: apps mounted now were installed before containers.
    adopting: bool,
    shared: BTreeSet<String>,
    sources: BTreeMap<String, PathBuf>,
}

impl ApplicationHomes {
    /// Writes the registry of a new volume, whose apps all get containers.
    pub(crate) fn initialize(volume: &Path) -> io::Result<()> {
        Self::empty(volume, false).save()
    }

    /// Reads the registry of the mounted, canonical `volume`.
    pub(crate) fn open(volume: &Path) -> io::Result<Self> {
        let mut homes = Self::empty(volume, true);
        match fs::read(volume.join(REGISTRY)) {
            Ok(bytes) => match parse(&bytes) {
                Some((shared, sources)) => {
                    homes.adopting = false;
                    homes.shared = shared;
                    homes.sources = sources;
                }
                // Apps without a container keep the shared home, as before the registry.
                None => eprintln!("{REGISTRY}: unreadable, recording the applications again"),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        Ok(homes)
    }

    fn empty(volume: &Path, adopting: bool) -> Self {
        Self {
            volume: volume.to_owned(),
            adopting,
            shared: BTreeSet::new(),
            sources: BTreeMap::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn register(&mut self, identifier: &str, source: Option<&Path>) -> io::Result<()> {
        self.register_with_data(identifier, source, |_| Ok(()))
    }

    /// Records an application the host mounted, and gives it a container unless it keeps the
    /// shared home. `source` is its imported file, relative to the host's documents.
    pub(crate) fn register_with_data(
        &mut self,
        identifier: &str,
        source: Option<&Path>,
        initialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut changed = false;
        if let Some(name) = container_name(identifier) {
            if !self.shared.contains(identifier) {
                if self.has_container(name) {
                    self.ensure_container(name)?;
                } else if self.adopting {
                    self.shared.insert(identifier.to_owned());
                    changed = true;
                } else {
                    self.initialize_container(name, initialize)?;
                }
            }
        }
        if let Some(source) = source.filter(|source| relative_path(source)) {
            if self.sources.get(identifier).map(PathBuf::as_path) != Some(source) {
                self.sources.insert(identifier.to_owned(), source.to_owned());
                changed = true;
            }
        }
        if changed && !self.adopting {
            self.save()?;
        }
        Ok(())
    }

    /// The host mounted every application it has: later ones are new and get containers.
    pub(crate) fn finish_adoption(&mut self) -> io::Result<()> {
        if !self.adopting {
            return Ok(());
        }
        self.adopting = false;
        self.save()
    }

    /// The guest path of the application's container, or None if it uses /var/mobile.
    pub(crate) fn container(&self, identifier: &str) -> Option<PathBuf> {
        let name = container_name(identifier)?;
        (!self.shared.contains(identifier) && (!self.adopting || self.has_container(name)))
            .then(|| Path::new(GUEST_CONTAINERS).join(name))
    }

    /// Like `container`, for a launch: creates the container again if it went missing.
    pub(crate) fn prepare_container(&self, identifier: &str) -> io::Result<Option<PathBuf>> {
        let Some(home) = self.container(identifier) else {
            return Ok(None);
        };
        self.ensure_container(container_name(identifier).unwrap())?;
        Ok(Some(home))
    }

    /// Deletes what the application left on the volume, as deleting an app does on iOS.
    pub(crate) fn remove(&mut self, identifier: &str) -> io::Result<()> {
        if let Some(name) = container_name(identifier) {
            if self.shared.contains(identifier) {
                let preferences = Path::new(SHARED_PREFERENCES).join(format!("{name}.plist"));
                self.remove_entry(&preferences)?;
                self.remove_entry(&Path::new(SHARED_CACHES).join(name))?;
            }
            self.remove_entry(&Path::new(CONTAINERS).join(name))?;
        }
        let changed = self.shared.remove(identifier) | self.sources.remove(identifier).is_some();
        if changed && !self.adopting {
            self.save()?;
        }
        Ok(())
    }

    /// Cleans up after removable applications whose imported file was deleted while the Home
    /// screen was not running. `documents` is the host folder the files were imported to.
    /// Returns their identifiers.
    pub(crate) fn remove_missing(
        &mut self,
        documents: &Path,
        mounted: impl Fn(&str) -> bool,
    ) -> io::Result<Vec<String>> {
        // A folder the host can't read now says nothing about the files in it.
        let Ok(documents) = documents.canonicalize() else {
            return Ok(Vec::new());
        };
        if fs::read_dir(&documents).is_err() {
            return Ok(Vec::new());
        }
        let mut missing = Vec::new();
        for (identifier, source) in &self.sources {
            if mounted(identifier) {
                continue;
            }
            let file = documents.join(source);
            let folder_present = file.parent().is_some_and(|folder| fs::read_dir(folder).is_ok());
            match file.symlink_metadata() {
                Err(error) if error.kind() == io::ErrorKind::NotFound && folder_present => {
                    missing.push(identifier.clone());
                }
                _ => (),
            }
        }
        for identifier in &missing {
            self.remove(identifier)?;
        }
        Ok(missing)
    }

    fn has_container(&self, name: &str) -> bool {
        self.volume
            .join(CONTAINERS)
            .join(name)
            .symlink_metadata()
            .is_ok_and(|entry| entry.is_dir())
    }

    fn create_container_parent(&self) -> io::Result<()> {
        for directory in ["mobile", "mobile/Library", CONTAINERS] {
            self.create_directory(Path::new(directory))?;
        }
        Ok(())
    }

    /// Publish only a complete home. A failed restore must be retryable.
    fn initialize_container(
        &self,
        name: &str,
        initialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        self.create_container_parent()?;
        let destination = self.inside(&Path::new(CONTAINERS).join(name))?;
        let staging = tempfile::tempdir_in(destination.parent().unwrap())?;
        initialize(staging.path())?;
        let relative = staging.path().strip_prefix(&self.volume).unwrap();
        self.populate_container(relative, true)?;
        fs::rename(staging.path(), destination)
    }

    fn ensure_container(&self, name: &str) -> io::Result<()> {
        self.create_container_parent()?;
        let container = Path::new(CONTAINERS).join(name);
        self.create_directory(&container)?;
        self.populate_container(&container, false)
    }

    fn populate_container(&self, container: &Path, fresh: bool) -> io::Result<()> {
        for directory in CONTAINER_DIRECTORIES {
            self.create_directory(&container.join(directory))?;
        }
        let preferences = container.join("Library/Preferences");
        for name in LINKED_PREFERENCES {
            let link = self.inside(&preferences.join(name))?;
            // Backups may store the original device's links as ordinary files.
            if fresh {
                match fs::remove_file(&link) {
                    Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                    _ => (),
                }
            }
            // From Library/Preferences in the container up to /var/mobile.
            match symlink(Path::new("../../../../Library/Preferences").join(name), &link) {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
                _ => (),
            }
        }
        Ok(())
    }

    /// The host path of `relative` on the volume. Its folder must be on the volume, even through
    /// links the guest made; the last component is not followed.
    fn inside(&self, relative: &Path) -> io::Result<PathBuf> {
        let path = self.volume.join(relative);
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        };
        let parent = parent.canonicalize()?;
        if !parent.starts_with(&self.volume) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "application home outside the guest data",
            ));
        }
        Ok(parent.join(name))
    }

    fn create_directory(&self, relative: &Path) -> io::Result<()> {
        let path = self.inside(relative)?;
        match fs::create_dir(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let target = path.canonicalize()?;
                if target.starts_with(&self.volume) && target.is_dir() {
                    Ok(())
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::NotADirectory,
                        "invalid application home directory",
                    ))
                }
            }
            Err(error) => Err(error),
        }
    }

    fn remove_entry(&self, relative: &Path) -> io::Result<()> {
        let path = match self.inside(relative) {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let result = match path.symlink_metadata() {
            // Removes a link itself, and never follows links inside the folder.
            Ok(entry) if entry.is_dir() => fs::remove_dir_all(&path),
            Ok(_) => fs::remove_file(&path),
            Err(error) => Err(error),
        };
        match result {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    fn save(&self) -> io::Result<()> {
        let mut registry = plist::Dictionary::new();
        registry.insert(
            "SharedHome".to_owned(),
            plist::Value::Array(self.shared.iter().cloned().map(plist::Value::String).collect()),
        );
        registry.insert(
            "Sources".to_owned(),
            plist::Value::Dictionary(
                self.sources
                    .iter()
                    .filter_map(|(identifier, source)| {
                        Some((identifier.clone(), plist::Value::String(source.to_str()?.to_owned())))
                    })
                    .collect(),
            ),
        );
        let mut file = tempfile::Builder::new()
            .prefix(".portquarry-applications-")
            .tempfile_in(&self.volume)?;
        plist::Value::Dictionary(registry)
            .to_writer_xml(&mut file)
            .map_err(io::Error::other)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(self.volume.join(REGISTRY))
            .map_err(|error| error.error)?;
        Ok(())
    }
}

fn parse(bytes: &[u8]) -> Option<(BTreeSet<String>, BTreeMap<String, PathBuf>)> {
    let registry = plist::Value::from_reader(io::Cursor::new(bytes))
        .ok()?
        .into_dictionary()?;
    let shared = registry
        .get("SharedHome")?
        .as_array()?
        .iter()
        .map(|identifier| identifier.as_string().map(str::to_owned))
        .collect::<Option<_>>()?;
    let sources = registry
        .get("Sources")?
        .as_dictionary()?
        .iter()
        .filter_map(|(identifier, source)| {
            let source = PathBuf::from(source.as_string()?);
            relative_path(&source).then(|| (identifier.clone(), source))
        })
        .collect();
    Some((shared, sources))
}

/// A path below the documents folder.
fn relative_path(path: &Path) -> bool {
    path.components().next().is_some()
        && path.components().all(|component| matches!(component, Component::Normal(_)))
}

/// The container's folder name: the bundle identifier, if it makes one folder name.
fn container_name(identifier: &str) -> Option<&str> {
    let valid = !identifier.is_empty()
        && identifier.len() <= 255
        && !identifier.starts_with('.')
        && identifier.bytes().all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte));
    valid.then_some(identifier)
}

#[cfg(test)]
mod tests {
    use super::{ApplicationHomes, REGISTRY};
    use std::fs;
    use std::io;
    use std::os::unix::fs::symlink;
    use std::path::Path;

    const GAME: &str = "com.example.game";

    fn volume() -> io::Result<(tempfile::TempDir, std::path::PathBuf)> {
        let scratch = tempfile::tempdir()?;
        let volume = scratch.path().canonicalize()?.join("data");
        fs::create_dir_all(volume.join("mobile/Library/Preferences"))?;
        fs::create_dir_all(volume.join("mobile/Library/Caches"))?;
        fs::create_dir_all(volume.join("mobile/Documents"))?;
        Ok((scratch, volume))
    }

    #[test]
    fn new_volumes_give_each_application_a_container_that_removal_deletes() -> io::Result<()> {
        let (_scratch, volume) = volume()?;
        ApplicationHomes::initialize(&volume)?;
        let mut homes = ApplicationHomes::open(&volume)?;
        homes.register(GAME, Some(Path::new("Apps/Game.ipa")))?;
        let container = volume.join("mobile/Applications").join(GAME);
        for directory in ["Documents", "Library/Preferences", "Library/Caches", "tmp"] {
            assert!(container.join(directory).is_dir(), "{directory}");
        }
        let global = container.join("Library/Preferences/.GlobalPreferences.plist");
        fs::write(volume.join("mobile/Library/Preferences/.GlobalPreferences.plist"), b"device")?;
        assert_eq!(fs::read(&global)?, b"device");
        assert_eq!(
            homes.prepare_container(GAME)?.as_deref(),
            Some(Path::new("/var/mobile/Applications/com.example.game")),
        );
        fs::write(container.join("Documents/save.dat"), b"level 9")?;

        // The registry outlives the session.
        let mut homes = ApplicationHomes::open(&volume)?;
        homes.remove(GAME)?;
        assert!(!container.exists());
        assert!(volume.join("mobile/Library/Preferences/.GlobalPreferences.plist").is_file());
        homes.register(GAME, None)?;
        assert!(container.join("Documents").is_dir());
        assert!(!container.join("Documents/save.dat").exists());
        Ok(())
    }

    #[test]
    fn only_a_new_home_restores_the_backup_and_failed_imports_can_retry() -> io::Result<()> {
        let (_scratch, volume) = volume()?;
        ApplicationHomes::initialize(&volume)?;
        let mut homes = ApplicationHomes::open(&volume)?;
        let container = volume.join("mobile/Applications").join(GAME);
        let device = volume.join("mobile/Library/Preferences/.GlobalPreferences.plist");
        fs::write(&device, b"device")?;
        let restore = |home: &Path| {
            fs::create_dir(home.join("Documents"))?;
            fs::write(home.join("Documents/save"), b"original")?;
            fs::create_dir_all(home.join("Library/Preferences"))?;
            fs::write(home.join("Library/Preferences/.GlobalPreferences.plist"), b"foreign")
        };
        let failed = homes.register_with_data(GAME, None, |home| {
            restore(home)?;
            Err(io::Error::other("incomplete backup"))
        });
        assert!(failed.is_err());
        assert_eq!(fs::read_dir(container.parent().unwrap())?.count(), 0);
        homes.register_with_data(GAME, None, restore)?;
        let global = container.join("Library/Preferences/.GlobalPreferences.plist");
        assert!(global.is_symlink());
        assert_eq!(fs::read(global)?, b"device");
        let save = container.join("Documents/save");
        assert_eq!(fs::read(&save)?, b"original");
        fs::write(&save, b"progress")?;
        let mut homes = ApplicationHomes::open(&volume)?;
        homes.register_with_data(GAME, None, |_| panic!("restoring twice"))?;
        assert_eq!(fs::read(&save)?, b"progress");
        fs::remove_file(&save)?;
        homes.register_with_data(GAME, None, restore)?;
        assert!(!save.exists());
        homes.remove(GAME)?;
        homes.register_with_data(GAME, None, restore)?;
        assert_eq!(fs::read(save)?, b"original");
        Ok(())
    }

    #[test]
    fn applications_from_before_containers_keep_the_shared_home() -> io::Result<()> {
        let (_scratch, volume) = volume()?;
        let shared = volume.join("mobile");
        fs::write(shared.join("Documents/save.dat"), b"old save")?;
        fs::write(shared.join(format!("Library/Preferences/{GAME}.plist")), b"old prefs")?;
        fs::create_dir_all(shared.join(format!("Library/Caches/{GAME}")))?;
        fs::write(shared.join("Library/Preferences/com.example.other.plist"), b"other")?;

        let mut homes = ApplicationHomes::open(&volume)?;
        homes.register_with_data(GAME, Some(Path::new("Game.ipa")), |_| panic!("shared home"))?;
        assert!(!volume.join(REGISTRY).exists(), "recorded before all apps were mounted");
        homes.finish_adoption()?;
        homes.register("com.example.new", None)?;
        assert_eq!(homes.container(GAME), None);
        assert!(homes.container("com.example.new").is_some());
        assert!(!volume.join("mobile/Applications").join(GAME).exists());

        // Still shared in the next session, until it is removed.
        let mut homes = ApplicationHomes::open(&volume)?;
        homes.register(GAME, None)?;
        assert_eq!(homes.prepare_container(GAME)?, None);
        homes.remove(GAME)?;
        assert!(!shared.join(format!("Library/Preferences/{GAME}.plist")).exists());
        assert!(!shared.join(format!("Library/Caches/{GAME}")).exists());
        assert_eq!(fs::read(shared.join("Documents/save.dat"))?, b"old save");
        assert!(shared.join("Library/Preferences/com.example.other.plist").exists());

        // Added again, it starts afresh in a container.
        let mut homes = ApplicationHomes::open(&volume)?;
        homes.register(GAME, None)?;
        assert!(homes.container(GAME).is_some());
        Ok(())
    }

    #[test]
    fn applications_deleted_while_the_home_screen_was_closed_are_cleaned_up() -> io::Result<()> {
        let (scratch, volume) = volume()?;
        let documents = scratch.path().join("Documents");
        fs::create_dir_all(documents.join("Apps"))?;
        fs::write(documents.join("Apps/Kept.ipa"), b"ipa")?;
        ApplicationHomes::initialize(&volume)?;
        let mut homes = ApplicationHomes::open(&volume)?;
        homes.register(GAME, Some(Path::new("Apps/Game.ipa")))?;
        homes.register("com.example.kept", Some(Path::new("Apps/Kept.ipa")))?;
        homes.register("com.example.mounted", Some(Path::new("Apps/Mounted.ipa")))?;

        // An unreadable documents folder removes nothing.
        let mut homes = ApplicationHomes::open(&volume)?;
        assert!(homes.remove_missing(&scratch.path().join("Missing"), |_| false)?.is_empty());
        let removed = homes.remove_missing(&documents, |id| id == "com.example.mounted")?;
        assert_eq!(removed, [GAME]);
        let containers = volume.join("mobile/Applications");
        assert!(!containers.join(GAME).exists());
        assert!(containers.join("com.example.kept").is_dir());
        assert!(containers.join("com.example.mounted").is_dir());
        assert!(ApplicationHomes::open(&volume)?.remove_missing(&documents, |_| true)?.is_empty());
        Ok(())
    }

    #[test]
    fn links_the_guest_made_keep_removal_on_the_volume() -> io::Result<()> {
        let (scratch, volume) = volume()?;
        let outside = scratch.path().join("outside");
        fs::create_dir_all(outside.join(GAME))?;
        fs::write(outside.join(GAME).join("keep"), b"host file")?;
        symlink(&outside, volume.join("mobile/Applications"))?;
        ApplicationHomes::initialize(&volume)?;
        let mut homes = ApplicationHomes::open(&volume)?;
        assert!(homes.register(GAME, None).is_err());
        assert!(homes.remove(GAME).is_err());
        assert!(outside.join(GAME).join("keep").is_file());
        // Identifiers that aren't one folder name keep the shared home.
        homes.register("../escape", None)?;
        assert_eq!(homes.container("../escape"), None);
        Ok(())
    }
}
