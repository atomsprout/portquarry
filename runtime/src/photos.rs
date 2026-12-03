use crate::checkpoint::prepare_photo_device;
use crate::mach::ASSETSD;
use crate::{Firmware, Process};
use sha2::{Digest, Sha256};
use std::io;
use std::path::Path;
use std::time::Duration;

const SERVICES: &[&[u8]] = &[
    b"com.apple.PersistentURLTranslator.Gatekeeper",
    b"com.apple.assetsd.changehub",
    b"com.apple.assetsd.keepDaemonAlive",
    b"com.apple.assetsd.messagingServer",
    b"com.apple.assetsd.notificationServer",
];

const PHOTOS: &[u8] = b"/Applications/MobileSlideShow.app/MobileSlideShow";
const PHOTOS_SHA256: &str = "0f8ee34d952491514437b7463a9d3410f065ece26ad954a831fb7dc5fc53db2f";
const SETTINGS: &[u8] = b"/Applications/Preferences.app/Preferences";
const SETTINGS_SHA256: &str = "099154cdbc65d7b7f590400fe451ae5652bb5fd036329351e87d9d0370156e06";

#[derive(Clone, Copy)]
pub(crate) enum Client {
    Photos,
    Camera,
    Settings,
}

pub(crate) fn client(program: &[u8], image: &[u8]) -> Option<Client> {
    let (client, expected) = match program {
        PHOTOS => (Client::Photos, PHOTOS_SHA256),
        b"/Applications/Camera.app/Camera" => (
            Client::Camera,
            "8c006a0c5fa70f72c1a50776a322115ed763c1fb7b0f0af38ef14cc767f45e8d",
        ),
        SETTINGS => (Client::Settings, SETTINGS_SHA256),
        _ => return None,
    };
    crate::hash::matches_hex(&Sha256::digest(image), expected).then_some(client)
}

pub fn start_photo_daemon(firmware: Firmware, trace: bool) -> io::Result<Process> {
    start_photo_daemon_as(firmware, crate::process::PID, trace)
}

pub(crate) fn start_photo_daemon_as(
    firmware: Firmware,
    pid: u32,
    trace: bool,
) -> io::Result<Process> {
    let firmware = prepare_photo_device(firmware, trace)?;
    let image = firmware.executable(Path::new(ASSETSD))?;
    let mut assetsd =
        Process::load_firmware_task(firmware, &image, &[ASSETSD.as_bytes()], &[], pid)?;
    assetsd.wait_for_services(SERVICES, Duration::from_secs(35), trace)?;
    Ok(assetsd)
}
