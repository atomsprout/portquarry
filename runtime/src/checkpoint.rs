use crate::{Firmware, Process};
use sha2::{Digest, Sha256};
use std::io;
use std::path::Path;

pub(crate) const EXECUTABLE: &str = "/usr/libexec/checkpointd";
pub(crate) const SERVICE: &[u8] = b"com.apple.mobilecheckpoint.checkpointd";
pub(crate) const CACHE: &str = "/var/mobile/Library/Caches/Checkpoint.plist";
const SOURCE: &str = "/System/Library/CoreServices/Checkpoint.xml";
const SHA256: &str = "21422c65532601a738a2484da89d62e284ade0a3705b5592ad193fc7459db498";

pub fn prepare_photo_device(firmware: Firmware, trace: bool) -> io::Result<Firmware> {
    let image = firmware.executable(Path::new(EXECUTABLE))?;
    if firmware.commpage != 0xffff1000
        || !crate::hash::matches_hex(&Sha256::digest(image.bytes()), SHA256)
    {
        return Err(io::Error::other(
            "Photos requires checkpointd from the original iPhone3,1 10A403 firmware",
        ));
    }
    let cache = firmware.writable(Path::new(CACHE), true)?;
    let source = firmware.resolve(Path::new(SOURCE))?;
    if cache_ready(&cache) && cache_matches_source(&cache, &source)? {
        return Ok(firmware);
    }
    let mut checkpoint =
        Process::load_from_firmware(firmware, &image, &[EXECUTABLE.as_bytes()], &[])?;
    checkpoint.generate_photo_device_cache(&cache, trace)?;
    let firmware = checkpoint
        .into_firmware()
        .ok_or_else(|| io::Error::other("checkpointd lost its firmware"))?;
    // MobileCheckpoint accepts its cache only when its modification time
    // matches Checkpoint.xml exactly. Preserve the source timestamp even if
    // the guest daemon's timestamp write was lost in the host filesystem.
    std::fs::File::options()
        .write(true)
        .open(&cache)?
        .set_modified(std::fs::metadata(&source)?.modified()?)?;
    Ok(firmware)
}

fn cache_matches_source(cache: &Path, source: &Path) -> io::Result<bool> {
    Ok(std::fs::metadata(cache)?.modified()? == std::fs::metadata(source)?.modified()?)
}

pub(crate) fn cache_ready(path: &Path) -> bool {
    plist::Value::from_file(path)
        .ok()
        .and_then(plist::Value::into_dictionary)
        .and_then(|cache| {
            let photo_videos = cache
                .get("PhotoVideosSupported")
                .and_then(plist::Value::as_boolean)
                .unwrap_or(false);
            // PhotoLibraryServices builds its asset-format table from this list.
            // Without it Settings crashes in __formatInfoForFormat while opening
            // General > About, so an incomplete cache must be generated again.
            let image_specifications = cache
                .get("ImageSpecifications")
                .and_then(plist::Value::as_array)
                .is_some_and(|specifications| !specifications.is_empty());
            Some(photo_videos && image_specifications)
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::{cache_matches_source, cache_ready};
    use std::io;
    use std::path::Path;
    use std::time::{Duration, UNIX_EPOCH};

    fn write_cache(path: &Path, image_specifications: bool) -> io::Result<()> {
        let mut cache = plist::Dictionary::new();
        cache.insert("PhotoVideosSupported".into(), plist::Value::Boolean(true));
        if image_specifications {
            cache.insert(
                "ImageSpecifications".into(),
                plist::Value::Array(vec![plist::Value::Dictionary(plist::Dictionary::new())]),
            );
        }
        plist::Value::Dictionary(cache)
            .to_file_binary(path)
            .map_err(io::Error::other)
    }

    #[test]
    fn cache_requires_photo_format_specifications() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("Checkpoint.plist");

        write_cache(&path, false)?;
        assert!(!cache_ready(&path));

        write_cache(&path, true)?;
        assert!(cache_ready(&path));
        Ok(())
    }

    #[test]
    fn cache_requires_the_source_modification_time() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let cache = dir.path().join("Checkpoint.plist");
        let source = dir.path().join("Checkpoint.xml");
        write_cache(&cache, true)?;
        std::fs::write(&source, b"checkpoint")?;

        let source_time = UNIX_EPOCH + Duration::from_secs(1_346_149_791);
        std::fs::File::options()
            .write(true)
            .open(&source)?
            .set_modified(source_time)?;
        assert!(!cache_matches_source(&cache, &source)?);

        std::fs::File::options()
            .write(true)
            .open(&cache)?
            .set_modified(source_time)?;
        assert!(cache_matches_source(&cache, &source)?);
        Ok(())
    }
}
