//! Executable code storage prepared by a JIT debugger on physical iOS devices.
//!
//! StikDebug's universal.js and Gnoix's built-in TXM debugger both serve the same
//! `brk #0xf00d` requests, so the same preparation works with either host.

use super::{
    flush_icache, log_ios_text, log_status, CODE_CAPACITY, EXTRA_CAPACITY, READ_EXECUTE, READ_WRITE,
};
use std::arch::naked_asm;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

const ARENAS_PER_TIER: usize = 4;
const PRIMARY_BYTES: usize = ARENAS_PER_TIER * CODE_CAPACITY;
const POOL_BYTES: usize = PRIMARY_BYTES + ARENAS_PER_TIER * EXTRA_CAPACITY;
// The bundled script's page preparation uses nine hex digits for the address.
const SCRIPT_ADDRESS_START: usize = 0x1_2000_0000;
const SCRIPT_ADDRESS_LIMIT: usize = 1 << 36;
const VM_FLAGS_FIXED: i32 = 0;
const VM_FLAGS_ANYWHERE: i32 = 1;
const VM_INHERIT_NONE: u32 = 2;
const VM_REGION_BASIC_INFO_64: i32 = 9;
const KERN_NO_SPACE: i32 = 3;

static LEGACY_ALLOWED: AtomicBool = AtomicBool::new(false);
static LEGACY_DENIED: AtomicBool = AtomicBool::new(false);
static POOL: OnceLock<Pool> = OnceLock::new();

struct Pool {
    executable: usize,
    writable: usize,
    in_use: Mutex<[bool; 2 * ARENAS_PER_TIER]>,
}

pub(super) fn available() -> bool {
    POOL.get().is_some()
        || (LEGACY_ALLOWED.load(Ordering::Relaxed) && !LEGACY_DENIED.load(Ordering::Relaxed))
}

#[no_mangle]
pub extern "C" fn pq_ios_jit_allow_legacy(allowed: bool) {
    LEGACY_ALLOWED.store(allowed, Ordering::Relaxed);
}

#[no_mangle]
pub extern "C" fn pq_ios_jit_available() -> bool {
    available()
}

/// `message` is a NUL-terminated string from the host UI.
#[no_mangle]
pub unsafe extern "C" fn pq_ios_jit_log(message: *const std::ffi::c_char) {
    log_status(std::ffi::CStr::from_ptr(message));
}

// A successful mprotect can still leave a page without execute permission on iOS.
// Inspect the task's actual mapping before returning a pointer to generated code.
pub(super) unsafe fn check_legacy_executable(address: *mut c_void, length: usize) -> bool {
    let task = mach_task_self_;
    let mut current = address as usize;
    let end = current + length;
    while current < end {
        let mut region = current;
        let mut size = 0;
        let mut object = 0;
        // vm_region_basic_info_64 is packed to four bytes in the Mach public ABI.
        // Its first integer contains the current protections.
        let mut info = [0i32; 9];
        let mut count = info.len() as u32;
        let result = vm_region_64(
            task,
            &mut region,
            &mut size,
            VM_REGION_BASIC_INFO_64,
            info.as_mut_ptr(),
            &mut count,
            &mut object,
        );
        if object != 0 {
            mach_port_deallocate(task, object);
        }
        let region_end = region.saturating_add(size);
        if result != 0
            || count == 0
            || region > current
            || region_end <= current
            || info[0] & READ_EXECUTE != READ_EXECUTE
        {
            LEGACY_DENIED.store(true, Ordering::Relaxed);
            log_ios_text(&format!("iOS did not grant execute access to the JIT mapping (vm_region_64={result})"));
            return false;
        }
        current = region_end;
    }
    true
}

/// The caller must have observed an active debug session that services the JIT script's
/// `brk #0xf00d` requests (StikDebug's universal.js or Gnoix's built-in debugger).
#[no_mangle]
pub unsafe extern "C" fn pq_ios_jit_prepare() -> bool {
    if POOL.get().is_some() {
        log_status(c"Executable JIT memory was already prepared");
        return true;
    }
    log_status(c"Allocating executable memory for the JIT debugger script");
    let executable = allocate_script_mapping();
    let prepared = executable.and_then(|address| {
        log_status(c"Asking the JIT debugger script to prepare the executable mapping");
        if prepare_region(address, POOL_BYTES) == address {
            log_status(c"The JIT debugger script returned the requested mapping; checking its pages");
            writable_alias(address).map(|alias| (address, alias))
        } else {
            log_status(c"The JIT debugger script did not return the requested mapping");
            None
        }
    });
    log_status(c"Asking the JIT debugger script to detach");
    detach();
    log_status(c"Returned from the debugger detach request");

    let Some((executable, writable)) = prepared else {
        if let Some(address) = executable {
            vm_deallocate(mach_task_self_, address, POOL_BYTES);
        }
        log_status(c"The JIT debugger could not prepare executable memory. Using the interpreter.");
        return false;
    };
    if POOL
        .set(Pool {
            executable,
            writable,
            in_use: Mutex::new([false; 2 * ARENAS_PER_TIER]),
        })
        .is_err()
    {
        vm_deallocate(mach_task_self_, writable, POOL_BYTES);
        vm_deallocate(mach_task_self_, executable, POOL_BYTES);
    }
    log_status(c"The JIT debugger prepared executable memory");
    true
}

unsafe fn allocate_script_mapping() -> Option<usize> {
    let task = mach_task_self_;
    // mmap treats an address as a hint. Reserve an exact address without overwriting an
    // existing mapping so the whole pool fits the script's 36-bit address field.
    for candidate in (SCRIPT_ADDRESS_START..=SCRIPT_ADDRESS_LIMIT - POOL_BYTES).step_by(POOL_BYTES) {
        let mut address = candidate;
        let result = mach_vm_allocate(task, &mut address, POOL_BYTES, VM_FLAGS_FIXED);
        if result == KERN_NO_SPACE {
            continue;
        }
        if result != 0 {
            log_ios_text(&format!("JIT memory reservation failed (mach_vm_allocate={result})"));
            return None;
        }
        let protection = vm_protect(task, address, POOL_BYTES, 0, READ_EXECUTE);
        if protection != 0 {
            log_ios_text(&format!("Setting executable JIT permissions failed (vm_protect={protection})"));
            vm_deallocate(task, address, POOL_BYTES);
            return None;
        }
        return Some(address);
    }
    log_status(c"No JIT memory slot is available within the JIT debugger script's address range");
    None
}

// universal.js (StikDebug) and Gnoix's built-in TXM debugger both service these
// requests while attached to this process.
#[unsafe(naked)]
unsafe extern "C" fn prepare_region(_address: usize, _size: usize) -> usize {
    naked_asm!("mov x16, #1", "brk #0xf00d", "ret");
}

#[unsafe(naked)]
unsafe extern "C" fn detach() {
    naked_asm!("mov x16, #0", "brk #0xf00d", "ret");
}

unsafe fn writable_alias(executable: usize) -> Option<usize> {
    let task = mach_task_self_;
    let mut address = 0;
    let (mut current, mut maximum) = (0, 0);
    let remap = vm_remap(
        task,
        &mut address,
        POOL_BYTES,
        0,
        VM_FLAGS_ANYWHERE,
        task,
        executable,
        0,
        &mut current,
        &mut maximum,
        VM_INHERIT_NONE,
    );
    if remap != 0 {
        log_ios_text(&format!("Creating the writable JIT alias failed (vm_remap={remap})"));
        return None;
    }
    let protection = vm_protect(task, address, POOL_BYTES, 0, READ_WRITE);
    if protection != 0 {
        log_ios_text(&format!("Setting writable JIT alias permissions failed (vm_protect={protection})"));
        vm_deallocate(task, address, POOL_BYTES);
        return None;
    }
    // The script's prepare_memory_region writes to each page. It can return an address
    // even if those writes failed. Verify the marks before letting the guest use it.
    if !(0..POOL_BYTES)
        .step_by(crate::mem::host_page())
        .all(|offset| (address as *const u8).add(offset).read_volatile() == 0x69)
    {
        log_status(c"The JIT mapping is missing the page markers written by the JIT debugger script");
        vm_deallocate(task, address, POOL_BYTES);
        return None;
    }
    Some(address)
}

// Recycle slots as guest processes exit. A slot belongs to one CPU until it drops its arena.
pub(super) struct Lease {
    pool: &'static Pool,
    slot: usize,
    offset: usize,
}

impl Lease {
    pub(super) fn acquire(capacity: usize) -> Result<Option<Self>, ()> {
        let Some(pool) = POOL.get() else {
            return Ok(None);
        };
        let (first, offset) = match capacity {
            CODE_CAPACITY => (0, 0),
            EXTRA_CAPACITY => (ARENAS_PER_TIER, PRIMARY_BYTES),
            _ => return Err(()),
        };
        let mut in_use = pool.in_use.lock().unwrap();
        let index = in_use[first..first + ARENAS_PER_TIER]
            .iter()
            .position(|&used| !used)
            .ok_or(())?;
        let slot = first + index;
        in_use[slot] = true;
        Ok(Some(Self {
            pool,
            slot,
            offset: offset + index * capacity,
        }))
    }

    pub(super) fn executable(&self) -> NonNull<u8> {
        NonNull::new((self.pool.executable + self.offset) as *mut u8).unwrap()
    }

    pub(super) unsafe fn publish(&self, start: usize, words: &[u32], executable: *mut u8) {
        let writable = (self.pool.writable + self.offset + start) as *mut u8;
        let length = std::mem::size_of_val(words);
        std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(), writable, length);
        sys_dcache_flush(writable, length);
        flush_icache(executable, length);
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.pool.in_use.lock().unwrap()[self.slot] = false;
    }
}

extern "C" {
    static mach_task_self_: u32;
    fn mach_vm_allocate(task: u32, address: *mut usize, size: usize, flags: i32) -> i32;
    fn vm_remap(
        task: u32,
        address: *mut usize,
        size: usize,
        mask: usize,
        flags: i32,
        source_task: u32,
        source: usize,
        copy: i32,
        current: *mut i32,
        maximum: *mut i32,
        inheritance: u32,
    ) -> i32;
    fn vm_protect(task: u32, address: usize, size: usize, set_maximum: i32, protection: i32)
        -> i32;
    fn vm_deallocate(task: u32, address: usize, size: usize) -> i32;
    fn vm_region_64(
        task: u32,
        address: *mut usize,
        size: *mut usize,
        flavor: i32,
        info: *mut i32,
        count: *mut u32,
        object: *mut u32,
    ) -> i32;
    fn mach_port_deallocate(task: u32, port: u32) -> i32;
    fn sys_dcache_flush(address: *mut u8, size: usize);
}
