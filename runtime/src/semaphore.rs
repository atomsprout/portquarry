use crate::bsd::{EINVAL, ETIMEDOUT};
use crate::mach::{
    Mach, KERN_INVALID_ARGUMENT, KERN_INVALID_VALUE, KERN_NOT_WAITING, KERN_OPERATION_TIMED_OUT,
};
use crate::threads::{Action, Scheduler, SemaphoreWait};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) fn mach_call(
    mach: &mut Mach,
    scheduler: &mut Scheduler,
    trap: i32,
    [port, a1, a2, a3]: [u32; 4],
) -> (u32, Action) {
    if (-35..=-33).contains(&trap) {
        let target = (trap == -35 && a1 != 0).then_some(a1);
        return (
            signal(mach, scheduler, port, target, trap == -34),
            Action::Continue,
        );
    }
    if matches!(trap, -37 | -39) {
        if !mach.has_semaphore(port) || !mach.has_semaphore(a1) {
            return (KERN_INVALID_ARGUMENT, Action::Continue);
        }
        signal(mach, scheduler, a1, None, false);
    }
    let duration = if matches!(trap, -38 | -39) {
        let (seconds, nanos) = if trap == -38 { (a1, a2) } else { (a2, a3) };
        if nanos >= 1_000_000_000 {
            return (KERN_INVALID_VALUE, Action::Continue);
        }
        Some(Duration::new(u64::from(seconds), nanos))
    } else {
        None
    };
    match wait(mach, port, duration, false) {
        Ok(action) => (0, action),
        Err(ETIMEDOUT) => (KERN_OPERATION_TIMED_OUT, Action::Continue),
        Err(_) => (KERN_INVALID_ARGUMENT, Action::Continue),
    }
}

pub(crate) fn bsd_call(
    mach: &mut Mach,
    scheduler: &mut Scheduler,
    [port, signal_port, timed, relative, low, high, nanos]: [u32; 7],
) -> Result<Action, u32> {
    if !mach.has_semaphore(port) || (signal_port != 0 && !mach.has_semaphore(signal_port)) {
        return Err(EINVAL);
    }
    let duration = if timed == 0 {
        None
    } else {
        if high >= 0x80000000 || nanos >= 1_000_000_000 {
            return Err(EINVAL);
        }
        let timeout = Duration::new(u64::from(low) | (u64::from(high) << 32), nanos);
        Some(if relative != 0 {
            timeout
        } else {
            timeout.saturating_sub(wall_time())
        })
    };
    if signal_port != 0 {
        signal(mach, scheduler, signal_port, None, false);
    }
    wait(mach, port, duration, true)
}

/// `sem_wait` (no timeout) or `sem_trywait` (zero timeout) on a named semaphore.
pub(crate) fn posix_wait(mach: &mut Mach, port: u32, try_only: bool) -> Result<Action, u32> {
    wait(mach, port, try_only.then_some(Duration::ZERO), true)
        .map_err(|error| if error == ETIMEDOUT { 35 } else { error }) // EAGAIN
}

pub(crate) fn signal(
    mach: &mut Mach,
    scheduler: &mut Scheduler,
    port: u32,
    target: Option<u32>,
    all: bool,
) -> u32 {
    if !mach.has_semaphore(port) {
        return KERN_INVALID_ARGUMENT;
    }
    if scheduler.signal_semaphore(port, target, all) || all {
        return 0;
    }
    if target.is_some() {
        return KERN_NOT_WAITING;
    }
    mach.semaphore_give(port);
    0
}

fn wait(mach: &mut Mach, port: u32, duration: Option<Duration>, bsd: bool) -> Result<Action, u32> {
    let deadline = duration
        .map(|timeout| Instant::now().checked_add(timeout).ok_or(EINVAL))
        .transpose()?;
    match mach.semaphore_acquire(port) {
        Some(true) => Ok(Action::Continue),
        Some(false) if duration == Some(Duration::ZERO) => Err(ETIMEDOUT),
        Some(false) => Ok(Action::WaitSemaphore(SemaphoreWait {
            port,
            deadline,
            bsd,
        })),
        None => Err(EINVAL),
    }
}

pub(crate) fn wall_time() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}
