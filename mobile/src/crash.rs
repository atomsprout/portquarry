//! The crash record of the iOS and Android apps. It is always on and stays on the device.
//!
//! Each launch writes `current.txt` in the crash directory: the app and device, then short notes
//! of what PortQuarry was doing. A fatal signal adds the signal, the fault address, the registers
//! and the return addresses of the crashing thread; a Rust panic adds its message and backtrace;
//! the host adds exceptions of its own. All of these lines start with `*** `.
//!
//! The next launch finds the file. With such a line it becomes `crash-<time>.txt`, which the app
//! offers to share; without one it becomes `previous.txt`, which shows what the app was doing
//! when the system ended it without a signal, as it does when memory runs out.

use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::IntoRawFd;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const MARK: &str = "*** ";
const CURRENT: &str = "current.txt";
const PREVIOUS: &str = "previous.txt";
const KEPT_REPORTS: usize = 5;
/// Notes after this many are dropped, so a long session can't fill the disk.
const NOTE_LIMIT: u32 = 2000;
const FRAME_LIMIT: usize = 48;
/// The bits of a return address that hold the address; system code signs the bits above them.
const ADDRESS_BITS: u64 = if cfg!(target_vendor = "apple") { (1 << 39) - 1 } else { (1 << 48) - 1 };

const FATAL_SIGNALS: [i32; 6] = [
    libc::SIGSEGV,
    libc::SIGBUS,
    libc::SIGILL,
    libc::SIGABRT,
    libc::SIGFPE,
    libc::SIGTRAP,
];

static DESCRIPTOR: AtomicI32 = AtomicI32::new(-1);
static NOTES: AtomicU32 = AtomicU32::new(0);
/// Where this library is loaded, to turn the recorded addresses back into functions.
static IMAGE_BASE: AtomicUsize = AtomicUsize::new(0);
/// The handlers that were installed before ours, such as the Android runtime's.
static mut EARLIER: [MaybeUninit<libc::sigaction>; FATAL_SIGNALS.len()] =
    [MaybeUninit::uninit(); FATAL_SIGNALS.len()];

/// Starts this launch's record in `directory`. Returns the crash report the previous launch
/// left, if it crashed.
pub(crate) fn install(directory: &Path, header: &str) -> io::Result<Option<PathBuf>> {
    if DESCRIPTOR.load(Ordering::Relaxed) >= 0 {
        return Ok(None);
    }
    fs::create_dir_all(directory)?;
    let report = keep_previous(directory)?;
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join(CURRENT))?;
    DESCRIPTOR.store(file.into_raw_fd(), Ordering::Relaxed);
    let mut image = unsafe { std::mem::zeroed::<libc::Dl_info>() };
    if unsafe { libc::dladdr(install as *const c_void, &mut image) } != 0 {
        IMAGE_BASE.store(image.dli_fbase as usize, Ordering::Relaxed);
    }
    write(&format!(
        "{}\nStarted {}\nCode loaded at {:#x}\n",
        header.trim_end(),
        stamp(),
        IMAGE_BASE.load(Ordering::Relaxed)
    ));
    unsafe {
        let mut action = std::mem::zeroed::<libc::sigaction>();
        action.sa_sigaction = fatal_signal as extern "C" fn(i32, *mut libc::siginfo_t, *mut c_void) as usize;
        action.sa_flags = libc::SA_SIGINFO;
        libc::sigemptyset(&mut action.sa_mask);
        for (index, signal) in FATAL_SIGNALS.into_iter().enumerate() {
            libc::sigaction(signal, &action, (&raw mut EARLIER[index]).cast());
        }
    }
    let earlier = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        let thread = std::thread::current();
        write(&format!(
            "{MARK}PortQuarry runtime panic at {} on thread {}: {panic}\n{}\n",
            stamp(),
            thread.name().unwrap_or("unnamed"),
            std::backtrace::Backtrace::force_capture()
        ));
        earlier(panic);
    }));
    Ok(report)
}

/// Adds a line about what PortQuarry is doing, to give a later crash its context.
pub(crate) fn note(message: &str) {
    if NOTES.fetch_add(1, Ordering::Relaxed) < NOTE_LIMIT {
        write(&format!("[{}] {message}\n", stamp()));
    }
}

/// Records a failure the host caught itself, such as an uncaught exception.
pub(crate) fn fatal(message: &str) {
    write(&format!("{MARK}{message} at {}\n", stamp()));
}

/// The reports of earlier crashes, newest first.
pub(crate) fn reports(directory: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("crash-") && name.ends_with(".txt"))
        })
        .collect();
    found.sort();
    found.reverse();
    found
}

/// Crashes on purpose, to check the record on a device.
pub(crate) fn test(kind: &str) {
    match kind {
        "panic" => panic!("crash test"),
        "signal" => unsafe { ptr::write_volatile(ptr::null_mut::<u32>().wrapping_add(4), 1) },
        _ => {}
    }
}

/// Files the record of the launch before this one.
fn keep_previous(directory: &Path) -> io::Result<Option<PathBuf>> {
    let current = directory.join(CURRENT);
    let Ok(text) = fs::read(&current) else {
        return Ok(None);
    };
    if !String::from_utf8_lossy(&text).contains(&format!("\n{MARK}")) {
        fs::rename(&current, directory.join(PREVIOUS))?;
        return Ok(None);
    }
    let report = directory.join(format!("crash-{}.txt", seconds()));
    fs::rename(&current, &report)?;
    for old in reports(directory).into_iter().skip(KEPT_REPORTS) {
        let _ = fs::remove_file(old);
    }
    Ok(Some(report))
}

fn write(text: &str) {
    let descriptor = DESCRIPTOR.load(Ordering::Relaxed);
    if descriptor >= 0 {
        unsafe { libc::write(descriptor, text.as_ptr().cast(), text.len()) };
    }
}

fn seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

/// The time in UTC, as `2026-12-11 08:30:00 UTC`.
fn stamp() -> String {
    let seconds = seconds();
    // Civil date from days since 1970, after Howard Hinnant's algorithm.
    let days = seconds / 86_400 + 719_468;
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        seconds / 3_600 % 24,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// Text built without allocating, for the signal handler.
struct Text {
    bytes: [u8; 2048],
    length: usize,
}

impl Text {
    fn push(&mut self, text: &str) {
        for &byte in text.as_bytes() {
            if self.length < self.bytes.len() {
                self.bytes[self.length] = byte;
                self.length += 1;
            }
        }
    }

    fn decimal(&mut self, mut value: u64) {
        let mut digits = [0u8; 20];
        let mut count = 0;
        loop {
            digits[count] = b'0' + (value % 10) as u8;
            count += 1;
            value /= 10;
            if value == 0 {
                break;
            }
        }
        for &digit in digits[..count].iter().rev() {
            self.push(std::str::from_utf8(&[digit]).unwrap_or("?"));
        }
    }

    fn hex(&mut self, value: u64) {
        self.push("0x");
        for shift in (0..16).rev() {
            let digit = (value >> (shift * 4)) as usize & 0xf;
            self.push(&"0123456789abcdef"[digit..=digit]);
        }
    }

    /// Writes to the crash record and to standard error, which the diagnostic log captures.
    fn flush(&mut self) {
        for descriptor in [DESCRIPTOR.load(Ordering::Relaxed), 2] {
            if descriptor >= 0 {
                unsafe { libc::write(descriptor, self.bytes.as_ptr().cast(), self.length) };
            }
        }
        self.length = 0;
    }
}

/// The program counter, link register, frame pointer, stack pointer and x0 to x28.
#[cfg(all(target_arch = "aarch64", target_vendor = "apple"))]
unsafe fn registers(context: *mut c_void) -> Option<(u64, u64, u64, u64, [u64; 29])> {
    let machine = (*context.cast::<libc::ucontext_t>()).uc_mcontext;
    if machine.is_null() {
        return None;
    }
    let state = &(*machine).__ss;
    Some((state.__pc, state.__lr, state.__fp, state.__sp, state.__x))
}

#[cfg(all(target_arch = "aarch64", not(target_vendor = "apple")))]
unsafe fn registers(context: *mut c_void) -> Option<(u64, u64, u64, u64, [u64; 29])> {
    let machine = &(*context.cast::<libc::ucontext_t>()).uc_mcontext;
    let mut general = [0; 29];
    general.copy_from_slice(&machine.regs[..29]);
    Some((machine.pc, machine.regs[30], machine.regs[29], machine.sp, general))
}

#[cfg(not(target_arch = "aarch64"))]
unsafe fn registers(_: *mut c_void) -> Option<(u64, u64, u64, u64, [u64; 29])> {
    None
}

/// Only async-signal-safe calls. Puts the earlier handlers back first, so that returning runs
/// the failing instruction again and the system ends the app and writes its own crash report.
extern "C" fn fatal_signal(signal: i32, info: *mut libc::siginfo_t, context: *mut c_void) {
    unsafe {
        for (index, signal) in FATAL_SIGNALS.into_iter().enumerate() {
            libc::sigaction(signal, (&raw const EARLIER[index]).cast(), ptr::null_mut());
        }
    }
    let mut text = Text { bytes: [0; 2048], length: 0 };
    text.push("\n");
    text.push(MARK);
    text.push("PortQuarry stopped by fatal signal ");
    text.decimal(signal as u64);
    if !info.is_null() {
        text.push(", code ");
        text.decimal(unsafe { (*info).si_code } as u32 as u64);
        text.push(", address ");
        text.hex(unsafe { (*info).si_addr() } as u64);
    }
    text.push(", seconds since 1970: ");
    text.decimal(unsafe { libc::time(ptr::null_mut()) } as u64);
    text.push("\nCode loaded at ");
    text.hex(IMAGE_BASE.load(Ordering::Relaxed) as u64);
    text.push("\n");
    text.flush();
    let Some((pc, lr, fp, sp, general)) = (unsafe { registers(context) }) else {
        return;
    };
    for (name, value) in [("pc ", pc), ("  lr ", lr), ("  fp ", fp), ("  sp ", sp)] {
        text.push(name);
        text.hex(value);
    }
    for (index, value) in general.into_iter().enumerate() {
        text.push(if index % 4 == 0 { "\nx" } else { "  x" });
        text.decimal(index as u64);
        text.push(" ");
        text.hex(value);
    }
    text.push("\nReturn addresses:\n");
    text.flush();
    // Each frame record holds the caller's frame pointer and the return address.
    let mut frame = fp;
    for _ in 0..FRAME_LIMIT {
        if frame == 0 || frame % 16 != 0 {
            break;
        }
        let (next, address) = unsafe { (*(frame as *const u64), *((frame + 8) as *const u64)) };
        text.hex(address & ADDRESS_BITS);
        text.push("\n");
        text.flush();
        if next <= frame {
            break;
        }
        frame = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// Runs as a child process of the tests below, and crashes.
    #[test]
    fn crashing_child() {
        let Ok(directory) = std::env::var("PQ_CRASH_TEST_DIRECTORY") else {
            return;
        };
        install(Path::new(&directory), "PortQuarry test, some phone").unwrap();
        note("running Home");
        test(&std::env::var("PQ_CRASH_TEST_KIND").unwrap());
    }

    fn crash(kind: &str) -> String {
        let directory = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["crash::tests::crashing_child", "--exact", "--test-threads=1"])
            .env("PQ_CRASH_TEST_DIRECTORY", directory.path())
            .env("PQ_CRASH_TEST_KIND", kind)
            .output()
            .unwrap()
            .status;
        assert!(!status.success());
        let report = keep_previous(directory.path()).unwrap().expect("a crash report");
        assert_eq!(reports(directory.path()), [report.clone()]);
        let text = fs::read_to_string(report).unwrap();
        assert!(text.starts_with("PortQuarry test, some phone\nStarted 20"), "{text}");
        assert!(text.contains("] running Home\n"), "{text}");
        text
    }

    #[test]
    fn a_fatal_signal_leaves_a_report() {
        let text = crash("signal");
        assert!(text.contains("\n*** PortQuarry stopped by fatal signal 1"), "{text}");
        assert!(text.contains(", address 0x00000000000000"), "{text}");
        if cfg!(target_arch = "aarch64") {
            assert!(text.contains("\nReturn addresses:\n0x"), "{text}");
        }
    }

    #[test]
    fn a_panic_leaves_a_report() {
        let text = crash("panic");
        assert!(text.contains("\n*** PortQuarry runtime panic at 20"), "{text}");
        assert!(text.contains("crash test"), "{text}");
    }

    #[test]
    fn a_launch_that_ended_quietly_leaves_no_report() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join(CURRENT), "PortQuarry test\n[time] running Home\n").unwrap();
        assert_eq!(keep_previous(directory.path()).unwrap(), None);
        assert!(directory.path().join(PREVIOUS).is_file());
        assert!(reports(directory.path()).is_empty());
    }

    #[test]
    fn the_time_is_written_as_a_date() {
        assert!(stamp().starts_with("20") && stamp().ends_with(" UTC"));
    }
}
