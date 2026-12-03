use crate::{Firmware, Process};
use sha2::{Digest, Sha256};
use std::io;
use std::path::Path;

pub(crate) const EXECUTABLE: &str = "/usr/libexec/checkpointd";
pub(crate) const SERVICE: &[u8] = b"com.apple.mobilecheckpoint.checkpointd";
pub(crate) const CACHE: &str = "/var/mobile/Library/Caches/Checkpoint.plist";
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
    if cache_ready(&cache) {
        return Ok(firmware);
    }
    let mut checkpoint =
        Process::load_from_firmware(firmware, &image, &[EXECUTABLE.as_bytes()], &[])?;
    checkpoint.generate_photo_device_cache(&cache, trace)?;
    checkpoint
        .into_firmware()
        .ok_or_else(|| io::Error::other("checkpointd lost its firmware"))
}

pub(crate) fn cache_ready(path: &Path) -> bool {
    plist::Value::from_file(path)
        .ok()
        .and_then(plist::Value::into_dictionary)
        .and_then(|cache| {
            cache
                .get("PhotoVideosSupported")
                .and_then(plist::Value::as_boolean)
        })
        .unwrap_or(false)
}
