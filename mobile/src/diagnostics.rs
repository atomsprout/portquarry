//! The opt-in diagnostic log of the iOS and Android apps. While it is on, the app's standard
//! output and error, which carry the runtime's messages and Rust panics, go to the log file.
//! The crash record writes a fatal signal's details to standard error too, so they end the log.

use std::fs::OpenOptions;
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// Descriptors 1 and 2 as they were before the diagnostic log took them over.
static SAVED_OUTPUT: Mutex<Option<(i32, i32)>> = Mutex::new(None);
static ACTIVE: AtomicBool = AtomicBool::new(false);

pub(crate) fn start(path: &Path) -> io::Result<()> {
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    let mut saved = SAVED_OUTPUT.lock().unwrap();
    unsafe {
        if saved.is_none() {
            *saved = Some((libc::dup(1), libc::dup(2)));
        }
        libc::dup2(file.as_raw_fd(), 1);
        libc::dup2(file.as_raw_fd(), 2);
    }
    ACTIVE.store(true, Ordering::Relaxed);
    Ok(())
}

/// Gives standard output and error back to the system.
pub(crate) fn stop() {
    ACTIVE.store(false, Ordering::Relaxed);
    if let Some((output, error)) = SAVED_OUTPUT.lock().unwrap().take() {
        unsafe {
            libc::dup2(output, 1);
            libc::dup2(error, 2);
            libc::close(output);
            libc::close(error);
        }
    }
}

/// Whether standard output and error currently go to the diagnostic log.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}
