//! Executable code storage prepared by a StikDebug session on physical iOS devices.

use super::{flush_icache, log_status, CODE_CAPACITY, EXTRA_CAPACITY, READ_EXECUTE, READ_WRITE};
use std::arch::naked_asm;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

const ARENAS_PER_TIER: usize = 4;
const PRIMARY_BYTES: usize = ARENAS_PER_TIER * CODE_CAPACITY;
const POOL_BYTES: usize = PRIMARY_BYTES + ARENAS_PER_TIER * EXTRA_CAPACITY;
// The bundled script's page preparation uses nine hex digits for the address.
const SCRIPT_ADDRESS_LIMIT: usize = 1 << 36;
const MAP_PRIVATE_ANON: i32 = 0x0002 | 0x1000;
const VM_FLAGS_ANYWHERE: i32 = 1;
const VM_INHERIT_NONE: u32 = 2;
const VM_REGION_BASIC_INFO_64: i32 = 9;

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
            return false;
        }
        current = region_end;
    }
    true
}

/// The caller must have requested universal.js and observed an active debug session.
#[no_mangle]
pub unsafe extern "C" fn pq_ios_jit_prepare() -> bool {
    if POOL.get().is_some() {
        return true;
    }
    let executable = mmap(
        0x2_0000_0000usize as *mut c_void,
        POOL_BYTES,
        READ_EXECUTE,
        MAP_PRIVATE_ANON,
        -1,
        0,
    ) as usize;
    let prepared = executable != 0
        && executable <= SCRIPT_ADDRESS_LIMIT - POOL_BYTES
        && prepare_region(executable, POOL_BYTES) == executable;
    let writable = prepared.then(|| writable_alias(executable)).flatten();
    detach();

    let Some(writable) = writable else {
        if executable != usize::MAX {
            vm_deallocate(mach_task_self_, executable, POOL_BYTES);
        }
        log_status(c"StikDebug could not prepare executable memory. Using the interpreter.");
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
    log_status(c"StikDebug prepared executable memory");
    true
}

// StikDebug's universal.js services these requests while attached to this process.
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
    if vm_remap(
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
    ) != 0
    {
        return None;
    }
    if vm_protect(task, address, POOL_BYTES, 0, READ_WRITE) != 0 {
        vm_deallocate(task, address, POOL_BYTES);
        return None;
    }
    // StikDebug's prepare_memory_region writes to each page. Its script can return an
    // address even if those writes failed. Verify the marks before letting the guest use it.
    if !(0..POOL_BYTES)
        .step_by(crate::mem::host_page())
        .all(|offset| (address as *const u8).add(offset).read_volatile() == 0x69)
    {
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
    fn mmap(
        address: *mut c_void,
        length: usize,
        protection: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void;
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
