//! Whole-device backups for moving the iOS 6 guest to another host.
//!
//! A backup is one ZIP file. `manifest.plist` describes it, `data/` mirrors the guest data
//! volume (the guest's `/private/var`: notes, photos, contacts, messages, Safari, preferences,
//! app containers and so on) and `apps/` mirrors the removable apps that live directly in
//! Documents or under Documents/Apps. The firmware is not part of a backup.
//!
//! Hosts stop the guest before calling [`export`] or [`import`]. Both take the data volume's
//! exclusive lock as well, so a session that still holds it is reported instead of producing a
//! torn backup or replacing a volume underneath a running guest. Import extracts and validates
//! the whole archive before swapping anything. A failed publish restores the old volume and
//! app archives, so a damaged backup never replaces working records.

use plist::{Dictionary, Value};
use portquarry_runtime::with_unmounted_data_volume;
use std::collections::HashSet;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Cursor, Read, Seek, Write};
use std::os::unix::fs::{symlink, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tempfile::TempDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

const MANIFEST: &str = "manifest.plist";
const FORMAT: &str = "PortQuarry Guest Backup";
const VERSION: u64 = 1;
const DATA: &str = "data";
const APPS: &str = "apps";
/// Bounds let a forged manifest fail before filling the disk. Files are streamed, so this is
/// not an allocation.
const MAX_ENTRIES: u64 = 2_000_000;
const MAX_BYTES: u64 = 256 * 1024 * 1024 * 1024;
const MAX_MANIFEST: u64 = 1024 * 1024;
const MAX_LINK: u64 = 4096;

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn zip_error(error: zip::result::ZipError) -> io::Error {
    io::Error::other(error)
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Counts {
    files: u64,
    directories: u64,
    links: u64,
    bytes: u64,
}

impl Counts {
    fn directory(&mut self) -> io::Result<()> {
        self.directories = self
            .directories
            .checked_add(1)
            .ok_or_else(|| invalid("The backup has too many entries"))?;
        self.valid()
    }

    fn link(&mut self) -> io::Result<()> {
        self.links = self
            .links
            .checked_add(1)
            .ok_or_else(|| invalid("The backup has too many entries"))?;
        self.valid()
    }

    fn file(&mut self, length: u64) -> io::Result<()> {
        self.files = self
            .files
            .checked_add(1)
            .ok_or_else(|| invalid("The backup has too many entries"))?;
        self.bytes = self
            .bytes
            .checked_add(length)
            .ok_or_else(|| invalid("The backup is too large"))?;
        self.valid()
    }

    fn valid(&self) -> io::Result<()> {
        let entries = self
            .files
            .checked_add(self.directories)
            .and_then(|count| count.checked_add(self.links))
            .ok_or_else(|| invalid("The backup has too many entries"))?;
        if entries > MAX_ENTRIES {
            return Err(invalid("The backup has too many entries"));
        }
        if self.bytes > MAX_BYTES {
            return Err(invalid("The backup is too large"));
        }
        Ok(())
    }

    fn within(&self, expected: &Counts) -> io::Result<()> {
        if self.files > expected.files
            || self.directories > expected.directories
            || self.links > expected.links
            || self.bytes > expected.bytes
        {
            return Err(invalid(
                "The backup is damaged: it contains more entries than its manifest lists",
            ));
        }
        Ok(())
    }
}

#[derive(Default)]
struct Summary {
    data: Counts,
    apps: Counts,
    app_sources: u64,
}

impl Summary {
    fn describe(&self) -> String {
        let files = self.data.files + self.apps.files;
        let bytes = self.data.bytes + self.apps.bytes;
        format!(
            "{} in {} files, with {} imported app{}",
            human_bytes(bytes),
            files,
            self.app_sources,
            if self.app_sources == 1 { "" } else { "s" }
        )
    }
}

struct Manifest {
    created: u64,
    app_version: String,
    data: Counts,
    apps: Counts,
    app_sources: u64,
}

impl Manifest {
    fn new(summary: &Summary, app_version: &str) -> Self {
        Self {
            created: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs())
                .unwrap_or(0),
            app_version: app_version.chars().take(200).collect(),
            data: summary.data,
            apps: summary.apps,
            app_sources: summary.app_sources,
        }
    }

    fn to_value(&self) -> Value {
        let mut dictionary = Dictionary::new();
        dictionary.insert("Format".to_owned(), Value::String(FORMAT.to_owned()));
        dictionary.insert("Version".to_owned(), Value::Integer(VERSION.into()));
        dictionary.insert("Created".to_owned(), Value::Integer(self.created.into()));
        dictionary.insert(
            "AppVersion".to_owned(),
            Value::String(self.app_version.clone()),
        );
        for (prefix, counts) in [("Data", self.data), ("App", self.apps)] {
            for (suffix, value) in [
                ("Files", counts.files),
                ("Directories", counts.directories),
                ("Links", counts.links),
                ("Bytes", counts.bytes),
            ] {
                dictionary.insert(format!("{prefix}{suffix}"), Value::Integer(value.into()));
            }
        }
        dictionary.insert(
            "AppSources".to_owned(),
            Value::Integer(self.app_sources.into()),
        );
        Value::Dictionary(dictionary)
    }

    fn from_bytes(bytes: &[u8]) -> io::Result<Self> {
        let value = Value::from_reader(Cursor::new(bytes))
            .map_err(|error| invalid(format!("The backup manifest is unreadable: {error}")))?;
        let dictionary = value
            .as_dictionary()
            .ok_or_else(|| invalid("The backup manifest is not a dictionary"))?;
        if dictionary.get("Format").and_then(Value::as_string) != Some(FORMAT) {
            return Err(invalid(
                "This is not a PortQuarry backup: its manifest has a different format",
            ));
        }
        let version = integer(dictionary, "Version")?;
        if version > VERSION {
            return Err(invalid(
                "This backup was made by a newer PortQuarry. Update PortQuarry to import it",
            ));
        }
        if version != VERSION {
            return Err(invalid("This backup format version is not supported"));
        }
        let counts = |prefix: &str| -> io::Result<Counts> {
            let counts = Counts {
                files: integer(dictionary, &format!("{prefix}Files"))?,
                directories: integer(dictionary, &format!("{prefix}Directories"))?,
                links: integer(dictionary, &format!("{prefix}Links"))?,
                bytes: integer(dictionary, &format!("{prefix}Bytes"))?,
            };
            counts.valid()?;
            Ok(counts)
        };
        let manifest = Self {
            created: integer(dictionary, "Created")?,
            app_version: dictionary
                .get("AppVersion")
                .and_then(Value::as_string)
                .unwrap_or_default()
                .to_owned(),
            data: counts("Data")?,
            apps: counts("App")?,
            app_sources: integer(dictionary, "AppSources")?,
        };
        if manifest.data.bytes + manifest.apps.bytes > MAX_BYTES {
            return Err(invalid("The backup is too large"));
        }
        Ok(manifest)
    }
}

fn integer(dictionary: &Dictionary, key: &str) -> io::Result<u64> {
    dictionary
        .get(key)
        .and_then(Value::as_unsigned_integer)
        .ok_or_else(|| invalid(format!("The backup manifest is missing {key}")))
}

fn now() -> SystemTime {
    SystemTime::now()
}

fn modified(metadata: &Metadata) -> SystemTime {
    metadata.modified().unwrap_or(UNIX_EPOCH)
}

/// Exports every guest record and imported app archive. The caller has already stopped the
/// guest. Writes beside `output` first and renames the finished backup into place, so an error
/// never leaves a partial file where a complete backup used to be.
pub(crate) fn export(
    volume: &Path,
    documents: &Path,
    output: &Path,
    app_version: &str,
) -> io::Result<String> {
    let volume = volume.canonicalize().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            io::Error::other("There are no guest records to export yet")
        } else {
            error
        }
    })?;
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    if parent.starts_with(&volume) {
        return Err(io::Error::other(
            "The backup cannot be saved inside the guest data volume",
        ));
    }
    if let Ok(documents) = documents.canonicalize() {
        if parent.starts_with(&documents) {
            return Err(io::Error::other(
                "The backup cannot be saved inside Documents",
            ));
        }
    }
    let staged = tempfile::Builder::new()
        .prefix(".portquarry-backup-")
        .tempfile_in(&parent)?;
    let mut summary = None;
    with_unmounted_data_volume(&volume, |volume| {
        let result = write_archive(volume, documents, staged.reopen()?, app_version)?;
        staged.as_file().sync_all()?;
        summary = Some(result);
        Ok(())
    })?;
    staged.persist(output).map_err(|error| error.error)?;
    Ok(summary
        .expect("a successful export describes itself")
        .describe())
}

fn write_archive(
    volume: &Path,
    documents: &Path,
    file: File,
    app_version: &str,
) -> io::Result<Summary> {
    let mut zip = ZipWriter::new(file);
    let mut summary = Summary::default();
    add_item(
        &mut zip,
        volume,
        DATA,
        Path::new(""),
        &mut summary.data,
        true,
    )?;
    summary.apps.directory()?;
    zip.add_directory(APPS, item_options(&fs::metadata(volume)?, 0o755, false))
        .map_err(zip_error)?;
    for source in app_sources(documents)? {
        summary.app_sources += 1;
        add_item(
            &mut zip,
            &source.absolute,
            APPS,
            &source.relative,
            &mut summary.apps,
            false,
        )?;
    }
    let manifest = Manifest::new(&summary, app_version);
    let mut bytes = Vec::new();
    manifest
        .to_value()
        .to_writer_binary(&mut bytes)
        .map_err(io::Error::other)?;
    if bytes.len() as u64 > MAX_MANIFEST {
        return Err(invalid("The backup manifest would be too large"));
    }
    let options = SimpleFileOptions::default()
        .last_modified_time(zip_time(now()))
        .unix_permissions(0o644);
    zip.start_file(MANIFEST, options).map_err(zip_error)?;
    zip.write_all(&bytes)?;
    zip.finish().map_err(zip_error)?;
    Ok(summary)
}

fn item_options(metadata: &Metadata, mode: u32, large: bool) -> SimpleFileOptions {
    SimpleFileOptions::default()
        .last_modified_time(zip_time(modified(metadata)))
        .unix_permissions(mode)
        .large_file(large)
}

/// Adds one item and, for a folder, everything under it. `relative` is relative to the
/// archive section root. Links that would leave their volume are skipped: the guest could
/// not use them and restoring them on another host would be unsafe.
fn add_item<W: Write + Seek>(
    zip: &mut ZipWriter<W>,
    source: &Path,
    section: &str,
    relative: &Path,
    counts: &mut Counts,
    guest_var_root: bool,
) -> io::Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    let kind = metadata.file_type();
    if kind.is_symlink() {
        let target = fs::read_link(source)?;
        let Some(target) = target.to_str() else {
            return Err(invalid(format!(
                "A link name is not valid UTF-8: {}",
                target.display()
            )));
        };
        let Some(portable) = portable_link_target(relative, target, guest_var_root) else {
            return Ok(());
        };
        let name = archive_name(section, relative)?;
        let options = item_options(&metadata, metadata.permissions().mode() & 0o777, false);
        zip.add_symlink(name, portable, options)
            .map_err(zip_error)?;
        counts.link()?;
        return Ok(());
    }
    if kind.is_dir() {
        let name = archive_name(section, relative)?;
        let options = item_options(&metadata, metadata.permissions().mode() & 0o777, false);
        zip.add_directory(name, options).map_err(zip_error)?;
        counts.directory()?;
        let mut entries = fs::read_dir(source)?.collect::<io::Result<Vec<_>>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let name = entry.file_name();
            let Some(text) = name.to_str() else {
                return Err(invalid(format!(
                    "A file name is not valid UTF-8: {}",
                    entry.path().display()
                )));
            };
            if text.contains('\\') {
                return Err(invalid(format!(
                    "A file name contains a backslash: {}",
                    entry.path().display()
                )));
            }
            add_item(
                zip,
                &entry.path(),
                section,
                &relative.join(text),
                counts,
                guest_var_root,
            )?;
        }
        return Ok(());
    }
    if kind.is_file() {
        let name = archive_name(section, relative)?;
        let compression = file_compression(source, metadata.len());
        let mut options = item_options(
            &metadata,
            metadata.permissions().mode() & 0o777,
            metadata.len() >= 0xFFFF_FFFF,
        )
        .compression_method(compression);
        if compression == CompressionMethod::Deflated {
            // Fast compression: a migration should finish on a phone, not squeeze out the
            // last few percent at the cost of minutes.
            options = options.compression_level(Some(1));
        }
        zip.start_file(name, options).map_err(zip_error)?;
        let mut input = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(source)?;
        let copied = io::copy(&mut input, &mut *zip)?;
        if copied != metadata.len() {
            return Err(io::Error::other(format!(
                "{} changed while the backup was being made",
                source.display()
            )));
        }
        counts.file(metadata.len())?;
        return Ok(());
    }
    // Sockets, FIFOs and device nodes are not records and cannot be stored in a ZIP.
    Ok(())
}

fn file_compression(path: &Path, size: u64) -> CompressionMethod {
    if size < 64 || size > 512 * 1024 * 1024 {
        return CompressionMethod::Stored;
    }
    let already_compressed = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "jpg"
                    | "jpeg"
                    | "png"
                    | "gif"
                    | "webp"
                    | "heic"
                    | "heif"
                    | "mp3"
                    | "aac"
                    | "m4a"
                    | "mp4"
                    | "mov"
                    | "m4v"
                    | "ipa"
                    | "zip"
                    | "gz"
                    | "bz2"
                    | "xz"
                    | "7z"
                    | "rar"
                    | "pdf"
            )
        });
    if already_compressed {
        CompressionMethod::Stored
    } else {
        CompressionMethod::Deflated
    }
}

struct AppSource {
    absolute: PathBuf,
    relative: PathBuf,
}

/// The imported apps that the host manages: archives or bundles directly in Documents and
/// under Documents/Apps. Hidden copies and links are not removable app sources.
fn app_sources(documents: &Path) -> io::Result<Vec<AppSource>> {
    let mut sources = Vec::new();
    match fs::symlink_metadata(documents) {
        Ok(metadata) if metadata.is_dir() => (),
        Ok(_) => return Err(io::Error::other("Documents is not a folder")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(sources),
        Err(error) => return Err(error),
    }
    fn scan(directory: &Path, prefix: &Path, sources: &mut Vec<AppSource>) -> io::Result<()> {
        let mut entries = fs::read_dir(directory)?.collect::<io::Result<Vec<_>>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !is_app_name(&name) {
                continue;
            }
            let metadata = fs::symlink_metadata(entry.path())?;
            if metadata.file_type().is_symlink() || !(metadata.is_file() || metadata.is_dir()) {
                continue;
            }
            sources.push(AppSource {
                absolute: entry.path(),
                relative: prefix.join(&name),
            });
        }
        Ok(())
    }
    scan(documents, Path::new(""), &mut sources)?;
    let apps = documents.join("Apps");
    match fs::symlink_metadata(&apps) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            scan(&apps, Path::new("Apps"), &mut sources)?;
        }
        Ok(_) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    sources.sort_by(|a, b| a.relative.cmp(&b.relative));
    Ok(sources)
}

fn is_app_name(name: &str) -> bool {
    if name.starts_with('.') {
        return false;
    }
    name.rsplit_once('.').is_some_and(|(_, extension)| {
        extension.eq_ignore_ascii_case("ipa") || extension.eq_ignore_ascii_case("app")
    })
}

/// Only paths a backup can have created may be written under Documents. Everything else
/// (backups, diagnostics, logs and other files) is left alone by an import.
fn valid_app_relative(relative: &Path) -> bool {
    let parts: Vec<&str> = relative
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })
        .collect();
    let Some(first) = parts.first().copied() else {
        return false;
    };
    if first == "Apps" {
        let Some(second) = parts.get(1).copied() else {
            return false;
        };
        if !is_app_name(second) {
            return false;
        }
        if second.to_ascii_lowercase().ends_with(".ipa") && parts.len() > 2 {
            return false;
        }
        true
    } else {
        if !is_app_name(first) {
            return false;
        }
        if first.to_ascii_lowercase().ends_with(".ipa") && parts.len() > 1 {
            return false;
        }
        true
    }
}

fn archive_name(section: &str, relative: &Path) -> io::Result<String> {
    let mut name = section.to_owned();
    for part in relative.components() {
        let Component::Normal(part) = part else {
            return Err(invalid("The archive contains an unsafe path"));
        };
        let part = part
            .to_str()
            .ok_or_else(|| invalid("A file name is not valid UTF-8"))?;
        if part.is_empty() || part.contains('\\') {
            return Err(invalid("A file name is not valid for a backup"));
        }
        name.push('/');
        name.push_str(part);
    }
    Ok(name)
}

/// Normalizes a relative path inside `data/` or `apps/`. Names are kept as text in the ZIP;
/// anything that a path parser could treat differently (absolute paths, `..`, backslashes,
/// empty components) is refused.
fn validate_relative(text: &str) -> io::Result<PathBuf> {
    if text.is_empty() || text.contains('\\') || text.starts_with('/') {
        return Err(invalid("The backup contains an unsafe path"));
    }
    let mut result = PathBuf::new();
    for part in Path::new(text).components() {
        match part {
            Component::Normal(name) => {
                let Some(name) = name.to_str() else {
                    return Err(invalid("The backup contains a path that is not UTF-8"));
                };
                if name.is_empty() || name == "." || name == ".." || name.contains('\\') {
                    return Err(invalid("The backup contains an unsafe path"));
                }
                result.push(name);
            }
            _ => return Err(invalid("The backup contains an unsafe path")),
        }
    }
    if result.as_os_str().is_empty() {
        return Err(invalid("The backup contains an empty path"));
    }
    Ok(result)
}

/// Returns a relative target for a link inside a section, or `None` when it points outside.
/// Data-volume links may use the guest's absolute `/private/var` spelling; those are rewritten
/// so the restored volume works under a different host path.
fn portable_link_target(relative: &Path, target: &str, guest_var_root: bool) -> Option<String> {
    let mut parent = Vec::new();
    for part in relative.parent()?.components() {
        match part {
            Component::Normal(name) => parent.push(name.to_str()?.to_owned()),
            _ => return None,
        }
    }
    let target_path = Path::new(target);
    let mut resolved = if target_path.is_absolute() {
        if !guest_var_root {
            return None;
        }
        let rest = target_path
            .strip_prefix("/private/var")
            .or_else(|_| target_path.strip_prefix("/var"))
            .ok()?;
        let mut resolved = Vec::new();
        apply_components(&mut resolved, rest)?;
        resolved
    } else {
        let mut resolved = parent.clone();
        apply_components(&mut resolved, target_path)?;
        resolved
    };
    let common = parent
        .iter()
        .zip(resolved.iter())
        .take_while(|(left, right)| left == right)
        .count();
    let mut parts = Vec::new();
    for _ in common..parent.len() {
        parts.push("..".to_owned());
    }
    for part in resolved.drain(common..) {
        parts.push(part);
    }
    if parts.is_empty() {
        parts.push(".".to_owned());
    }
    Some(parts.join("/"))
}

fn apply_components(stack: &mut Vec<String>, path: &Path) -> Option<()> {
    for part in path.components() {
        match part {
            Component::Normal(name) => {
                let name = name.to_str()?;
                if name.contains('\\') {
                    return None;
                }
                stack.push(name.to_owned());
            }
            Component::ParentDir => {
                stack.pop()?;
            }
            Component::CurDir => (),
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(())
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn zip_time(time: SystemTime) -> DateTime {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs().min(i64::MAX as u64) as i64)
        .unwrap_or(0);
    let days = seconds.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    if !(1980..=2107).contains(&year) {
        return DateTime::default();
    }
    let rest = seconds.rem_euclid(86_400);
    DateTime::from_date_and_time(
        year as u16,
        month as u8,
        day as u8,
        (rest / 3600) as u8,
        ((rest % 3600) / 60) as u8,
        (rest % 60) as u8,
    )
    .unwrap_or_default()
}

fn zip_seconds(time: DateTime) -> i64 {
    let days = days_from_civil(time.year() as i64, time.month() as u32, time.day() as u32);
    days * 86_400
        + i64::from(time.hour()) * 3600
        + i64::from(time.minute()) * 60
        + i64::from(time.second())
}

/// The inverse of Howard Hinnant's `days_from_civil`, for a day count since 1970-01-01.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let month_prime = i64::from(if month > 2 { month - 3 } else { month + 9 });
    let day_of_year = (153 * month_prime + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn set_mtime(path: &Path, seconds: i64) -> io::Result<()> {
    let time = if seconds >= 0 {
        UNIX_EPOCH + Duration::from_secs(seconds as u64)
    } else {
        UNIX_EPOCH
            .checked_sub(Duration::from_secs(seconds.unsigned_abs()))
            .unwrap_or(UNIX_EPOCH)
    };
    File::options().write(true).open(path)?.set_modified(time)
}

/// Restores a backup over the guest volume and the imported app archives. The guest must be
/// stopped by the caller; the volume lock is taken here too. Nothing is replaced until the
/// complete archive has been extracted and checked against its manifest.
pub(crate) fn import(volume: &Path, documents: &Path, archive: &Path) -> io::Result<String> {
    let parent = volume
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let exists = match volume.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => true,
        Ok(_) => return Err(io::Error::other("The guest data path is not a folder")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    let archive = archive.to_owned();
    if exists {
        with_unmounted_data_volume(volume, |volume| import_locked(volume, documents, &archive))
    } else {
        let parent = parent.canonicalize()?;
        let name = volume
            .file_name()
            .ok_or_else(|| io::Error::other("The guest data path has no name"))?;
        import_locked(&parent.join(name), documents, &archive)
    }
}

fn import_locked(volume: &Path, documents: &Path, archive_path: &Path) -> io::Result<String> {
    let file = File::open(archive_path)
        .map_err(|error| io::Error::other(format!("Cannot open the backup: {error}")))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|error| invalid(format!("This is not a readable PortQuarry backup: {error}")))?;
    let manifest = read_manifest(&mut archive)?;
    if archive.len() as u64 > MAX_ENTRIES + 1 {
        return Err(invalid("The backup has too many entries"));
    }
    let parent = volume
        .parent()
        .ok_or_else(|| io::Error::other("The guest data path has no parent"))?;
    let staging = tempfile::Builder::new()
        .prefix(".portquarry-restore-")
        .tempdir_in(parent)?;
    extract_archive(&mut archive, staging.path(), &manifest)?;
    publish(volume, documents, &staging)?;
    let summary = Summary {
        data: manifest.data,
        apps: manifest.apps,
        app_sources: manifest.app_sources,
    };
    Ok(summary.describe())
}

fn read_manifest<R: Read + Seek>(archive: &mut ZipArchive<R>) -> io::Result<Manifest> {
    let mut entry = archive
        .by_name(MANIFEST)
        .map_err(|_| invalid("This is not a PortQuarry backup: manifest.plist is missing"))?;
    if entry.size() > MAX_MANIFEST {
        return Err(invalid("The backup manifest is too large"));
    }
    let mut bytes = Vec::new();
    (&mut entry)
        .take(MAX_MANIFEST + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| invalid(format!("The backup manifest is unreadable: {error}")))?;
    if bytes.len() as u64 > MAX_MANIFEST {
        return Err(invalid("The backup manifest is too large"));
    }
    Manifest::from_bytes(&bytes)
}

fn extract_archive<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    staging: &Path,
    manifest: &Manifest,
) -> io::Result<()> {
    let mut data = Counts::default();
    let mut apps = Counts::default();
    let mut seen = HashSet::new();
    let mut links: Vec<(PathBuf, String)> = Vec::new();
    let mut manifests = 0u64;
    fs::create_dir_all(staging.join(DATA))?;
    fs::create_dir_all(staging.join(APPS))?;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| invalid(format!("The backup is damaged: {error}")))?;
        let name = entry
            .name()
            .map_err(|error| invalid(format!("The backup has an invalid file name: {error}")))?
            .into_owned();
        if name == MANIFEST {
            manifests += 1;
            if manifests > 1 {
                return Err(invalid("The backup contains more than one manifest"));
            }
            continue;
        }
        let (section, rest) = if let Some(rest) = name.strip_prefix("data/") {
            (DATA, rest)
        } else if let Some(rest) = name.strip_prefix("apps/") {
            (APPS, rest)
        } else {
            return Err(invalid(format!(
                "The backup contains an unexpected entry: {name}"
            )));
        };
        let directory = entry.is_dir();
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        if rest.is_empty() {
            if !directory {
                return Err(invalid("The backup contains an invalid entry"));
            }
            fs::create_dir_all(staging.join(section))?;
            let counts = if section == DATA {
                &mut data
            } else {
                &mut apps
            };
            counts.directory()?;
            continue;
        }
        if rest.ends_with('/') || rest.contains("//") {
            return Err(invalid(format!(
                "The backup contains an unsafe path: {name}"
            )));
        }
        let relative = validate_relative(rest)?;
        if section == APPS && !valid_app_relative(&relative) {
            return Err(invalid(format!(
                "The backup contains an unexpected app entry: {name}"
            )));
        }
        if !seen.insert(format!("{section}/{}", relative.display())) {
            return Err(invalid(format!(
                "The backup contains the same entry twice: {name}"
            )));
        }
        let expected = if section == DATA {
            &manifest.data
        } else {
            &manifest.apps
        };
        let destination = staging.join(section).join(&relative);
        let counts = if section == DATA {
            &mut data
        } else {
            &mut apps
        };
        if directory {
            fs::create_dir_all(&destination)?;
            counts.directory()?;
            counts.within(expected)?;
        } else if entry.is_symlink() {
            let mut target = Vec::new();
            (&mut entry)
                .take(MAX_LINK + 1)
                .read_to_end(&mut target)
                .map_err(|error| invalid(format!("The backup is damaged: {error}")))?;
            if target.len() as u64 > MAX_LINK {
                return Err(invalid("The backup contains an invalid link"));
            }
            let target = String::from_utf8(target)
                .map_err(|_| invalid("The backup contains an invalid link"))?;
            let Some(portable) = portable_link_target(&relative, &target, section == DATA) else {
                return Err(invalid(format!(
                    "The backup contains a link that leaves its volume: {name}"
                )));
            };
            counts.link()?;
            counts.within(expected)?;
            links.push((destination, portable));
        } else if entry.is_file() {
            if let Some(mode) = entry.unix_mode() {
                let kind = mode & 0o170000;
                if kind != 0 && kind != 0o100000 {
                    return Err(invalid(format!(
                        "The backup contains an unsupported file type: {name}"
                    )));
                }
            }
            let size = entry.size();
            counts.file(size)?;
            counts.within(expected)?;
            if let Some(directory) = destination.parent() {
                fs::create_dir_all(directory)?;
            }
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&destination)?;
            let copied = io::copy(&mut entry, &mut output).map_err(|error| {
                invalid(format!("The backup is damaged or was cut short: {error}"))
            })?;
            drop(output);
            if copied != size {
                return Err(invalid(format!(
                    "The backup is damaged or was cut short: {name}"
                )));
            }
            if let Some(mode) = entry.unix_mode() {
                fs::set_permissions(
                    &destination,
                    fs::Permissions::from_mode((mode & 0o777) | 0o600),
                )?;
            }
            if let Some(time) = entry.last_modified() {
                let _ = set_mtime(&destination, zip_seconds(time));
            }
        } else {
            return Err(invalid(format!(
                "The backup contains an unsupported entry: {name}"
            )));
        }
    }
    if manifests != 1 {
        return Err(invalid(
            "This is not a PortQuarry backup: manifest.plist is missing",
        ));
    }
    if data != manifest.data || apps != manifest.apps {
        return Err(invalid(
            "The backup is incomplete or damaged: its contents do not match its manifest",
        ));
    }
    let root = staging.canonicalize()?;
    for (destination, target) in links {
        let parent = destination
            .parent()
            .ok_or_else(|| invalid("The backup contains an invalid link"))?;
        let canonical = parent
            .canonicalize()
            .map_err(|_| invalid("The backup contains a link in a folder that does not exist"))?;
        if canonical != parent || !canonical.starts_with(&root) {
            return Err(invalid("The backup contains an unsafe link"));
        }
        symlink(&target, &destination)
            .map_err(|error| io::Error::other(format!("Could not restore a link: {error}")))?;
    }
    if !staging.join(DATA).join("mobile").is_dir() {
        return Err(invalid(
            "The backup does not contain an iOS 6 guest data volume",
        ));
    }
    Ok(())
}

struct AppRestoreError {
    error: io::Error,
    rollback_failed: bool,
}

/// Replaces the removable app archives in Documents with the staged ones. Any failure moves
/// every entry it touched back before the caller also restores the data volume.
fn replace_apps(
    documents: &Path,
    staged: &Path,
    backup_root: &Path,
) -> Result<(), AppRestoreError> {
    let mut moves: Vec<(PathBuf, PathBuf)> = Vec::new();
    let result = (|| -> io::Result<()> {
        fs::create_dir_all(documents)?;
        let apps = documents.join("Apps");
        if apps
            .symlink_metadata()
            .is_ok_and(|metadata| !metadata.is_dir())
        {
            return Err(io::Error::other("Documents/Apps is not a folder"));
        }
        fs::create_dir_all(&apps)?;
        let old_top = backup_root.join("apps-top");
        let old_apps = backup_root.join("apps-in-Apps");
        fs::create_dir(&old_top)?;
        fs::create_dir(&old_apps)?;
        let mut entries = fs::read_dir(documents)?.collect::<io::Result<Vec<_>>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name == "Apps" || !is_app_name(&name) {
                continue;
            }
            let from = entry.path();
            let to = old_top.join(&name);
            fs::rename(&from, &to)?;
            moves.push((from, to));
        }
        let mut entries = fs::read_dir(&apps)?.collect::<io::Result<Vec<_>>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let from = entry.path();
            let to = old_apps.join(entry.file_name());
            fs::rename(&from, &to)?;
            moves.push((from, to));
        }
        let mut entries = fs::read_dir(staged)?.collect::<io::Result<Vec<_>>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let name = entry.file_name();
            let from = entry.path();
            if name.to_str() == Some("Apps") {
                if !from.is_dir() {
                    return Err(invalid("The backup's Apps entry is not a folder"));
                }
                let mut children = fs::read_dir(&from)?.collect::<io::Result<Vec<_>>>()?;
                children.sort_by_key(|child| child.file_name());
                for child in children {
                    let to = apps.join(child.file_name());
                    fs::rename(child.path(), &to)?;
                    moves.push((child.path(), to));
                }
            } else {
                let to = documents.join(&name);
                if to.symlink_metadata().is_ok() {
                    return Err(io::Error::other(format!(
                        "Cannot restore {}: that name is already used in Documents",
                        to.display()
                    )));
                }
                fs::rename(&from, &to)?;
                moves.push((from, to));
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        let mut rollback_failed = false;
        for (from, to) in moves.iter().rev() {
            if fs::rename(to, from).is_err() {
                rollback_failed = true;
            }
        }
        return Err(AppRestoreError {
            error,
            rollback_failed,
        });
    }
    Ok(())
}

/// Puts the extracted volume and apps in place. The old volume stays in `backup` until both
/// have succeeded, and is moved back if either fails.
fn publish(volume: &Path, documents: &Path, staging: &TempDir) -> io::Result<()> {
    let parent = volume
        .parent()
        .ok_or_else(|| io::Error::other("The guest data path has no parent"))?;
    let backup = tempfile::Builder::new()
        .prefix(".portquarry-previous-")
        .tempdir_in(parent)?;
    let old_volume = backup.path().join("volume");
    let has_volume = volume.symlink_metadata().is_ok();
    let staged_data = staging.path().join(DATA);
    if has_volume {
        fs::rename(volume, &old_volume)?;
    }
    if let Err(error) = fs::rename(&staged_data, volume) {
        if has_volume {
            if let Err(restore) = fs::rename(&old_volume, volume) {
                let kept = backup.keep();
                return Err(io::Error::other(format!(
                    "{error}; the previous records could not be moved back ({restore}) and are kept in {}",
                    kept.display()
                )));
            }
        }
        return Err(error);
    }
    if let Err(failure) = replace_apps(documents, &staging.path().join(APPS), backup.path()) {
        let new_volume_moved_back = fs::rename(volume, &staged_data).is_ok();
        let old_volume_restored = !has_volume || fs::rename(&old_volume, volume).is_ok();
        if !new_volume_moved_back || !old_volume_restored || failure.rollback_failed {
            let kept = backup.keep();
            return Err(io::Error::other(format!(
                "{}; the previous records could not be fully restored and are kept in {}",
                failure.error,
                kept.display()
            )));
        }
        return Err(failure.error);
    }
    // `backup` removes the old volume and app archives here, only after complete success.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Fixture {
        root: TempDir,
        volume: PathBuf,
        documents: PathBuf,
        output: PathBuf,
    }

    impl Fixture {
        fn new() -> io::Result<Self> {
            let root = tempfile::tempdir()?;
            let volume = root.path().join("ios6-data");
            let documents = root.path().join("Documents");
            let output = root.path().join("backup.pqbackup");
            fs::create_dir_all(volume.join("mobile/Library/Notes"))?;
            fs::create_dir_all(volume.join("mobile/Applications/com.example.game/Documents"))?;
            fs::create_dir_all(volume.join("mobile/Media/DCIM"))?;
            fs::create_dir_all(volume.join("mobile/Empty"))?;
            fs::create_dir_all(volume.join("mobile/Library/Preferences"))?;
            fs::write(volume.join("mobile/Library/Notes/notes.sqlite"), b"notes")?;
            fs::write(
                volume.join("mobile/Applications/com.example.game/Documents/save"),
                b"one",
            )?;
            fs::write(volume.join("mobile/Media/DCIM/photo.jpg"), b"jpeg")?;
            symlink(
                "Library/Notes/notes.sqlite",
                volume.join("mobile/notes-link"),
            )?;
            fs::create_dir_all(documents.join("Apps"))?;
            fs::write(documents.join("Apps/Game.ipa"), b"game archive")?;
            fs::create_dir_all(documents.join("Tool.app"))?;
            fs::write(documents.join("Tool.app/Info.plist"), b"tool")?;
            fs::write(documents.join("NotAnApp.txt"), b"leave me")?;
            Ok(Self {
                root,
                volume,
                documents,
                output,
            })
        }

        fn export(&self) -> io::Result<String> {
            export(&self.volume, &self.documents, &self.output, "test")
        }

        fn import(&self) -> io::Result<String> {
            import(&self.volume, &self.documents, &self.output)
        }
    }

    #[test]
    fn exports_and_imports_every_record_and_app() -> io::Result<()> {
        let fixture = Fixture::new()?;
        let summary = fixture.export()?;
        assert!(summary.contains("2 imported apps"), "{summary}");
        assert!(fixture.output.is_file());

        let save = fixture
            .volume
            .join("mobile/Applications/com.example.game/Documents/save");
        fs::write(&save, b"newer")?;
        fs::write(fixture.volume.join("mobile/Library/Notes/extra"), b"extra")?;
        fs::remove_file(fixture.volume.join("mobile/Media/DCIM/photo.jpg"))?;
        fs::remove_file(fixture.documents.join("Apps/Game.ipa"))?;
        fs::write(fixture.documents.join("Apps/Extra.ipa"), b"extra")?;

        let summary = fixture.import()?;
        assert!(summary.contains("2 imported apps"), "{summary}");
        assert_eq!(fs::read(&save)?, b"one");
        assert_eq!(
            fs::read(fixture.volume.join("mobile/Media/DCIM/photo.jpg"))?,
            b"jpeg"
        );
        assert!(!fixture.volume.join("mobile/Library/Notes/extra").exists());
        assert!(fixture.volume.join("mobile/Empty").is_dir());
        assert_eq!(
            fs::read_link(fixture.volume.join("mobile/notes-link"))?,
            PathBuf::from("Library/Notes/notes.sqlite")
        );
        assert_eq!(
            fs::read(fixture.documents.join("Apps/Game.ipa"))?,
            b"game archive"
        );
        assert!(!fixture.documents.join("Apps/Extra.ipa").exists());
        assert_eq!(
            fs::read(fixture.documents.join("Tool.app/Info.plist"))?,
            b"tool"
        );
        assert_eq!(
            fs::read(fixture.documents.join("NotAnApp.txt"))?,
            b"leave me"
        );
        Ok(())
    }

    #[test]
    fn imports_into_a_fresh_install_without_waiting_for_a_first_launch() -> io::Result<()> {
        let fixture = Fixture::new()?;
        fixture.export()?;
        let fresh = tempfile::tempdir()?;
        let volume = fresh.path().join("ios6-data");
        let documents = fresh.path().join("Documents");
        import(&volume, &documents, &fixture.output)?;
        assert_eq!(
            fs::read(volume.join("mobile/Library/Notes/notes.sqlite"))?,
            b"notes"
        );
        assert_eq!(fs::read(documents.join("Apps/Game.ipa"))?, b"game archive");
        Ok(())
    }

    #[test]
    fn a_damaged_backup_leaves_the_current_records_alone() -> io::Result<()> {
        let fixture = Fixture::new()?;
        fixture.export()?;
        let backup = fs::read(&fixture.output)?;
        let truncated = fixture.root.path().join("truncated.pqbackup");
        fs::write(&truncated, &backup[..backup.len() / 2])?;
        fs::write(
            fixture
                .volume
                .join("mobile/Applications/com.example.game/Documents/save"),
            b"keep this",
        )?;
        let result = import(&fixture.volume, &fixture.documents, &truncated);
        assert!(result.is_err());
        assert_eq!(
            fs::read(
                fixture
                    .volume
                    .join("mobile/Applications/com.example.game/Documents/save")
            )?,
            b"keep this"
        );
        assert_eq!(
            fs::read(fixture.documents.join("Apps/Game.ipa"))?,
            b"game archive"
        );
        assert!(!fixture.root.path().join("ios6-data.lock").exists());
        Ok(())
    }

    #[test]
    fn rejects_paths_and_links_that_leave_the_volume() -> io::Result<()> {
        assert!(validate_relative("../outside").is_err());
        assert!(validate_relative("/etc/passwd").is_err());
        assert!(validate_relative("a\\b").is_err());
        assert!(validate_relative("").is_err());
        assert!(validate_relative("a/./b").is_ok());
        let link = Path::new("mobile/Library/Preferences/com.apple.test.plist");
        assert_eq!(
            portable_link_target(
                link,
                "../../../Library/Preferences/.GlobalPreferences.plist",
                true
            ),
            Some("../../../Library/Preferences/.GlobalPreferences.plist".to_owned())
        );
        // A container preference points up four levels to the device-wide preferences.
        assert_eq!(
            portable_link_target(
                Path::new("mobile/Applications/com.example.game/Library/Preferences/.GlobalPreferences.plist"),
                "../../../../Library/Preferences/.GlobalPreferences.plist",
                true
            ),
            Some("../../../../Library/Preferences/.GlobalPreferences.plist".to_owned())
        );
        assert_eq!(
            portable_link_target(
                Path::new("mobile/Library/Preferences/x.plist"),
                "/private/var/root/Library/Preferences/x.plist",
                true
            ),
            Some("../../../root/Library/Preferences/x.plist".to_owned())
        );
        assert_eq!(
            portable_link_target(link, "../../../../../../../../outside", true),
            None
        );
        assert_eq!(portable_link_target(link, "/System/Library/x", true), None);
        assert_eq!(
            portable_link_target(Path::new("Tool.app/x"), "/private/var/x", false),
            None
        );
        assert!(valid_app_relative(Path::new("Apps/Game.ipa")));
        assert!(valid_app_relative(Path::new("Apps/Game.app/Info.plist")));
        assert!(valid_app_relative(Path::new("Tool.app/Info.plist")));
        assert!(!valid_app_relative(Path::new("App Data/Game/file")));
        assert!(!valid_app_relative(Path::new("Apps/Game.ipa/extra")));
        assert!(!valid_app_relative(Path::new("Other.txt")));
        Ok(())
    }

    #[test]
    fn keeps_empty_folders_and_file_times() -> io::Result<()> {
        let fixture = Fixture::new()?;
        let notes = fixture.volume.join("mobile/Library/Notes/notes.sqlite");
        set_mtime(&notes, 1_600_000_000)?;
        fixture.export()?;
        fs::remove_dir(fixture.volume.join("mobile/Empty"))?;
        fs::remove_file(&notes)?;
        fixture.import()?;
        assert!(fixture.volume.join("mobile/Empty").is_dir());
        let seconds = fs::metadata(&notes)?
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs() as i64)
            .unwrap_or(0);
        assert!((seconds - 1_600_000_000).abs() <= 2, "{seconds}");
        Ok(())
    }

    #[test]
    fn replacing_apps_that_conflict_restores_every_directory() -> io::Result<()> {
        let fixture = Fixture::new()?;
        fixture.export()?;
        // An Apps file makes publishing the staged apps fail after the new volume is in place.
        // The old volume and everything else must come back.
        let apps = fixture.documents.join("Apps");
        fs::remove_dir_all(&apps)?;
        fs::write(&apps, b"not a folder")?;
        fs::write(
            fixture
                .volume
                .join("mobile/Applications/com.example.game/Documents/save"),
            b"current",
        )?;
        let result = fixture.import();
        assert!(result.is_err());
        assert_eq!(
            fs::read(
                fixture
                    .volume
                    .join("mobile/Applications/com.example.game/Documents/save")
            )?,
            b"current"
        );
        assert_eq!(fs::read(&apps)?, b"not a folder");
        assert_eq!(
            fs::read(fixture.documents.join("Tool.app/Info.plist"))?,
            b"tool"
        );
        Ok(())
    }

    #[test]
    fn a_failed_app_publish_puts_the_earlier_apps_back() -> io::Result<()> {
        let fixture = Fixture::new()?;
        let staged = fixture.root.path().join("staged-apps");
        fs::create_dir_all(staged.join("Apps"))?;
        fs::write(staged.join("Apps/Replacement.ipa"), b"new")?;
        fs::write(staged.join("NotAnApp.txt"), b"conflict")?;
        let backup = fixture.root.path().join("previous-apps");
        fs::create_dir(&backup)?;
        let result = replace_apps(&fixture.documents, &staged, &backup);
        assert!(result.is_err());
        assert_eq!(
            fs::read(fixture.documents.join("Apps/Game.ipa"))?,
            b"game archive"
        );
        assert_eq!(
            fs::read(fixture.documents.join("NotAnApp.txt"))?,
            b"leave me"
        );
        assert_eq!(
            fs::read(fixture.documents.join("Tool.app/Info.plist"))?,
            b"tool"
        );
        assert!(!fixture.documents.join("Apps/Replacement.ipa").exists());
        assert_eq!(fs::read(staged.join("Apps/Replacement.ipa"))?, b"new");
        Ok(())
    }
}
