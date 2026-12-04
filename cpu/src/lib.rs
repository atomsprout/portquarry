//! ARMv7-A user-mode interpreter with a small C interface.

pub mod arm;
pub mod cpu;
mod guest_bytes;
pub mod inst;
#[cfg(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
mod jit;
pub mod mem;
pub mod native;
mod rectangle_fill;
pub mod simd;
pub mod thumb;

use cpu::{Cpu, State, Stop};
use std::ffi::c_void;
use std::sync::atomic::Ordering::SeqCst;

pub const REG_CPSR: u32 = 16;
pub const REG_FPSCR: u32 = 17;
pub const REG_FPEXC: u32 = 18;
pub const REG_TLS_RO: u32 = 19;
pub const REG_TLS_RW: u32 = 20;
pub const REG_CPACR: u32 = 21;
/// Writing this sets the PC and takes the Thumb state from bit 0, like a branch exchange.
pub const REG_PC_INTERWORK: u32 = 22;
pub const REG_D0: u32 = 32;

pub fn state_reg_read(st: &State, id: u32) -> u64 {
    match id {
        0..=15 => st.r[id as usize] as u64,
        REG_CPSR => st.cpsr() as u64,
        REG_FPSCR => st.fpscr as u64,
        REG_FPEXC => st.fpexc as u64,
        REG_TLS_RO => st.tls_ro as u64,
        REG_TLS_RW => st.tls_rw as u64,
        REG_CPACR => st.cpacr as u64,
        32..=63 => st.d[(id - 32) as usize],
        _ => 0,
    }
}

pub fn state_reg_write(st: &mut State, id: u32, value: u64) {
    match id {
        0..=15 => st.r[id as usize] = value as u32,
        REG_PC_INTERWORK => {
            st.thumb = value & 1 != 0;
            st.r[15] = value as u32 & !1;
        }
        REG_CPSR => st.set_cpsr(value as u32),
        REG_FPSCR => st.fpscr = value as u32,
        REG_FPEXC => st.fpexc = value as u32,
        REG_TLS_RO => st.tls_ro = value as u32,
        REG_TLS_RW => st.tls_rw = value as u32,
        REG_CPACR => st.cpacr = value as u32,
        32..=63 => st.d[(id - 32) as usize] = value,
        _ => {}
    }
}

#[no_mangle]
pub extern "C" fn pq_new() -> *mut Cpu {
    Box::into_raw(Box::new(Cpu::new()))
}

/// Frees a core. A second core has to be freed before the first one it was made from.
#[no_mangle]
pub unsafe extern "C" fn pq_free(cpu: *mut Cpu) {
    if cpu.is_null() {
        return;
    }
    let core = Box::from_raw(cpu);
    if core.side {
        let first = core.companion;
        let _hold = Hold::new(first);
        (*first).companion = std::ptr::null_mut();
    } else if !core.link.is_null() {
        drop(Box::from_raw(core.link));
    }
}

/// Makes a second core that runs on the memory of `cpu`, with its breakpoints and native
/// routines. It may run in another host thread while the first one runs or serves the guest:
/// changes to the memory map wait until it is out of its run loop. It stops like the first
/// core does, except that a supervisor call leaves the PC on the call, and that a read which
/// would call the read hook stops it with a fault; in both cases the thread's registers are
/// meant to move to the first core, which then repeats the instruction.
#[no_mangle]
pub unsafe extern "C" fn pq_side_new(cpu: *mut Cpu) -> *mut Cpu {
    let first = &mut *cpu;
    if first.side || !first.companion.is_null() || first.check.is_some() {
        return std::ptr::null_mut();
    }
    if first.link.is_null() {
        first.link = Box::into_raw(Box::default());
    }
    let mut second = Box::new(Cpu::new());
    second.mem = first.mem.view();
    second.side = true;
    second.companion = cpu;
    second.link = first.link;
    for address in first.breaks.clone() {
        second.breaks.insert(address);
        second.mark(address);
    }
    for (address, id) in first.natives.clone() {
        second.natives.insert(address, id);
        second.mark(address);
    }
    first.companion = Box::into_raw(second);
    first.companion
}

/// Keeps the second core of `cpu` out of its run loop for as long as the value lives.
struct Hold(*mut cpu::Link);

impl Hold {
    unsafe fn new(cpu: *mut Cpu) -> Hold {
        let second = (*cpu).companion;
        if (*cpu).side || second.is_null() {
            return Hold(std::ptr::null_mut());
        }
        let link = (*cpu).link;
        (*link).hold.store(true, SeqCst);
        (*second).stop_requested.store(true, SeqCst);
        while (*link).running.load(SeqCst) {
            std::hint::spin_loop();
        }
        Hold(link)
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { (*self.0).hold.store(false, SeqCst) };
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn pq_mem_map(cpu: *mut Cpu, address: u32, size: u64, prot: u32) -> i32 {
    let _hold = Hold::new(cpu);
    !(*cpu).mem.map(address, size, prot) as i32
}

#[no_mangle]
pub unsafe extern "C" fn pq_mem_map_ptr(cpu: *mut Cpu, address: u32, size: u64, prot: u32, pointer: *mut u8) -> i32 {
    let _hold = Hold::new(cpu);
    !(*cpu).mem.map_ptr(address, size, prot, pointer) as i32
}

#[no_mangle]
pub unsafe extern "C" fn pq_mem_unmap(cpu: *mut Cpu, address: u32, size: u64) -> i32 {
    let _hold = Hold::new(cpu);
    !(*cpu).mem.unmap(address, size) as i32
}

#[no_mangle]
pub unsafe extern "C" fn pq_mem_protect(cpu: *mut Cpu, address: u32, size: u64, prot: u32) -> i32 {
    let _hold = Hold::new(cpu);
    !(*cpu).mem.protect(address, size, prot) as i32
}

/// Returns the host address of the guest page at `address`, or 0 if it is not mapped. `owned`
/// tells whether the interpreter allocated the page or was given it by `pq_mem_map_ptr`.
#[no_mangle]
pub unsafe extern "C" fn pq_mem_pointer(cpu: *mut Cpu, address: u32, owned: *mut i32) -> usize {
    match (*cpu).mem.host_page(address) {
        Some((pointer, own)) => {
            *owned = own as i32;
            pointer
        }
        None => 0,
    }
}

#[no_mangle]
pub unsafe extern "C" fn pq_mem_read(cpu: *mut Cpu, address: u32, out: *mut u8, size: usize) -> i32 {
    !(*cpu).mem.read_raw(address, std::slice::from_raw_parts_mut(out, size)) as i32
}

#[no_mangle]
pub unsafe extern "C" fn pq_mem_write(cpu: *mut Cpu, address: u32, data: *const u8, size: usize) -> i32 {
    !(*cpu).mem.write_raw(address, std::slice::from_raw_parts(data, size)) as i32
}

/// Writes up to `capacity` `(first, last, protection)` triples and returns the region count.
#[no_mangle]
pub unsafe extern "C" fn pq_mem_regions(cpu: *mut Cpu, out: *mut u32, capacity: usize) -> usize {
    let regions = (*cpu).mem.regions();
    for (index, (first, last, prot)) in regions.iter().enumerate().take(capacity) {
        *out.add(index * 3) = *first;
        *out.add(index * 3 + 1) = *last;
        *out.add(index * 3 + 2) = *prot;
    }
    regions.len()
}

#[no_mangle]
pub unsafe extern "C" fn pq_reg_read(cpu: *mut Cpu, id: u32) -> u64 {
    state_reg_read(&(*cpu).st, id)
}

#[no_mangle]
pub unsafe extern "C" fn pq_reg_write(cpu: *mut Cpu, id: u32, value: u64) {
    state_reg_write(&mut (*cpu).st, id, value)
}

#[no_mangle]
pub extern "C" fn pq_context_size() -> usize {
    std::mem::size_of::<State>()
}

#[no_mangle]
pub unsafe extern "C" fn pq_context_save(cpu: *mut Cpu, out: *mut State) {
    *out = (*cpu).st;
}

#[no_mangle]
pub unsafe extern "C" fn pq_context_restore(cpu: *mut Cpu, saved: *const State) {
    (*cpu).st = *saved;
}

#[no_mangle]
pub unsafe extern "C" fn pq_context_reg_read(saved: *const State, id: u32) -> u64 {
    state_reg_read(&*saved, id)
}

#[no_mangle]
pub unsafe extern "C" fn pq_context_reg_write(saved: *mut State, id: u32, value: u64) {
    state_reg_write(&mut *saved, id, value)
}

/// Runs until the budget is spent or execution stops. Returns a `Stop` code.
/// The second core's run loop. A stop request is kept until it has ended a run, so one that
/// arrives between two runs is not lost; when the first core held it to change the memory map,
/// the run goes on afterwards.
unsafe fn run_second(cpu: *mut Cpu, budget: u64, until: u32) -> Stop {
    let link = &*(*cpu).link;
    loop {
        link.running.store(true, SeqCst);
        if link.hold.load(SeqCst) {
            link.running.store(false, SeqCst);
            while link.hold.load(SeqCst) {
                std::thread::yield_now();
            }
            continue;
        }
        let stop = (*cpu).run(budget, until);
        link.running.store(false, SeqCst);
        if stop != Stop::Requested {
            return stop;
        }
        (*cpu).stop_requested.store(false, SeqCst);
        // Only the host's own request ends the run here: a hold, even one that is already over,
        // means going on once the memory map has changed.
        if link.asked.swap(false, SeqCst) {
            return stop;
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn pq_run(cpu: *mut Cpu, budget: u64, until: u32) -> i32 {
    let stop = if (*cpu).side { run_second(cpu, budget, until) } else { (*cpu).run(budget, until) };
    match stop {
        Stop::Count => 0,
        Stop::Svc => 1,
        Stop::Break => 2,
        Stop::Fault => 3,
        Stop::Undefined => 4,
        Stop::Unimplemented => 5,
        Stop::Bkpt => 6,
        Stop::Requested => 7,
        Stop::Until => 8,
    }
}

#[no_mangle]
pub unsafe extern "C" fn pq_stop(cpu: *mut Cpu) {
    if (*cpu).side {
        (*(*cpu).link).asked.store(true, SeqCst);
    }
    (*cpu).stop_requested.store(true, SeqCst);
}

#[no_mangle]
pub unsafe extern "C" fn pq_skip_break(cpu: *mut Cpu) {
    (*cpu).skip_break = true;
}

#[no_mangle]
pub unsafe extern "C" fn pq_break_add(cpu: *mut Cpu, address: u32) {
    let _hold = Hold::new(cpu);
    for core in [cpu, (*cpu).companion] {
        if !core.is_null() {
            (*core).breaks.insert(address & !1);
            (*core).mark(address);
        }
    }
}

/// Runs native routine `id` (see `native`) whenever Thumb code is entered at `address`.
/// Returns 0 when the routine is unknown.
#[no_mangle]
pub unsafe extern "C" fn pq_native_add(cpu: *mut Cpu, address: u32, id: u32) -> i32 {
    if !(native::SPAN_NEAREST..=native::LAST).contains(&id) {
        return 0;
    }
    let _hold = Hold::new(cpu);
    for core in [cpu, (*cpu).companion] {
        if !core.is_null() {
            (*core).natives.insert(address & !1, id);
            (*core).mark(address);
        }
    }
    1
}

/// Turns on the comparison of every native routine with the guest code it stands for. Call it
/// before any memory is mapped: from then on all guest writes take the slow, recorded path.
#[no_mangle]
pub unsafe extern "C" fn pq_native_check(cpu: *mut Cpu) {
    mem::LOG_WRITES.store(true, std::sync::atomic::Ordering::Relaxed);
    (*cpu).check = Some(Box::default());
}

/// Writes `(routine, ran, declined, differed)` for up to `capacity` routines and returns their count.
#[no_mangle]
pub unsafe extern "C" fn pq_native_check_counts(cpu: *mut Cpu, out: *mut u64, capacity: usize) -> usize {
    let Some(check) = (*cpu).check.as_ref() else { return 0 };
    let mut rows: Vec<_> = check.counts.iter().collect();
    rows.sort();
    for (index, (id, counts)) in rows.iter().enumerate().take(capacity) {
        *out.add(index * 4) = **id as u64;
        for (offset, count) in counts.iter().enumerate() {
            *out.add(index * 4 + 1 + offset) = *count;
        }
    }
    rows.len()
}

#[no_mangle]
pub unsafe extern "C" fn pq_break_remove(cpu: *mut Cpu, address: u32) {
    let _hold = Hold::new(cpu);
    for core in [cpu, (*cpu).companion] {
        if !core.is_null() {
            (*core).breaks.remove(&(address & !1));
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn pq_fault(cpu: *mut Cpu, address: *mut u32, access: *mut u32, size: *mut u32) {
    let fault = (*cpu).last_fault;
    *address = fault.address;
    *access = fault.access | if fault.protection { 0x100 } else { 0 };
    *size = fault.size;
}

#[no_mangle]
pub unsafe extern "C" fn pq_last_word(cpu: *mut Cpu) -> u32 {
    (*cpu).last_word
}

#[no_mangle]
pub unsafe extern "C" fn pq_executed(cpu: *mut Cpu) -> u64 {
    (*cpu).executed
}

#[no_mangle]
pub unsafe extern "C" fn pq_set_read_hook(cpu: *mut Cpu, hook: Option<mem::ReadHook>, user: *mut c_void) {
    (*cpu).mem.read_hook = hook;
    (*cpu).mem.hook_user = user;
}

#[no_mangle]
pub unsafe extern "C" fn pq_watch(cpu: *mut Cpu, address: u32, size: u64, on: i32) {
    let last = (address as u64 + size.max(1) - 1).min(u32::MAX as u64) as u32;
    let _hold = Hold::new(cpu);
    (*cpu).mem.watch(address, last, on != 0);
}

#[no_mangle]
pub unsafe extern "C" fn pq_invalidate(cpu: *mut Cpu, address: u32, size: u64) {
    (*cpu).mem.invalidate_range(address, size);
}

/// Reads an interpreter statistic: 0 decode cache misses, 1 code invalidations.
#[no_mangle]
pub unsafe extern "C" fn pq_statistic(cpu: *mut Cpu, which: u32) -> u64 {
    match which {
        0 => (*cpu).cache_misses,
        1 => (*cpu).mem.code_epoch(),
        _ => 0,
    }
}
