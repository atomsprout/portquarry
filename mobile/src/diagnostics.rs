//! The opt-in diagnostic log of the iOS and Android apps. While it is on, the app's standard
//! output and error, which carry the runtime's messages and Rust panics, go to the log file, and
//! a fatal signal leaves a last line there before the app ends.

use std::fs::OpenOptions;
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// Descriptors 1 and 2 as they were before the diagnostic log took them over.
static SAVED_OUTPUT: Mutex<Option<(i32, i32)>> = Mutex::new(None);
static ACTIVE: AtomicBool = AtomicBool::new(false);

const FATAL_SIGNALS: [i32; 6] = [
    libc::SIGSEGV,
    libc::SIGBUS,
    libc::SIGILL,
    libc::SIGABRT,
    libc::SIGFPE,
    libc::SIGTRAP,
];

pub(crate) fn start(path: &Path) -> io::Result<()> {
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    let mut saved = SAVED_OUTPUT.lock().unwrap();
    unsafe {
        if saved.is_none() {
            *saved = Some((libc::dup(1), libc::dup(2)));
        }
        libc::dup2(file.as_raw_fd(), 1);
        libc::dup2(file.as_raw_fd(), 2);
        for signal in FATAL_SIGNALS {
            libc::signal(signal, note_fatal_signal as extern "C" fn(i32) as libc::sighandler_t);
        }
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
    for signal in FATAL_SIGNALS {
        unsafe { libc::signal(signal, libc::SIG_DFL) };
    }
}

/// Whether standard output and error currently go to the diagnostic log.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Only async-signal-safe calls: write the signal number, then let the default action end the app.
extern "C" fn note_fatal_signal(signal: i32) {
    let mut line = *b"\n*** PortQuarry stopped by fatal signal 00\n";
    let digits = line.len() - 3;
    line[digits] = b'0' + (signal / 10 % 10) as u8;
    line[digits + 1] = b'0' + (signal % 10) as u8;
    unsafe {
        libc::write(2, line.as_ptr().cast(), line.len());
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}
