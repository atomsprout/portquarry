use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read};
use std::os::unix::fs::symlink;
use std::path::{Component, Path, PathBuf};
use tempfile::TempDir;
use zip::ZipArchive;

const MAX_ENTRIES: usize = 50_000;
const MAX_EXPANDED: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug)]
pub(crate) struct Backup {
    archive: ZipArchive<BufReader<File>>,
    entries: Vec<(usize, PathBuf)>,
    expanded: u64,
}

impl Backup {
    // Keep the archive open only until registration. Home screen startup remounts
    // every IPA, but only a new container needs to decompress the backup.
    pub(crate) fn restore(mut self, home: &Path) -> io::Result<()> {
        for (index, relative) in self.entries {
            let mut entry = self.archive.by_index(index)?;
            extract(&mut entry, &home.join(relative), &mut self.expanded)?;
        }
        Ok(())
    }
}

pub(crate) fn unpack(ipa: &Path, scratch: &Path) -> io::Result<(TempDir, PathBuf, Backup)> {
    unpack_file(File::open(ipa)?, scratch)
}

pub(crate) fn unpack_file(ipa: File, scratch: &Path) -> io::Result<(TempDir, PathBuf, Backup)> {
    let mut archive = ZipArchive::new(BufReader::new(ipa))?;
    if archive.len() > MAX_ENTRIES {
        return Err(invalid("the IPA contains too many entries"));
    }
    let directory = tempfile::Builder::new()
        .prefix("portquarry-app-")
        .tempdir_in(scratch)?;
    let mut bundle: Option<PathBuf> = None;
    let mut expanded = 0u64;
    let mut entries = Vec::new();
    let mut links = Vec::new();
    for index in 0..archive.len() {
        let entry = archive.by_index_data(index)?;
        // enclosed_name normalizes ".." before we can check the top-level directory.
        if entry.name()?.split(['/', '\\']).any(|part| part == "..") {
            return Err(invalid("the IPA contains an unsafe path"));
        }
        let path = entry
            .enclosed_name()
            .ok_or_else(|| invalid("the IPA contains an unsafe path"))?;
        if let Ok(relative) = path.strip_prefix("Container") {
            if !entry.is_symlink() && portquarry_runtime::is_application_backup_path(relative) {
                entries.push((index, relative.to_owned()));
            }
            continue;
        }
        let Some(relative) = path.strip_prefix("Payload").ok() else {
            continue;
        };
        let mut parts = relative.components();
        let Some(Component::Normal(app)) = parts.next() else {
            continue;
        };
        let app = Path::new(app);
        if app.extension().is_none_or(|extension| extension != "app") {
            continue;
        }
        if parts.any(|component| !matches!(component, Component::Normal(_))) {
            return Err(invalid("the IPA bundle contains an unsafe entry"));
        }
        if bundle.as_ref().is_some_and(|previous| previous != app) {
            return Err(invalid(
                "the IPA contains more than one primary application",
            ));
        }
        bundle.get_or_insert_with(|| app.to_owned());
        let mut entry = archive.by_index(index)?;
        let output = directory.path().join(relative);
        if entry.is_symlink() {
            // Older apps link CodeResources to _CodeSignature/CodeResources. Links are made
            // last, and only those that stay inside the bundle; the rest are left out.
            let mut target = String::new();
            entry.by_ref().take(1024).read_to_string(&mut target)?;
            let target = PathBuf::from(target);
            if stays_inside(relative, &target) {
                links.push((target, output));
            }
            continue;
        }
        extract(&mut entry, &output, &mut expanded)?;
    }
    let app = bundle.ok_or_else(|| invalid("the IPA has no application bundle"))?;
    for (target, link) in links {
        fs::create_dir_all(link.parent().unwrap())?;
        if link.symlink_metadata().is_err() {
            symlink(target, link)?;
        }
    }
    let app = directory.path().join(app);
    Ok((
        directory,
        app,
        Backup {
            archive,
            entries,
            expanded,
        },
    ))
}

fn extract(
    entry: &mut zip::read::ZipFile<'_, BufReader<File>>,
    output: &Path,
    expanded: &mut u64,
) -> io::Result<()> {
    if entry.is_dir() {
        fs::create_dir_all(output)?;
    } else {
        *expanded = expanded
            .checked_add(entry.size())
            .filter(|size| *size <= MAX_EXPANDED)
            .ok_or_else(|| invalid("the expanded IPA exceeds the 2 GiB limit"))?;
        fs::create_dir_all(output.parent().unwrap())?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output)?;
        let size = entry.size();
        if io::copy(&mut entry.by_ref().take(size + 1), &mut file)? != size {
            return Err(invalid("an IPA entry has an incorrect size"));
        }
    }
    Ok(())
}

/// Whether a relative link at `link` (APP.app/...) to `target` resolves within APP.app.
fn stays_inside(link: &Path, target: &Path) -> bool {
    // The depth below Payload; the bundle itself is at depth 1.
    let mut depth = link.components().count() - 1;
    for component in target.components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => (),
            Component::ParentDir if depth > 1 => depth -= 1,
            _ => return false,
        }
    }
    depth > 1
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    #[test]
    fn the_session_directory_contains_only_the_selected_app() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let source = scratch.path().join("BuzzBee.ipa");
        let mut archive = ZipWriter::new(File::create(&source)?);
        archive.start_file("Payload/BuzzBee.app/BuzzBee", SimpleFileOptions::default())?;
        archive.write_all(b"game")?;
        archive.start_file("iTunesMetadata.plist", SimpleFileOptions::default())?;
        archive.write_all(b"store metadata")?;
        archive.finish()?;
        let (session, app, _) = unpack(&source, scratch.path())?;
        assert_eq!(fs::read(app.join("BuzzBee"))?, b"game");
        assert!(!session.path().join("iTunesMetadata.plist").exists());
        drop(session);
        assert!(!app.exists());
        Ok(())
    }

    #[test]
    fn links_inside_the_bundle_are_kept_and_others_left_out() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let source = scratch.path().join("Old.ipa");
        let mut archive = ZipWriter::new(File::create(&source)?);
        let options = SimpleFileOptions::default();
        archive.add_symlink(
            "Payload/Old.app/CodeResources",
            "_CodeSignature/CodeResources",
            options,
        )?;
        archive.add_symlink("Payload/Old.app/Escape", "../../outside", options)?;
        archive.add_symlink("Payload/Old.app/Absolute", "/etc/passwd", options)?;
        archive.start_file("Payload/Old.app/_CodeSignature/CodeResources", options)?;
        archive.write_all(b"seal")?;
        archive.finish()?;
        let (_session, app, _) = unpack(&source, scratch.path())?;
        assert_eq!(fs::read(app.join("CodeResources"))?, b"seal");
        assert!(app.join("Escape").symlink_metadata().is_err());
        assert!(app.join("Absolute").symlink_metadata().is_err());
        Ok(())
    }

    #[test]
    fn the_app_archive_cannot_escape_its_bundle() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let source = scratch.path().join("Bad.ipa");
        let mut archive = ZipWriter::new(File::create(&source)?);
        archive.start_file("Payload/Game.app/../outside", SimpleFileOptions::default())?;
        archive.write_all(b"outside")?;
        archive.finish()?;
        assert_eq!(
            unpack(&source, scratch.path()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read_dir(scratch.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn backup_restores_saves_and_offline_resources_without_links_or_tmp() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let source = scratch.path().join("Offline.ipa");
        let mut archive = ZipWriter::new(File::create(&source)?);
        let options = SimpleFileOptions::default();
        for name in [
            "Container/Documents/save.dat",
            "Container/Library/Caches/bl/uc/zh-Hans.bllp",
            "Container/Library/Preferences/game.plist",
            "Container/Library/Preferences/.GlobalPreferences.plist",
            "Container/Library/Preferences/com.apple.PeoplePicker.plist",
            "Container/tmp/stale",
            "Container/other",
            "Payload/Game.app/Game",
        ] {
            archive.start_file(name, options)?;
            archive.write_all(name.as_bytes())?;
        }
        archive.add_symlink("Container/Documents/link", "../../outside", options)?;
        archive.finish()?;
        let (session, _, backup) = unpack(&source, scratch.path())?;
        assert_eq!(fs::read_dir(session.path())?.count(), 1);
        let home = tempfile::tempdir()?;
        backup.restore(home.path())?;
        for file in [
            "Documents/save.dat",
            "Library/Caches/bl/uc/zh-Hans.bllp",
            "Library/Preferences/game.plist",
        ] {
            assert_eq!(
                fs::read_to_string(home.path().join(file))?,
                format!("Container/{file}")
            );
        }
        for file in [
            "Documents/link",
            "Library/Preferences/.GlobalPreferences.plist",
            "Library/Preferences/com.apple.PeoplePicker.plist",
            "tmp",
            "other",
        ] {
            assert!(home.path().join(file).symlink_metadata().is_err());
        }
        Ok(())
    }

    #[test]
    fn container_entries_cannot_traverse_parents() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let source = scratch.path().join("Bad.ipa");
        let mut archive = ZipWriter::new(File::create(&source)?);
        archive.start_file("Payload/Game.app/Game", SimpleFileOptions::default())?;
        archive.start_file(
            "Container/Documents/../../outside",
            SimpleFileOptions::default(),
        )?;
        archive.finish()?;
        assert_eq!(
            unpack(&source, scratch.path()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        Ok(())
    }
}
