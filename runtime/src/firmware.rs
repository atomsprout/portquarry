use crate::macho::{word, Image};
use crate::record_lock::RecordLocks;
use crate::shared_memory::FileMappings;
use pqcpu::mem::{Memory, PAGE_SIZE};
use sha2::{Digest, Sha256};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::ptr::NonNull;
use std::rc::Rc;

const SYSTEM_VERSION: &str = "/System/Library/CoreServices/SystemVersion.plist";
const CACHE_PATH: &str = "/System/Library/Caches/com.apple.dyld/dyld_shared_cache_armv7";
const BOARD_PROFILE: &str = "/System/Library/CoreServices/SpringBoard.app/N90AP.plist";
pub(crate) const CAPABILITIES: &[u8] = b"GSCapabilities";

#[derive(Clone)]
pub struct Firmware {
    root: PathBuf,
    working_directory: PathBuf,
    data: Option<Rc<MountedData>>,
    bundles: Vec<MountedBundle>,
    verified_window_server_cache: Rc<OnceCell<File>>,
    /// Whether the host lets the guest use its network. The host can change it while the guest
    /// runs; every process of a session shares it.
    network: Rc<Cell<bool>>,
    pub(crate) wifi: Rc<crate::wifi_state::WifiState>,
    pub(crate) brightness: Rc<crate::brightness::Brightness>,
    pub(crate) wall_clock: Rc<crate::wall_clock::WallClock>,
    /// The container of the imported app this process runs, if it is one. On a device the app's
    /// bundle lies in its container, next to Documents, Library and tmp, and old games (Unity
    /// before 4, for one) find those as "the bundle's folder/../Documents". Imported bundles are
    /// mounted in /Applications, so those names are looked up in the container instead.
    container: Option<PathBuf>,
    pub(crate) settings: crate::AppSettings,
    pub(crate) commpage: u32,
    pub(crate) build: &'static [u8],
    pub(crate) darwin: &'static [u8],
}

struct MountedData {
    root: PathBuf,
    _lock: File,
    applications: RefCell<crate::app_homes::ApplicationHomes>,
    file_mappings: FileMappings,
    record_locks: Rc<RefCell<RecordLocks>>,
}

#[derive(Clone)]
struct MountedBundle {
    executable: PathBuf,
    guest_root: PathBuf,
    host_root: PathBuf,
    identifier: String,
    removable: Option<ManagedApplication>,
}

#[derive(Clone)]
struct ManagedApplication {
    source: PathBuf,
    relative: PathBuf,
    device: u64,
    inode: u64,
}

impl ManagedApplication {
    fn from_source(source: &Path, documents: &Path) -> Option<Self> {
        let metadata = source.symlink_metadata().ok()?;
        let source = source.canonicalize().ok()?;
        let parent = source.parent()?;
        let documents = documents.canonicalize().ok()?;
        if parent != documents && parent != documents.join("Apps") {
            return None;
        }
        let extension = source.extension()?.to_str()?;
        if !(metadata.is_file() && extension.eq_ignore_ascii_case("ipa")
            || metadata.is_dir() && extension.eq_ignore_ascii_case("app"))
        {
            return None;
        }
        Some(Self {
            relative: source.strip_prefix(documents).ok()?.to_owned(),
            source,
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }

    fn current_source(&self) -> Option<&Path> {
        let metadata = self.source.symlink_metadata().ok()?;
        (metadata.dev() == self.device && metadata.ino() == self.inode)
            .then_some(self.source.as_path())
    }
}

#[cfg(test)]
mod managed_application_tests {
    use super::ManagedApplication;
    use std::fs;
    use std::io;
    use std::os::unix::fs::symlink;

    #[test]
    fn removal_sources_are_limited_to_current_imported_copies() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let documents = scratch.path().join("Documents");
        let apps = documents.join("Apps");
        fs::create_dir_all(&apps)?;
        let original = scratch.path().join("Original.ipa");
        let imported = apps.join("Imported.ipa");
        fs::write(&original, b"original")?;
        fs::copy(&original, &imported)?;
        let copy = ManagedApplication::from_source(&imported, &documents).unwrap();
        assert_eq!(copy.current_source(), Some(imported.canonicalize()?.as_path()));
        assert!(ManagedApplication::from_source(&original, &documents).is_none());

        let link = apps.join("Link.ipa");
        symlink(&imported, &link)?;
        assert!(ManagedApplication::from_source(&link, &documents).is_none());

        fs::rename(&imported, apps.join("Previous.ipa"))?;
        fs::write(&imported, b"replacement")?;
        assert!(copy.current_source().is_none());
        Ok(())
    }
}

impl Firmware {
    pub fn read(root: &Path) -> io::Result<Self> {
        let root = root.canonicalize()?;
        let path = resolve(&root, Path::new(SYSTEM_VERSION), true)?;
        let plist = plist::Value::from_file(path).map_err(io::Error::other)?;
        let values = plist
            .as_dictionary()
            .ok_or_else(|| io::Error::other("invalid firmware version dictionary"))?;
        let value = |key| values.get(key).and_then(plist::Value::as_string);
        let (commpage, build, darwin): (u32, &[u8], &[u8]) =
            match (value("ProductVersion"), value("ProductBuildVersion")) {
                (Some("5.0"), Some("9A334")) => (0x40000000, b"9A334\0", b"11.0.0\0"),
                (Some("6.0"), Some("10A403")) => (0xffff1000, b"10A403\0", b"13.0.0\0"),
                _ => {
                    return Err(io::Error::other(
                        "expected iPhone3,1 firmware 5.0 (9A334) or 6.0 (10A403)",
                    ))
                }
            };
        Ok(Self {
            root,
            working_directory: PathBuf::from("/"),
            data: None,
            bundles: Vec::new(),
            verified_window_server_cache: Rc::default(),
            network: Rc::default(),
            wifi: Rc::default(),
            brightness: Rc::default(),
            wall_clock: Rc::default(),
            container: None,
            settings: Default::default(),
            commpage,
            build,
            darwin,
        })
    }

    pub fn executable(&self, path: &Path) -> io::Result<Image> {
        Image::read(&self.resolve(path)?)
    }

    pub fn application_executable(&self, identifier: &str) -> io::Result<PathBuf> {
        let applications = self.application_inventory()?;
        let entry = applications
            .get(identifier)
            .and_then(plist::Value::as_dictionary)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "application is missing from guest LaunchServices",
                )
            })?;
        let property = |name| {
            entry
                .get(name)
                .and_then(plist::Value::as_string)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid LaunchServices application entry",
                    )
                })
        };
        Ok(Path::new(property("Path")?).join(property("CFBundleExecutable")?))
    }

    /// `UIApplicationExitsOnSuspend`, which some property lists hold as text.
    pub(crate) fn exits_on_suspend(&self, executable: &Path) -> bool {
        executable.parent()
            .and_then(|bundle| self.resolve(&bundle.join("Info.plist")).ok())
            .and_then(|path| plist::Value::from_file(path).ok())
            .and_then(plist::Value::into_dictionary)
            .and_then(|mut info| info.remove("UIApplicationExitsOnSuspend"))
            .is_some_and(|value| match value {
                plist::Value::Boolean(exits) => exits,
                plist::Value::String(text) => matches!(text.to_ascii_lowercase().as_str(), "yes" | "true" | "1"),
                _ => false,
            })
    }

    /// Allows the guest to use the host's TCP and UDP stack for this session.
    pub fn enable_network(&mut self) {
        self.network.set(true);
    }

    /// Turns the guest's network on or off for every process of this session, while they run.
    pub fn set_network(&self, enabled: bool) {
        self.network.set(enabled);
    }

    pub(crate) fn network_enabled(&self) -> bool {
        self.network.get()
    }

    /// Gives this copy its own network setting, for an app opened with a setting of its own.
    pub(crate) fn override_network(&mut self, enabled: bool) {
        if self.network.get() != enabled {
            self.network = Rc::new(Cell::new(enabled));
        }
    }

    pub(crate) fn network_online(&self) -> bool {
        self.network_enabled() && self.wifi.powered(true)
    }

    /// Seeds a new device data directory from the firmware, or reopens a previously created one.
    pub fn mount_user_data(&mut self, directory: &Path) -> io::Result<()> {
        self.mount_user_data_with_legacy(directory, None)
    }

    /// On the first native mount, copies the data from an existing Python device overlay.
    pub fn mount_user_data_with_legacy(
        &mut self,
        directory: &Path,
        legacy: Option<&Path>,
    ) -> io::Result<()> {
        let name = directory.file_name().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a data directory name",
            )
        })?;
        let parent = directory
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .canonicalize()?;
        let destination = parent.join(name);
        self.check_data_location(&destination)?;
        // Hosts may reserve an empty directory before first launch. Treating it as a
        // pre-container installation skips the firmware defaults and all IPA backups.
        // initialize publishes by rename, so a concurrent nonempty volume always wins.
        let fresh = match destination.symlink_metadata() {
            Ok(info) => info.is_dir() && destination.read_dir()?.next().transpose()?.is_none(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => true,
            Err(error) => return Err(error),
        };
        if fresh {
            let source = match resolve(&self.root, Path::new("/private/var"), true) {
                Ok(path) => Some(path),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            crate::data_volume::initialize(source.as_deref(), &destination, legacy)?;
        }
        self.mount_data(&destination)
    }

    /// Attaches a writable guest data directory at /private/var. Its contents are owned by the guest.
    pub fn mount_data(&mut self, directory: &Path) -> io::Result<()> {
        let volume = directory.canonicalize()?;
        self.check_data_location(&volume)?;
        if !volume.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "guest data is not a directory",
            ));
        }
        if self.data.as_ref().is_some_and(|data| data.root == volume) {
            return Ok(());
        }
        let lock = File::open(&volume)?;
        crate::data_volume::lock_exclusive(&lock)?;
        for directory in [volume.join("mobile"), volume.join("mobile/Documents")] {
            match std::fs::create_dir(&directory) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    if !directory.symlink_metadata()?.is_dir() {
                        return Err(io::Error::new(io::ErrorKind::NotADirectory, "invalid guest documents directory"));
                    }
                }
                Err(error) => return Err(error),
            }
        }
        if let Err(error) = crate::time_zone::follow_host(&self.root, &volume) {
            eprintln!("time zone: {error}"); // The guest still runs, with the zone it had.
        }
        let wifi = crate::wifi_state::WifiState::mount(&volume)?;
        crate::wifi_state::seed_network_service(&volume)?;
        let brightness = crate::brightness::Brightness::mount(&volume)?;
        let wall_clock = crate::wall_clock::WallClock::mount(&volume)?;
        let applications = crate::app_homes::ApplicationHomes::open(&volume)?;
        self.wifi = Rc::new(wifi);
        self.brightness = Rc::new(brightness);
        self.wall_clock = Rc::new(wall_clock);
        self.data = Some(Rc::new(MountedData {
            root: volume,
            _lock: lock,
            applications: RefCell::new(applications),
            file_mappings: FileMappings::default(),
            record_locks: Rc::default(),
        }));
        Ok(())
    }

    pub(crate) fn file_mappings(&self) -> Option<FileMappings> {
        self.data.as_ref().map(|data| data.file_mappings.clone())
    }

    pub(crate) fn record_locks(&self) -> Option<Rc<RefCell<RecordLocks>>> {
        self.data.as_ref().map(|data| data.record_locks.clone())
    }

    fn check_data_location(&self, volume: &Path) -> io::Result<()> {
        if volume.starts_with(&self.root) || self.root.starts_with(volume) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "guest data must be outside the firmware",
            ));
        }
        Ok(())
    }

    pub fn mount_application(&mut self, bundle: &Path) -> io::Result<PathBuf> {
        self.mount_application_with_data(bundle, None, |_| Ok(()))
    }

    /// Initialize a new private home before mounting. The initializer receives an empty
    /// staging directory and must only write regular files and directories beneath it.
    pub fn mount_application_with_data(
        &mut self,
        bundle: &Path,
        managed: Option<(&Path, &Path)>,
        initialize: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<PathBuf> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "expected an iOS .app bundle with an executable and bundle identifier",
            )
        };
        let name = bundle
            .file_name()
            .filter(|_| bundle.extension() == Some(OsStr::new("app")))
            .ok_or_else(invalid)?;
        let host_root = bundle.canonicalize()?;
        let info = plist::Value::from_file(resolve(&host_root, Path::new("/Info.plist"), true)?)
            .map_err(io::Error::other)?;
        let info = info.as_dictionary().ok_or_else(invalid)?;
        let executable = info
            .get("CFBundleExecutable")
            .and_then(plist::Value::as_string)
            .ok_or_else(invalid)?;
        if Path::new(executable).file_name() != Some(OsStr::new(executable))
            || !resolve(&host_root, &Path::new("/").join(executable), true)?.is_file()
        {
            return Err(invalid());
        }
        let identifier = info
            .get("CFBundleIdentifier")
            .and_then(plist::Value::as_string)
            .filter(|value| !value.is_empty())
            .ok_or_else(invalid)?;
        let guest_root = Path::new("/Applications").join(name);
        if self
            .resolve_link(&guest_root)
            .is_ok_and(|path| path.symlink_metadata().is_ok())
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "an application already occupies this guest bundle path",
            ));
        }
        let program = guest_root.join(executable);
        let removable = managed
            .and_then(|(source, documents)| ManagedApplication::from_source(source, documents));
        if !self.bundles.iter().any(|bundle| bundle.identifier == identifier) {
            if let Some(data) = &self.data {
                let source = removable.as_ref().map(|app| app.relative.as_path());
                data.applications.borrow_mut().register_with_data(identifier, source, initialize)?;
            }
        }
        self.bundles.push(MountedBundle {
            executable: program.clone(),
            guest_root,
            host_root,
            identifier: identifier.to_owned(),
            removable,
        });
        Ok(program)
    }

    /// The bundle identifier of a mounted application, from its executable's guest path.
    pub fn mounted_application_identifier(&self, executable: &Path) -> Option<&str> {
        self.bundles
            .iter()
            .find(|bundle| executable.starts_with(&bundle.guest_root))
            .map(|bundle| bundle.identifier.as_str())
    }

    pub(crate) fn main_executable_identifier(&self, executable: &Path) -> Option<&str> {
        self.bundles
            .iter()
            .find(|bundle| bundle.executable == executable)
            .map(|bundle| bundle.identifier.as_str())
    }

    /// The bundle identifier of the application imported from `source`, also after the file
    /// was deleted.
    pub fn managed_application_identifier(&self, source: &Path) -> Option<&str> {
        let parent = source.parent()?.canonicalize().ok()?;
        let source = parent.join(source.file_name()?);
        self.bundles
            .iter()
            .find(|bundle| bundle.removable.as_ref().is_some_and(|managed| managed.source == source))
            .map(|bundle| bundle.identifier.as_str())
    }

    /// Takes back the application mounted last when another bundle already has its identifier.
    pub fn reject_duplicate_mount(&mut self) -> io::Result<()> {
        let Some(last) = self.bundles.last() else {
            return Ok(());
        };
        let identifier = &last.identifier;
        if self.bundles.iter().filter(|bundle| &bundle.identifier == identifier).count() > 1 {
            self.bundles.pop();
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "an application with this bundle identifier is already installed",
            ));
        }
        Ok(())
    }

    /// Takes an imported application out of the guest. Returns whether it was mounted.
    pub fn unmount_application(&mut self, identifier: &str) -> bool {
        let count = self.bundles.len();
        self.bundles.retain(|bundle| bundle.identifier != identifier);
        self.bundles.len() != count
    }

    /// Only imported copies in the host's document folders can be removed from the guest.
    pub fn mount_managed_application(
        &mut self,
        bundle: &Path,
        source: &Path,
        documents: &Path,
    ) -> io::Result<PathBuf> {
        self.mount_application_with_data(bundle, Some((source, documents)), |_| Ok(()))
    }

    /// The host has mounted all the applications it has. On data from before application
    /// containers, those keep the shared home they had; applications mounted from now on are new.
    pub fn finish_application_adoption(&self) -> io::Result<()> {
        match &self.data {
            Some(data) => data.applications.borrow_mut().finish_adoption(),
            None => Ok(()),
        }
    }

    /// Deletes the data of an imported application, as deleting an app does on iOS: its
    /// container, or its preferences and caches if it still uses the shared home.
    pub fn remove_application_data(&self, identifier: &str) -> io::Result<()> {
        match &self.data {
            Some(data) => data.applications.borrow_mut().remove(identifier),
            None => Ok(()),
        }
    }

    /// Deletes the data of the removable applications whose imported file in `documents` is
    /// gone, as the host deletes them while the Home screen isn't running. Call it once the host
    /// mounted all its applications. Returns their bundle identifiers.
    pub fn remove_missing_applications(&self, documents: &Path) -> io::Result<Vec<String>> {
        let Some(data) = &self.data else {
            return Ok(Vec::new());
        };
        data.applications.borrow_mut().remove_missing(documents, |identifier| {
            self.bundles.iter().any(|bundle| bundle.identifier == identifier)
        })
    }

    /// The environment an imported application starts with: HOME, CFFIXED_USER_HOME and TMPDIR
    /// in its container, which this creates again if it went missing. Empty for other programs
    /// and applications that use the shared home.
    pub(crate) fn application_environment(&mut self, executable: &Path) -> io::Result<Vec<Vec<u8>>> {
        self.container = None;
        self.settings = Default::default();
        let (Some(data), Some(identifier)) = (&self.data, self.mounted_application_identifier(executable)) else {
            return Ok(Vec::new());
        };
        let Some(home) = data.applications.borrow().prepare_container(identifier)? else {
            return Ok(Vec::new());
        };
        if let Some(directory) = crate::application_data_home(&data.root, identifier)? {
            self.settings = crate::AppSettings::read(&directory);
            self.settings.prepare(&data.root, &directory)?;
        }
        self.container = Some(home.clone());
        let home = home.as_os_str().as_bytes();
        Ok(vec![
            [b"HOME=", home].concat(),
            [b"CFFIXED_USER_HOME=", home].concat(),
            [b"TMPDIR=", home, b"/tmp/"].concat(),
        ])
    }

    /// The host file an imported app's keychain is kept in; none for other programs.
    pub(crate) fn keychain_file(&self) -> Option<PathBuf> {
        let container = self.container.as_ref()?;
        self.writable(&container.join("Library/.portquarry-keychain.plist"), false).ok()
    }

    pub(crate) fn managed_application_source(&self, identifier: &str) -> Option<&Path> {
        let source = self
            .bundles
            .iter()
            .find(|bundle| bundle.identifier == identifier)?
            .removable
            .as_ref()?
            .current_source()?;
        let inventory = self.application_inventory().ok()?;
        let kind = inventory.get(identifier)?.as_dictionary()?.get("ApplicationType")?.as_string();
        (kind == Some("User")).then_some(source)
    }

    pub(crate) fn applications(&self) -> impl Iterator<Item = (&OsStr, &Path)> {
        self.bundles.iter().map(|bundle| {
            (
                bundle.guest_root.file_name().unwrap(),
                bundle.host_root.as_path(),
            )
        })
    }

    pub(crate) fn is_imported_application(&self, executable: &Path) -> bool {
        self.bundles
            .iter()
            .any(|bundle| executable.starts_with(&bundle.guest_root))
    }

    pub(crate) fn board_capabilities(&self) -> io::Result<Vec<u8>> {
        let board = plist::Value::from_file(self.resolve(Path::new(BOARD_PROFILE))?)
            .map_err(io::Error::other)?;
        let mut capabilities = board
            .as_dictionary()
            .and_then(|board| board.get("capabilities"))
            .and_then(plist::Value::as_dictionary)
            .cloned()
            .ok_or_else(|| io::Error::other("invalid iPhone 4 board capabilities"))?;
        let applications = self.application_inventory()?;
        let identifiers: BTreeSet<_> = applications.keys().cloned().collect();
        let dimensions: plist::Dictionary = [
            (
                "main-screen-width".to_owned(),
                plist::Value::Integer(640u32.into()),
            ),
            (
                "main-screen-height".to_owned(),
                plist::Value::Integer(960u32.into()),
            ),
            ("main-screen-scale".to_owned(), plist::Value::Real(2.0)),
            (
                "main-screen-orientation".to_owned(),
                plist::Value::Real(0.0),
            ),
        ]
        .into_iter()
        .collect();
        // The runtime has no JPEG hardware (AppleJPEGDriver). With this capability,
        // assetsd decodes photos through Celestial, which deadlocks without the driver.
        capabilities.remove("hw-encode-snapshots");
        capabilities.insert(
            "screen-dimensions".to_owned(),
            plist::Value::Dictionary(dimensions),
        );
        capabilities.insert(
            "application-display-identifiers".to_owned(),
            plist::Value::Array(identifiers.into_iter().map(plist::Value::String).collect()),
        );
        let mut bytes = vec![0; 4];
        plist::Value::Dictionary(capabilities)
            .to_writer_binary(&mut bytes)
            .map_err(io::Error::other)?;
        let length = u32::try_from(bytes.len() - 4).map_err(io::Error::other)?;
        bytes[..4].copy_from_slice(&length.to_le_bytes());
        Ok(bytes)
    }

    pub(crate) fn application_inventory(&self) -> io::Result<plist::Dictionary> {
        let root = Path::new("/Applications");
        let mut applications = plist::Dictionary::new();
        for item in self.resolve(root)?.read_dir()?.flatten() {
            let bundle = root.join(item.file_name());
            if let Some((id, info)) = self.application_record(&bundle, "System") {
                applications.insert(id, plist::Value::Dictionary(info));
            }
        }
        for bundle in &self.bundles {
            if !applications.contains_key(&bundle.identifier) {
                if let Some((id, info)) = self.application_record(&bundle.guest_root, "User") {
                    applications.insert(id, plist::Value::Dictionary(info));
                }
            }
        }
        Ok(applications)
    }

    /// The display identifier and English name of each application SpringBoard shows,
    /// sorted by name, for the guest's Spotlight search.
    pub(crate) fn search_applications(&self) -> Vec<(String, String)> {
        let Ok(inventory) = self.application_inventory() else {
            return Vec::new();
        };
        let mut applications: Vec<_> = inventory
            .into_iter()
            .filter_map(|(identifier, info)| {
                let info = info.into_dictionary()?;
                let hidden = info
                    .get("SBAppTags")
                    .and_then(plist::Value::as_array)
                    .is_some_and(|tags| tags.iter().any(|tag| tag.as_string() == Some("hidden")));
                // The web clip host has no icon of its own.
                if hidden || identifier == "com.apple.webapp" {
                    return None;
                }
                let bundle = Path::new(info.get("Path")?.as_string()?);
                let strings = ["en.lproj", "English.lproj"].iter().find_map(|folder| {
                    let path = self.resolve(&bundle.join(folder).join("InfoPlist.strings")).ok()?;
                    plist::Value::from_file(path).ok()?.into_dictionary()
                });
                let name = [strings.as_ref(), Some(&info)]
                    .into_iter()
                    .flatten()
                    .flat_map(|table| {
                        ["CFBundleDisplayName~iphone", "CFBundleDisplayName", "CFBundleName"]
                            .into_iter()
                            .filter_map(|key| table.get(key)?.as_string())
                    })
                    .find(|name| !name.is_empty() && !name.contains('~'))?
                    .to_owned();
                Some((identifier, name))
            })
            .collect();
        applications.sort_by_key(|(_, name)| name.to_lowercase());
        applications
    }

    fn application_record(&self, bundle: &Path, kind: &str) -> Option<(String, plist::Dictionary)> {
        if bundle.extension() != Some(OsStr::new("app")) {
            return None;
        }
        let mut info = plist::Value::from_file(self.resolve(&bundle.join("Info.plist")).ok()?)
            .ok()?
            .into_dictionary()?;
        let identifier = info.get("CFBundleIdentifier")?.as_string()?.to_owned();
        let executable = info.get("CFBundleExecutable")?.as_string()?;
        if identifier.is_empty()
            || Path::new(executable).file_name() != Some(OsStr::new(executable))
            || !self.resolve(&bundle.join(executable)).ok()?.is_file()
        {
            return None;
        }
        info.insert(
            "Path".to_owned(),
            plist::Value::String(bundle.to_str()?.to_owned()),
        );
        info.insert(
            "ApplicationType".to_owned(),
            plist::Value::String(kind.to_owned()),
        );
        if kind == "System" {
            if let Some(environment) = info
                .get("LSEnvironment")
                .filter(|value| value.as_dictionary().is_some())
                .cloned()
            {
                info.insert("EnvironmentVariables".to_owned(), environment);
            }
        } else {
            // As installd reports it on a device, for the applications that have one.
            if let Some(container) = self
                .data
                .as_ref()
                .and_then(|data| data.applications.borrow().container(&identifier))
            {
                info.insert(
                    "Container".to_owned(),
                    plist::Value::String(container.to_str()?.to_owned()),
                );
            }
            if self
                .resolve(&bundle.join("Settings.bundle"))
                .is_ok_and(|path| path.is_dir())
            {
                info.insert("HasSettingsBundle".to_owned(), plist::Value::Boolean(true));
            }
        }
        Some((identifier, info))
    }

    pub(crate) fn bootstrap(&self, program: &[u8]) -> (Vec<Vec<u8>>, Option<Vec<u8>>) {
        let program_path = Path::new(OsStr::from_bytes(program));
        let mut services = Vec::new();
        if let Ok(folder) = self.resolve(Path::new("/System/Library/LaunchDaemons")) {
            if let Ok(files) = folder.read_dir() {
                for file in files
                    .flatten()
                    .filter(|file| file.path().extension() == Some(OsStr::new("plist")))
                {
                    let Some(job) = file
                        .path()
                        .canonicalize()
                        .ok()
                        .filter(|path| path.starts_with(&self.root))
                        .and_then(|path| plist::Value::from_file(path).ok())
                    else {
                        continue;
                    };
                    let Some(job) = job.as_dictionary() else {
                        continue;
                    };
                    let executable = job
                        .get("Program")
                        .and_then(plist::Value::as_string)
                        .or_else(|| {
                            job.get("ProgramArguments")?
                                .as_array()?
                                .first()?
                                .as_string()
                        });
                    if executable.is_some_and(|executable| executable.as_bytes() == program) {
                        if let Some(names) = job
                            .get("MachServices")
                            .and_then(plist::Value::as_dictionary)
                        {
                            services.extend(names.keys().map(|name| name.as_bytes().to_vec()));
                        }
                    }
                }
            }
        }
        let owned_prefix = if program_path.file_name() == Some(OsStr::new("SpringBoard")) {
            None
        } else {
            program_path
                .parent()
                .and_then(|parent| self.resolve(&parent.join("Info.plist")).ok())
                .and_then(|path| plist::Value::from_file(path).ok())
                .and_then(|info| {
                    let identifier = info
                        .as_dictionary()?
                        .get("CFBundleIdentifier")?
                        .as_string()?;
                    if identifier.bytes().filter(|&byte| byte == b'.').count() < 2 {
                        return None;
                    }
                    let mut prefix = identifier.as_bytes().to_vec();
                    prefix.push(b'.');
                    Some(prefix)
                })
        };
        (services, owned_prefix)
    }

    pub(crate) fn resolve(&self, path: &Path) -> io::Result<PathBuf> {
        self.resolve_path(path, true)
    }

    pub(crate) fn resolve_link(&self, path: &Path) -> io::Result<PathBuf> {
        self.resolve_path(path, false)
    }

    pub(crate) fn change_directory(&mut self, path: &Path) -> io::Result<()> {
        let directory = self.resolve(path)?;
        if !directory.metadata()?.is_dir() {
            return Err(io::Error::from(io::ErrorKind::NotADirectory));
        }
        self.working_directory = self.guest_path_for(&directory)?;
        Ok(())
    }

    pub(crate) fn writable(&self, path: &Path, follow: bool) -> io::Result<PathBuf> {
        let readonly = || {
            io::Error::new(
                io::ErrorKind::ReadOnlyFilesystem,
                "guest firmware is read-only",
            )
        };
        let data = &self.data.as_ref().ok_or_else(readonly)?.root;
        let mut host = self.resolve_link(path)?;
        if host == *data || !host.starts_with(data) {
            return Err(readonly());
        }
        if follow && host.symlink_metadata().is_ok_and(|info| info.is_symlink()) {
            host = self.resolve(path)?;
            if host == *data || !host.starts_with(data) {
                return Err(readonly());
            }
        }
        Ok(host)
    }

    pub(crate) fn on_writable_data(&self, host: &Path) -> bool {
        self.data
            .as_ref()
            .is_some_and(|data| host.starts_with(&data.root))
    }

    fn resolve_path(&self, path: &Path, follow: bool) -> io::Result<PathBuf> {
        let absolute;
        let path = if path.is_absolute() || path.as_os_str().is_empty() {
            path
        } else {
            absolute = self.working_directory.join(path);
            &absolute
        };
        // "res/640/../../Default.png": games build such paths. Each ".." drops the name before
        // it; the volumes below are then never asked to walk upwards.
        let upward;
        let path = if path.components().any(|part| part == Component::ParentDir) {
            let mut parts = Vec::new();
            for part in path.components() {
                match part {
                    Component::ParentDir => {
                        if parts.last().is_some_and(|last| matches!(last, Component::Normal(_))) {
                            parts.pop();
                        }
                    }
                    Component::CurDir => {}
                    part => parts.push(part),
                }
            }
            upward = parts.iter().collect::<PathBuf>();
            upward.as_path()
        } else {
            path
        };
        // The firmware's /Library/Preferences is a link to /private/var/preferences, on the data
        // volume, where SystemConfiguration keeps the network preferences.
        let preferences;
        let path = match path.strip_prefix("/Library/Preferences") {
            Ok(relative) if self.data.is_some() && (follow || !relative.as_os_str().is_empty()) => {
                preferences = Path::new("/private/var/preferences").join(relative);
                preferences.as_path()
            }
            _ => path,
        };
        let beside_bundle;
        let path = match (&self.container, path.strip_prefix("/Applications")) {
            (Some(container), Ok(relative))
                if ["Documents", "Library", "tmp"].iter().any(|name| relative.starts_with(name)) =>
            {
                beside_bundle = container.join(relative);
                beside_bundle.as_path()
            }
            _ => path,
        };
        // On iOS 6 an app's bundle lies in its container, beside Documents, and games find
        // their files as "$HOME/Name.app/...". Imported apps are mounted under /Applications.
        let in_container;
        let path = match self.container.as_ref().and_then(|container| {
            let private = Path::new("/private").join(container.strip_prefix("/").ok()?);
            let relative = path.strip_prefix(container).or_else(|_| path.strip_prefix(&private)).ok()?;
            let name = relative.components().next()?;
            let bundle = self
                .bundles
                .iter()
                .find(|bundle| bundle.guest_root.file_name() == Some(name.as_os_str()))?;
            Some(bundle.guest_root.join(relative.strip_prefix(name).ok()?))
        }) {
            Some(bundle) => {
                in_container = bundle;
                in_container.as_path()
            }
            None => path,
        };
        if let Some(data) = &self.data {
            for prefix in ["/private/var", "/var", "/tmp"] {
                if let Ok(relative) = path.strip_prefix(prefix) {
                    if !follow && relative.as_os_str().is_empty() && prefix != "/private/var" {
                        break; // Preserve lstat and readlink on the firmware's /var and /tmp aliases.
                    }
                    if let Some(zone) = (follow && prefix != "/tmp").then(|| crate::time_zone::link_target(&data.root, relative)).flatten() {
                        return resolve(&self.root, &zone, true);
                    }
                    let mount = if prefix == "/tmp" { "/tmp" } else { "/" };
                    return resolve(&data.root, &Path::new(mount).join(relative), follow);
                }
            }
        }
        for bundle in &self.bundles {
            if let Ok(relative) = path.strip_prefix(&bundle.guest_root) {
                return resolve(&bundle.host_root, &Path::new("/").join(relative), follow);
            }
        }
        resolve(&self.root, path, follow)
    }

    pub(crate) fn guest_path_for(&self, host: &Path) -> io::Result<PathBuf> {
        if let Some(data) = &self.data {
            if let Ok(relative) = host.strip_prefix(&data.root) {
                return Ok(Path::new("/private/var").join(relative));
            }
        }
        for bundle in &self.bundles {
            if let Ok(relative) = host.strip_prefix(&bundle.host_root) {
                return Ok(bundle.guest_root.join(relative));
            }
        }
        host.strip_prefix(&self.root)
            .map(|relative| Path::new("/").join(relative))
            .map_err(|_| io::Error::other("path does not belong to a guest volume"))
    }

    pub(crate) fn shared_cache(&self) -> io::Result<SharedCache> {
        if let Some(cache) = self.verified_window_server_cache.get() {
            return SharedCache::open(cache);
        }
        SharedCache::open(&File::open(self.resolve(Path::new(CACHE_PATH))?)?)
    }

    pub fn validate_ios6_window_server_cache(&self) -> io::Result<()> {
        if self.verified_window_server_cache.get().is_some() {
            return Ok(());
        }
        let mut cache = File::open(self.resolve(Path::new(CACHE_PATH))?)?;
        let mut hash = Sha256::new();
        let mut bytes = [0; 64 * 1024];
        loop {
            let count = match cache.read(&mut bytes) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            hash.update(&bytes[..count]);
        }
        if self.commpage != 0xffff1000
            || !crate::hash::matches_hex(
                &hash.finalize(),
                "8f673493487f9964e0327cea51756c04e2780a7ee3616c09448d46dc04abdf74",
            )
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the window server requires the iPhone3,1 10A403 ARMv7 cache",
            ));
        }
        // Apps launched by SpringBoard share the verified firmware. Keep the same file open
        // so each process can map it privately without hashing the 231 MiB cache again.
        let _ = self.verified_window_server_cache.set(cache);
        Ok(())
    }
}

fn resolve(root: &Path, path: &Path, follow_final: bool) -> io::Result<PathBuf> {
    let Ok(relative) = path.strip_prefix("/") else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected an absolute guest path",
        ));
    };
    if relative
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "guest parent traversal",
        ));
    }
    let host = root.join(relative);
    let resolved = if !follow_final && host != root {
        match (host.parent(), host.file_name()) {
            (Some(parent), Some(name)) => parent.canonicalize()?.join(name),
            _ => host.canonicalize()?,
        }
    } else {
        host.canonicalize()?
    };
    if !resolved.starts_with(root) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "path outside the guest firmware",
        ));
    }
    Ok(resolved)
}

/// A private, copy-on-write file mapping. It outlives the guest page table that points into it.
pub(crate) struct SharedCache {
    pointer: NonNull<u8>,
    length: usize,
}

impl SharedCache {
    fn open(file: &File) -> io::Result<Self> {
        let length = usize::try_from(file.metadata()?.len()).map_err(io::Error::other)?;
        if !(32..=isize::MAX as usize).contains(&length) {
            return Err(invalid_cache());
        }
        // Offset zero is aligned on both 4 and 16 KiB hosts, independent of guest alignment.
        let pointer = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                length,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if pointer == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let Some(pointer) = NonNull::new(pointer.cast()) else {
            unsafe { libc::munmap(pointer, length) };
            return Err(io::Error::other("shared cache mapped at the null address"));
        };
        Ok(Self { pointer, length })
    }

    pub(crate) fn map(&mut self, memory: &mut Memory) -> io::Result<u32> {
        let bytes = unsafe { std::slice::from_raw_parts(self.pointer.as_ptr(), self.length) };
        if &bytes[..16] != b"dyld_v1   armv7\0" {
            return Err(invalid_cache());
        }
        let offset = word(bytes, 16) as usize;
        let count = word(bytes, 20) as usize;
        if !(32..PAGE_SIZE as usize).contains(&offset) || !(1..=16).contains(&count) {
            return Err(invalid_cache());
        }
        let table = bytes
            .get(offset..offset + count * 32)
            .ok_or_else(invalid_cache)?;
        let mut regions = Vec::with_capacity(count);
        for mapping in table.as_chunks::<32>().0 {
            let long = |offset| u64::from_le_bytes(mapping[offset..offset + 8].try_into().unwrap());
            let (address, size, file_offset) = (long(0), long(8), long(16));
            let page = u64::from(PAGE_SIZE);
            if size == 0
                || !address.is_multiple_of(page)
                || !size.is_multiple_of(page)
                || !file_offset.is_multiple_of(page)
                || address.saturating_add(size) > 1 << 32
                || file_offset.saturating_add(size) > self.length as u64
            {
                return Err(invalid_cache());
            }
            regions.push((
                address as u32,
                size,
                file_offset as usize,
                word(mapping, 28) & 7,
            ));
        }
        if regions[0].2 != 0 {
            return Err(invalid_cache());
        }
        let base = regions[0].0;
        let mut installed = Vec::new();
        for (address, size, file_offset, protection) in regions {
            let pointer = unsafe { self.pointer.as_ptr().add(file_offset) };
            if !memory.map_ptr(address, size, protection, pointer) {
                for (address, size) in installed {
                    memory.unmap(address, size);
                }
                return Err(io::Error::other("cannot map dyld shared cache"));
            }
            installed.push((address, size));
        }
        Ok(base)
    }
}

impl Drop for SharedCache {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.pointer.as_ptr().cast(), self.length) };
    }
}

fn invalid_cache() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid ARMv7 dyld shared cache",
    )
}
