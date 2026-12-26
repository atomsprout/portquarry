//! Straight runs of decoded instructions with a handler picked for each one in advance, executed
//! directly from the run loop.
//!
//! A handler for one of the commonest forms runs it without the general checks of `Cpu::step`:
//! it is never inside an IT block and leaves `r[15]` alone except for branches, traps and
//! SIMD operations. The run loop sets the PC when a run falls through its end.
//! Every other instruction goes through `generic`, which sets the PC and calls `Cpu::step`.

use crate::cpu::{add_with_carry, Cpu, Trap};
use crate::inst::*;

/// What a handler did.
pub(crate) type Flow = u8;
/// Go on with the next instruction of the run.
pub(crate) const NEXT: Flow = 0;
/// Execution left the run; `r[15]` (and the Thumb bit) say where it goes on.
pub(crate) const LEFT: Flow = 1;
/// The instruction trapped. The trap is in `Cpu::fast_trap`, `r[15]` as `Cpu::step` leaves it.
pub(crate) const TRAP: Flow = 2;
/// A fused flag setter whose branch was not taken: skip the branch too.
pub(crate) const SKIP: Flow = 3;
/// A fused flag setter whose branch was taken: two instructions ran and execution left the run.
pub(crate) const LEFT_FUSED: Flow = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Action {
    Generic, ItStart,
    ItMovReg, ItMovImm, ItAddReg, ItAddImm, ItSubImm, ItLoadWord, ItStoreWord,
    MovReg, MovRegFlags, MovImm, Movt, AddReg, AddRegFlags, AddImm, SubImm, SubRegFlags,
    MovImmFlags, AddImmFlags, SubImmFlags,
    MovRegFlagsBranch, MovImmFlagsBranch, AddRegFlagsBranch, AddImmFlagsBranch, SubImmFlagsBranch, SubRegFlagsBranch,
    CmpReg, CmpImm, CmpImmBranch, CmpRegBranch,
    LoadWord, StoreWord, Data, Load, Literal, Store, LoadMultiple,
    Clz, Ubfx, Simd, StoreMultiple, VfpMemory, VfpBinary, VfpCompare,
    VfpFlags, NeonFloat, NeonLogic, Branch, BranchIf, BranchLink, CompareBranchZero,
}

#[inline(always)]
pub(crate) fn execute(cpu: &mut Cpu, fast: &Fast) -> Flow {
    use Action::*;
    match fast.run {
        Generic => generic(cpu, fast),
        ItStart => it_start(cpu, fast),
        ItMovReg => it_mov_reg(cpu, fast),
        ItMovImm => it_mov_imm(cpu, fast),
        ItAddReg => it_add_reg(cpu, fast),
        ItAddImm => it_add_imm(cpu, fast),
        ItSubImm => it_sub_imm(cpu, fast),
        ItLoadWord => it_load_word(cpu, fast),
        ItStoreWord => it_store_word(cpu, fast),
        MovReg => mov_reg(cpu, fast),
        MovRegFlags => mov_reg_flags(cpu, fast),
        MovImm => mov_imm(cpu, fast),
        Movt => movt(cpu, fast),
        AddReg => add_reg(cpu, fast),
        AddRegFlags => add_reg_flags(cpu, fast),
        AddImm => add_imm(cpu, fast),
        SubImm => sub_imm(cpu, fast),
        SubRegFlags => sub_reg_flags(cpu, fast),
        MovImmFlags => mov_imm_flags(cpu, fast),
        AddImmFlags => add_imm_flags(cpu, fast),
        SubImmFlags => sub_imm_flags(cpu, fast),
        MovRegFlagsBranch => mov_reg_flags_branch(cpu, fast),
        MovImmFlagsBranch => mov_imm_flags_branch(cpu, fast),
        AddRegFlagsBranch => add_reg_flags_branch(cpu, fast),
        AddImmFlagsBranch => add_imm_flags_branch(cpu, fast),
        SubImmFlagsBranch => sub_imm_flags_branch(cpu, fast),
        SubRegFlagsBranch => sub_reg_flags_branch(cpu, fast),
        CmpReg => cmp_reg(cpu, fast),
        CmpImm => cmp_imm(cpu, fast),
        CmpImmBranch => cmp_imm_branch(cpu, fast),
        CmpRegBranch => cmp_reg_branch(cpu, fast),
        LoadWord => load_word(cpu, fast),
        StoreWord => store_word(cpu, fast),
        Data => data(cpu, fast),
        Load => load(cpu, fast),
        Literal => literal(cpu, fast),
        Store => store(cpu, fast),
        LoadMultiple => load_multiple(cpu, fast),
        Clz => clz(cpu, fast),
        Ubfx => ubfx(cpu, fast),
        Simd => simd(cpu, fast),
        StoreMultiple => store_multiple(cpu, fast),
        VfpMemory => vfp_memory(cpu, fast),
        VfpBinary => vfp_binary(cpu, fast),
        VfpCompare => vfp_compare(cpu, fast),
        VfpFlags => vfp_flags(cpu, fast),
        NeonFloat => neon_float(cpu, fast),
        NeonLogic => neon_logic(cpu, fast),
        Branch => branch(cpu, fast),
        BranchIf => branch_if(cpu, fast),
        BranchLink => branch_link(cpu, fast),
        CompareBranchZero => compare_branch_zero(cpu, fast),
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Fast {
    pub run: Action,
    pub inst: Inst,
    /// Address of the instruction.
    pub pc: u32,
    /// Branch target, return address of a `bl`, or mask for `ubfx`.
    pub target: u32,
    /// Condition of a fused branch.
    pub cond: u8,
    /// What `fuse` needs to know about the handler.
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Other,
    MovRegFlags,
    MovImmFlags,
    AddRegFlags,
    AddImmFlags,
    SubImmFlags,
    SubRegFlags,
    LogicRegFlags,
    LogicRegFlagsBranch,
    MovShiftFlags,
    MovShiftFlagsBranch,
    CmpImm,
    CmpReg,
    BranchIf,
}

/// The IT state after one instruction of an IT block, as `Cpu::step` advances it.
pub(crate) fn advance_it(it: u8) -> u8 {
    if it & 7 == 0 {
        0
    } else {
        (it & 0xe0) | ((it << 1) & 0x1f)
    }
}

/// Picks the handler for `inst` at `pc`. `it` is the IT state before it runs: nonzero inside
/// an IT block, which makes it conditional.
pub(crate) fn prepare(inst: Inst, pc: u32, thumb: bool, it: u8) -> Fast {
    let ahead = if thumb { 4 } else { 8 };
    let align = |address: u32| if thumb { address & !1 } else { address & !3 };
    let mut fast = Fast { run: Action::Generic, inst, pc, target: 0, cond: 14, kind: Kind::Other };
    if inst.op == Op::It {
        if it == 0 {
            fast.run = Action::ItStart;
        }
        return fast;
    }
    if it != 0 {
        // Inside an IT block the 16-bit forms that set flags outside one do not.
        let outside = inst.s == S_OUTSIDE_IT;
        let run: Option<Action> = match inst.op {
            Op::MovReg => Some(Action::ItMovReg),
            Op::MovImm | Op::Movw if inst.rd != 15 => Some(Action::ItMovImm),
            Op::AddReg => Some(Action::ItAddReg),
            Op::AddImm => Some(Action::ItAddImm),
            Op::SubImm => Some(Action::ItSubImm),
            Op::MovImmFlags if outside => Some(Action::ItMovImm),
            Op::AddImmFlags if outside => Some(Action::ItAddImm),
            Op::SubImmFlags if outside => Some(Action::ItSubImm),
            Op::LoadWord => Some(Action::ItLoadWord),
            Op::StoreWord => Some(Action::ItStoreWord),
            _ => None,
        };
        if let Some(run) = run {
            fast.run = run;
            fast.cond = it >> 4;
            fast.target = u32::from(it) | u32::from(advance_it(it)) << 8;
        }
        return fast;
    }
    let reads_pc = inst.rd == 15 || inst.rn == 15 || inst.rm == 15;
    if inst.cond < 14 {
        if inst.op == Op::B {
            fast.run = Action::BranchIf;
            fast.kind = Kind::BranchIf;
            fast.target = align(pc.wrapping_add(ahead).wrapping_add(inst.imm));
        }
        return fast;
    }
    let register = inst.k == K_SHIFT_IMM && inst.rs == SH_LSL && inst.b == 0;
    fast.run = match inst.op {
        Op::MovReg => Action::MovReg,
        Op::MovImm | Op::Movw if inst.rd != 15 => Action::MovImm,
        Op::Movt if inst.rd != 15 => Action::Movt,
        Op::AddReg => Action::AddReg,
        Op::AddImm => Action::AddImm,
        Op::SubImm => Action::SubImm,
        Op::Dp if register && inst.s != S_NO && inst.rd != 15 && inst.rn != 15 && inst.a == DP_MOV => {
            fast.kind = Kind::MovRegFlags;
            Action::MovRegFlags
        }
        Op::Dp if register && inst.s != S_NO && inst.rd != 15 && inst.rn != 15 && inst.a == DP_ADD => {
            fast.kind = Kind::AddRegFlags;
            Action::AddRegFlags
        }
        Op::Dp if register && inst.s != S_NO && inst.rd != 15 && inst.rn != 15 && inst.a == DP_SUB => {
            fast.kind = Kind::SubRegFlags;
            Action::SubRegFlags
        }
        Op::Dp if register && inst.s != S_NO && inst.rd != 15 && inst.rn != 15 && inst.rm != 15
            && matches!(inst.a, DP_AND | DP_EOR | DP_ORR | DP_BIC | DP_MVN | DP_TST | DP_TEQ) => {
            fast.kind = Kind::LogicRegFlags;
            Action::Data
        }
        Op::Dp if inst.a == DP_MOV && inst.s != S_NO && inst.rd != 15 && inst.rn != 15 && inst.rm != 15
            && ((inst.k == K_SHIFT_IMM && !register) || (inst.k == K_SHIFT_REG && inst.rs != 15)) => {
            fast.kind = Kind::MovShiftFlags;
            Action::Data
        }
        Op::MovImmFlags => { fast.kind = Kind::MovImmFlags; Action::MovImmFlags },
        Op::AddImmFlags => { fast.kind = Kind::AddImmFlags; Action::AddImmFlags },
        Op::SubImmFlags => { fast.kind = Kind::SubImmFlags; Action::SubImmFlags },
        Op::CmpReg => {
            fast.kind = Kind::CmpReg;
            Action::CmpReg
        }
        Op::CmpImm => {
            fast.kind = Kind::CmpImm;
            Action::CmpImm
        }
        Op::LoadWord => Action::LoadWord,
        Op::StoreWord => Action::StoreWord,
        Op::Dp if inst.rd != 15 && inst.rn != 15 && inst.rm != 15 && (inst.k != K_SHIFT_REG || inst.rs != 15) => Action::Data,
        Op::Load if inst.rd != 15 && inst.a <= LS_SHALF && inst.f & F_REG == 0 && inst.f & F_WBACK == 0 && inst.f & F_INDEX != 0
            && (inst.rn == 15 || inst.f & F_ALIGN_PC != 0) =>
        {
            // A literal: the address is known now.
            let base = pc.wrapping_add(ahead);
            let base = if inst.f & F_ALIGN_PC != 0 { base & !3 } else { base };
            fast.target = if inst.f & F_ADD != 0 { base.wrapping_add(inst.imm) } else { base.wrapping_sub(inst.imm) };
            Action::Literal
        }
        Op::Load if inst.rd != 15 && inst.rn != 15 && inst.a <= LS_SHALF && inst.f & F_ALIGN_PC == 0 && (inst.f & F_REG == 0 || inst.rm != 15) => Action::Load,
        Op::Store if inst.rd != 15 && inst.rn != 15 && inst.a <= LS_HALF && inst.f & F_ALIGN_PC == 0 && (inst.f & F_REG == 0 || inst.rm != 15) => Action::Store,
        Op::Ldm if inst.rn != 15 && (1..=0xffff).contains(&inst.imm) => Action::LoadMultiple,
        Op::Clz if !reads_pc => Action::Clz,
        Op::Ubfx if !reads_pc => {
            fast.target = ((1u64 << inst.b) - 1) as u32;
            Action::Ubfx
        }
        Op::Simd => Action::Simd,
        Op::Stm if inst.rn != 15 && inst.imm >> 15 & 1 == 0 && inst.imm != 0 => Action::StoreMultiple,
        Op::VfpMemory if inst.rn != 15 => Action::VfpMemory,
        Op::VfpBinary => Action::VfpBinary,
        Op::VfpCompare => Action::VfpCompare,
        Op::VfpFlags => Action::VfpFlags,
        Op::NeonFloat => Action::NeonFloat,
        Op::NeonLogic => Action::NeonLogic,
        Op::B => {
            fast.target = align(pc.wrapping_add(ahead).wrapping_add(inst.imm));
            Action::Branch
        }
        Op::Bl => {
            fast.target = align(pc.wrapping_add(ahead).wrapping_add(inst.imm));
            Action::BranchLink
        }
        Op::Cbz if thumb && !reads_pc => {
            fast.target = pc.wrapping_add(4).wrapping_add(inst.imm) & !1;
            Action::CompareBranchZero
        }
        _ => Action::Generic,
    };
    fast
}

/// Fuses a flag-setting immediate operation with the conditional branch that follows it.
pub(crate) fn fuse(previous: &mut Fast, branch: &Fast) {
    if branch.kind != Kind::BranchIf {
        return;
    }
    if matches!(previous.kind, Kind::LogicRegFlags | Kind::MovShiftFlags) {
        previous.kind = if previous.kind == Kind::LogicRegFlags { Kind::LogicRegFlagsBranch } else { Kind::MovShiftFlagsBranch };
        previous.target = branch.target;
        previous.cond = branch.inst.cond;
        return;
    }
    previous.run = match previous.kind {
        Kind::MovRegFlags => Action::MovRegFlagsBranch,
        Kind::MovImmFlags => Action::MovImmFlagsBranch,
        Kind::AddRegFlags => Action::AddRegFlagsBranch,
        Kind::AddImmFlags => Action::AddImmFlagsBranch,
        Kind::SubImmFlags => Action::SubImmFlagsBranch,
        Kind::SubRegFlags => Action::SubRegFlagsBranch,
        Kind::CmpImm => Action::CmpImmBranch,
        Kind::CmpReg => Action::CmpRegBranch,
        _ => return,
    };
    previous.kind = Kind::Other;
    previous.target = branch.target;
    previous.cond = branch.inst.cond;
}

#[inline(always)]
fn trapped(cpu: &mut Cpu, fast: &Fast, trap: Trap) -> Flow {
    cpu.st.r[15] = fast.pc;
    cpu.fast_trap = trap;
    TRAP
}

pub(crate) fn generic(cpu: &mut Cpu, fast: &Fast) -> Flow {
    cpu.st.r[15] = fast.pc;
    let thumb = cpu.st.thumb;
    match cpu.step(&fast.inst) {
        Ok(()) => {
            if cpu.st.r[15] != fast.pc.wrapping_add(u32::from(fast.inst.len)) || cpu.st.thumb != thumb {
                LEFT
            } else {
                NEXT
            }
        }
        Err(trap) => {
            cpu.fast_trap = trap;
            TRAP
        }
    }
}

macro_rules! regs {
    ($fast:ident) => {
        (usize::from($fast.inst.rd) & 15, usize::from($fast.inst.rn) & 15, usize::from($fast.inst.rm) & 15)
    };
}

fn it_start(cpu: &mut Cpu, fast: &Fast) -> Flow {
    cpu.st.it = fast.inst.imm as u8;
    NEXT
}

/// Instructions inside an IT block: `cond` is the block's condition for this one, `target` the
/// IT state before it (bits 0 to 7) and after it (bits 8 to 15).
macro_rules! covered {
    ($name:ident, $inner:ident) => {
        fn $name(cpu: &mut Cpu, fast: &Fast) -> Flow {
            if fast.cond >= 14 || cpu.condition(fast.cond) {
                let flow = $inner(cpu, fast);
                if flow == TRAP {
                    cpu.st.it = fast.target as u8;
                    return TRAP;
                }
            }
            cpu.st.it = (fast.target >> 8) as u8;
            NEXT
        }
    };
}

covered!(it_mov_reg, mov_reg);
covered!(it_mov_imm, mov_imm);
covered!(it_add_reg, add_reg);
covered!(it_add_imm, add_imm);
covered!(it_sub_imm, sub_imm);
covered!(it_load_word, load_word);
covered!(it_store_word, store_word);

#[inline(always)]
fn mov_reg(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, _, rm) = regs!(fast);
    cpu.st.r[rd] = cpu.st.r[rm];
    NEXT
}

#[inline(always)]
fn mov_imm(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, _, _) = regs!(fast);
    cpu.st.r[rd] = fast.inst.imm;
    NEXT
}

fn movt(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, _, _) = regs!(fast);
    cpu.st.r[rd] = (cpu.st.r[rd] & 0xffff) | fast.inst.imm << 16;
    NEXT
}

#[inline(always)]
fn add_reg(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, rm) = regs!(fast);
    cpu.st.r[rd] = cpu.st.r[rn].wrapping_add(cpu.st.r[rm]);
    NEXT
}

#[inline(always)]
fn add_imm(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, _) = regs!(fast);
    cpu.st.r[rd] = cpu.st.r[rn].wrapping_add(fast.inst.imm);
    NEXT
}

#[inline(always)]
fn sub_imm(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, _) = regs!(fast);
    cpu.st.r[rd] = cpu.st.r[rn].wrapping_sub(fast.inst.imm);
    NEXT
}

#[inline(always)]
fn set_nz(cpu: &mut Cpu, value: u32) {
    cpu.st.n = value >> 31 != 0;
    cpu.st.z = value == 0;
}

/// Outside an IT block `S_OUTSIDE_IT` sets the flags too, so these always do.
#[inline(never)]
fn mov_reg_flags(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, _, rm) = regs!(fast);
    let value = cpu.st.r[rm];
    cpu.st.r[rd] = value;
    set_nz(cpu, value);
    NEXT
}

#[inline(never)]
fn mov_reg_flags_branch(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, _, rm) = regs!(fast);
    let value = cpu.st.r[rm];
    cpu.st.r[rd] = value;
    set_nz(cpu, value);
    take(cpu, fast)
}

fn mov_imm_flags(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, _, _) = regs!(fast);
    let i = &fast.inst;
    cpu.st.r[rd] = i.imm;
    set_nz(cpu, i.imm);
    if i.b != 0 {
        cpu.st.c = i.b != 1;
    }
    NEXT
}

fn mov_imm_flags_branch(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, _, _) = regs!(fast);
    let i = &fast.inst;
    cpu.st.r[rd] = i.imm;
    set_nz(cpu, i.imm);
    if i.b != 0 {
        cpu.st.c = i.b != 1;
    }
    take(cpu, fast)
}

#[inline(always)]
fn add_flags(cpu: &mut Cpu, x: u32, y: u32, carry: bool) -> u32 {
    let (result, carry, overflow) = add_with_carry(x, y, carry);
    set_nz(cpu, result);
    cpu.st.c = carry;
    cpu.st.v = overflow;
    result
}

#[inline(never)]
fn add_reg_flags(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, rm) = regs!(fast);
    cpu.st.r[rd] = add_flags(cpu, cpu.st.r[rn], cpu.st.r[rm], false);
    NEXT
}

#[inline(never)]
fn add_reg_flags_branch(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, rm) = regs!(fast);
    cpu.st.r[rd] = add_flags(cpu, cpu.st.r[rn], cpu.st.r[rm], false);
    take(cpu, fast)
}

#[inline(never)]
fn sub_reg_flags(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, rm) = regs!(fast);
    cpu.st.r[rd] = add_flags(cpu, cpu.st.r[rn], !cpu.st.r[rm], true);
    NEXT
}

#[inline(never)]
fn sub_reg_flags_branch(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, rm) = regs!(fast);
    cpu.st.r[rd] = add_flags(cpu, cpu.st.r[rn], !cpu.st.r[rm], true);
    take(cpu, fast)
}

fn add_imm_flags(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, _) = regs!(fast);
    cpu.st.r[rd] = add_flags(cpu, cpu.st.r[rn], fast.inst.imm, false);
    NEXT
}

fn add_imm_flags_branch(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, _) = regs!(fast);
    cpu.st.r[rd] = add_flags(cpu, cpu.st.r[rn], fast.inst.imm, false);
    take(cpu, fast)
}

fn sub_imm_flags(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, _) = regs!(fast);
    cpu.st.r[rd] = add_flags(cpu, cpu.st.r[rn], !fast.inst.imm, true);
    NEXT
}

fn sub_imm_flags_branch(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, _) = regs!(fast);
    cpu.st.r[rd] = add_flags(cpu, cpu.st.r[rn], !fast.inst.imm, true);
    take(cpu, fast)
}

fn cmp_reg(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (_, rn, rm) = regs!(fast);
    add_flags(cpu, cpu.st.r[rn], !cpu.st.r[rm], true);
    NEXT
}

fn cmp_imm(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (_, rn, _) = regs!(fast);
    add_flags(cpu, cpu.st.r[rn], !fast.inst.imm, true);
    NEXT
}

#[inline(always)]
fn take(cpu: &mut Cpu, fast: &Fast) -> Flow {
    if cpu.condition(fast.cond) {
        cpu.st.r[15] = fast.target;
        LEFT_FUSED
    } else {
        SKIP
    }
}

fn cmp_imm_branch(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (_, rn, _) = regs!(fast);
    add_flags(cpu, cpu.st.r[rn], !fast.inst.imm, true);
    take(cpu, fast)
}

fn cmp_reg_branch(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (_, rn, rm) = regs!(fast);
    add_flags(cpu, cpu.st.r[rn], !cpu.st.r[rm], true);
    take(cpu, fast)
}

#[inline(always)]
fn load_word(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, _) = regs!(fast);
    match cpu.mem.read32(cpu.st.r[rn].wrapping_add(fast.inst.imm)) {
        Ok(value) => {
            cpu.st.r[rd] = value;
            NEXT
        }
        Err(fault) => trapped(cpu, fast, Trap::Fault(fault)),
    }
}

#[inline(always)]
fn store_word(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, _) = regs!(fast);
    match cpu.mem.write32(cpu.st.r[rn].wrapping_add(fast.inst.imm), cpu.st.r[rd]) {
        Ok(()) => NEXT,
        Err(fault) => trapped(cpu, fast, Trap::Fault(fault)),
    }
}

/// Data processing outside an IT block, with no operand or result in the PC.
fn data(cpu: &mut Cpu, fast: &Fast) -> Flow {
    cpu.in_it = false;
    match fast.kind {
        Kind::LogicRegFlags => logic_reg_flags(cpu, fast),
        Kind::LogicRegFlagsBranch => logic_reg_flags_branch(cpu, fast),
        Kind::MovShiftFlags => mov_shift_flags(cpu, fast),
        Kind::MovShiftFlagsBranch => mov_shift_flags_branch(cpu, fast),
        _ => {
            let _ = cpu.data_processing(&fast.inst);
            NEXT
        }
    }
}

#[inline(never)]
fn logic_reg_flags(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let i = &fast.inst;
    let (rd, rn, rm) = regs!(fast);
    let (x, y) = (cpu.st.r[rn], cpu.st.r[rm]);
    let result = match i.a {
        DP_AND | DP_TST => x & y,
        DP_EOR | DP_TEQ => x ^ y,
        DP_ORR => x | y,
        DP_BIC => x & !y,
        DP_MVN => !y,
        _ => unreachable!(),
    };
    if !matches!(i.a, DP_TST | DP_TEQ) {
        cpu.st.r[rd] = result;
    }
    set_nz(cpu, result);
    NEXT
}

#[inline(never)]
fn logic_reg_flags_branch(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let i = &fast.inst;
    let (rd, rn, rm) = regs!(fast);
    let (x, y) = (cpu.st.r[rn], cpu.st.r[rm]);
    let result = match i.a {
        DP_AND | DP_TST => x & y,
        DP_EOR | DP_TEQ => x ^ y,
        DP_ORR => x | y,
        DP_BIC => x & !y,
        DP_MVN => !y,
        _ => unreachable!(),
    };
    if !matches!(i.a, DP_TST | DP_TEQ) {
        cpu.st.r[rd] = result;
    }
    set_nz(cpu, result);
    take(cpu, fast)
}

#[inline(never)]
fn mov_shift_flags(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let i = &fast.inst;
    let (rd, _, rm) = regs!(fast);
    let (result, carry) = if i.k == K_SHIFT_IMM {
        crate::cpu::shift_c(cpu.st.r[rm], i.rs, u32::from(i.b), cpu.st.c)
    } else {
        crate::cpu::shift_c(cpu.st.r[rm], i.b, cpu.st.r[usize::from(i.rs) & 15] & 0xff, cpu.st.c)
    };
    cpu.st.r[rd] = result;
    set_nz(cpu, result);
    cpu.st.c = carry;
    NEXT
}

#[inline(never)]
fn mov_shift_flags_branch(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let i = &fast.inst;
    let (rd, _, rm) = regs!(fast);
    let (result, carry) = if i.k == K_SHIFT_IMM {
        crate::cpu::shift_c(cpu.st.r[rm], i.rs, u32::from(i.b), cpu.st.c)
    } else {
        crate::cpu::shift_c(cpu.st.r[rm], i.b, cpu.st.r[usize::from(i.rs) & 15] & 0xff, cpu.st.c)
    };
    cpu.st.r[rd] = result;
    set_nz(cpu, result);
    cpu.st.c = carry;
    take(cpu, fast)
}

#[inline(always)]
fn transfer_address(cpu: &Cpu, fast: &Fast) -> (u32, u32) {
    let i = &fast.inst;
    let offset = if i.f & F_REG != 0 {
        crate::cpu::shift_c(cpu.st.r[usize::from(i.rm) & 15], i.rs, u32::from(i.b), cpu.st.c).0
    } else {
        i.imm
    };
    let base = cpu.st.r[usize::from(i.rn) & 15];
    let moved = if i.f & F_ADD != 0 { base.wrapping_add(offset) } else { base.wrapping_sub(offset) };
    (if i.f & F_INDEX != 0 { moved } else { base }, moved)
}

#[inline(always)]
fn read_sized(cpu: &mut Cpu, kind: u8, address: u32) -> Result<u32, crate::mem::Fault> {
    Ok(match kind {
        LS_WORD => cpu.mem.read32(address)?,
        LS_BYTE => u32::from(cpu.mem.read8(address)?),
        LS_HALF => u32::from(cpu.mem.read16(address)?),
        LS_SBYTE => cpu.mem.read8(address)? as i8 as u32,
        _ => cpu.mem.read16(address)? as i16 as u32,
    })
}

/// Any load of up to a word with the PC in none of its registers.
fn load(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (address, moved) = transfer_address(cpu, fast);
    match read_sized(cpu, fast.inst.a, address) {
        Ok(value) => {
            if fast.inst.f & F_WBACK != 0 {
                cpu.st.r[usize::from(fast.inst.rn) & 15] = moved;
            }
            cpu.st.r[usize::from(fast.inst.rd) & 15] = value;
            NEXT
        }
        Err(fault) => trapped(cpu, fast, Trap::Fault(fault)),
    }
}

/// A load from an address relative to the PC, worked out in `target`.
fn literal(cpu: &mut Cpu, fast: &Fast) -> Flow {
    match read_sized(cpu, fast.inst.a, fast.target) {
        Ok(value) => {
            cpu.st.r[usize::from(fast.inst.rd) & 15] = value;
            NEXT
        }
        Err(fault) => trapped(cpu, fast, Trap::Fault(fault)),
    }
}

/// Any store of up to a word with the PC in none of its registers.
fn store(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (address, moved) = transfer_address(cpu, fast);
    let value = cpu.st.r[usize::from(fast.inst.rd) & 15];
    let written = match fast.inst.a {
        LS_WORD => cpu.mem.write32(address, value),
        LS_BYTE => cpu.mem.write8(address, value as u8),
        _ => cpu.mem.write16(address, value as u16),
    };
    match written {
        Ok(()) => {
            if fast.inst.f & F_WBACK != 0 {
                cpu.st.r[usize::from(fast.inst.rn) & 15] = moved;
            }
            NEXT
        }
        Err(fault) => trapped(cpu, fast, Trap::Fault(fault)),
    }
}

/// The first address of an `ldm` or `stm` and its base after writeback.
#[inline(always)]
fn multiple_addresses(cpu: &Cpu, i: &Inst) -> (u32, u32) {
    let count = i.imm.count_ones();
    let base = cpu.st.r[usize::from(i.rn) & 15];
    let first = match i.a {
        1 => base,
        3 => base.wrapping_add(4),
        0 => base.wrapping_sub(4 * count).wrapping_add(4),
        _ => base.wrapping_sub(4 * count),
    };
    (first, if i.a & 1 != 0 { base.wrapping_add(4 * count) } else { base.wrapping_sub(4 * count) })
}

/// Read every word before changing a register, including the return PC in a pop.
fn load_multiple(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let i = &fast.inst;
    let (mut address, after) = multiple_addresses(cpu, i);
    let mut values = [0u32; 16];
    let mut list = i.imm;
    while list != 0 {
        let register = list.trailing_zeros() as usize;
        match cpu.mem.read32(address) {
            Ok(value) => values[register] = value,
            Err(fault) => return trapped(cpu, fast, Trap::Fault(fault)),
        }
        address = address.wrapping_add(4);
        list &= list - 1;
    }
    if i.f & F_WBACK != 0 {
        cpu.st.r[usize::from(i.rn) & 15] = after;
    }
    let mut list = i.imm & 0x7fff;
    while list != 0 {
        let register = list.trailing_zeros() as usize;
        cpu.st.r[register] = values[register];
        list &= list - 1;
    }
    if i.imm & 0x8000 != 0 {
        let pc = values[15];
        cpu.st.thumb = pc & 1 != 0;
        cpu.st.r[15] = if cpu.st.thumb { pc & !1 } else { pc & !3 };
        LEFT
    } else {
        NEXT
    }
}

fn clz(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, _, rm) = regs!(fast);
    cpu.st.r[rd] = cpu.st.r[rm].leading_zeros();
    NEXT
}

fn ubfx(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (rd, rn, _) = regs!(fast);
    cpu.st.r[rd] = cpu.st.r[rn] >> fast.inst.a & fast.target;
    NEXT
}

fn simd(cpu: &mut Cpu, fast: &Fast) -> Flow {
    // Unspecialized VFP and NEON operations can use PC-relative addressing.
    cpu.st.r[15] = fast.pc;
    match crate::simd::execute(cpu, fast.inst.imm) {
        Ok(()) => NEXT,
        Err(trap) => trapped(cpu, fast, trap),
    }
}

/// `stm` without the PC.
fn store_multiple(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let i = &fast.inst;
    let (mut address, after) = multiple_addresses(cpu, i);
    let mut list = i.imm;
    while list != 0 {
        let register = list.trailing_zeros() as usize;
        if let Err(fault) = cpu.mem.write32(address, cpu.st.r[register]) {
            return trapped(cpu, fast, Trap::Fault(fault));
        }
        address = address.wrapping_add(4);
        list &= list - 1;
    }
    if i.f & F_WBACK != 0 {
        cpu.st.r[usize::from(i.rn) & 15] = after;
    }
    NEXT
}

fn vfp_memory(cpu: &mut Cpu, fast: &Fast) -> Flow {
    match crate::simd::execute_memory(cpu, &fast.inst) {
        Ok(()) => NEXT,
        Err(trap) => trapped(cpu, fast, trap),
    }
}

fn vfp_binary(cpu: &mut Cpu, fast: &Fast) -> Flow {
    crate::simd::execute_binary(&mut cpu.st, &fast.inst);
    NEXT
}

fn vfp_compare(cpu: &mut Cpu, fast: &Fast) -> Flow {
    crate::simd::execute_compare(&mut cpu.st, &fast.inst);
    NEXT
}

fn vfp_flags(cpu: &mut Cpu, _fast: &Fast) -> Flow {
    let flags = (cpu.st.fpscr & 0xf000_0000) | u32::from(cpu.st.q) << 27;
    cpu.st.set_apsr(flags, true, false);
    NEXT
}

fn neon_float(cpu: &mut Cpu, fast: &Fast) -> Flow {
    crate::simd::execute_float(&mut cpu.st, &fast.inst);
    NEXT
}

fn neon_logic(cpu: &mut Cpu, fast: &Fast) -> Flow {
    crate::simd::execute_logic(&mut cpu.st, &fast.inst);
    NEXT
}

fn branch(cpu: &mut Cpu, fast: &Fast) -> Flow {
    cpu.st.r[15] = fast.target;
    LEFT
}

fn branch_if(cpu: &mut Cpu, fast: &Fast) -> Flow {
    if cpu.condition(fast.inst.cond) {
        cpu.st.r[15] = fast.target;
        LEFT
    } else {
        NEXT
    }
}

fn branch_link(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let next = fast.pc.wrapping_add(u32::from(fast.inst.len));
    cpu.st.r[14] = if cpu.st.thumb { next | 1 } else { next };
    cpu.st.r[15] = fast.target;
    LEFT
}

fn compare_branch_zero(cpu: &mut Cpu, fast: &Fast) -> Flow {
    let (_, rn, _) = regs!(fast);
    if (cpu.st.r[rn] == 0) != (fast.inst.a != 0) {
        cpu.st.r[15] = fast.target;
        LEFT
    } else {
        NEXT
    }
}
