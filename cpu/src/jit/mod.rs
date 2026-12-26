//! A small AArch64 tier for hot, straight-line guest code.

mod emit;
#[cfg(target_os = "ios")]
mod ios;
#[cfg(test)]
mod tests;

use crate::cpu::{specialize, Cpu, State};
use crate::mem::{host_alloc, host_page, Memory, CODE, PAGE_MASK, PAGE_SHIFT, PROT_W, PROT_X};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::NonNull;

pub(crate) const HOT_VISITS: u32 = 32;
pub(crate) const EXTRA_DECLINED: u32 = HOT_VISITS + 1;
pub(crate) const FIRST_BLOCK: u32 = EXTRA_DECLINED + 1;
const BLOCK_LIMIT: usize = 128;
const MIN_BLOCK: usize = 3;
const CODE_CAPACITY: usize = 8 * 1024 * 1024;
const EXTRA_CAPACITY: usize = 4 * 1024 * 1024;
const MAX_BLOCKS: usize = 1 << 17;
const _: () = assert!(MAX_BLOCKS + (FIRST_BLOCK as usize) < (1 << 18));
const READ_WRITE: i32 = 1 | 2;
const READ_EXECUTE: i32 = 1 | 4;
const PROFILE: bool = option_env!("PQ_JIT_PROFILE").is_some();

/// Make the instruction after an unsupported operation eligible as a new hot entry.
pub(crate) fn restart_after(inst: &crate::inst::Inst, thumb: bool) -> bool {
    use crate::inst::Op;
    matches!(inst.op, Op::B | Op::Cbz | Op::Ldm | Op::Stm)
        || !emit::supports(inst)
        || (thumb && inst.cond != 14)
}

type BlockCode = unsafe extern "C" fn(*mut State, *const usize, u64) -> u64;

#[derive(Clone, Copy)]
struct Block {
    code: BlockCode,
    end: u32,
    instructions: u64,
}

#[derive(Default)]
pub(crate) struct Jit {
    blocks: Vec<Block>,
    published: HashMap<u32, u32>,
    arena: Option<CodeArena>,
    extra: Option<CodeArena>,
    epoch: u64,
    disabled: bool,
    pub(crate) started: bool,
    profile: Profile,
}

#[derive(Default)]
struct Profile {
    probes: u64,
    compilations: u64,
    blocks: u64,
    compile_micros: u64,
    calls: u64,
    partial: u64,
    retired: u64,
    resets: u64,
    restored: u64,
    last_report: u64,
}

/// Include only supported instructions with the same condition. A single host
/// branch can skip the whole sequence, and reaching any marked instruction stays interpreted.
fn include_uniform_it(
    mem: &mut Memory,
    ops: &mut Vec<(u32, crate::inst::Inst)>,
    start: u32,
    instruction: crate::inst::Inst,
    marks: Option<&[u64; 32]>,
    word: &mut u32,
) -> Option<u32> {
    let mut it = instruction.imm as u8;
    let condition = it >> 4;
    let mask = it & 15;
    if condition >= 14 || mask == 0 {
        return None;
    }
    let arms = 4 - mask.trailing_zeros() as usize;
    if ops.len() + arms + 1 > BLOCK_LIMIT {
        return None;
    }

    let page = start >> PAGE_SHIFT;
    let mut pc = start.checked_add(2)?;
    let mut group = [(start, instruction); 4];
    for slot in &mut group[..arms] {
        if it >> 4 != condition || pc >> PAGE_SHIFT != page || pc & PAGE_MASK > PAGE_MASK - 3 {
            return None;
        }
        let bit = (pc & PAGE_MASK) as usize >> 1;
        if marks.is_some_and(|bits| bits[bit >> 6] & (1 << (bit & 63)) != 0) {
            return None;
        }
        let arm = emit::uniform_it_arm(specialize(Cpu::decode_at(mem, pc, true, word).ok()?))?;
        *slot = (pc, arm);
        pc = pc.checked_add(u32::from(arm.len))?;
        it = crate::fast::advance_it(it);
    }
    ops.push((start, instruction));
    ops.extend_from_slice(&group[..arms]);
    Some(pc)
}

impl Jit {
    pub(crate) fn enabled(&self) -> bool {
        #[cfg(target_os = "ios")]
        if !ios::available() {
            return false;
        }
        // A Mac can run the interpreter of the iOS build, which includes an unused JIT.
        #[cfg(target_os = "macos")]
        {
            static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if *OFF.get_or_init(|| std::env::var_os("PQ_JIT").is_some_and(|value| value == "0")) {
                return false;
            }
        }
        !self.disabled
    }

    pub(crate) fn compile(
        &mut self,
        mem: &mut Memory,
        pc: u32,
        thumb: bool,
        epoch: u64,
        marks: Option<&[u64; 32]>,
        reentry: bool,
    ) -> Option<u32> {
        let alignment = if thumb { 1 } else { 3 };
        if self.disabled || pc & alignment != 0 {
            return None;
        }
        if self.epoch != epoch {
            self.epoch = epoch;
            self.blocks.clear();
            self.published.clear();
            if PROFILE {
                self.profile.resets += 1;
            }
            if let Some(arena) = &mut self.arena {
                arena.used = 0;
            }
            if let Some(arena) = &mut self.extra {
                arena.used = 0;
            }
        }
        let key = pc | u32::from(thumb);
        if let Some(&handle) = self.published.get(&key) {
            return Some(handle);
        }
        if self.blocks.len() == MAX_BLOCKS {
            return None;
        }
        let start = PROFILE.then(std::time::Instant::now);
        let block = self.compile_block(mem, pc, thumb, marks, reentry);
        if let Some(start) = start {
            self.profile.compilations += 1;
            self.profile.blocks += u64::from(block.is_some());
            self.profile.compile_micros += start.elapsed().as_micros() as u64;
        }
        let block = block?;
        let handle = FIRST_BLOCK + self.blocks.len() as u32;
        self.blocks.push(block);
        self.published.insert(key, handle);
        Some(handle)
    }

    // A decode-cache alias does not invalidate immutable published code. Recover its
    // handle on a miss, with the same epoch and execution mode as the original block.
    #[inline(never)]
    pub(crate) fn restore(&mut self, pc: u32, thumb: bool, epoch: u64) -> Option<u32> {
        if self.epoch != epoch || self.disabled {
            return None;
        }
        let hit = self.published.get(&(pc | u32::from(thumb))).copied();
        if PROFILE || cfg!(test) {
            self.profile.restored += u64::from(hit.is_some());
        }
        hit
    }

    #[cfg(test)]
    pub(crate) fn restored(&self) -> u64 {
        self.profile.restored
    }

    #[cfg(test)]
    pub(crate) fn disable_for_test(&mut self) {
        self.disabled = true;
    }

    #[cfg(test)]
    #[inline(always)]
    pub(crate) fn execute(
        &mut self,
        mem: &Memory,
        state: &mut State,
        until: u32,
        budget: u64,
        epoch: u64,
        handle: u32,
    ) -> Option<(u32, u64)> {
        if self.epoch != epoch {
            return None;
        }
        self.execute_cached(mem, state, until, budget, handle)
    }

    /// Execute a block whose handle was validated against the current code epoch
    /// by the CPU cache lookup. `run_cached_jit` only passes handles that passed
    /// that check; ordinary callers should use `execute`.
    #[inline(always)]
    pub(crate) fn execute_cached(
        &mut self,
        mem: &Memory,
        state: &mut State,
        until: u32,
        budget: u64,
        handle: u32,
    ) -> Option<(u32, u64)> {
        if PROFILE {
            self.profile.probes += 1;
        }
        let block = *self.blocks.get((handle - FIRST_BLOCK) as usize)?;
        if budget < block.instructions || (state.r[15]..block.end).contains(&until) {
            return None;
        }

        // The dispatch call owns the sole active CPU for this memory. The host code takes only
        // that CPU's state and page table and can access guest memory only through checked entries.
        let loop_limit = if budget >= emit::LOOP_BATCH_MIN {
            budget.min(emit::LOOP_BATCH_MAX)
        } else {
            block.instructions
        };
        let result = unsafe { (block.code)(state, mem.jit_table(), loop_limit) };
        let retired = u64::from(result as u32);
        if PROFILE {
            self.profile.calls += 1;
            self.profile.partial += u64::from(retired < block.instructions);
            self.profile.retired += retired;
        }
        if retired == 0 {
            return None;
        }
        if !self.started {
            self.started = true;
            log_status(c"JIT executed its first ARMv7 block");
        }
        Some(((result >> 32) as u32, retired))
    }

    fn compile_block(
        &mut self,
        mem: &mut Memory,
        start: u32,
        thumb: bool,
        marks: Option<&[u64; 32]>,
        reentry: bool,
    ) -> Option<Block> {
        let page = start >> PAGE_SHIFT;
        if mem.entry(page as usize) & (PROT_X | PROT_W) != PROT_X {
            return None;
        }
        let mut pc = start;
        let mut ops = Vec::with_capacity(BLOCK_LIMIT);
        let mut word = 0;
        while ops.len() < BLOCK_LIMIT && pc >> PAGE_SHIFT == page && pc & PAGE_MASK <= PAGE_MASK - 3
        {
            let halfword = (pc & PAGE_MASK) as usize >> 1;
            if marks.is_some_and(|bits| bits[halfword >> 6] & (1 << (halfword & 63)) != 0) {
                break;
            }
            let Ok(inst) = Cpu::decode_at(mem, pc, thumb, &mut word) else {
                break;
            };
            let inst = specialize(inst);
            if thumb && inst.op == crate::inst::Op::It {
                let Some(next) = include_uniform_it(mem, &mut ops, pc, inst, marks, &mut word)
                else {
                    break;
                };
                pc = next;
                continue;
            }
            if !emit::supports(&inst) || (thumb && inst.cond != 14 && inst.op != crate::inst::Op::B)
            {
                break;
            }
            let Some(next) = pc.checked_add(u32::from(inst.len)) else {
                break;
            };
            let at = pc;
            let branch_target = emit::branch_target(at, &inst, thumb);
            ops.push((at, inst));
            pc = next;
            if emit::terminates(&inst) {
                let can_continue = branch_target.is_some_and(|target| {
                    target >= next
                        && target > at
                        && target >> PAGE_SHIFT == page
                        && target - next <= 4 * (BLOCK_LIMIT - ops.len()) as u32
                });
                if !can_continue {
                    break;
                }
            }
        }
        // A forward conditional branch can continue only when its target was decoded too.
        // Otherwise it stays the block's terminating instruction; everything decoded after it
        // is dropped.
        // Dropping a suffix can also remove the target of an earlier forward branch. Walk
        // backwards in that case until every local branch still has its label.
        while let Some(index) = ops.iter().enumerate().find_map(|(index, &(at, ref inst))| {
            let target = emit::branch_target(at, inst, thumb)?;
            (target > at
                && index + 1 < ops.len()
                && !ops[index + 1..].iter().any(|&(address, _)| address == target))
            .then_some(index)
        }) {
            let (at, inst) = ops[index];
            pc = at.wrapping_add(u32::from(inst.len));
            ops.truncate(index + 1);
        }
        if ops.len() < MIN_BLOCK {
            return None;
        }

        // Extra entries discovered inside interpreted runs cannot fill the arena
        // reserved for normal control-flow entries.
        let (arena, capacity) = if reentry {
            (&mut self.extra, EXTRA_CAPACITY)
        } else {
            (&mut self.arena, CODE_CAPACITY)
        };
        if arena.is_none() {
            *arena = CodeArena::new(capacity);
        }
        let Some(arena) = arena.as_mut() else {
            if !reentry {
                self.disable();
            }
            return None;
        };
        let words = emit::emit(&ops, pc, thumb);
        let code = match arena.publish(&words) {
            Ok(Some(code)) => code,
            Ok(None) => return None, // The fixed-size arena can be reused on the next code epoch.
            Err(()) => {
                self.disable();
                return None;
            }
        };
        mem.set_page_flag(start, u64::from(pc - start), CODE, true);
        Some(Block {
            code,
            end: pc,
            instructions: ops.len() as u64,
        })
    }

    #[inline]
    pub(crate) fn report(&mut self, guest_instructions: u64) {
        if !PROFILE || guest_instructions.saturating_sub(self.profile.last_report) < (1 << 24) {
            return;
        }
        let p = &mut self.profile;
        p.last_report = guest_instructions;
        let message = format!(
            "JIT {:p} guest={} native={} probes={} calls={} partial={} compiled={}/{} compile_us={} resets={} code_bytes={} extra_bytes={} restored={}",
            p, guest_instructions, p.retired, p.probes, p.calls, p.partial, p.blocks,
            p.compilations, p.compile_micros, p.resets,
            self.arena.as_ref().map_or(0, |arena| arena.used),
            self.extra.as_ref().map_or(0, |arena| arena.used), p.restored,
        );
        if let Ok(message) = std::ffi::CString::new(message) {
            log_status(&message);
        }
    }

    fn disable(&mut self) {
        self.disabled = true;
        self.blocks.clear();
        self.published.clear();
        self.arena = None;
        self.extra = None;
        log_status(c"JIT could not publish executable code. Using the interpreter.");
    }
}

struct CodeArena {
    base: NonNull<u8>,
    #[cfg(target_os = "ios")]
    prepared: Option<ios::Lease>,
    page_size: usize,
    used: usize,
    capacity: usize,
}

impl CodeArena {
    fn new(capacity: usize) -> Option<Self> {
        let page_size = host_page();
        if !page_size.is_power_of_two() || capacity % page_size != 0 {
            return None;
        }
        #[cfg(target_os = "ios")]
        let prepared = ios::Lease::acquire(capacity).ok()?;
        #[cfg(target_os = "ios")]
        let base = if let Some(lease) = &prepared {
            lease.executable()
        } else {
            NonNull::new(unsafe { host_alloc(capacity) })?
        };
        #[cfg(not(target_os = "ios"))]
        let base = NonNull::new(unsafe { host_alloc(capacity) })?;
        Some(Self {
            base,
            #[cfg(target_os = "ios")]
            prepared,
            page_size,
            used: 0,
            capacity,
        })
    }

    fn publish(&mut self, words: &[u32]) -> Result<Option<BlockCode>, ()> {
        let start = self.used.next_multiple_of(16);
        let length = std::mem::size_of_val(words);
        let end = start + length;
        if end > self.capacity {
            return Ok(None);
        }
        let destination = unsafe { self.base.as_ptr().add(start) };
        #[cfg(target_os = "ios")]
        if let Some(lease) = &self.prepared {
            unsafe { lease.publish(start, words, destination) };
            self.used = end;
            return Ok(Some(unsafe { std::mem::transmute::<*mut u8, BlockCode>(destination) }));
        }
        let first_page = start & !(self.page_size - 1);
        let mapped_size = end.next_multiple_of(self.page_size) - first_page;
        // This CPU cannot run another block while publishing. Reused pages are made writable
        // without execute permission and are switched back to RX before this function returns.
        unsafe {
            let page = self.base.as_ptr().add(first_page).cast();
            if mprotect(page, mapped_size, READ_WRITE) != 0 {
                return Err(());
            }
            std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(), destination, length);
            flush_icache(destination, length);
            if mprotect(page, mapped_size, READ_EXECUTE) != 0 {
                return Err(());
            }
            #[cfg(target_os = "ios")]
            if !ios::check_legacy_executable(page, mapped_size) {
                return Err(());
            }
            self.used = end;
            Ok(Some(std::mem::transmute::<*mut u8, BlockCode>(destination)))
        }
    }
}

impl Drop for CodeArena {
    fn drop(&mut self) {
        #[cfg(target_os = "ios")]
        if self.prepared.is_some() {
            return;
        }
        unsafe { munmap(self.base.as_ptr().cast(), self.capacity) };
    }
}

extern "C" {
    fn mprotect(address: *mut c_void, size: usize, protection: i32) -> i32;
    fn munmap(address: *mut c_void, size: usize) -> i32;
}

#[cfg(target_os = "android")]
unsafe fn flush_icache(address: *mut u8, size: usize) {
    use std::arch::asm;

    let cache_type: usize;
    asm!("mrs {value}, ctr_el0", value = out(reg) cache_type, options(nostack, preserves_flags));
    let start = address as usize;
    let end = start + size;
    let data_line = 4 << ((cache_type >> 16) & 15);
    let instruction_line = 4 << (cache_type & 15);
    for line in ((start & !(data_line - 1))..end).step_by(data_line) {
        asm!("dc cvau, {line}", line = in(reg) line, options(nostack, preserves_flags));
    }
    asm!("dsb ish", options(nostack, preserves_flags));
    for line in ((start & !(instruction_line - 1))..end).step_by(instruction_line) {
        asm!("ic ivau, {line}", line = in(reg) line, options(nostack, preserves_flags));
    }
    asm!("dsb ish", "isb", options(nostack, preserves_flags));
}

#[cfg(target_vendor = "apple")]
unsafe fn flush_icache(address: *mut u8, size: usize) {
    extern "C" {
        fn sys_icache_invalidate(address: *mut c_void, size: usize);
    }
    sys_icache_invalidate(address.cast(), size);
}

#[cfg(target_os = "android")]
fn log_status(message: &std::ffi::CStr) {
    #[link(name = "log")]
    extern "C" {
        fn __android_log_write(
            priority: i32,
            tag: *const std::ffi::c_char,
            message: *const std::ffi::c_char,
        ) -> i32;
    }
    unsafe { __android_log_write(4, c"PortQuarryJit".as_ptr(), message.as_ptr()) };
}

#[cfg(target_os = "ios")]
fn log_status(message: &std::ffi::CStr) {
    log_ios_text(&message.to_string_lossy());
}

#[cfg(target_os = "ios")]
fn log_ios_text(message: &str) {
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    let _ = writeln!(std::io::stderr(), "PortQuarry: {message}");
    if let Some(path) = std::env::var_os("PQ_JIT_LOG") {
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
            let line = format!("{}.{:03} {message}\n", time.as_secs(), time.subsec_millis());
            let _ = file.write_all(line.as_bytes());
        }
    }
}

#[cfg(target_os = "macos")]
fn log_status(_: &std::ffi::CStr) {}
