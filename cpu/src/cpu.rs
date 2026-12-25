//! Processor state and the integer instruction set.

use crate::inst::*;
use crate::mem::{Fault, Memory, CODE, PAGE_SHIFT};
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::Ordering::Relaxed;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct State {
    pub r: [u32; 16],
    pub d: [u64; 32],
    pub fpscr: u32,
    pub fpexc: u32,
    pub cpacr: u32,
    pub tls_ro: u32,
    pub tls_rw: u32,
    pub excl_addr: u32,
    pub excl_value: u64,
    pub excl_valid: bool,
    pub n: bool,
    pub z: bool,
    pub c: bool,
    pub v: bool,
    pub q: bool,
    pub thumb: bool,
    pub ge: u8,
    pub it: u8,
}

impl State {
    pub fn new() -> State {
        State {
            r: [0; 16],
            d: [0; 32],
            fpscr: 0,
            fpexc: 0,
            cpacr: 0,
            tls_ro: 0,
            tls_rw: 0,
            excl_addr: 0,
            excl_value: 0,
            excl_valid: false,
            n: false,
            z: false,
            c: false,
            v: false,
            q: false,
            thumb: false,
            ge: 0,
            it: 0,
        }
    }

    pub fn apsr(&self) -> u32 {
        (self.n as u32) << 31 | (self.z as u32) << 30 | (self.c as u32) << 29 | (self.v as u32) << 28 | (self.q as u32) << 27 | (self.ge as u32) << 16
    }

    pub fn cpsr(&self) -> u32 {
        let it = self.it as u32;
        self.apsr() | (it & 3) << 25 | (it >> 2) << 10 | (self.thumb as u32) << 5 | 0x10
    }

    pub fn set_apsr(&mut self, value: u32, flags: bool, ge: bool) {
        if flags {
            self.n = value >> 31 != 0;
            self.z = value >> 30 & 1 != 0;
            self.c = value >> 29 & 1 != 0;
            self.v = value >> 28 & 1 != 0;
            self.q = value >> 27 & 1 != 0;
        }
        if ge {
            self.ge = (value >> 16 & 15) as u8;
        }
    }

    pub fn set_cpsr(&mut self, value: u32) {
        self.set_apsr(value, true, true);
        self.thumb = value >> 5 & 1 != 0;
        self.it = ((value >> 25 & 3) | (value >> 10 & 0x3f) << 2) as u8;
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Trap {
    Fault(Fault),
    Undefined,
    Unimplemented,
    Svc,
    Bkpt,
}

impl From<Fault> for Trap {
    fn from(fault: Fault) -> Trap {
        Trap::Fault(fault)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Count,
    Svc,
    Break,
    Fault,
    Undefined,
    Unimplemented,
    Bkpt,
    Requested,
    Until,
}

/// Decoded instructions are cached in a direct-mapped table indexed by address.
const CACHE_BITS: u32 = 19;
const CACHE_TAG_BITS: u32 = 32 - CACHE_BITS;
const CACHE_TAG_MASK: u32 = (1 << CACHE_TAG_BITS) - 1;
#[cfg(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
const CACHE_ENDS_BLOCK: u32 = 1 << 31;
const PACK_JIT_CACHE_TAGS: bool = cfg!(all(
    feature = "jit",
    target_arch = "aarch64",
    any(target_os = "android", target_os = "ios", target_os = "macos")
));

#[inline(always)]
fn jit_cache_tag(pc: u32, thumb: bool) -> u32 {
    ((pc >> CACHE_BITS) & !1) | ((pc | u32::from(thumb)) & 1)
}

#[derive(Clone, Copy)]
struct Cached {
    /// The PC and Thumb bit. JIT builds store only the PC bits above the cache index
    /// and use the freed bits for the JIT tier.
    key: u32,
    epoch: u32,
    inst: Inst,
}

/// Spreads a guest address over the hash table: the native routines are looked up thousands of
/// times in a frame, and their addresses come from the program, not from an attacker.
#[derive(Clone, Copy, Default)]
pub struct AddressHasher(u64);

impl Hasher for AddressHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u32(self.0 as u32 ^ u32::from(byte));
        }
    }

    fn write_u32(&mut self, address: u32) {
        self.0 = u64::from(address).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(32);
    }
}

/// Straight runs of decoded instructions, found by the address they start at. A run ends where
/// execution usually leaves it, and before any address that has a breakpoint or native routine.
///
/// `insts` is a ring: when it is full, new runs overwrite the oldest ones, and a run is valid
/// while it was written in the current lap or lies beyond the write position of the last one.
struct Blocks {
    /// Allocated zeroed on first use, so that only the slots a thread touches take memory.
    table: Vec<BlockRef>,
    insts: Vec<crate::fast::Fast>,
    /// Where the next run is written.
    write: u32,
    lap: u32,
}

#[derive(Clone, Copy)]
struct BlockRef {
    /// The PC and Thumb bit of the first instruction, with the top bit flipped so that a zeroed
    /// slot matches no address the guest runs.
    key: u32,
    epoch: u32,
    start: u32,
    lap: u32,
    len: u16,
    /// Guest bytes that the run covers.
    bytes: u16,
}

const BLOCK_BITS: u32 = 18;
const BLOCK_LONGEST: usize = 32;
const BLOCK_ARENA: usize = 1 << 19;
const KEY_FLIP: u32 = 0x8000_0000;

impl Blocks {
    #[inline(always)]
    fn slot(pc: u32) -> usize {
        ((pc >> 1) ^ (pc >> 19)) as usize & ((1 << BLOCK_BITS) - 1)
    }

    #[inline(always)]
    fn valid(&self, block: &BlockRef, key: u32, epoch: u32) -> bool {
        block.key == key ^ KEY_FLIP
            && block.epoch == epoch
            && (block.lap == self.lap || (block.lap.wrapping_add(1) == self.lap && block.start >= self.write))
    }
}

pub struct Cpu {
    pub st: State,
    pub mem: Memory,
    /// Address of the next instruction while one is executing.
    pub npc: u32,
    pub in_it: bool,
    pub breaks: HashSet<u32>,
    /// Entry addresses of guest routines that have a native equivalent, with its number.
    pub natives: HashMap<u32, u32, BuildHasherDefault<AddressHasher>>,
    /// Per guest page, one more than the index in `mark_bits` of its bitmap; zero for a page
    /// without a breakpoint or native routine.
    mark_slot: Vec<u16>,
    /// One bit per two bytes of a page: the addresses that `breaks` or `natives` hold.
    mark_bits: Vec<[u64; 32]>,
    pub skip_break: bool,
    pub stop_requested: std::sync::atomic::AtomicBool,
    /// A second core on the first one's memory. It leaves the PC on a supervisor call instead
    /// of after it, so that the first core can repeat the call and have it served.
    pub side: bool,
    /// On the first core: its second core, if it has one. On the second: the first.
    pub companion: *mut Cpu,
    /// Shared by the two cores.
    pub link: *mut Link,
    pub last_fault: Fault,
    /// Encoding of the instruction that raised the last undefined or unimplemented trap.
    pub last_word: u32,
    pub executed: u64,
    cache: Vec<Cached>,
    blocks: Blocks,
    #[cfg(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
    jit: crate::jit::Jit,
    pub cache_misses: u64,
    /// Set while native routines are being compared with the guest code they stand for.
    pub check: Option<Box<Check>>,
    pub(crate) spans: Option<Box<crate::span::Spans>>,
    /// The trap of the last fast handler that returned `fast::TRAP`.
    pub(crate) fast_trap: Trap,
}

/// How the first core stops the second one while it changes the memory map.
#[derive(Default)]
pub struct Link {
    /// The first core wants the second one out of its run loop.
    pub hold: std::sync::atomic::AtomicBool,
    /// The second core is executing guest code.
    pub running: std::sync::atomic::AtomicBool,
    /// The host asked the second core to stop, as opposed to the first core holding it while
    /// the memory map changes; both end its run through `stop_requested`.
    pub asked: std::sync::atomic::AtomicBool,
}

/// Bookkeeping of the native-routine check: per routine number, how often it ran, declined
/// and differed from the guest code.
#[derive(Default)]
pub struct Check {
    /// Inside the guest run that a native routine is compared with.
    reference: bool,
    pub counts: HashMap<u32, [u64; 3]>,
    reported: u32,
}

impl Drop for Check {
    fn drop(&mut self) {
        let mut counts: Vec<_> = self.counts.iter().collect();
        counts.sort();
        for (id, [ran, declined, differed]) in counts {
            eprintln!("native routine {id}: ran {ran}, declined {declined}, differed {differed}");
        }
    }
}

#[inline(always)]
pub(crate) fn add_with_carry(x: u32, y: u32, carry: bool) -> (u32, bool, bool) {
    let wide = x as u64 + y as u64 + carry as u64;
    let result = wide as u32;
    let overflow = (!(x ^ y) & (x ^ result)) >> 31 != 0;
    (result, wide >> 32 != 0, overflow)
}

/// Rewrites the commonest instruction forms into ops that `Cpu::step` runs without the general
/// decoding of operands. The meaning of the instruction does not change.
pub fn specialize(mut i: Inst) -> Inst {
    match i.op {
        Op::Dp => {
            let register = i.k == K_SHIFT_IMM && i.rs == SH_LSL && i.b == 0 && i.rm != 15;
            let immediate = i.k == K_IMM;
            let op = match i.a {
                DP_MOV if i.s == S_NO && i.rd != 15 && register => Op::MovReg,
                DP_MOV if i.s == S_NO && i.rd != 15 && immediate => Op::MovImm,
                DP_ADD if i.s == S_NO && i.rd != 15 && i.rn != 15 && register => Op::AddReg,
                DP_ADD if i.s == S_NO && i.rd != 15 && i.rn != 15 && immediate => Op::AddImm,
                DP_SUB if i.s == S_NO && i.rd != 15 && i.rn != 15 && immediate => Op::SubImm,
                DP_MOV if i.rd != 15 && immediate => Op::MovImmFlags,
                DP_ADD if i.rd != 15 && i.rn != 15 && immediate => Op::AddImmFlags,
                DP_SUB if i.rd != 15 && i.rn != 15 && immediate => Op::SubImmFlags,
                DP_CMP if i.s == S_YES && i.rn != 15 && register => Op::CmpReg,
                DP_CMP if i.s == S_YES && i.rn != 15 && immediate => Op::CmpImm,
                _ => Op::Dp,
            };
            i.op = op;
        }
        Op::Load | Op::Store if i.a == LS_WORD && i.f == F_INDEX | F_ADD && i.rd != 15 && i.rn != 15 => {
            i.op = if i.op == Op::Load { Op::LoadWord } else { Op::StoreWord };
        }
        Op::Simd => crate::simd::specialize(&mut i),
        _ => {}
    }
    i
}

#[inline(always)]
pub fn shift_c(value: u32, kind: u8, amount: u32, carry: bool) -> (u32, bool) {
    if kind == SH_RRX {
        return ((carry as u32) << 31 | value >> 1, value & 1 != 0);
    }
    if amount == 0 {
        return (value, carry);
    }
    match kind {
        SH_LSL => match amount {
            1..=31 => (value << amount, value >> (32 - amount) & 1 != 0),
            32 => (0, value & 1 != 0),
            _ => (0, false),
        },
        SH_LSR => match amount {
            1..=31 => (value >> amount, value >> (amount - 1) & 1 != 0),
            32 => (0, value >> 31 != 0),
            _ => (0, false),
        },
        SH_ASR => match amount {
            1..=31 => (((value as i32) >> amount) as u32, value >> (amount - 1) & 1 != 0),
            _ => (((value as i32) >> 31) as u32, value >> 31 != 0),
        },
        _ => {
            let result = value.rotate_right(amount & 31);
            (result, result >> 31 != 0)
        }
    }
}

fn signed_sat(value: i64, bits: u32) -> (u32, bool) {
    let high = (1i64 << (bits - 1)) - 1;
    let low = -(1i64 << (bits - 1));
    if value > high {
        (high as u32, true)
    } else if value < low {
        (low as u32, true)
    } else {
        (value as u32, false)
    }
}

fn unsigned_sat(value: i64, bits: u32) -> (u32, bool) {
    let high = (1i64 << bits) - 1;
    if value > high {
        (high as u32, true)
    } else if value < 0 {
        (0, true)
    } else {
        (value as u32, false)
    }
}

impl Cpu {
    pub fn new() -> Cpu {
        Cpu {
            st: State::new(),
            mem: Memory::new(),
            npc: 0,
            in_it: false,
            breaks: HashSet::new(),
            natives: HashMap::default(),
            mark_slot: vec![0; 1 << (32 - PAGE_SHIFT)],
            mark_bits: Vec::new(),
            skip_break: false,
            stop_requested: std::sync::atomic::AtomicBool::new(false),
            side: false,
            companion: std::ptr::null_mut(),
            link: std::ptr::null_mut(),
            last_fault: Fault { address: 0, access: 0, size: 0, protection: false },
            last_word: 0,
            executed: 0,
            cache: vec![Cached { key: u32::MAX, epoch: 0, inst: Inst::new(Op::Undefined, 4) }; 1 << CACHE_BITS],
            #[cfg(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
            jit: crate::jit::Jit::default(),
            blocks: Blocks { table: Vec::new(), insts: Vec::new(), write: 0, lap: 0 },
            cache_misses: 0,
            check: crate::mem::LOG_WRITES.load(Relaxed).then(Box::default),
            spans: None,
            fast_trap: Trap::Undefined,
        }
    }

    /// Notes that `address` needs attention before the instruction there runs.
    pub fn mark(&mut self, address: u32) {
        let page = (address >> PAGE_SHIFT) as usize;
        if self.mark_slot[page] == 0 {
            self.mark_bits.push([0; 32]);
            self.mark_slot[page] = self.mark_bits.len() as u16;
        }
        let bit = (address as usize & ((1 << PAGE_SHIFT) - 1)) >> 1;
        let bits = &mut self.mark_bits[self.mark_slot[page] as usize - 1][bit >> 6];
        let bit = 1 << (bit & 63);
        // Decoded runs stop short of marked addresses, so a new one makes them stale.
        let new_mark = *bits & bit == 0;
        *bits |= bit;
        if new_mark {
            self.mem.bump_epoch("mark");
        }
    }

    #[cfg(test)]
    pub(crate) fn disable_jit_for_test(&mut self) {
        self.jit.disable_for_test();
    }

    /// Whether a native block has run and the CPU is still using the JIT.
    pub fn jit_active(&self) -> bool {
        #[cfg(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
        {
            self.jit.started && self.jit.enabled()
        }
        #[cfg(not(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos"))))]
        {
            false
        }
    }

    #[cfg(all(test, feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
    pub(crate) fn jit_restored(&self) -> u64 {
        self.jit.restored()
    }

    /// Reads a register as an instruction operand; the PC reads ahead.
    #[inline(always)]
    pub fn reg(&self, index: u8) -> u32 {
        if index == 15 {
            self.st.r[15].wrapping_add(if self.st.thumb { 4 } else { 8 })
        } else {
            self.st.r[index as usize & 15]
        }
    }

    #[inline(always)]
    fn branch_to(&mut self, address: u32) {
        self.npc = if self.st.thumb { address & !1 } else { address & !3 };
    }

    #[inline(always)]
    fn bx_write(&mut self, address: u32) {
        if address & 1 != 0 {
            self.st.thumb = true;
            self.npc = address & !1;
        } else {
            self.st.thumb = false;
            self.npc = address & !3;
        }
    }

    #[inline(always)]
    pub(crate) fn condition(&self, cond: u8) -> bool {
        let st = &self.st;
        let base = match cond >> 1 {
            0 => st.z,
            1 => st.c,
            2 => st.n,
            3 => st.v,
            4 => st.c && !st.z,
            5 => st.n == st.v,
            6 => st.n == st.v && !st.z,
            _ => true,
        };
        if cond & 1 != 0 && cond != 15 {
            !base
        } else {
            base
        }
    }

    #[inline(always)]
    fn set_nz(&mut self, value: u32) {
        self.st.n = value >> 31 != 0;
        self.st.z = value == 0;
    }

    fn offset_shift(&self, i: &Inst) -> u32 {
        shift_c(self.reg(i.rm), i.rs, i.b as u32, self.st.c).0
    }

    /// Computes `(address, written-back base)` for a load or store.
    #[inline(always)]
    fn address(&self, i: &Inst, offset: u32) -> (u32, u32) {
        let base = if i.f & F_ALIGN_PC != 0 { self.reg(15) & !3 } else { self.reg(i.rn) };
        let moved = if i.f & F_ADD != 0 { base.wrapping_add(offset) } else { base.wrapping_sub(offset) };
        (if i.f & F_INDEX != 0 { moved } else { base }, moved)
    }

    #[inline(always)]
    pub fn fetch(&mut self) -> Result<Inst, Trap> {
        Self::decode_at(&mut self.mem, self.st.r[15], self.st.thumb, &mut self.last_word)
    }

    #[inline(always)]
    pub(crate) fn decode_at(mem: &mut Memory, pc: u32, thumb: bool, last_word: &mut u32) -> Result<Inst, Trap> {
        if thumb {
            let hw = mem.fetch16(pc)? as u32;
            if hw >> 11 >= 0x1d {
                let hw2 = mem.fetch16(pc.wrapping_add(2))? as u32;
                *last_word = hw << 16 | hw2;
                Ok(crate::thumb::decode32(hw, hw2))
            } else {
                *last_word = hw;
                Ok(crate::thumb::decode16(hw))
            }
        } else {
            let word = mem.fetch32(pc)?;
            *last_word = word;
            Ok(crate::arm::decode(word))
        }
    }

    /// Executes one decoded instruction at the current PC.
    #[inline(always)]
    pub fn step(&mut self, i: &Inst) -> Result<(), Trap> {
        let pc = self.st.r[15];
        self.npc = pc.wrapping_add(i.len as u32);
        let it = self.st.it;
        let cond;
        if it != 0 && i.op != Op::It {
            self.in_it = true;
            cond = it >> 4;
            self.st.it = if it & 7 == 0 { 0 } else { (it & 0xe0) | ((it << 1) & 0x1f) };
        } else {
            self.in_it = false;
            cond = i.cond;
        }
        if cond >= 14 || self.condition(cond) {
            let (rd, rn, rm) = (i.rd as usize & 15, i.rn as usize & 15, i.rm as usize & 15);
            let outcome = match i.op {
                Op::MovReg => {
                    self.st.r[rd] = self.st.r[rm];
                    Ok(())
                }
                Op::MovImm => {
                    self.st.r[rd] = i.imm;
                    Ok(())
                }
                Op::AddReg => {
                    self.st.r[rd] = self.st.r[rn].wrapping_add(self.st.r[rm]);
                    Ok(())
                }
                Op::AddImm => {
                    self.st.r[rd] = self.st.r[rn].wrapping_add(i.imm);
                    Ok(())
                }
                Op::SubImm => {
                    self.st.r[rd] = self.st.r[rn].wrapping_sub(i.imm);
                    Ok(())
                }
                Op::MovImmFlags => {
                    self.st.r[rd] = i.imm;
                    if i.s == S_YES || !self.in_it {
                        self.set_nz(i.imm);
                        // A rotated immediate carries its top bit out; `b` records whether one was.
                        if i.b != 0 {
                            self.st.c = i.b != 1;
                        }
                    }
                    Ok(())
                }
                Op::AddImmFlags | Op::SubImmFlags => {
                    let (result, carry, overflow) = if i.op == Op::AddImmFlags {
                        add_with_carry(self.st.r[rn], i.imm, false)
                    } else {
                        add_with_carry(self.st.r[rn], !i.imm, true)
                    };
                    self.st.r[rd] = result;
                    if i.s == S_YES || !self.in_it {
                        self.set_nz(result);
                        self.st.c = carry;
                        self.st.v = overflow;
                    }
                    Ok(())
                }
                Op::B => {
                    let ahead = if self.st.thumb { 4 } else { 8 };
                    self.branch_to(pc.wrapping_add(ahead).wrapping_add(i.imm));
                    Ok(())
                }
                Op::It => {
                    self.st.it = i.imm as u8;
                    Ok(())
                }
                Op::Movw => {
                    self.st.r[rd] = i.imm;
                    Ok(())
                }
                Op::CmpReg | Op::CmpImm => {
                    let operand = if i.op == Op::CmpReg { self.st.r[rm] } else { i.imm };
                    let (result, carry, overflow) = add_with_carry(self.st.r[rn], !operand, true);
                    self.set_nz(result);
                    self.st.c = carry;
                    self.st.v = overflow;
                    Ok(())
                }
                Op::LoadWord => match self.mem.read32(self.st.r[rn].wrapping_add(i.imm)) {
                    Ok(value) => {
                        self.st.r[rd] = value;
                        Ok(())
                    }
                    Err(fault) => Err(Trap::Fault(fault)),
                },
                Op::StoreWord => {
                    let value = self.st.r[rd];
                    self.mem.write32(self.st.r[rn].wrapping_add(i.imm), value).map_err(Trap::Fault)
                }
                Op::VfpMemory => crate::simd::execute_memory(self, i),
                Op::VfpBinary => {
                    crate::simd::execute_binary(&mut self.st, i);
                    Ok(())
                }
                Op::VfpCompare => {
                    crate::simd::execute_compare(&mut self.st, i);
                    Ok(())
                }
                Op::VfpFlags => {
                    let flags = (self.st.fpscr & 0xf000_0000) | u32::from(self.st.q) << 27;
                    self.st.set_apsr(flags, true, false);
                    Ok(())
                }
                Op::NeonFloat => {
                    crate::simd::execute_float(&mut self.st, i);
                    Ok(())
                }
                Op::NeonLogic => {
                    crate::simd::execute_logic(&mut self.st, i);
                    Ok(())
                }
                _ => self.execute(i),
            };
            if let Err(trap) = outcome {
                match trap {
                    Trap::Svc if !self.side => self.st.r[15] = self.npc,
                    _ => self.st.it = it,
                }
                return Err(trap);
            }
        }
        self.st.r[15] = self.npc;
        Ok(())
    }

    /// Decodes the run of instructions that starts at `pc` and files it under that address.
    #[cold]
    #[inline(never)]
    fn decode_block(&mut self, pc: u32, thumb: bool, epoch: u64) -> Result<BlockRef, Trap> {
        if self.blocks.table.is_empty() {
            self.blocks.table = vec![BlockRef { key: 0, epoch: 0, start: 0, lap: 0, len: 0, bytes: 0 }; 1 << BLOCK_BITS];
        }
        if self.blocks.write as usize + BLOCK_LONGEST > BLOCK_ARENA {
            self.blocks.write = 0;
            self.blocks.lap = self.blocks.lap.wrapping_add(1);
        }
        let start = self.blocks.write as usize;
        let mut write = start;
        let mut address = pc;
        let mut since_it = 4;
        // The IT state before the instruction being decoded, as it will be when it runs.
        let mut it = 0u8;
        while write - start < BLOCK_LONGEST {
            if address != pc {
                let slot = self.mark_slot[(address >> PAGE_SHIFT) as usize] as usize;
                let bit = (address as usize & ((1 << PAGE_SHIFT) - 1)) >> 1;
                if slot != 0 && self.mark_bits[slot - 1][bit >> 6] >> (bit & 63) & 1 != 0 {
                    break;
                }
            }
            let mut word = 0;
            let inst = match Self::decode_at(&mut self.mem, address, thumb, &mut word) {
                Ok(inst) => inst,
                Err(trap) if address == pc => {
                    self.last_word = word;
                    return Err(trap);
                }
                Err(_) => break,
            };
            self.cache_misses += 1;
            #[cfg(feature = "profile")]
            crate::profile::decoded();
            // Writes to these pages now take the slow path, which bumps the epoch.
            self.mem.set_page_flag(address, inst.len as u64, CODE, true);
            let inst = specialize(inst);
            let fast = crate::fast::prepare(inst, address, thumb, it);
            it = if inst.op == Op::It { inst.imm as u8 } else { crate::fast::advance_it(it) };
            if write > start {
                crate::fast::fuse(&mut self.blocks.insts[write - 1], &fast);
            }
            if write == self.blocks.insts.len() {
                self.blocks.insts.push(fast);
            } else {
                self.blocks.insts[write] = fast;
            }
            write += 1;
            address = address.wrapping_add(u32::from(inst.len));
            since_it = if inst.op == Op::It { 0 } else { since_it + 1 };
            // Execution never goes on past these, unless an IT block makes them conditional. It
            // comes back after a call, but at the start of another run.
            let leaves = match inst.op {
                Op::Bx | Op::Tb | Op::Svc | Op::Bkpt | Op::Undefined => true,
                Op::B | Op::Bl | Op::BlxImm | Op::BlxReg => inst.cond >= 14,
                Op::Ldm => inst.cond >= 14 && inst.imm >> 15 & 1 != 0,
                _ => false,
            };
            if leaves && since_it > 4 {
                break;
            }
        }
        self.blocks.write = write as u32;
        let block = BlockRef {
            key: (pc | u32::from(thumb)) ^ KEY_FLIP,
            epoch: epoch as u32,
            start: start as u32,
            lap: self.blocks.lap,
            len: (write - start) as u16,
            bytes: address.wrapping_sub(pc) as u16,
        };
        self.blocks.table[Blocks::slot(pc)] = block;
        Ok(block)
    }

    #[inline]
    fn call_native(&mut self, id: u32) -> Option<crate::native::Next> {
        #[cfg(feature = "profile")]
        {
            let start = std::time::Instant::now();
            let next = crate::native::call(self, id);
            crate::profile::native(id, next.is_some(), start.elapsed());
            return next;
        }
        #[cfg(not(feature = "profile"))]
        crate::native::call(self, id)
    }

    pub fn run(&mut self, budget: u64, until: u32) -> Stop {
        #[cfg(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
        if self.jit.enabled() && self.link.is_null() && !self.side
            && self.check.is_none() && self.mem.write_log.is_none()
        {
            return self.run_loop::<true>(budget, until);
        }
        self.run_loop::<false>(budget, until)
    }

    /// Select the JIT path once so the interpreter does not keep the compiler's
    /// block-entry bookkeeping live while executing each guest instruction.
    fn run_loop<const JIT: bool>(&mut self, budget: u64, until: u32) -> Stop {
        if !self.side {
            self.stop_requested.store(false, Relaxed);
        }
        let mut left = budget;
        #[cfg(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
        let mut block_entry = true;
        #[cfg(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
        let mut reentry = false;
        // The page of the instructions being run, once it is known to hold no break address.
        let mut clear_page = u32::MAX;
        let stop = 'run: loop {
            if left == 0 {
                break Stop::Count;
            }
            let pc = self.st.r[15];
            if pc == until {
                break Stop::Until;
            }
            if pc >> PAGE_SHIFT != clear_page {
                let slot = self.mark_slot[(pc >> PAGE_SHIFT) as usize] as usize;
                if slot == 0 {
                    clear_page = pc >> PAGE_SHIFT;
                } else {
                    let bit = (pc as usize & ((1 << PAGE_SHIFT) - 1)) >> 1;
                    if self.mark_bits[slot - 1][bit >> 6] >> (bit & 63) & 1 != 0 {
                        if self.st.thumb && self.st.it == 0 {
                            if let Some(&id) = self.natives.get(&pc) {
                                #[cfg(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
                                if JIT { block_entry = true; reentry = false; }
                                if self.check.is_some() {
                                    match self.checked_native(pc, id) {
                                        Ok(true) => {
                                            self.skip_break = false;
                                            left -= 1;
                                            continue;
                                        }
                                        Ok(false) => {}
                                        Err(stop) => break stop,
                                    }
                                } else if let Some(next) = self.call_native(id) {
                                    match next {
                                        crate::native::Next::Return => {
                                            let link = self.st.r[14];
                                            self.bx_write(link);
                                            self.st.r[15] = self.npc;
                                        }
                                        crate::native::Next::Continue(address) | crate::native::Next::Resume(address, _) => {
                                            self.st.r[15] = address
                                        }
                                    }
                                    self.skip_break = false;
                                    left -= 1;
                                    if self.stop_requested.load(Relaxed) {
                                        break Stop::Requested;
                                    }
                                    continue;
                                }
                            }
                        }
                        if !self.skip_break && self.breaks.contains(&pc) {
                            break Stop::Break;
                        }
                    }
                }
                self.skip_break = false;
            }
            if !JIT && self.st.it == 0 {
                let thumb = self.st.thumb;
                let epoch = self.mem.code_epoch();
                let mut block = match self.blocks.table.get(Blocks::slot(pc)) {
                    Some(&block) if self.blocks.valid(&block, pc | u32::from(thumb), epoch as u32) => block,
                    _ => BlockRef { key: 0, epoch: 0, start: 0, lap: 0, len: 0, bytes: 0 },
                };
                if block.len == 0 {
                    block = match self.decode_block(pc, thumb, epoch) {
                        Ok(block) => block,
                        Err(trap) => break self.trap(trap),
                    };
                }
                // The whole run fits the budget and does not pass over `until`.
                if u64::from(block.len) <= left && until.wrapping_sub(pc) >= u32::from(block.bytes) {
                    // Nothing decodes into `insts` while the run executes.
                    let insts = unsafe { self.blocks.insts.as_ptr().add(block.start as usize) };
                    let len = usize::from(block.len);
                    let mut index = 0;
                    let flow = loop {
                        if index >= len {
                            break crate::fast::NEXT;
                        }
                        let fast = unsafe { &*insts.add(index) };
                        #[cfg(feature = "profile")]
                        crate::profile::instruction(fast.pc);
                        #[cfg(feature = "profile")]
                        if fast.run as usize == crate::fast::generic as usize { crate::profile::op(&fast.inst, thumb); }
                        match (fast.run)(self, fast) {
                            crate::fast::NEXT => index += 1,
                            crate::fast::SKIP => index += 2,
                            crate::fast::LEFT_FUSED => {
                                index += 2;
                                break crate::fast::LEFT;
                            }
                            flow => {
                                index += 1;
                                break flow;
                            }
                        }
                    };
                    match flow {
                        crate::fast::NEXT => {
                            self.st.r[15] = pc.wrapping_add(u32::from(block.bytes));
                            left -= index as u64;
                        }
                        crate::fast::LEFT => left -= index as u64,
                        _ => {
                            let trap = self.fast_trap;
                            left -= index as u64 - u64::from(!matches!(trap, Trap::Svc));
                            break 'run self.trap(trap);
                        }
                    }
                    if self.stop_requested.load(Relaxed) {
                        break Stop::Requested;
                    }
                    continue;
                }
            }
            let key = if PACK_JIT_CACHE_TAGS {
                jit_cache_tag(pc, self.st.thumb)
            } else {
                pc | u32::from(self.st.thumb)
            };
            let index = (pc >> 1) as usize & ((1 << CACHE_BITS) - 1);
            let code_epoch = self.mem.code_epoch();
            let epoch = code_epoch as u32;
            let cached = unsafe { self.cache.get_unchecked(index) };
            let cached_key = if PACK_JIT_CACHE_TAGS {
                cached.key & CACHE_TAG_MASK
            } else {
                cached.key
            };
            let inst = if cached_key == key && cached.epoch == epoch {
                cached.inst
            } else {
                let inst = match self.fetch() {
                    Ok(inst) => inst,
                    Err(trap) => break self.trap(trap),
                };
                self.cache_misses += 1;
                #[cfg(feature = "profile")]
                crate::profile::decoded();
                // Writes to these pages now take the slow path, which bumps the epoch.
                self.mem.set_page_flag(pc, inst.len as u64, CODE, true);
                let inst = specialize(inst);
                #[cfg(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
                let key = key | if crate::jit::restart_after(&inst, self.st.thumb) {
                    CACHE_ENDS_BLOCK
                } else {
                    0
                };
                #[cfg(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
                let key = if JIT && self.st.it == 0 {
                    key | (self.jit.restore(pc, self.st.thumb, code_epoch).unwrap_or(0) << CACHE_TAG_BITS)
                } else {
                    key
                };
                self.cache[index] = Cached { key, epoch, inst };
                inst
            };
            #[cfg(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
            let entry_key = self.cache[index].key;
            #[cfg(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
            let previous_it = self.st.it;
            #[cfg(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
            if JIT && previous_it == 0 {
                use crate::jit::{EXTRA_DECLINED, FIRST_BLOCK, HOT_VISITS};
                let mut tier = (entry_key & !CACHE_ENDS_BLOCK) >> CACHE_TAG_BITS;
                if block_entry && (tier < HOT_VISITS || (tier == EXTRA_DECLINED && !reentry)) {
                    tier = if tier == EXTRA_DECLINED { HOT_VISITS } else { tier + 1 };
                    if tier == HOT_VISITS {
                        let slot = usize::from(self.mark_slot[(pc >> PAGE_SHIFT) as usize]);
                        let marks = slot.checked_sub(1).map(|slot| &self.mark_bits[slot]);
                        tier = self.jit.compile(&mut self.mem, pc, self.st.thumb, code_epoch, marks, reentry)
                            .unwrap_or(if reentry { EXTRA_DECLINED } else { HOT_VISITS });
                    }
                    self.cache[index].key = key | (entry_key & CACHE_ENDS_BLOCK) | tier << CACHE_TAG_BITS;
                }
                if tier >= FIRST_BLOCK && !self.stop_requested.load(Relaxed) {
                    let retired = self.run_cached_jit(tier, code_epoch, left, until);
                    if retired != 0 {
                        left -= retired;
                        block_entry = true;
                        reentry = false;
                        if self.stop_requested.load(Relaxed) {
                            break Stop::Requested;
                        }
                        continue;
                    }
                }
            }
            #[cfg(feature = "profile")]
            crate::profile::instruction(pc);
            if let Err(trap) = self.step(&inst) {
                if matches!(trap, Trap::Svc) {
                    left -= 1;
                }
                break self.trap(trap);
            }
            left -= 1;
            #[cfg(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
            if JIT {
                // A failed emitter can leave a hot tail in the interpreter. Profile
                // its first unpredicated instruction as its own block entry.
                let regular_entry = self.st.r[15] != pc.wrapping_add(u32::from(inst.len))
                    || matches!(inst.op, Op::B | Op::Cbz | Op::Tb | Op::It | Op::Ldm | Op::Stm | Op::Simd);
                reentry = !regular_entry
                    && (entry_key & CACHE_ENDS_BLOCK != 0 || (previous_it != 0 && self.st.it == 0));
                block_entry = regular_entry || reentry;
            }
            if self.stop_requested.load(Relaxed) {
                break Stop::Requested;
            }
        };
        self.executed += budget - left;
        #[cfg(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
        self.jit.report(self.executed);
        stop
    }

    #[cfg(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
    #[inline]
    fn run_cached_jit(&mut self, mut tier: u32, mut epoch: u64, mut left: u64, until: u32) -> u64 {
        let budget = left;
        while let Some((next, retired)) = self.jit.execute(&self.mem, &mut self.st, until, left, epoch, tier) {
            self.npc = next;
            self.st.r[15] = next;
            self.in_it = false;
            left -= retired;
            if left == 0 || next == until || self.st.it != 0 || self.stop_requested.load(Relaxed) {
                break;
            }

            // A published block cannot contain a marked address, and a new mark changes the
            // code epoch. A current block can therefore run without another breakpoint probe.
            epoch = self.mem.code_epoch();
            let index = (next >> 1) as usize & ((1 << CACHE_BITS) - 1);
            let cached = unsafe { self.cache.get_unchecked(index) };
            tier = (cached.key & !CACHE_ENDS_BLOCK) >> CACHE_TAG_BITS;
            if tier < crate::jit::FIRST_BLOCK
                || cached.epoch != epoch as u32
                || cached.key & CACHE_TAG_MASK != jit_cache_tag(next, self.st.thumb)
            {
                break;
            }
        }
        budget - left
    }

    /// Runs native routine `id` and the guest code it replaces from the same state and compares
    /// what they leave. The guest's result stays. `Ok(false)` means the guest code has still to
    /// run from `pc`; an error is the reason the guest run stopped early.
    fn checked_native(&mut self, pc: u32, id: u32) -> Result<bool, Stop> {
        use crate::native::Next;
        if self.check.as_ref().is_some_and(|check| check.reference) {
            return Ok(false);
        }
        let before = self.st;
        self.mem.write_log = Some(Vec::new());
        let next = crate::native::call(self, id);
        let log = self.mem.write_log.take().unwrap_or_default();
        let native_state = self.st;
        let mut native_bytes: HashMap<u32, u8> = HashMap::new();
        for (address, _) in &log {
            native_bytes.insert(*address, self.mem.peek(*address));
        }
        for (address, old) in log.iter().rev() {
            self.mem.write_raw(*address, &[*old]);
        }
        self.st = before;
        let check = self.check.as_mut().unwrap();
        let counts = check.counts.entry(id).or_default();
        let Some(next) = next else {
            counts[1] += 1;
            return Ok(false);
        };
        counts[0] += 1;
        check.reference = true;
        // The core registers live where the guest goes on; with `returns`, only those and the
        // memory from its stack pointer up.
        let (until, returns, live) = match next {
            Next::Return => (before.r[14] & !1, true, crate::native::PRESERVED),
            Next::Continue(address) => (address, false, u32::MAX),
            Next::Resume(address, live) => (address, true, live),
        };
        self.mem.write_log = Some(Vec::new());
        self.skip_break = true;
        let stop = self.run(200_000_000, until);
        let log = self.mem.write_log.take().unwrap_or_default();
        self.check.as_mut().unwrap().reference = false;
        if stop != Stop::Until {
            return Err(stop);
        }
        let mut problems = Vec::new();
        // The guest's frames lie below the stack pointer where it goes on.
        let sp = self.st.r[13];
        let scratch = |address: u32| returns && address < sp && sp - address < 0x10_0000;
        let mut guest_old: HashMap<u32, u8> = HashMap::new();
        for (address, old) in &log {
            guest_old.entry(*address).or_insert(*old);
        }
        for (address, old) in &guest_old {
            let expected = self.mem.peek(*address);
            let got = native_bytes.get(address).copied().unwrap_or(*old);
            if got != expected && !scratch(*address) {
                problems.push(format!("[{address:08x}] native {got:02x}, guest {expected:02x}"));
            }
        }
        for (address, got) in &native_bytes {
            if !guest_old.contains_key(address) && *got != self.mem.peek(*address) && !scratch(*address) {
                problems.push(format!("[{address:08x}] native wrote {got:02x}, guest left {:02x}", self.mem.peek(*address)));
            }
        }
        let guest = &self.st;
        let registers: Vec<usize> = (0..15).filter(|index| live >> index & 1 != 0).collect();
        for index in registers {
            if native_state.r[index] != guest.r[index] {
                problems.push(format!("r{index} native {:08x}, guest {:08x}", native_state.r[index], guest.r[index]));
            }
        }
        for index in 0..32 {
            let compared = if index < 16 { live >> (16 + index) & 1 != 0 } else { !returns };
            if compared && native_state.d[index] != guest.d[index] {
                problems.push(format!("d{index} native {:016x}, guest {:016x}", native_state.d[index], guest.d[index]));
            }
        }
        if !returns && native_state.apsr() != guest.apsr() {
            problems.push(format!("flags native {:08x}, guest {:08x}", native_state.apsr(), guest.apsr()));
        }
        let check = self.check.as_mut().unwrap();
        if !problems.is_empty() {
            check.counts.entry(id).or_default()[2] += 1;
            if check.reported < 20 {
                check.reported += 1;
                problems.sort();
                eprintln!(
                    "native routine {id} at {pc:08x} differs from the guest code ({} differences): {}; entered with r0-r3 {:08x} {:08x} {:08x} {:08x} sp {:08x}",
                    problems.len(),
                    problems.iter().take(8).cloned().collect::<Vec<_>>().join("; "),
                    before.r[0],
                    before.r[1],
                    before.r[2],
                    before.r[3],
                    before.r[13]
                );
            }
        }
        Ok(true)
    }

    fn trap(&mut self, trap: Trap) -> Stop {
        if matches!(trap, Trap::Undefined | Trap::Unimplemented) {
            // Cached instructions skip the fetch that records the encoding for diagnostics.
            let _ = self.fetch();
        }
        match trap {
            Trap::Fault(fault) => {
                self.last_fault = fault;
                Stop::Fault
            }
            Trap::Undefined => Stop::Undefined,
            Trap::Unimplemented => Stop::Unimplemented,
            Trap::Svc => Stop::Svc,
            Trap::Bkpt => Stop::Bkpt,
        }
    }

    #[inline(always)]
    fn execute(&mut self, i: &Inst) -> Result<(), Trap> {
        match i.op {
            Op::Dp => self.data_processing(i)?,
            Op::Load => {
                let offset = if i.f & F_REG != 0 { self.offset_shift(i) } else { i.imm };
                let (address, moved) = self.address(i, offset);
                let value = match i.a {
                    LS_WORD => self.mem.read32(address)?,
                    LS_BYTE => self.mem.read8(address)? as u32,
                    LS_HALF => self.mem.read16(address)? as u32,
                    LS_SBYTE => self.mem.read8(address)? as i8 as u32,
                    _ => self.mem.read16(address)? as i16 as u32,
                };
                if i.f & F_WBACK != 0 {
                    self.st.r[i.rn as usize & 15] = moved;
                }
                if i.rd == 15 {
                    self.bx_write(value);
                } else {
                    self.st.r[i.rd as usize & 15] = value;
                }
            }
            Op::Store => {
                let offset = if i.f & F_REG != 0 { self.offset_shift(i) } else { i.imm };
                let (address, moved) = self.address(i, offset);
                let value = self.reg(i.rd);
                match i.a {
                    LS_WORD => self.mem.write32(address, value)?,
                    LS_BYTE => self.mem.write8(address, value as u8)?,
                    _ => self.mem.write16(address, value as u16)?,
                }
                if i.f & F_WBACK != 0 {
                    self.st.r[i.rn as usize & 15] = moved;
                }
            }
            Op::Ldrd => {
                let offset = if i.f & F_REG != 0 { self.reg(i.rm) } else { i.imm };
                let (address, moved) = self.address(i, offset);
                let low = self.mem.read32(address)?;
                let high = self.mem.read32(address.wrapping_add(4))?;
                if i.f & F_WBACK != 0 {
                    self.st.r[i.rn as usize & 15] = moved;
                }
                self.st.r[i.rd as usize & 15] = low;
                self.st.r[i.rs as usize & 15] = high;
            }
            Op::Strd => {
                let offset = if i.f & F_REG != 0 { self.reg(i.rm) } else { i.imm };
                let (address, moved) = self.address(i, offset);
                let low = self.reg(i.rd);
                let high = self.reg(i.rs & 15);
                self.mem.write32(address, low)?;
                self.mem.write32(address.wrapping_add(4), high)?;
                if i.f & F_WBACK != 0 {
                    self.st.r[i.rn as usize & 15] = moved;
                }
            }
            Op::Ldm => {
                let count = i.imm.count_ones();
                let base = self.st.r[i.rn as usize & 15];
                let mut address = match i.a {
                    1 => base,
                    3 => base.wrapping_add(4),
                    0 => base.wrapping_sub(4 * count).wrapping_add(4),
                    _ => base.wrapping_sub(4 * count),
                };
                let mut values = [0u32; 16];
                let mut used = 0;
                for register in 0..16 {
                    if i.imm >> register & 1 != 0 {
                        values[used] = self.mem.read32(address)?;
                        used += 1;
                        address = address.wrapping_add(4);
                    }
                }
                if i.f & F_WBACK != 0 {
                    self.st.r[i.rn as usize & 15] = if i.a & 1 != 0 { base.wrapping_add(4 * count) } else { base.wrapping_sub(4 * count) };
                }
                used = 0;
                for register in 0..15 {
                    if i.imm >> register & 1 != 0 {
                        self.st.r[register] = values[used];
                        used += 1;
                    }
                }
                if i.imm >> 15 & 1 != 0 {
                    self.bx_write(values[used]);
                }
            }
            Op::Stm => {
                let count = i.imm.count_ones();
                let base = self.st.r[i.rn as usize & 15];
                let mut address = match i.a {
                    1 => base,
                    3 => base.wrapping_add(4),
                    0 => base.wrapping_sub(4 * count).wrapping_add(4),
                    _ => base.wrapping_sub(4 * count),
                };
                for register in 0..16u8 {
                    if i.imm >> register & 1 != 0 {
                        let value = self.reg(register);
                        self.mem.write32(address, value)?;
                        address = address.wrapping_add(4);
                    }
                }
                if i.f & F_WBACK != 0 {
                    self.st.r[i.rn as usize & 15] = if i.a & 1 != 0 { base.wrapping_add(4 * count) } else { base.wrapping_sub(4 * count) };
                }
            }
            Op::B => {
                let target = self.reg(15).wrapping_add(i.imm);
                self.branch_to(target);
            }
            Op::Bl => {
                let target = self.reg(15).wrapping_add(i.imm);
                self.st.r[14] = if self.st.thumb { self.npc | 1 } else { self.npc };
                self.branch_to(target);
            }
            Op::BlxImm => {
                if self.st.thumb {
                    let target = (self.reg(15) & !3).wrapping_add(i.imm);
                    self.st.r[14] = self.npc | 1;
                    self.st.thumb = false;
                    self.npc = target & !3;
                } else {
                    let target = self.reg(15).wrapping_add(i.imm);
                    self.st.r[14] = self.npc;
                    self.st.thumb = true;
                    self.npc = target & !1;
                }
            }
            Op::Bx => {
                let target = self.reg(i.rm);
                self.bx_write(target);
            }
            Op::BlxReg => {
                let target = self.reg(i.rm);
                self.st.r[14] = if self.st.thumb { self.npc | 1 } else { self.npc };
                self.bx_write(target);
            }
            Op::Cbz => {
                if (self.st.r[i.rn as usize & 15] == 0) != (i.a != 0) {
                    let target = self.reg(15).wrapping_add(i.imm);
                    self.branch_to(target);
                }
            }
            Op::Tb => {
                let base = self.reg(i.rn);
                let index = self.reg(i.rm);
                let offset = if i.a == 0 {
                    self.mem.read8(base.wrapping_add(index))? as u32
                } else {
                    self.mem.read16(base.wrapping_add(index << 1))? as u32
                };
                let target = self.reg(15).wrapping_add(offset << 1);
                self.branch_to(target);
            }
            Op::It => self.st.it = i.imm as u8,
            Op::Nop => {}
            Op::Movw => self.st.r[i.rd as usize & 15] = i.imm,
            Op::Movt => {
                let register = &mut self.st.r[i.rd as usize & 15];
                *register = (*register & 0xffff) | i.imm << 16;
            }
            Op::Adr => {
                let base = self.reg(15) & !3;
                self.st.r[i.rd as usize & 15] = if i.f & F_ADD != 0 { base.wrapping_add(i.imm) } else { base.wrapping_sub(i.imm) };
            }
            Op::Extend => {
                let rotated = self.reg(i.rm).rotate_right(i.b as u32);
                let addend = if i.rn == 15 { 0 } else { self.st.r[i.rn as usize & 15] };
                self.st.r[i.rd as usize & 15] = match i.a {
                    EXT_SXTH => addend.wrapping_add(rotated as i16 as u32),
                    EXT_UXTH => addend.wrapping_add(rotated & 0xffff),
                    EXT_SXTB => addend.wrapping_add(rotated as i8 as u32),
                    EXT_UXTB => addend.wrapping_add(rotated & 0xff),
                    kind => {
                        let (low, high) = if kind == EXT_SXTB16 {
                            (rotated as i8 as u32, (rotated >> 16) as i8 as u32)
                        } else {
                            (rotated & 0xff, rotated >> 16 & 0xff)
                        };
                        (addend.wrapping_add(low) & 0xffff) | ((addend >> 16).wrapping_add(high) & 0xffff) << 16
                    }
                };
            }
            Op::Mul => {
                let result = self.reg(i.rn).wrapping_mul(self.reg(i.rm));
                self.st.r[i.rd as usize & 15] = result;
                if i.s == S_YES || (i.s == S_OUTSIDE_IT && !self.in_it) {
                    self.set_nz(result);
                }
            }
            Op::Mla => {
                let result = self.reg(i.rn).wrapping_mul(self.reg(i.rm)).wrapping_add(self.reg(i.rs));
                self.st.r[i.rd as usize & 15] = result;
                if i.s == S_YES {
                    self.set_nz(result);
                }
            }
            Op::Mls => {
                let result = self.reg(i.rs).wrapping_sub(self.reg(i.rn).wrapping_mul(self.reg(i.rm)));
                self.st.r[i.rd as usize & 15] = result;
            }
            Op::Umull | Op::Umlal | Op::Smull | Op::Smlal | Op::Umaal => {
                let x = self.reg(i.rn);
                let y = self.reg(i.rm);
                let high = self.st.r[i.rd as usize & 15];
                let low = self.st.r[i.rs as usize & 15];
                let accumulator = (high as u64) << 32 | low as u64;
                let result = match i.op {
                    Op::Umull => x as u64 * y as u64,
                    Op::Umlal => (x as u64 * y as u64).wrapping_add(accumulator),
                    Op::Smull => (x as i32 as i64 * y as i32 as i64) as u64,
                    Op::Smlal => (x as i32 as i64 * y as i32 as i64).wrapping_add(accumulator as i64) as u64,
                    _ => x as u64 * y as u64 + high as u64 + low as u64,
                };
                self.st.r[i.rd as usize & 15] = (result >> 32) as u32;
                self.st.r[i.rs as usize & 15] = result as u32;
                if i.s == S_YES {
                    self.st.n = result >> 63 != 0;
                    self.st.z = result == 0;
                }
            }
            Op::Clz => self.st.r[i.rd as usize & 15] = self.reg(i.rm).leading_zeros(),
            Op::Rbit => self.st.r[i.rd as usize & 15] = self.reg(i.rm).reverse_bits(),
            Op::Rev => self.st.r[i.rd as usize & 15] = self.reg(i.rm).swap_bytes(),
            Op::Rev16 => {
                let value = self.reg(i.rm);
                self.st.r[i.rd as usize & 15] = (value >> 8 & 0x00ff_00ff) | (value & 0x00ff_00ff) << 8;
            }
            Op::Revsh => {
                let value = self.reg(i.rm);
                self.st.r[i.rd as usize & 15] = (value as u16).swap_bytes() as i16 as u32;
            }
            Op::Bfc => {
                let mask = ((1u64 << i.b) - 1) as u32;
                self.st.r[i.rd as usize & 15] &= !(mask << i.a);
            }
            Op::Bfi => {
                let mask = ((1u64 << i.b) - 1) as u32;
                let value = self.reg(i.rn) & mask;
                let register = &mut self.st.r[i.rd as usize & 15];
                *register = (*register & !(mask << i.a)) | value << i.a;
            }
            Op::Ubfx => {
                let mask = ((1u64 << i.b) - 1) as u32;
                self.st.r[i.rd as usize & 15] = self.reg(i.rn) >> i.a & mask;
            }
            Op::Sbfx => {
                let shift = 32 - i.b as u32;
                self.st.r[i.rd as usize & 15] = (((self.reg(i.rn) >> i.a) << shift) as i32 >> shift) as u32;
            }
            Op::Svc => return Err(Trap::Svc),
            Op::Bkpt => return Err(Trap::Bkpt),
            Op::Undefined => return Err(Trap::Undefined),
            Op::Simd => crate::simd::execute(self, i.imm)?,
            _ => self.execute_rare(i)?,
        }
        Ok(())
    }

    #[inline(always)]
    pub(crate) fn data_processing(&mut self, i: &Inst) -> Result<(), Trap> {
        let carry_in = self.st.c;
        let (operand, shifter_carry) = match i.k {
            K_IMM => (
                i.imm,
                match i.b {
                    0 => carry_in,
                    1 => false,
                    _ => true,
                },
            ),
            K_SHIFT_IMM => shift_c(self.reg(i.rm), i.rs, i.b as u32, carry_in),
            _ => shift_c(self.reg(i.rm), i.b, self.reg(i.rs) & 0xff, carry_in),
        };
        let rn = self.reg(i.rn);
        let set_flags = i.s == S_YES || (i.s == S_OUTSIDE_IT && !self.in_it);
        let (result, carry, overflow, logical) = match i.a {
            DP_AND | DP_TST => (rn & operand, shifter_carry, false, true),
            DP_EOR | DP_TEQ => (rn ^ operand, shifter_carry, false, true),
            DP_ORR => (rn | operand, shifter_carry, false, true),
            DP_BIC => (rn & !operand, shifter_carry, false, true),
            DP_ORN => (rn | !operand, shifter_carry, false, true),
            DP_MOV => (operand, shifter_carry, false, true),
            DP_MVN => (!operand, shifter_carry, false, true),
            DP_SUB | DP_CMP => {
                let (r, c, v) = add_with_carry(rn, !operand, true);
                (r, c, v, false)
            }
            DP_RSB => {
                let (r, c, v) = add_with_carry(!rn, operand, true);
                (r, c, v, false)
            }
            DP_ADD | DP_CMN => {
                let (r, c, v) = add_with_carry(rn, operand, false);
                (r, c, v, false)
            }
            DP_ADC => {
                let (r, c, v) = add_with_carry(rn, operand, carry_in);
                (r, c, v, false)
            }
            DP_SBC => {
                let (r, c, v) = add_with_carry(rn, !operand, carry_in);
                (r, c, v, false)
            }
            _ => {
                let (r, c, v) = add_with_carry(!rn, operand, carry_in);
                (r, c, v, false)
            }
        };
        let compare = (DP_TST..=DP_CMN).contains(&i.a);
        if !compare {
            if i.rd == 15 {
                if set_flags {
                    return Err(Trap::Undefined);
                }
                if self.st.thumb {
                    self.branch_to(result);
                } else {
                    self.bx_write(result);
                }
                return Ok(());
            }
            self.st.r[i.rd as usize & 15] = result;
        }
        if set_flags {
            self.set_nz(result);
            self.st.c = carry;
            if !logical {
                self.st.v = overflow;
            }
        }
        Ok(())
    }

    fn half(value: u32, top: bool) -> i32 {
        if top {
            (value >> 16) as i16 as i32
        } else {
            value as i16 as i32
        }
    }

    #[inline(never)]
    fn execute_rare(&mut self, i: &Inst) -> Result<(), Trap> {
        match i.op {
            Op::Swp => {
                let address = self.reg(i.rn);
                let value = self.reg(i.rm);
                let previous = self.mem.swap(address, i.a == LS_BYTE, value)?;
                self.st.r[i.rd as usize] = previous;
            }
            Op::Ldrex => {
                let address = self.reg(i.rn).wrapping_add(i.imm);
                let value = match i.a {
                    LS_BYTE => self.mem.read8(address)? as u64,
                    LS_HALF => self.mem.read16(address)? as u64,
                    LS_DUAL => self.mem.read64(address)?,
                    _ => self.mem.read32(address)? as u64,
                };
                self.st.excl_addr = address;
                self.st.excl_value = value;
                self.st.excl_valid = true;
                self.st.r[i.rd as usize & 15] = value as u32;
                if i.a == LS_DUAL {
                    self.st.r[i.rs as usize & 15] = (value >> 32) as u32;
                }
            }
            Op::Strex => {
                let address = self.reg(i.rn).wrapping_add(i.imm);
                let mut status = 1;
                if self.st.excl_valid && self.st.excl_addr == address {
                    let value = self.reg(i.rm) as u64;
                    let (size, value) = match i.a {
                        LS_BYTE => (1, value & 0xff),
                        LS_HALF => (2, value & 0xffff),
                        LS_DUAL => (8, (self.reg(i.rs & 15) as u64) << 32 | value),
                        _ => (4, value),
                    };
                    // The store succeeds if the memory still holds what the exclusive load read.
                    if self.mem.compare_exchange(address, size, self.st.excl_value, value)? {
                        status = 0;
                    }
                }
                self.st.excl_valid = false;
                self.st.r[i.rd as usize & 15] = status;
            }
            Op::Clrex => self.st.excl_valid = false,
            Op::Mrs => self.st.r[i.rd as usize & 15] = self.st.apsr() | 0x10,
            Op::Msr => {
                let value = if i.rn == 0xff { i.imm } else { self.reg(i.rn) };
                self.st.set_apsr(value, i.a & 2 != 0, i.a & 1 != 0);
            }
            Op::Mrc => {
                if i.rs != 15 || i.a != 0 || i.rn != 13 || i.rm != 0 {
                    return Err(Trap::Unimplemented);
                }
                let value = match i.b {
                    2 => self.st.tls_rw,
                    3 => self.st.tls_ro,
                    _ => return Err(Trap::Unimplemented),
                };
                if i.rd == 15 {
                    return Err(Trap::Unimplemented);
                }
                self.st.r[i.rd as usize & 15] = value;
            }
            Op::Mcr => {
                if i.rs != 15 || i.a != 0 {
                    return Err(Trap::Unimplemented);
                }
                match (i.rn, i.rm, i.b) {
                    (13, 0, 2) => self.st.tls_rw = self.reg(i.rd),
                    (7, _, _) => {} // legacy cache and barrier operations
                    _ => return Err(Trap::Unimplemented),
                }
            }
            Op::Smulxy | Op::Smlaxy => {
                let product = Self::half(self.reg(i.rn), i.a & 1 != 0).wrapping_mul(Self::half(self.reg(i.rm), i.a & 2 != 0));
                if i.op == Op::Smulxy {
                    self.st.r[i.rd as usize & 15] = product as u32;
                } else {
                    let (result, overflow) = product.overflowing_add(self.reg(i.rs) as i32);
                    self.st.q |= overflow;
                    self.st.r[i.rd as usize & 15] = result as u32;
                }
            }
            Op::Smulwy | Op::Smlawy => {
                let product = ((self.reg(i.rn) as i32 as i64 * Self::half(self.reg(i.rm), i.a & 2 != 0) as i64) >> 16) as i32;
                if i.op == Op::Smulwy {
                    self.st.r[i.rd as usize & 15] = product as u32;
                } else {
                    let (result, overflow) = product.overflowing_add(self.reg(i.rs) as i32);
                    self.st.q |= overflow;
                    self.st.r[i.rd as usize & 15] = result as u32;
                }
            }
            Op::Smlalxy | Op::Smlald => {
                let x = self.reg(i.rn);
                let y = self.reg(i.rm);
                let product = if i.op == Op::Smlalxy {
                    Self::half(x, i.a & 1 != 0) as i64 * Self::half(y, i.a & 2 != 0) as i64
                } else {
                    let y = if i.a & 1 != 0 { y.rotate_right(16) } else { y };
                    let low = Self::half(x, false) as i64 * Self::half(y, false) as i64;
                    let high = Self::half(x, true) as i64 * Self::half(y, true) as i64;
                    if i.a & 2 != 0 {
                        low - high
                    } else {
                        low + high
                    }
                };
                let accumulator = ((self.st.r[i.rd as usize & 15] as u64) << 32 | self.st.r[i.rs as usize & 15] as u64) as i64;
                let result = accumulator.wrapping_add(product) as u64;
                self.st.r[i.rd as usize & 15] = (result >> 32) as u32;
                self.st.r[i.rs as usize & 15] = result as u32;
            }
            Op::Smuad | Op::Smlad => {
                let x = self.reg(i.rn);
                let y = if i.a & 1 != 0 { self.reg(i.rm).rotate_right(16) } else { self.reg(i.rm) };
                let low = Self::half(x, false) as i64 * Self::half(y, false) as i64;
                let high = Self::half(x, true) as i64 * Self::half(y, true) as i64;
                let mut result = if i.a & 2 != 0 { low - high } else { low + high };
                if i.op == Op::Smlad {
                    result += self.reg(i.rs) as i32 as i64;
                }
                if result != result as i32 as i64 {
                    self.st.q = true;
                }
                self.st.r[i.rd as usize & 15] = result as u32;
            }
            Op::Smmul | Op::Smmla => {
                let product = self.reg(i.rn) as i32 as i64 * self.reg(i.rm) as i32 as i64;
                let mut result = if i.op == Op::Smmul {
                    product
                } else {
                    let accumulator = (self.reg(i.rs) as i32 as i64) << 32;
                    if i.a & 2 != 0 {
                        accumulator.wrapping_sub(product)
                    } else {
                        accumulator.wrapping_add(product)
                    }
                };
                if i.a & 1 != 0 {
                    result = result.wrapping_add(0x8000_0000);
                }
                self.st.r[i.rd as usize & 15] = (result >> 32) as u32;
            }
            Op::Usad8 | Op::Usada8 => {
                let x = self.reg(i.rn).to_le_bytes();
                let y = self.reg(i.rm).to_le_bytes();
                let mut sum = if i.op == Op::Usada8 { self.reg(i.rs) } else { 0 };
                for lane in 0..4 {
                    sum = sum.wrapping_add((x[lane] as i32 - y[lane] as i32).unsigned_abs());
                }
                self.st.r[i.rd as usize & 15] = sum;
            }
            Op::Pkh => {
                let operand = shift_c(self.reg(i.rm), i.rs, i.b as u32, self.st.c).0;
                let rn = self.reg(i.rn);
                self.st.r[i.rd as usize & 15] = if i.a != 0 { (rn & 0xffff_0000) | (operand & 0xffff) } else { (rn & 0xffff) | (operand & 0xffff_0000) };
            }
            Op::Ssat | Op::Usat => {
                let operand = shift_c(self.reg(i.rn), i.rs, i.b as u32, self.st.c).0 as i32 as i64;
                let (result, saturated) = if i.op == Op::Ssat { signed_sat(operand, i.imm + 1) } else { unsigned_sat(operand, i.imm) };
                self.st.q |= saturated;
                self.st.r[i.rd as usize & 15] = result;
            }
            Op::Ssat16 | Op::Usat16 => {
                let value = self.reg(i.rn);
                let mut result = 0;
                for lane in 0..2 {
                    let half = (value >> (16 * lane)) as i16 as i64;
                    let (part, saturated) = if i.op == Op::Ssat16 { signed_sat(half, i.imm + 1) } else { unsigned_sat(half, i.imm) };
                    self.st.q |= saturated;
                    result |= (part & 0xffff) << (16 * lane);
                }
                self.st.r[i.rd as usize & 15] = result;
            }
            Op::Qadd => {
                let x = self.reg(i.rm) as i32 as i64;
                let mut y = self.reg(i.rn) as i32 as i64;
                if i.a & 2 != 0 {
                    let (doubled, saturated) = signed_sat(y * 2, 32);
                    self.st.q |= saturated;
                    y = doubled as i32 as i64;
                }
                let (result, saturated) = signed_sat(if i.a & 1 != 0 { x - y } else { x + y }, 32);
                self.st.q |= saturated;
                self.st.r[i.rd as usize & 15] = result;
            }
            Op::Sel => {
                let x = self.reg(i.rn);
                let y = self.reg(i.rm);
                let mut mask = 0u32;
                for lane in 0..4 {
                    if self.st.ge >> lane & 1 != 0 {
                        mask |= 0xff << (8 * lane);
                    }
                }
                self.st.r[i.rd as usize & 15] = (x & mask) | (y & !mask);
            }
            Op::Parallel => self.parallel(i),
            _ => return Err(Trap::Unimplemented),
        }
        Ok(())
    }

    fn parallel(&mut self, i: &Inst) {
        let x = self.reg(i.rn);
        let y = self.reg(i.rm);
        let unsigned = i.b & 4 != 0;
        let prefix = i.b & 3;
        let (bits, lanes): (u32, u32) = if i.a >= 4 { (8, 4) } else { (16, 2) };
        let mask = (1u32 << bits) - 1;
        let lane = |value: u32, index: u32| -> i32 {
            let raw = value >> (bits * index) & mask;
            if unsigned {
                raw as i32
            } else {
                ((raw << (32 - bits)) as i32) >> (32 - bits)
            }
        };
        let mut result = 0u32;
        let mut ge = 0u8;
        for index in 0..lanes {
            // Exchange forms pair the opposite halves and mix an add with a subtract.
            let (a, b, subtract) = match i.a {
                0 | 4 => (lane(x, index), lane(y, index), false),
                3 | 7 => (lane(x, index), lane(y, index), true),
                1 => (lane(x, index), lane(y, 1 - index), index == 0),
                _ => (lane(x, index), lane(y, 1 - index), index == 1),
            };
            let value = if subtract { a - b } else { a + b };
            let stored = match prefix {
                1 => {
                    let set = if unsigned && !subtract { value >= 1 << bits } else { value >= 0 };
                    if set {
                        ge |= if bits == 8 { 1 << index } else { 3 << (2 * index) };
                    }
                    value as u32
                }
                2 => {
                    if unsigned {
                        unsigned_sat(value as i64, bits).0
                    } else {
                        signed_sat(value as i64, bits).0
                    }
                }
                _ => (value >> 1) as u32,
            };
            result |= (stored & mask) << (bits * index);
        }
        if prefix == 1 {
            self.st.ge = ge;
        }
        self.st.r[i.rd as usize & 15] = result;
    }
}
