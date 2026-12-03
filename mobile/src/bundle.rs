use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read};
use std::path::{Component, Path, PathBuf};
use tempfile::TempDir;
use zip::ZipArchive;

const MAX_ENTRIES: usize = 50_000;
const MAX_EXPANDED: u64 = 512 * 1024 * 1024;

pub(crate) fn unpack(ipa: &Path, scratch: &Path) -> io::Result<(TempDir, PathBuf)> {
    unpack_file(File::open(ipa)?, scratch)
}

pub(crate) fn unpack_file(ipa: File, scratch: &Path) -> io::Result<(TempDir, PathBuf)> {
    let mut archive = ZipArchive::new(BufReader::new(ipa))?;
    if archive.len() > MAX_ENTRIES {
        return Err(invalid("the IPA contains too many entries"));
    }
    let directory = tempfile::Builder::new()
        .prefix("portquarry-app-")
        .tempdir_in(scratch)?;
    let mut bundle: Option<PathBuf> = None;
    let mut expanded = 0u64;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let path = entry
            .enclosed_name()
            .ok_or_else(|| invalid("the IPA contains an unsafe path"))?;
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
        if parts.any(|component| !matches!(component, Component::Normal(_))) || entry.is_symlink() {
            return Err(invalid("the IPA bundle contains an unsafe entry"));
        }
        if bundle.as_ref().is_some_and(|previous| previous != app) {
            return Err(invalid(
                "the IPA contains more than one primary application",
            ));
        }
        bundle.get_or_insert_with(|| app.to_owned());
        let output = directory.path().join(relative);
        if entry.is_dir() {
            fs::create_dir_all(output)?;
        } else {
            expanded = expanded
                .checked_add(entry.size())
                .filter(|size| *size <= MAX_EXPANDED)
                .ok_or_else(|| invalid("the expanded IPA is too large"))?;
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
    }
    let app = bundle.ok_or_else(|| invalid("the IPA has no application bundle"))?;
    let app = directory.path().join(app);
    Ok((directory, app))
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
        let (session, app) = unpack(&source, scratch.path())?;
        assert_eq!(fs::read(app.join("BuzzBee"))?, b"game");
        assert!(!session.path().join("iTunesMetadata.plist").exists());
        drop(session);
        assert!(!app.exists());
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
}
