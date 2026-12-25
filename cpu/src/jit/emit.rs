//! AArch64 encoding for straight-line ARM and Thumb code. The generated functions only
//! access `State` and memory verified against the guest page table. They call no helpers,
//! preserve the host stack and use only AAPCS64 caller-saved registers, excluding x18.

use crate::cpu::State;
use crate::inst::{
    Inst, Op, DP_ADD, DP_AND, DP_BIC, DP_CMN, DP_CMP, DP_EOR, DP_MOV, DP_MVN, DP_ORN, DP_ORR,
    DP_RSB, DP_SUB, DP_TEQ, DP_TST, EXT_SXTB, EXT_SXTB16, EXT_SXTH, EXT_UXTB, EXT_UXTB16, EXT_UXTH, F_ADD, F_ALIGN_PC, F_INDEX, F_REG, F_WBACK, K_IMM, K_SHIFT_IMM,
    K_SHIFT_REG, LS_BYTE, LS_HALF, LS_SBYTE, LS_SHALF, LS_WORD, SH_ASR, SH_LSL, SH_LSR, SH_ROR,
    S_NO, S_OUTSIDE_IT, S_YES,
};
use crate::mem::{FAST_R, FAST_W, PAGE_SHIFT};
use crate::simd::{FLOAT_ADD, FLOAT_MLA, FLOAT_MLS, FLOAT_MUL, FLOAT_SUB};
use std::mem::offset_of;

const STATE: u32 = 0;
const TABLE: u32 = 1;
const LEFT: u32 = 2;
const RIGHT: u32 = 3;
const RESULT: u32 = 4;
const OFFSET: u32 = 5;
const ENTRY: u32 = 6;
const ADDRESS: u32 = 7;
const SHIFTED: u32 = 8;
const SHIFT_AMOUNT: u32 = 9;
const SHIFT_HIGH: u32 = 10;
/// Number of instructions skipped by forward branches inside this block. Only used when the
/// block has such branches, so ordinary blocks pay nothing for it.
const RETIRED_ADJUST: u32 = 11;
/// Guest r0-r13 live in these host registers for the whole generated block. They are loaded at
/// entry and committed back to `State` at every exit. Registers x21-x28 are callee-saved, so a
/// block using them saves and restores the pairs around its host stack frame.
const CACHED_REGS: [u32; 14] = [12, 13, 14, 15, 16, 17, 21, 22, 23, 24, 25, 26, 27, 28];
const EXTRA_CACHED_MASK: u16 = 0x3f00;
/// Per-call budget (instruction limit) and retired-instruction accumulator for blocks that
/// keep a backward conditional branch inside the generated loop.
const LOOP_LIMIT: u32 = 19;
const LOOP_RETIRED: u32 = 20;
/// A single JIT call may keep iterating a hot backward branch until this many instructions
/// have retired. Small budgeted runs keep their old one-pass behavior.
pub(super) const LOOP_BATCH_MIN: u64 = 256;
pub(super) const LOOP_BATCH_MAX: u64 = 1_048_576;
const ZERO: u32 = 31;
const RET: u32 = 0xd65f_03c0;

const N: u8 = 1;
const Z: u8 = 2;
const C: u8 = 4;
const V: u8 = 8;
const NZ: u8 = N | Z;
const NZCV: u8 = NZ | C | V;
const FLAGS: [(u8, usize, u32); 4] = [
    (N, offset_of!(State, n), 4), // mi
    (Z, offset_of!(State, z), 0), // eq
    (C, offset_of!(State, c), 2), // hs
    (V, offset_of!(State, v), 6), // vs
];

/// Keep flag writes in host NZCV or in the emitter until the guest needs them or the block
/// exits. Memory guards preserve host NZCV, so their exit stubs can share the same state.
#[derive(Clone, Copy, Default)]
struct PendingFlags {
    native: u8,
    constants: u8,
    values: u8,
}

impl PendingFlags {
    fn set_constants(&mut self, mask: u8, values: u8) {
        self.native &= !mask;
        self.constants |= mask;
        self.values = (self.values & !mask) | values;
    }

    /// Before setting host NZCV, write any of its guest flags that the instruction preserves.
    fn replace_native(&mut self, code: &mut Vec<u32>, mask: u8) {
        store_native_flags(code, self.native & !mask);
        self.native = mask;
        self.constants &= !mask;
    }

    fn store(self, code: &mut Vec<u32>) {
        self.store_mask(code, NZCV);
    }

    fn store_mask(self, code: &mut Vec<u32>, mask: u8) {
        store_native_flags(code, self.native & mask);
        let ones = self.constants & self.values & mask;
        if ones != 0 {
            mov32(code, RIGHT, 1);
        }
        for (flag, offset, _) in FLAGS {
            if self.constants & mask & flag != 0 {
                store_flag_register(code, offset, if ones & flag != 0 { RIGHT } else { ZERO });
            }
        }
    }
}

pub(super) fn supports(i: &Inst) -> bool {
    i.cond <= 14
        && match i.op {
            Op::Nop => true,
            Op::Clrex => true,
            Op::Mul => i.rd < 15 && i.rn < 15 && i.rm < 15 && i.s <= S_OUTSIDE_IT,
            Op::Mla => i.rd < 15 && i.rn < 15 && i.rm < 15 && i.rs < 15 && i.s <= S_YES,
            Op::Mls => i.rd < 15 && i.rn < 15 && i.rm < 15 && i.rs < 15 && i.s == S_NO,
            Op::Umull | Op::Umlal | Op::Smull | Op::Smlal | Op::Umaal => {
                i.rd < 14
                    && i.rs < 14
                    && i.rd != i.rs
                    && i.rn < 15
                    && i.rm < 15
                    && i.s <= S_YES
            }
            Op::B | Op::Bl | Op::BlxImm => true,
            Op::Bx | Op::BlxReg => i.rm < 15,
            Op::Cbz => i.rn < 15 && i.cond == 14,
            Op::Adr => i.rd < 15,
            Op::Mrc => tls_offset(i).is_some(),
            Op::Mrs => i.rd < 15,
            Op::Msr => i.a <= 3 && (i.rn == 0xff || i.rn < 15),
            Op::Mcr => {
                i.rs == 15
                    && i.a == 0
                    && (i.rn == 7
                        || (i.rn == 13 && i.rm == 0 && i.b == 2 && i.rd < 15))
            }
            Op::MovReg => i.rd < 15 && i.rm < 15,
            Op::Extend => supports_extend(i),
            Op::MovImm | Op::MovImmFlags | Op::Movw => i.rd < 15,
            Op::Movt => i.rd < 15 && i.imm <= 0xffff,
            Op::Clz | Op::Rbit | Op::Rev | Op::Rev16 | Op::Revsh => i.rd < 15 && i.rm < 15,
            Op::AddReg => i.rd < 15 && i.rn < 15 && i.rm < 15,
            Op::AddImm
            | Op::SubImm
            | Op::AddImmFlags
            | Op::SubImmFlags
            | Op::LoadWord
            | Op::StoreWord => i.rd < 15 && i.rn < 15,
            Op::CmpImm => i.rn < 15,
            Op::CmpReg => i.rn < 15 && i.rm < 15,
            Op::Bfi | Op::Bfc | Op::Ubfx => {
                bitfield_register(i.rd)
                    && (i.op == Op::Bfc || bitfield_register(i.rn))
                    && i.b != 0
                    && u16::from(i.a) + u16::from(i.b) <= 32
            }
            Op::Sbfx => {
                bitfield_register(i.rd)
                    && bitfield_register(i.rn)
                    && i.b != 0
                    && u16::from(i.a) + u16::from(i.b) <= 32
            }
            Op::Pkh => {
                i.rd < 15
                    && i.rn < 15
                    && i.rm < 15
                    && matches!(i.rs, SH_LSL | SH_ASR)
                    && (if i.rs == SH_LSL { i.b < 32 } else { i.b <= 32 })
            }
            Op::Ssat | Op::Usat => {
                i.rd < 15
                    && i.rn < 15
                    && matches!(i.rs, SH_LSL | SH_ASR)
                    && i.b <= 32
            }
            Op::Ssat16 | Op::Usat16 => i.rd < 15 && i.rn < 15 && i.imm <= 15,
            Op::Qadd => i.rd < 15 && i.rn < 15 && i.rm < 15,
            Op::Sel => i.rd < 15 && i.rn < 15 && i.rm < 15,
            Op::Dp => pc_arithmetic(i) || supports_data_processing(i),
            Op::Load | Op::Store => loads_pc(i) || memory_access(i).is_some(),
            Op::Ldrd | Op::Strd => supports_dual(i),
            Op::Ldm | Op::Stm => supports_multiple(i) || pops_pc(i),
            Op::Simd => contiguous_structure(i.imm).is_some(),
            Op::NeonFloat => i.cond == 14 && i.a <= FLOAT_MLS && i.b <= 1
                && [i.rd, i.rn, i.rm].into_iter().all(|r| r < 32 && (i.b == 0 || r & 1 == 0)),
            Op::NeonLogic => i.cond == 14 && i.a <= 7 && i.b <= 1
                && [i.rd, i.rn, i.rm].into_iter().all(|r| r < 32 && (i.b == 0 || r & 1 == 0)),
            Op::VfpMemory => i.rn < 15 && i.a <= 1 && i.b <= 1
                && i.rd < (if i.b == 0 { 64 } else { 32 })
                && (i.imm as i32).unsigned_abs() <= 1020,
            Op::VfpFlags => true,
            _ => false,
        }
}

pub(super) fn uniform_it_arm(mut i: Inst) -> Option<Inst> {
    use Op::*;

    if i.cond != 14 {
        return None;
    }
    if i.s == S_OUTSIDE_IT {
        i.s = S_NO;
        i.op = match i.op {
            MovImmFlags => MovImm,
            AddImmFlags => AddImm,
            SubImmFlags => SubImm,
            _ => i.op,
        };
    }
    if matches!(i.op, Load | Store | LoadWord | StoreWord) {
        return memory_access(&i).map(|_| i);
    }
    (matches!(
        i.op,
        Nop | Adr | MovReg | MovImm | Movw | Movt | AddReg | AddImm | SubImm | Dp
    ) && !writes_flags(&i)
        && supports(&i))
    .then_some(i)
}

pub(super) fn terminates(i: &Inst) -> bool {
    matches!(
        i.op,
        Op::B | Op::Bl | Op::BlxImm | Op::Bx | Op::BlxReg | Op::Cbz
    ) || loads_pc(i) || pops_pc(i)
}

/// Guest target of a conditional direct branch, or `None` for other instructions.
pub(super) fn conditional_branch_target(pc: u32, i: &Inst, thumb: bool) -> Option<u32> {
    if i.op == Op::Cbz && i.cond == 14 && thumb {
        return Some(pc.wrapping_add(4).wrapping_add(i.imm) & !1);
    }
    if i.op != Op::B || i.cond >= 14 {
        return None;
    }
    let ahead = pc.wrapping_add(if thumb { 4 } else { 8 });
    Some(ahead.wrapping_add(i.imm) & if thumb { !1 } else { !3 })
}

/// Guest target of an unconditional or conditional direct branch, or `None` for other
/// instructions.
pub(super) fn branch_target(pc: u32, i: &Inst, thumb: bool) -> Option<u32> {
    if i.op == Op::B && i.cond == 14 {
        let ahead = pc.wrapping_add(if thumb { 4 } else { 8 });
        return Some(ahead.wrapping_add(i.imm) & if thumb { !1 } else { !3 });
    }
    conditional_branch_target(pc, i, thumb)
}

fn loads_pc(i: &Inst) -> bool {
    // A32 import stubs use precisely this unconditional word read.
    i.op == Op::Load && i.rd == 15 && i.rn < 15 && i.a == LS_WORD && i.cond == 14
        && i.f == F_INDEX | F_ADD && i.imm == 0
}

fn pops_pc(i: &Inst) -> bool {
    // Sampled epilogues use unconditional increment-after with SP writeback.
    // Leave lists containing SP or LR to the interpreter.
    i.op == Op::Ldm && i.rn == 13 && i.a == 1 && i.f == F_WBACK && i.cond == 14
        && i.imm & 0x8000 != 0 && i.imm & !0x9fff == 0
}

/// x0 receives `State`, x1 the guest page table, x2 the per-call budget for loop blocks.
/// The return value packs the next guest PC in its upper half and the number of retired
/// instructions in its lower half.
/// On a rejected memory access the interpreter resumes at that instruction, with all
/// preceding work committed. The caller keeps all covered code pages executable and
/// immutable for the duration of the block, excludes Thumb IT and Thumb predication,
/// and ends the block after an emitted control-flow instruction.
pub(super) fn emit(ops: &[(u32, Inst)], end_pc: u32, thumb: bool) -> Vec<u32> {
    let mut code = Vec::with_capacity(1 + ops.len() * 6);
    let mut exits = Vec::new();
    // Conditional branches whose target is also decoded in this block become labels in the
    // generated code instead of a return to the dispatcher.
    let local_targets: Vec<Option<usize>> = ops
        .iter()
        .enumerate()
        .map(|(index, &(pc, ref i))| {
            branch_target(pc, i, thumb).and_then(|target| {
                ops[index + 1..]
                    .iter()
                    .position(|&(address, _)| address == target)
                    .map(|offset| index + 1 + offset)
            })
        })
        .collect();
    let adjusted = local_targets.iter().any(Option::is_some);
    // A conditional branch back to an earlier instruction in this block can stay inside
    // the generated loop for a bounded number of iterations. The prefix before that
    // instruction executes once and is included in the initial retired accumulator.
    let loop_target = ops
        .last()
        .and_then(|(pc, i)| conditional_branch_target(*pc, i, thumb))
        .and_then(|target| ops.iter().position(|&(address, _)| address == target));
    let loop_chain = loop_target.is_some();
    let loop_entry_index = loop_target.unwrap_or(0);
    let loop_flags_preserved = loop_chain
        .then(|| loop_head_preserved_flags(ops, loop_entry_index))
        .flatten();
    let loop_deferred_writer = if loop_chain && loop_flags_preserved.is_none() {
        loop_head_deferred_writer(ops, loop_entry_index)
    } else {
        None
    };
    let loop_deferred_slot = loop_deferred_writer.is_some_and(|writer| {
        ops[loop_entry_index..writer]
            .iter()
            .any(|(_, instruction)| memory_guard_op(instruction))
    });
    let cached = cached_register_mask(ops);
    let flush = cached_write_mask(ops).map_or(cached, |writes| cached & writes);
    let load = cached_load_mask(ops).map_or(cached, |needed| cached & needed);
    let mut labels: Vec<Vec<usize>> = vec![Vec::new(); ops.len()];
    // Every result is committed immediately for precise exits. A dependent instruction can
    // still reuse the most recent value in w4 instead of reading it back from State.
    let mut recent = None;
    let mut pending = PendingFlags::default();
    let mut uniform_it_end = None;
    let mut it = 0u8;
    let mut float_masks_loaded = false;
    let final_flags = ops
        .iter()
        .rposition(|(_, i)| writes_flags(i) || i.cond != 14 || i.op == Op::It);
    code.push(0xd503_245f); // bti c (a hint on earlier processors)
    if adjusted {
        mov32(&mut code, RETIRED_ADJUST, 0);
    }
    let layout = frame_layout(cached, loop_chain);
    let frame = layout.frame;
    let flags_slot = layout.flags_slot;
    if frame != 0 {
        adjust_sp(&mut code, frame, true); // sub sp, sp, #frame
    }
    if loop_chain {
        store_pair(&mut code, 19, 20, 0);
    }
    if let Some(offset) = layout.low {
        store_pair(&mut code, 21, 22, offset);
    }
    for (pair, offset) in layout.extra.iter().enumerate() {
        if let Some(offset) = offset {
            let first = 23 + 2 * pair as u32;
            store_pair(&mut code, first, first + 1, *offset);
        }
    }
    for (guest, host) in CACHED_REGS.iter().enumerate() {
        if load & (1 << guest) == 0 {
            continue;
        }
        code.push(memory_word(
            0xb940_0000,
            *host,
            STATE,
            offset_of!(State, r) + 4 * guest,
        ));
    }
    if loop_chain {
        code.push(reg3(0x2a00_0000, LOOP_LIMIT, ZERO, 2)); // mov w19, w2
        arithmetic_imm(
            &mut code,
            LOOP_LIMIT,
            LOOP_LIMIT,
            (ops.len() - loop_entry_index) as u32,
            true,
            false,
        );
        code.push(reg3(0x4b00_0000, LOOP_LIMIT, ZERO, LOOP_LIMIT)); // neg w19
        mov32(&mut code, LOOP_RETIRED, loop_entry_index as u32);
    }
    let mut loop_head = code.len();
    let mut deferred_exit_pending: Option<PendingFlags> = None;
    for (index, &(pc, i)) in ops.iter().enumerate() {
        let loop_entry = loop_chain && index == loop_entry_index;
        if loop_entry || !labels[index].is_empty() {
            // Both paths into a label must agree on the host state. Flush the fallthrough
            // path's pending state and reload it on demand after the join.
            if let Some(mask) = loop_head_preserved_flags(ops, index) {
                if mask != 0 {
                    pending.store_mask(&mut code, mask);
                }
            } else {
                pending.store(&mut code);
            }
            pending = PendingFlags::default();
            recent = None;
            float_masks_loaded = false;
            let here = code.len();
            for branch in labels[index].drain(..) {
                fix_unconditional_branch(&mut code, branch, here);
            }
            if loop_entry {
                if loop_deferred_slot {
                    emit_state_flags_to_slot(&mut code, flags_slot);
                }
                loop_head = code.len();
            }
        }
        if i.op == Op::It {
            debug_assert!(thumb && uniform_it_end.is_none());
            let condition = (i.imm >> 4) as u8;
            let needed = condition_flags(condition);
            let native = pending.native & needed == needed;
            if !native {
                pending.store(&mut code);
                pending = PendingFlags::default();
            }
            let skip = skip_predicated(&mut code, condition, native);
            let arms = 4 - (i.imm & 15).trailing_zeros() as usize;
            uniform_it_end = Some((index + arms, skip));
            it = i.imm as u8;
            continue;
        }
        debug_assert!(supports(&i));
        if let Some(target_index) = local_targets[index] {
            let skipped = target_index - index - 1;
            let unconditional = i.op == Op::B && i.cond == 14;
            let needed = if unconditional || i.op == Op::Cbz {
                0
            } else {
                condition_flags(i.cond)
            };
            let native_condition = unconditional
                || i.op == Op::Cbz
                || pending.native & needed == needed;
            let preserved = if native_condition {
                loop_head_preserved_flags(ops, target_index).and_then(|target| {
                    if unconditional {
                        Some(target)
                    } else {
                        Some(target | loop_head_preserved_flags(ops, index + 1)?)
                    }
                })
            } else {
                None
            };
            if let Some(mask) = preserved {
                if mask != 0 {
                    pending.store_mask(&mut code, mask);
                }
            } else {
                pending.store(&mut code);
            }
            let skip = if unconditional {
                None
            } else if i.op == Op::Cbz {
                let input = operand(&mut code, LEFT, i.rn, recent);
                let skip = code.len();
                code.push(0x3400_0000 | u32::from(i.a == 0) << 24 | input);
                Some(skip)
            } else {
                let native = pending.native & needed == needed;
                Some(skip_predicated(&mut code, i.cond, native))
            };
            if skipped != 0 {
                arithmetic_imm(&mut code, RETIRED_ADJUST, RETIRED_ADJUST, skipped as u32, false, false);
            }
            let branch = code.len();
            code.push(0x1400_0000); // b <target label>
            labels[target_index].push(branch);
            if let Some(skip) = skip {
                let fallthrough = code.len();
                fix_forward_branch(&mut code, skip, fallthrough);
            }
            pending = PendingFlags::default();
            recent = None;
            float_masks_loaded = false;
            it = crate::fast::advance_it(it);
            continue;
        }
        let pop_pc = pops_pc(&i);
        if terminates(&i) && !loads_pc(&i) && !pop_pc {
            debug_assert_eq!(index + 1, ops.len());
            if loop_chain {
                let early_deferred =
                    loop_deferred_slot && pending.native == NZCV && pending.constants == 0;
                if early_deferred {
                    deferred_exit_pending = Some(pending);
                }
                emit_loop_branch(
                    &mut code,
                    pc,
                    &i,
                    recent,
                    pending,
                    (ops.len() - loop_entry_index) as u32,
                    ops[loop_entry_index].0,
                    loop_head,
                    adjusted,
                    cached,
                    flush,
                    loop_flags_preserved,
                    early_deferred,
                    flags_slot,
                );
                break;
            }
            emit_branch(&mut code, pc, &i, thumb, recent, pending, index as u32 + 1, adjusted, cached, flush);
            break;
        }
        let conditional_flag_write = i.cond != 14 && writes_flags(&i);
        let skip = if i.cond == 14 {
            None
        } else {
            let needed = condition_flags(i.cond);
            let native = pending.native & needed == needed;
            if conditional_flag_write || !native {
                pending.store(&mut code);
                pending = PendingFlags::default();
            }
            Some(skip_predicated(&mut code, i.cond, native))
        };
        match i.op {
            Op::Nop => {}
            Op::Mul | Op::Mla => {
                let left = operand(&mut code, LEFT, i.rn, recent);
                let right = operand(&mut code, RIGHT, i.rm, recent);
                let accumulator = if i.op == Op::Mla {
                    operand(&mut code, ADDRESS, i.rs, recent)
                } else {
                    ZERO
                };
                let destination = cached_result(i.rd);
                code.push(reg3(0x1b00_0000 | accumulator << 10, destination, left, right));
                store_reg(&mut code, destination, i.rd);
                if multiply_writes_flags(&i) {
                    // Host CMP supplies the guest N/Z only. Save any previous
                    // guest C/V before overwriting the host's flag register.
                    pending.replace_native(&mut code, NZ);
                    arithmetic_imm(&mut code, ZERO, destination, 0, true, true);
                }
                recent = Some(i.rd);
            }
            Op::Ssat | Op::Usat => {
                emit_saturate(&mut code, &i, &mut pending);
                recent = None;
            }
            Op::Ssat16 | Op::Usat16 => {
                emit_saturate16(&mut code, &i, &mut pending);
                recent = None;
            }
            Op::Qadd => {
                emit_qadd(&mut code, &i, &mut pending);
                recent = None;
            }
            Op::Sel => {
                let x = operand(&mut code, LEFT, i.rn, None);
                let y = operand(&mut code, RIGHT, i.rm, None);
                load_flag_register(&mut code, offset_of!(State, ge), ADDRESS);
                mov32(&mut code, SHIFTED, 0x0020_4081);
                code.push(reg3(0x1b00_7c00, ADDRESS, ADDRESS, SHIFTED));
                mov32(&mut code, SHIFTED, 0x0101_0101);
                code.push(reg3(0x0a00_0000, ADDRESS, ADDRESS, SHIFTED));
                mov32(&mut code, SHIFTED, 0xff);
                code.push(reg3(0x1b00_7c00, ADDRESS, ADDRESS, SHIFTED));
                code.push(reg3(0x4a00_0000, RESULT, x, y));
                code.push(reg3(0x0a00_0000, RESULT, RESULT, ADDRESS));
                code.push(reg3(0x4a00_0000, RESULT, RESULT, y));
                store_reg(&mut code, RESULT, i.rd);
                recent = Some(i.rd);
            }
            Op::Mls => {
                let left = operand(&mut code, LEFT, i.rn, recent);
                let right = operand(&mut code, RIGHT, i.rm, recent);
                let accumulator = operand(&mut code, ADDRESS, i.rs, recent);
                let destination = cached_result(i.rd);
                code.push(reg3(
                    0x1b00_8000 | accumulator << 10,
                    destination,
                    left,
                    right,
                )); // msub destination, left, right, accumulator
                store_reg(&mut code, destination, i.rd);
                recent = Some(i.rd);
            }
            Op::Umull | Op::Umlal | Op::Smull | Op::Smlal | Op::Umaal => {
                let left = operand(&mut code, LEFT, i.rn, recent);
                let right = operand(&mut code, RIGHT, i.rm, recent);
                if i.op == Op::Umaal {
                    let high = CACHED_REGS[usize::from(i.rd)];
                    let low = CACHED_REGS[usize::from(i.rs)];
                    code.push(reg3(0x8b00_0000, ENTRY, high, low)); // add x6,xHigh,xLow
                    code.push(
                        0x9ba0_0000 | ENTRY << 10 | right << 16 | left << 5 | ENTRY,
                    ); // umaddl x6,wLeft,wRight,x6
                } else {
                    if matches!(i.op, Op::Umlal | Op::Smlal) {
                        let high = CACHED_REGS[usize::from(i.rd)];
                        let low = CACHED_REGS[usize::from(i.rs)];
                        code.push(0xd340_0000 | 32 << 16 | 31 << 10 | high << 5 | ENTRY); // lsl x6,xHigh,#32
                        code.push(reg3(0xaa00_0000, ENTRY, ENTRY, low)); // orr x6,x6,xLow
                    }
                    let base = match i.op {
                        Op::Umull => 0x9ba0_7c00,
                        Op::Smull => 0x9b20_7c00,
                        Op::Umlal => 0x9ba0_0000,
                        Op::Smlal => 0x9b20_0000,
                        _ => unreachable!(),
                    };
                    let accumulator = if matches!(i.op, Op::Umlal | Op::Smlal) {
                        ENTRY << 10
                    } else {
                        0
                    };
                    code.push(base | accumulator | right << 16 | left << 5 | ENTRY);
                }
                code.push(
                    0xd340_0000 | 32 << 16 | 63 << 10 | ENTRY << 5 | SHIFTED,
                ); // lsr x8,x6,#32
                store_reg(&mut code, SHIFTED, i.rd);
                store_reg(&mut code, ENTRY, i.rs);
                if i.s == S_YES {
                    pending.replace_native(&mut code, NZ);
                    code.push(0xf100_0000 | ENTRY << 5 | ZERO); // cmp x6,#0
                }
                recent = None;
            }
            Op::Adr => {
                let base = pc.wrapping_add(if thumb { 4 } else { 8 }) & !3;
                let address = if i.f & F_ADD != 0 {
                    base.wrapping_add(i.imm)
                } else {
                    base.wrapping_sub(i.imm)
                };
                let destination = cached_result(i.rd);
                mov32(&mut code, destination, address);
                store_reg(&mut code, destination, i.rd);
                recent = Some(i.rd);
            }
            Op::Mrc => {
                let offset = tls_offset(&i).expect("validated TLS access");
                let destination = cached_result(i.rd);
                code.push(memory_word(0xb940_0000, destination, STATE, offset));
                store_reg(&mut code, destination, i.rd);
                recent = Some(i.rd);
            }
            Op::Mcr => {
                if i.rn == 13 {
                    let value = operand(&mut code, LEFT, i.rd, recent);
                    code.push(memory_word(
                        0xb900_0000,
                        value,
                        STATE,
                        offset_of!(State, tls_rw),
                    ));
                }
                // Legacy CP15 cache/barrier operations (CRn=7) are no-ops,
                // matching the interpreter and the emulated memory model.
            }
            Op::Clrex => {
                store_flag_register(&mut code, offset_of!(State, excl_valid), ZERO);
            }
            Op::Mrs => {
                pending.store(&mut code);
                pending = PendingFlags::default();
                let destination = cached_result(i.rd);
                mov32(&mut code, destination, 0x10);
                for (offset, shift) in [
                    (offset_of!(State, n), 31),
                    (offset_of!(State, z), 30),
                    (offset_of!(State, c), 29),
                    (offset_of!(State, v), 28),
                    (offset_of!(State, q), 27),
                ] {
                    load_flag_register(&mut code, offset, LEFT);
                    shift_left_immediate(&mut code, LEFT, shift);
                    code.push(reg3(0x2a00_0000, destination, destination, LEFT));
                }
                load_flag_register(&mut code, offset_of!(State, ge), LEFT);
                shift_left_immediate(&mut code, LEFT, 16);
                code.push(reg3(0x2a00_0000, destination, destination, LEFT));
                store_reg(&mut code, destination, i.rd);
                recent = Some(i.rd);
            }
            Op::Msr => {
                pending.store(&mut code);
                pending = PendingFlags::default();
                let value = if i.rn == 0xff {
                    mov32(&mut code, LEFT, i.imm);
                    LEFT
                } else {
                    operand(&mut code, LEFT, i.rn, None)
                };
                if i.a & 2 != 0 {
                    for (offset, bit) in [
                        (offset_of!(State, n), 31),
                        (offset_of!(State, z), 30),
                        (offset_of!(State, c), 29),
                        (offset_of!(State, v), 28),
                        (offset_of!(State, q), 27),
                    ] {
                        code.push(0x5300_0000 | bit << 16 | bit << 10 | value << 5 | RIGHT);
                        store_flag_register(&mut code, offset, RIGHT);
                    }
                }
                if i.a & 1 != 0 {
                    code.push(0x5300_0000 | 16 << 16 | 19 << 10 | value << 5 | RIGHT);
                    store_flag_register(&mut code, offset_of!(State, ge), RIGHT);
                }
                recent = None;
            }
            Op::MovReg => {
                let value = operand(&mut code, RESULT, i.rm, recent);
                store_reg(&mut code, value, i.rd);
                recent = (value == RESULT).then_some(i.rd);
            }
            Op::Extend => {
                emit_extend(&mut code, &i, recent);
                recent = Some(i.rd);
            }
            Op::Pkh => {
                let lower = operand(&mut code, LEFT, i.rn, recent);
                let upper = operand(&mut code, RIGHT, i.rm, recent);
                let shifted = if i.b == 0 {
                    upper
                } else {
                    shift_immediate(&mut code, upper, i.rs, u32::from(i.b));
                    SHIFTED
                };
                let (mut inserted, kept) = if i.a != 0 {
                    (shifted, lower)
                } else {
                    (lower, shifted)
                };
                if inserted == RESULT {
                    code.push(reg3(0x2a00_0000, SHIFT_AMOUNT, ZERO, RESULT));
                    inserted = SHIFT_AMOUNT;
                }
                code.push(reg3(0x2a00_0000, RESULT, ZERO, kept));
                code.push(0x3300_0000 | 15 << 10 | inserted << 5 | RESULT); // bfi result, inserted, #0, #16
                store_reg(&mut code, RESULT, i.rd);
                recent = Some(i.rd);
            }
            Op::MovImm | Op::MovImmFlags | Op::Movw => {
                let destination = cached_result(i.rd);
                mov32(&mut code, destination, i.imm);
                store_reg(&mut code, destination, i.rd);
                recent = Some(i.rd);
                if i.op == Op::MovImmFlags {
                    let values =
                        if i.imm >> 31 != 0 { N } else { 0 } | if i.imm == 0 { Z } else { 0 };
                    pending.set_constants(NZ, values);
                    if i.b != 0 {
                        pending.set_constants(C, if i.b != 1 { C } else { 0 });
                    }
                }
            }
            Op::Movt => {
                let value = operand(&mut code, RESULT, i.rd, recent);
                code.push(0x72a0_0000 | i.imm << 5 | value); // movk w_value, imm, lsl #16
                store_reg(&mut code, value, i.rd);
                recent = Some(i.rd);
            }
            Op::Clz | Op::Rbit | Op::Rev | Op::Rev16 | Op::Revsh => {
                let source = operand(&mut code, LEFT, i.rm, recent);
                let destination = cached_result(i.rd);
                match i.op {
                    Op::Clz => code.push(0x5ac0_1000 | source << 5 | destination),
                    Op::Rbit => code.push(0x5ac0_0000 | source << 5 | destination),
                    Op::Rev => code.push(0x5ac0_0800 | source << 5 | destination),
                    Op::Rev16 => code.push(0x5ac0_0400 | source << 5 | destination),
                    Op::Revsh => {
                        code.push(0x5ac0_0400 | source << 5 | destination); // rev16
                        code.push(0x1300_0000 | 15 << 10 | destination << 5 | destination); // sxth
                    }
                    _ => unreachable!(),
                }
                store_reg(&mut code, destination, i.rd);
                recent = Some(i.rd);
            }
            Op::AddReg | Op::CmpReg => {
                let left = operand(&mut code, LEFT, i.rn, recent);
                let right = operand(&mut code, RIGHT, i.rm, recent);
                let (operation, destination) = match i.op {
                    Op::AddReg => (0x0b00_0000, cached_result(i.rd)), // add
                    _ => (0x6b00_0000, ZERO),            // subs wzr (cmp)
                };
                code.push(reg3(operation, destination, left, right));
                if i.op == Op::CmpReg {
                    pending.replace_native(&mut code, NZCV);
                } else {
                    store_reg(&mut code, destination, i.rd);
                    recent = Some(i.rd);
                }
            }
            Op::Bfi | Op::Bfc | Op::Ubfx | Op::Sbfx => {
                emit_bitfield(&mut code, &i, recent);
                recent = Some(i.rd);
            }
            Op::Dp if pc_arithmetic(&i) => {
                emit_pc_arithmetic(&mut code, &i, visible_pc(pc, thumb), recent);
                recent = Some(i.rd);
            }
            Op::Dp => {
                if data_processing(&mut code, &i, recent, &mut pending) {
                    recent = Some(i.rd);
                }
            }
            Op::AddImm | Op::SubImm | Op::AddImmFlags | Op::SubImmFlags | Op::CmpImm => {
                let left = operand(&mut code, LEFT, i.rn, recent);
                let subtract = matches!(i.op, Op::SubImm | Op::SubImmFlags | Op::CmpImm);
                let flags = matches!(i.op, Op::AddImmFlags | Op::SubImmFlags | Op::CmpImm);
                let destination = if i.op == Op::CmpImm { ZERO } else { cached_result(i.rd) };
                arithmetic_imm(&mut code, destination, left, i.imm, subtract, flags);
                if i.op != Op::CmpImm {
                    store_reg(&mut code, destination, i.rd);
                    recent = Some(i.rd);
                }
                if flags {
                    pending.replace_native(&mut code, NZCV);
                }
            }
            Op::Load if loads_pc(&i) => {
                debug_assert_eq!(index + 1, ops.len());
                let base = operand(&mut code, LEFT, i.rn, recent);
                let (cross_page, slow_page) = memory_pointer(&mut code, base, 4, false);
                code.push(memory_word(0xb940_0000, LEFT, ENTRY, 0));
                pending.store(&mut code);
                return_indirect(&mut code, LEFT, index as u32 + 1, adjusted, cached, flush);
                // Keep guest Thumb state unchanged on the unretired access.
                exits.push((pc, index as u32, cross_page, slow_page, pending, it));
            }
            Op::LoadWord | Op::StoreWord | Op::Load | Op::Store => {
                let (kind, size) = memory_access(&i).expect("validated memory instruction");
                let write = matches!(i.op, Op::StoreWord | Op::Store);
                let (address, moved) = if i.rn == 15 {
                    let mut base = visible_pc(pc, thumb);
                    if i.f & F_ALIGN_PC != 0 {
                        base &= !3;
                    }
                    let address = if i.f & F_ADD != 0 {
                        base.wrapping_add(i.imm)
                    } else {
                        base.wrapping_sub(i.imm)
                    };
                    // Bind the effective guest address only. The ordinary data guard
                    // still checks the currently mapped page on every execution.
                    mov32(&mut code, ADDRESS, address);
                    (ADDRESS, ADDRESS)
                } else {
                    let base = operand(&mut code, LEFT, i.rn, recent);
                    let moved = moved_address(&mut code, &i, base, recent);
                    (if i.f & F_INDEX != 0 { moved } else { base }, moved)
                };
                let (cross_page, slow_page) = memory_pointer(&mut code, address, size, write);
                if write {
                    let value = operand(&mut code, LEFT, i.rd, recent);
                    code.push(kind | ENTRY << 5 | value);
                } else {
                    let destination = cached_result(i.rd);
                    code.push(kind | ENTRY << 5 | destination);
                    store_reg(&mut code, destination, i.rd);
                    recent = Some(i.rd);
                }
                // On a fault, the guard exits before updating either guest register. An
                // immediate of zero leaves the base unchanged.
                if i.f & F_WBACK != 0 && i.imm != 0 {
                    store_reg(&mut code, moved, i.rn);
                    if recent == Some(i.rn) {
                        recent = None;
                    }
                }
                exits.push((pc, index as u32, cross_page, slow_page, pending, it));
            }
            Op::Ldrd | Op::Strd => {
                let (cross_page, slow_page) = emit_dual(&mut code, &i, pc, thumb, recent);
                if i.op == Op::Ldrd || i.f & F_WBACK != 0 && recent == Some(i.rn) {
                    recent = None;
                }
                exits.push((pc, index as u32, cross_page, slow_page, pending, it));
            }
            Op::Ldm | Op::Stm => {
                let (cross_page, slow_page) = emit_multiple(&mut code, &i, recent);
                if pop_pc {
                    debug_assert_eq!(index + 1, ops.len());
                    // PC is the last word, still in LEFT after SP writeback.
                    pending.store(&mut code);
                    return_indirect(&mut code, LEFT, index as u32 + 1, adjusted, cached, flush);
                }
                recent = None;
                exits.push((pc, index as u32, cross_page, slow_page, pending, it));
            }
            Op::Simd => {
                let (cross_page, slow_page) = emit_structure(&mut code, i.imm, recent);
                recent = None;
                exits.push((pc, index as u32, cross_page, slow_page, pending, it));
            }
            Op::NeonFloat => {
                if !float_masks_loaded {
                    emit_float_masks(&mut code);
                    float_masks_loaded = true;
                }
                emit_float(&mut code, &i);
            }
            Op::NeonLogic => emit_neon_logic(&mut code, &i),
            Op::VfpMemory => {
                let (cross_page, slow_page) = emit_vfp_memory(&mut code, &i, recent);
                exits.push((pc, index as u32, cross_page, slow_page, pending, it));
            }
            Op::VfpFlags => {
                pending.replace_native(&mut code, NZCV);
                code.push(memory_word(0xb940_0000, SHIFT_HIGH, STATE, offset_of!(State, fpscr)));
                code.push(0xd51b_4200 | SHIFT_HIGH); // msr nzcv, x10
            }
            _ => unreachable!(),
        }
        if let Some(skip) = skip {
            if conditional_flag_write {
                pending.store(&mut code);
                pending = PendingFlags::default();
            }
            let next = code.len();
            fix_forward_branch(&mut code, skip, next);
            // The skipped path keeps the old value in w4, and the taken path may replace it.
            recent = None;
        }
        if let Some((_, branch)) = uniform_it_end.filter(|(last, _)| index == *last) {
            let joined = code.len();
            fix_forward_branch(&mut code, branch, joined);
            recent = None;
            uniform_it_end = None;
        }
        it = crate::fast::advance_it(it);
        // Later guards cannot observe an intermediate flag state once the final flag write
        // has run. Store it here once instead of emitting it into each subsequent exit stub.
        if final_flags == Some(index) {
            pending.store(&mut code);
            pending = PendingFlags::default();
        }
    }
    if !ops.last().is_some_and(|(_, inst)| terminates(inst)) {
        pending.store(&mut code);
        return_to_host(&mut code, end_pc, ops.len() as u32, adjusted, cached, flush);
    }
    for (pc, count, cross_page, slow_page, pending, it) in exits {
        let exit = code.len();
        if let Some(cross_page) = cross_page {
            fix_forward_branch(&mut code, cross_page, exit);
        }
        fix_forward_branch(&mut code, slow_page, exit);
        let early_deferred = deferred_exit_pending.is_some_and(|_| {
            loop_deferred_writer.is_some_and(|writer| {
                count >= loop_entry_index as u32 && count < writer as u32
            })
        });
        if early_deferred {
            load_sp_word(&mut code, ENTRY, flags_slot);
            code.push(0xd51b_4200 | ENTRY); // msr nzcv, x6
            deferred_exit_pending.unwrap().store(&mut code);
        } else {
            pending.store(&mut code);
        }
        if it != 0 {
            // Resume at the guarded access with the IT mask for this arm.
            // Earlier arms have committed and must not be executed twice.
            mov32(&mut code, LEFT, u32::from(it));
            store_flag_register(&mut code, offset_of!(State, it), LEFT);
        }
        if loop_chain {
            let (count, add_loop) = if count >= loop_entry_index as u32 {
                (count - loop_entry_index as u32, true)
            } else {
                (count, false)
            };
            return_to_host_loop(&mut code, pc, count, adjusted, cached, flush, add_loop);
        } else {
            return_to_host(&mut code, pc, count, adjusted, cached, flush);
        }
    }
    code
}

fn emit_loop_branch(
    code: &mut Vec<u32>,
    pc: u32,
    i: &Inst,
    recent: Option<u8>,
    pending: PendingFlags,
    retired: u32,
    start_pc: u32,
    loop_head: usize,
    adjusted: bool,
    cached: u16,
    flush: u16,
    flags_preserved: Option<u8>,
    early_deferred: bool,
    flags_slot: u32,
) {
    let next = pc.wrapping_add(u32::from(i.len));
    let native_condition = i.op == Op::Cbz
        || pending.native & condition_flags(i.cond) == condition_flags(i.cond);
    let defer_flags = flags_preserved.is_some() && native_condition;
    if !defer_flags && !early_deferred {
        pending.store(code);
    } else if let Some(mask) = flags_preserved {
        if mask != 0 {
            pending.store_mask(code, mask);
        }
    }
    let skip = if i.op == Op::Cbz {
        let input = operand(code, LEFT, i.rn, recent);
        let branch = code.len();
        code.push(0x3400_0000 | u32::from(i.a == 0) << 24 | input);
        branch
    } else {
        let needed = condition_flags(i.cond);
        skip_predicated(
            code,
            i.cond,
            defer_flags || early_deferred || pending.native & needed == needed,
        )
    };
    if early_deferred {
        // Save the old NZCV where loop-head memory-guard exits can find it. The
        // normal loop-back path does not write flag bytes to State.
        code.push(0xd53b_4200 | ENTRY); // mrs x6, nzcv
        store_sp_word(code, ENTRY, flags_slot);
    } else if defer_flags {
        // Counter arithmetic below clobbers host NZCV. Keep the old flags for the
        // budget-exhausted exit; the loop-back path keeps only the preserved subset.
        code.push(0xd53b_4200 | ENTRY); // mrs x6, nzcv
    }

    // Taken path: add the completed iteration to the retired count and reset its
    // skipped-instruction adjustment for the next pass through the loop head.
    arithmetic_imm(code, LOOP_RETIRED, LOOP_RETIRED, retired, false, false);
    if adjusted {
        code.push(reg3(0x4b00_0000, LOOP_RETIRED, LOOP_RETIRED, RETIRED_ADJUST));
        mov32(code, RETIRED_ADJUST, 0);
    }
    arithmetic_imm(code, LOOP_LIMIT, LOOP_LIMIT, retired, false, true);
    let again = code.len();
    code.push(0x5400_0000 | 13); // b.le <loop head>
    fix_branch(code, again, loop_head);
    // The per-call budget is exhausted after a taken iteration.
    if defer_flags || early_deferred {
        code.push(0xd51b_4200 | ENTRY); // msr nzcv, x6
        pending.store(code);
    }
    return_to_host_loop(code, start_pc, 0, adjusted, cached, flush, true);

    let fallthrough = code.len();
    fix_forward_branch(code, skip, fallthrough);
    // Branch not taken: the current iteration also retires the branch itself.
    if defer_flags || early_deferred {
        pending.store(code);
    }
    return_to_host_loop(code, next, retired, adjusted, cached, flush, true);
}

fn emit_branch(
    code: &mut Vec<u32>,
    pc: u32,
    i: &Inst,
    thumb: bool,
    recent: Option<u8>,
    pending: PendingFlags,
    retired: u32,
    adjusted: bool,
    cached: u16,
    flush: u16,
) {
    let next = pc.wrapping_add(u32::from(i.len));
    let ahead = pc.wrapping_add(if thumb { 4 } else { 8 });
    pending.store(code);
    let skip = if i.op == Op::Cbz {
        let input = operand(code, LEFT, i.rn, recent);
        let branch = code.len();
        code.push(0x3400_0000 | u32::from(i.a == 0) << 24 | input);
        Some(branch)
    } else if i.cond != 14 {
        let needed = condition_flags(i.cond);
        Some(skip_predicated(
            code,
            i.cond,
            pending.native & needed == needed,
        ))
    } else {
        None
    };

    // Read the target before updating LR, including for BLX LR.
    let target = matches!(i.op, Op::Bx | Op::BlxReg).then(|| operand(code, LEFT, i.rm, recent));
    if matches!(i.op, Op::Bl | Op::BlxImm | Op::BlxReg) {
        mov32(code, ENTRY, next | u32::from(thumb));
        store_reg(code, ENTRY, 14);
    }
    if let Some(target) = target {
        return_indirect(code, target, retired, adjusted, cached, flush);
    } else {
        let switches_mode = i.op == Op::BlxImm;
        let target_thumb = thumb ^ switches_mode;
        if switches_mode {
            if target_thumb {
                mov32(code, RIGHT, 1);
            }
            store_flag_register(
                code,
                offset_of!(State, thumb),
                if target_thumb { RIGHT } else { ZERO },
            );
        }
        let base = if switches_mode && thumb {
            ahead & !3
        } else {
            ahead
        };
        let target = base.wrapping_add(i.imm) & if target_thumb { !1 } else { !3 };
        return_to_host(code, target, retired, adjusted, cached, flush);
    }
    if let Some(skip) = skip {
        let fallthrough = code.len();
        fix_forward_branch(code, skip, fallthrough);
        return_to_host(code, next, retired, adjusted, cached, flush);
    }
}

fn return_indirect(code: &mut Vec<u32>, target: u32, retired: u32, adjusted: bool, cached: u16, flush: u16) {
    store_cached_registers(code, flush);
    code.push(0x5300_0000 | target << 5 | RIGHT); // ubfx w3, target, #0, #1
    store_flag_register(code, offset_of!(State, thumb), RIGHT);
    mov32(code, OFFSET, 3);
    // Clear bit zero in Thumb mode and both low bits in ARM mode.
    code.push(reg3(0x4b00_0000 | 1 << 10, OFFSET, OFFSET, RIGHT)); // sub mask, #3, thumb, lsl #1
    code.push(reg3(0x0a20_0000, RESULT, target, OFFSET)); // bic w4, target, mask
    if adjusted {
        retired_count(code, retired);
        code.push(reg3(0x2a00_0000, STATE, ZERO, ENTRY)); // mov w0, w6
    } else {
        mov32(code, STATE, retired);
    }
    code.push(reg3(0xaa00_0000 | 32 << 10, STATE, STATE, RESULT)); // orr x0, x0, x4, lsl #32
    restore_frame(code, cached, false);
    code.push(RET);
}

fn condition_flags(condition: u8) -> u8 {
    [Z, C, N, V, C | Z, N | V, N | V | Z][usize::from(condition >> 1)]
}

/// Conditions use the same encoding in ARM and AArch64. When some of the guest flags
/// are already in State, evaluate the condition using only the bytes it needs.
fn skip_predicated(code: &mut Vec<u32>, condition: u8, native: bool) -> usize {
    if native {
        let branch = code.len();
        code.push(0x5400_0000 | u32::from(condition ^ 1)); // b.<inverse condition>
        return branch;
    }

    let on_nonzero = match condition >> 1 {
        0..=3 => {
            let offset = FLAGS[[1, 2, 0, 3][usize::from(condition >> 1)]].1;
            load_flag_register(code, offset, RIGHT);
            true
        }
        4 => {
            load_flag_register(code, offset_of!(State, c), RIGHT);
            load_flag_register(code, offset_of!(State, z), LEFT);
            code.push(reg3(0x0a20_0000, RIGHT, RIGHT, LEFT)); // bic c, c, z
            true
        }
        5 | 6 => {
            load_flag_register(code, offset_of!(State, n), RIGHT);
            load_flag_register(code, offset_of!(State, v), LEFT);
            code.push(reg3(0x4a00_0000, RIGHT, RIGHT, LEFT)); // eor n, n, v
            if condition >> 1 == 6 {
                load_flag_register(code, offset_of!(State, z), LEFT);
                code.push(reg3(0x2a00_0000, RIGHT, RIGHT, LEFT)); // orr n, n, z
            }
            false
        }
        _ => unreachable!(),
    } ^ (condition & 1 != 0);
    let branch = code.len();
    // A false condition retires the instruction without applying its effects. The tested
    // value is a boolean, so there is no need to alter NZCV to branch on it.
    code.push((if on_nonzero { 0x3600_0000 } else { 0x3700_0000 }) | RIGHT);
    branch
}

fn bitfield_register(register: u8) -> bool {
    // Keep PC and the ARMv7 Thumb forms using SP in the interpreter.
    register < 15 && register != 13
}

fn emit_bitfield(code: &mut Vec<u32>, i: &Inst, recent: Option<u8>) {
    let lsb = u32::from(i.a);
    let width = u32::from(i.b);
    let (op, source, rotate, end, destination) = if matches!(i.op, Op::Ubfx | Op::Sbfx) {
        let source = operand(code, LEFT, i.rn, recent);
        let op = if i.op == Op::Sbfx { 0x1300_0000 } else { 0x5300_0000 };
        (op, source, lsb, lsb + width - 1, cached_result(i.rd)) // SBFM/UBFM
    } else {
        let mut source = if i.op == Op::Bfc {
            ZERO
        } else {
            operand(code, LEFT, i.rn, recent)
        };
        let destination = operand(code, RESULT, i.rd, recent);
        if source == destination && i.rn != i.rd {
            // Save the source before the destination is overwritten.
            code.push(reg3(0x2a00_0000, LEFT, ZERO, source)); // mov w2, source
            source = LEFT;
        }
        (0x3300_0000, source, (32 - lsb) & 31, width - 1, destination) // BFM (BFI/BFC)
    };
    code.push(op | rotate << 16 | end << 10 | source << 5 | destination);
    store_reg(code, destination, i.rd);
}

fn writes_flags(i: &Inst) -> bool {
    matches!(
        i.op,
        Op::MovImmFlags | Op::CmpReg | Op::CmpImm | Op::AddImmFlags | Op::SubImmFlags | Op::VfpFlags
    ) || i.op == Op::Dp && i.s != S_NO
        || multiply_writes_flags(i)
}

fn writes_all_flags(i: &Inst) -> bool {
    matches!(
        i.op,
        Op::CmpReg | Op::CmpImm | Op::AddImmFlags | Op::SubImmFlags | Op::VfpFlags
    ) || (i.op == Op::Dp && i.s != S_NO && arithmetic_dp(i.a))
}

/// Whether the flags carried by a taken loop back-edge can be dropped because
/// every path through the loop head overwrites all of NZCV before any flag
/// consumer or observable exit. Any memory, branch, IT or predication before
/// that writer makes the old flags live.
fn loop_head_preserved_flags(ops: &[(u32, Inst)], start: usize) -> Option<u8> {
    for (_, i) in &ops[start..] {
        if i.op == Op::It || i.cond != 14 {
            return None;
        }
        if writes_flags(i) {
            if writes_all_flags(i) {
                return Some(0);
            }
            if matches!(i.op, Op::MovImmFlags | Op::Dp) || multiply_writes_flags(i) {
                return Some(C | V);
            }
            return None;
        }
        if memory_guard_op(i) || terminates(i) {
            return None;
        }
    }
    None
}

fn memory_guard_op(i: &Inst) -> bool {
    matches!(
        i.op,
        Op::Load
            | Op::Store
            | Op::LoadWord
            | Op::StoreWord
            | Op::Ldrd
            | Op::Strd
            | Op::Ldm
            | Op::Stm
            | Op::Simd
            | Op::VfpMemory
    )
}

/// First full-NZCV writer reached without a flag consumer or terminating
/// branch; memory guard exits before it are allowed and force the old flags
/// to be kept for those exceptional exits.
fn loop_head_deferred_writer(ops: &[(u32, Inst)], start: usize) -> Option<usize> {
    for (index, (_, i)) in ops.iter().enumerate().skip(start) {
        if i.op == Op::It || i.cond != 14 {
            return None;
        }
        if writes_flags(i) {
            return writes_all_flags(i).then_some(index);
        }
        if terminates(i) {
            return None;
        }
    }
    None
}

fn multiply_writes_flags(i: &Inst) -> bool {
    // A flag-setting Thumb MUL outside IT updates N/Z. The IT-arm compiler
    // does not admit multiplies.
    match i.op {
        Op::Mul => matches!(i.s, S_YES | S_OUTSIDE_IT),
        Op::Mla => i.s == S_YES,
        _ => false,
    }
}

fn visible_pc(pc: u32, thumb: bool) -> u32 {
    pc.wrapping_add(if thumb { 4 } else { 8 })
}

/// The PIC address forms use no shift, do not set flags, and cannot write the PC.
fn pc_arithmetic(i: &Inst) -> bool {
    if !matches!(i.a, DP_ADD | DP_SUB) || i.s != S_NO || i.rd >= 15 || i.rn > 15 {
        return false;
    }
    match i.k {
        K_IMM => i.rn == 15,
        K_SHIFT_IMM => i.rs == SH_LSL && i.b == 0 && i.rm <= 15 && ((i.rn == 15) ^ (i.rm == 15)),
        _ => false,
    }
}

fn emit_pc_arithmetic(code: &mut Vec<u32>, i: &Inst, pc: u32, recent: Option<u8>) {
    let subtract = i.a == DP_SUB;
    let destination = cached_result(i.rd);
    if i.k == K_IMM {
        let value = if subtract { pc.wrapping_sub(i.imm) } else { pc.wrapping_add(i.imm) };
        mov32(code, destination, value);
    } else {
        let (left, right) = if i.rn == 15 {
            mov32(code, LEFT, pc);
            (LEFT, operand(code, RIGHT, i.rm, recent))
        } else {
            let left = operand(code, LEFT, i.rn, recent);
            mov32(code, RIGHT, pc);
            (left, RIGHT)
        };
        code.push(reg3(if subtract { 0x4b00_0000 } else { 0x0b00_0000 }, destination, left, right));
    }
    store_reg(code, destination, i.rd);
}

fn supports_extend(i: &Inst) -> bool {
    i.rd < 15
        && i.rm < 15
        && i.rn <= 15
        && i.b <= 24
        && i.b.is_multiple_of(8)
        && (matches!(i.a, EXT_SXTH | EXT_UXTH | EXT_SXTB | EXT_UXTB)
            || matches!(i.a, EXT_UXTB16 | EXT_SXTB16))
}

fn emit_extend(code: &mut Vec<u32>, i: &Inst, recent: Option<u8>) {
    let source = operand(code, LEFT, i.rm, recent);
    let destination = cached_result(i.rd);
    let rotate = u32::from(i.b);
    if matches!(i.a, EXT_UXTB16 | EXT_SXTB16) {
        let signed = i.a == EXT_SXTB16;
        let source = if rotate == 0 {
            source
        } else {
            code.push(reg3(0x1380_0000 | rotate << 10, LEFT, source, source)); // ror
            LEFT
        };
        if i.rn == 15 {
            if !signed {
                code.push(0x1200_9c00 | source << 5 | destination); // and wD, source, #0x00ff00ff
            } else {
                let source = if source == destination {
                    code.push(reg3(0x2a00_0000, LEFT, ZERO, source));
                    LEFT
                } else {
                    source
                };
                code.push(0x1300_0000 | 7 << 10 | source << 5 | destination); // sxtb low
                code.push(0x5300_0000 | 15 << 10 | destination << 5 | destination); // uxth low
                code.push(0x1300_0000 | 16 << 16 | 23 << 10 | source << 5 | SHIFTED); // sbfx high byte
                code.push(0x5300_0000 | 16 << 16 | 15 << 10 | SHIFTED << 5 | SHIFTED); // lsl #16
                code.push(reg3(0x2a00_0000, destination, destination, SHIFTED)); // orr
            }
            store_reg(code, destination, i.rd);
            return;
        }
        let source = if source == RESULT {
            code.push(reg3(0x2a00_0000, LEFT, ZERO, RESULT));
            LEFT
        } else {
            source
        };
        let mut addend = operand(code, RIGHT, i.rn, recent);
        if addend == RESULT {
            code.push(reg3(0xaa00_0000, ADDRESS, ZERO, addend));
            addend = ADDRESS;
        }
        let low_op = if signed { 0x1300_0000 } else { 0x5300_0000 };
        code.push(low_op | 7 << 10 | source << 5 | RESULT); // sxtb/ubfx low byte
        code.push(reg3(0x0b00_0000, RESULT, RESULT, addend)); // add low
        code.push(0x5300_0000 | 15 << 10 | RESULT << 5 | RESULT);
        code.push(0x5300_0000 | 16 << 16 | 31 << 10 | addend << 5 | SHIFTED); // lsr addend,#16
        code.push(low_op | 16 << 16 | 23 << 10 | source << 5 | SHIFT_HIGH);
        code.push(reg3(0x0b00_0000, SHIFTED, SHIFTED, SHIFT_HIGH));
        code.push(0x5300_0000 | 16 << 16 | 15 << 10 | SHIFTED << 5 | SHIFTED);
        code.push(reg3(0x2a00_0000, RESULT, RESULT, SHIFTED));
        store_reg(code, RESULT, i.rd);
        return;
    }
    let (width, signed) = match i.a {
        EXT_SXTH => (16, true),
        EXT_UXTH => (16, false),
        EXT_SXTB => (8, true),
        EXT_UXTB => (8, false),
        _ => unreachable!(),
    };

    if i.rn == 15 && i.a != EXT_UXTB16 && rotate + width <= 32 {
        let op = if signed { 0x1300_0000 } else { 0x5300_0000 };
        code.push(op | rotate << 16 | (rotate + width - 1) << 10 | source << 5 | destination);
    } else {
        let source = if rotate == 0 {
            source
        } else {
            code.push(reg3(0x1380_0000 | rotate << 10, LEFT, source, source)); // ror
            LEFT
        };
        if i.a == EXT_UXTB16 {
            code.push(0x1200_9c00 | source << 5 | destination); // and wD, source, #0x00ff00ff
        } else if i.rn == 15 {
            // A rotated halfword can straddle the end of the original word.
            let op = if signed { 0x1300_0000 } else { 0x5300_0000 };
            code.push(op | (width - 1) << 10 | source << 5 | destination);
        } else {
            let addend = operand(code, RIGHT, i.rn, recent);
            let option = u32::from(signed) << 2 | u32::from(width == 16);
            code.push(reg3(0x0b20_0000 | option << 13, destination, addend, source));
        }
    }
    store_reg(code, destination, i.rd);
}

fn emit_saturate(code: &mut Vec<u32>, i: &Inst, pending: &mut PendingFlags) {
    pending.store(code);
    *pending = PendingFlags::default();
    let source = operand(code, RIGHT, i.rn, None);
    let value = if i.b == 0 {
        source
    } else {
        shift_immediate(code, source, i.rs, u32::from(i.b));
        SHIFTED
    };
    let destination = cached_result(i.rd);
    let signed = i.op == Op::Ssat;
    let width = if signed {
        u32::from(i.imm) + 1
    } else {
        u32::from(i.imm)
    };
    if width >= 32 {
        code.push(reg3(0x2a00_0000, destination, ZERO, value));
        return;
    }
    let maximum = if signed {
        (1u32 << (width - 1)) - 1
    } else {
        (1u32 << width) - 1
    };
    mov32(code, ADDRESS, maximum);
    code.push(reg3(0x6b00_0000, ZERO, value, ADDRESS)); // cmp value, maximum
    if signed {
        let minimum = (!0u32) << (width - 1);
        mov32(code, LEFT, minimum);
        let high = code.len();
        code.push(0x5400_000c); // b.gt high
        code.push(reg3(0x6b00_0000, ZERO, value, LEFT)); // cmp value, minimum
        let low = code.len();
        code.push(0x5400_000b); // b.lt low
        code.push(reg3(0x2a00_0000, destination, ZERO, value));
        let join = code.len();
        code.push(0x1400_0000);
        let high_target = code.len();
        fix_branch(code, high, high_target);
        code.push(reg3(0x2a00_0000, destination, ZERO, ADDRESS));
        let to_saturated = code.len();
        code.push(0x1400_0000);
        let low_target = code.len();
        fix_branch(code, low, low_target);
        code.push(reg3(0x2a00_0000, destination, ZERO, LEFT));
        let saturated = code.len();
        fix_unconditional_branch(code, to_saturated, saturated);
        mov32(code, RIGHT, 1);
        store_flag_register(code, offset_of!(State, q), RIGHT);
        let end = code.len();
        fix_unconditional_branch(code, join, end);
    } else {
        code.push(reg3(0x6b00_0000, ZERO, value, ZERO)); // cmp value,#0
        let negative = code.len();
        code.push(0x5400_000b); // b.lt negative
        code.push(reg3(0x6b00_0000, ZERO, value, ADDRESS));
        let high = code.len();
        code.push(0x5400_0008); // b.hi high
        code.push(reg3(0x2a00_0000, destination, ZERO, value));
        let join = code.len();
        code.push(0x1400_0000);
        let negative_target = code.len();
        fix_branch(code, negative, negative_target);
        mov32(code, destination, 0);
        let to_saturated = code.len();
        code.push(0x1400_0000);
        let high_target = code.len();
        fix_branch(code, high, high_target);
        code.push(reg3(0x2a00_0000, destination, ZERO, ADDRESS));
        let saturated = code.len();
        fix_unconditional_branch(code, to_saturated, saturated);
        mov32(code, RIGHT, 1);
        store_flag_register(code, offset_of!(State, q), RIGHT);
        let end = code.len();
        fix_unconditional_branch(code, join, end);
    }
}

fn emit_qadd(code: &mut Vec<u32>, i: &Inst, pending: &mut PendingFlags) {
    pending.store(code);
    *pending = PendingFlags::default();
    let x = operand(code, LEFT, i.rm, None);
    let y = operand(code, RIGHT, i.rn, None);
    let mut y_value = y;
    if i.a & 2 != 0 {
        code.push(reg3(0x2a00_0000, ADDRESS, ZERO, y));
        code.push(reg3(0x2b00_0000, ADDRESS, ADDRESS, ADDRESS)); // adds w7,w7,w7
        let double_overflow = code.len();
        code.push(0x5400_0006); // b.vs double_overflow
        let after_double = code.len();
        code.push(0x1400_0000);
        let double_saturated = code.len();
        fix_branch(code, double_overflow, double_saturated);
        mov32(code, SHIFTED, 1);
        store_flag_register(code, offset_of!(State, q), SHIFTED);
        code.push(reg3(0x6b00_0000, ZERO, y, ZERO)); // cmp y,#0
        let negative = code.len();
        code.push(0x5400_000b); // b.lt negative
        mov32(code, ADDRESS, 0x7fff_ffff);
        let clamp_done = code.len();
        code.push(0x1400_0000);
        let negative_target = code.len();
        fix_branch(code, negative, negative_target);
        mov32(code, ADDRESS, 0x8000_0000);
        let after_clamp = code.len();
        fix_unconditional_branch(code, clamp_done, after_clamp);
        fix_unconditional_branch(code, after_double, after_clamp);
        y_value = ADDRESS;
    }
    code.push(reg3(
        if i.a & 1 != 0 { 0x6b00_0000 } else { 0x2b00_0000 },
        RESULT,
        x,
        y_value,
    ));
    let overflow = code.len();
    code.push(0x5400_0006); // b.vs overflow
    let join = code.len();
    code.push(0x1400_0000);
    let saturated = code.len();
    fix_branch(code, overflow, saturated);
    mov32(code, SHIFTED, 1);
    store_flag_register(code, offset_of!(State, q), SHIFTED);
    code.push(reg3(0x6b00_0000, ZERO, x, ZERO)); // cmp x,#0
    let negative = code.len();
    code.push(0x5400_000b);
    mov32(code, RESULT, 0x7fff_ffff);
    let clamp_done = code.len();
    code.push(0x1400_0000);
    let negative_target = code.len();
    fix_branch(code, negative, negative_target);
    mov32(code, RESULT, 0x8000_0000);
    let end = code.len();
    fix_unconditional_branch(code, clamp_done, end);
    fix_unconditional_branch(code, join, end);
    store_reg(code, RESULT, i.rd);
}

fn emit_saturate16(code: &mut Vec<u32>, i: &Inst, pending: &mut PendingFlags) {
    pending.store(code);
    *pending = PendingFlags::default();
    let source = operand(code, RIGHT, i.rn, None);
    let signed = i.op == Op::Ssat16;
    let width = if signed { u32::from(i.imm) + 1 } else { u32::from(i.imm) };
    for lane in 0..2 {
        let immr = if lane == 0 { 0 } else { 16 };
        let imms = if lane == 0 { 15 } else { 31 };
        code.push(0x1300_0000 | immr << 16 | imms << 10 | source << 5 | SHIFTED); // sbfx half
        if signed {
            if width < 16 {
                let maximum = (1u32 << (width - 1)) - 1;
                let minimum = (!0u32) << (width - 1);
                mov32(code, ADDRESS, maximum);
                mov32(code, LEFT, minimum);
                code.push(reg3(0x6b00_0000, ZERO, SHIFTED, ADDRESS));
                let high = code.len();
                code.push(0x5400_000c);
                code.push(reg3(0x6b00_0000, ZERO, SHIFTED, LEFT));
                let low = code.len();
                code.push(0x5400_000b);
                let done = code.len();
                code.push(0x1400_0000);
                let high_target = code.len();
                fix_branch(code, high, high_target);
                mov32(code, SHIFTED, maximum);
                let to_saturated = code.len();
                code.push(0x1400_0000);
                let low_target = code.len();
                fix_branch(code, low, low_target);
                mov32(code, SHIFTED, minimum);
                let saturated = code.len();
                fix_unconditional_branch(code, to_saturated, saturated);
                mov32(code, LEFT, 1);
                store_flag_register(code, offset_of!(State, q), LEFT);
                let end = code.len();
                fix_unconditional_branch(code, done, end);
            }
        } else {
            let maximum = (1u32 << width) - 1;
            mov32(code, ADDRESS, maximum);
            code.push(reg3(0x6b00_0000, ZERO, SHIFTED, ZERO));
            let negative = code.len();
            code.push(0x5400_000b);
            code.push(reg3(0x6b00_0000, ZERO, SHIFTED, ADDRESS));
            let high = code.len();
            code.push(0x5400_0008);
            let done = code.len();
            code.push(0x1400_0000);
            let negative_target = code.len();
            fix_branch(code, negative, negative_target);
            mov32(code, SHIFTED, 0);
            let to_saturated = code.len();
            code.push(0x1400_0000);
            let high_target = code.len();
            fix_branch(code, high, high_target);
            mov32(code, SHIFTED, maximum);
            let saturated = code.len();
            fix_unconditional_branch(code, to_saturated, saturated);
            mov32(code, LEFT, 1);
            store_flag_register(code, offset_of!(State, q), LEFT);
            let end = code.len();
            fix_unconditional_branch(code, done, end);
        }
        if lane == 0 {
            code.push(0x5300_0000 | 15 << 10 | SHIFTED << 5 | RESULT); // uxth
        } else {
            code.push(0x5300_0000 | 16 << 16 | 15 << 10 | SHIFTED << 5 | SHIFTED); // lsl #16
            code.push(reg3(0x2a00_0000, RESULT, RESULT, SHIFTED));
        }
    }
    store_reg(code, RESULT, i.rd);
}

fn supports_data_processing(i: &Inst) -> bool {
    matches!(
        i.a,
        DP_ADD
            | DP_SUB
            | DP_RSB
            | DP_CMP
            | DP_CMN
            | DP_AND
            | DP_EOR
            | DP_ORR
            | DP_BIC
            | DP_ORN
            | DP_MOV
            | DP_MVN
            | DP_TST
            | DP_TEQ
    ) && i.rd < 15
        && i.rn < 15
        && i.s <= S_OUTSIDE_IT
        && supports_dp_operand(i)
}

fn arithmetic_dp(op: u8) -> bool {
    matches!(op, DP_ADD | DP_CMN | DP_SUB | DP_CMP | DP_RSB)
}

fn supports_dp_operand(i: &Inst) -> bool {
    if i.k == K_IMM {
        return true;
    }
    if i.rm >= 15 {
        return false;
    }
    if i.k == K_SHIFT_IMM && i.rs == SH_LSL && i.b == 0 {
        return true;
    }
    // Arithmetic sets C from the eventual sum or difference. Logical register shifts
    // still fall back because their carry depends on the runtime shift amount.
    if i.s != S_NO && !arithmetic_dp(i.a) && i.k == K_SHIFT_REG {
        return false;
    }
    match i.k {
        K_SHIFT_IMM => match i.rs {
            SH_LSL | SH_ROR => i.b < 32,
            SH_LSR | SH_ASR => i.b <= 32,
            _ => false,
        },
        K_SHIFT_REG => i.rs < 15 && matches!(i.b, SH_LSL | SH_LSR | SH_ASR | SH_ROR),
        _ => false,
    }
}

/// `IT` has already been excluded, so a flag set marked S_OUTSIDE_IT is unconditional here.
fn data_processing(
    code: &mut Vec<u32>,
    i: &Inst,
    recent: Option<u8>,
    pending: &mut PendingFlags,
) -> bool {
    let flags = i.s != S_NO;
    let compare = matches!(i.a, DP_CMP | DP_CMN | DP_TST | DP_TEQ);
    let result = cached_result(i.rd);
    let left = if matches!(i.a, DP_MOV | DP_MVN) {
        ZERO
    } else {
        operand(code, LEFT, i.rn, recent)
    };
    let right = dp_operand(code, i, recent, pending);
    if arithmetic_dp(i.a) {
        let add = matches!(i.a, DP_ADD | DP_CMN);
        let (left, right) = if i.a == DP_RSB {
            (right, left)
        } else {
            (left, right)
        };
        let operation = (if add { 0x0b00_0000 } else { 0x4b00_0000 }) | u32::from(flags) << 29;
        code.push(reg3(
            operation,
            if compare { ZERO } else { result },
            left,
            right,
        ));
        if flags {
            pending.replace_native(code, NZCV);
        }
    } else {
        let operation = match i.a {
            DP_AND | DP_TST => 0x0a00_0000,
            DP_EOR | DP_TEQ => 0x4a00_0000,
            DP_ORR | DP_MOV => 0x2a00_0000,
            DP_BIC => 0x0a20_0000,
            DP_ORN | DP_MVN => 0x2a20_0000,
            _ => unreachable!(),
        };
        let destination = if compare { ADDRESS } else { result };
        code.push(reg3(operation, destination, left, right));
        if flags {
            if i.k == K_IMM && i.b != 0 {
                pending.set_constants(C, if i.b != 1 { C } else { 0 });
            }
            pending.replace_native(code, NZ);
            arithmetic_imm(code, ZERO, destination, 0, true, true); // cmp wD, #0
        }
    }
    if !compare {
        store_reg(code, result, i.rd);
    }
    !compare
}

fn dp_operand(
    code: &mut Vec<u32>,
    i: &Inst,
    recent: Option<u8>,
    pending: &mut PendingFlags,
) -> u32 {
    if i.k == K_IMM {
        mov32(code, RIGHT, i.imm);
        return RIGHT;
    }
    let value = operand(code, RIGHT, i.rm, recent);
    if i.k == K_SHIFT_IMM {
        if i.b == 0 {
            return value;
        }
        if i.s != S_NO && !arithmetic_dp(i.a) {
            // The old C is superseded by the bit shifted out. Commit it directly
            // and let the subsequent result test produce only N and Z.
            let amount = u32::from(i.b);
            let bit = if i.rs == SH_LSL {
                32 - amount
            } else {
                amount - 1
            };
            code.push(0x5300_0000 | bit << 16 | bit << 10 | value << 5 | SHIFT_HIGH); // ubfx #bit, #1
            store_flag_register(code, offset_of!(State, c), SHIFT_HIGH);
            pending.native &= !C;
            pending.constants &= !C;
        }
        shift_immediate(code, value, i.rs, u32::from(i.b));
    } else {
        let kind = i.b;
        let amount = operand(code, SHIFT_AMOUNT, i.rs, recent);
        code.push(reg3(
            0x1ac0_2000 | u32::from(kind) << 10,
            SHIFTED,
            value,
            amount,
        ));
        if kind != SH_ROR {
            // ARM considers the amount's low byte. AArch64 considers only its low five
            // bits, so amounts 32–255 need saturation for the non-rotating shifts.
            code.push(0x5300_0000 | 5 << 16 | 7 << 10 | amount << 5 | SHIFT_HIGH); // ubfx #5, #3
            let branch = code.len();
            code.push(0x3400_0000 | SHIFT_HIGH); // cbz w10, done
            if kind == SH_ASR {
                shift_immediate(code, value, SH_ASR, 31);
            } else {
                mov32(code, SHIFTED, 0);
            }
            let next = code.len();
            fix_forward_branch(code, branch, next);
        }
    }
    SHIFTED
}

fn shift_immediate(code: &mut Vec<u32>, value: u32, kind: u8, amount: u32) {
    let op = match kind {
        SH_LSL => 0x5300_0000 | (32 - amount) << 16 | (31 - amount) << 10,
        SH_LSR if amount == 32 => {
            mov32(code, SHIFTED, 0);
            return;
        }
        SH_LSR => 0x5300_0000 | amount << 16 | 31 << 10,
        SH_ASR => 0x1300_0000 | amount.min(31) << 16 | 31 << 10,
        SH_ROR => 0x1380_0000 | value << 16 | amount << 10,
        _ => unreachable!(),
    };
    code.push(op | value << 5 | SHIFTED);
}

/// An unsigned AArch64 immediate-offset memory opcode and its size in bytes.
/// The address has already been computed, so the native transfer uses offset zero.
fn memory_access(i: &Inst) -> Option<(u32, u32)> {
    match i.op {
        Op::LoadWord => return Some((0xb940_0000, 4)),
        Op::StoreWord => return Some((0xb900_0000, 4)),
        _ => {}
    }
    if i.rd >= 15 || i.rn > 15 {
        return None;
    }
    if i.rn == 15 {
        if i.op != Op::Load || i.f & F_INDEX == 0 || i.f & !(F_ADD | F_ALIGN_PC | F_INDEX) != 0 {
            return None;
        }
    } else if i.f & !(F_ADD | F_INDEX | F_REG | F_WBACK) != 0 {
        return None;
    }
    if i.f & F_WBACK != 0 {
        // Leave register offsets and aliased transfer/base registers to the interpreter.
        if i.f & F_REG != 0 || i.rd == i.rn {
            return None;
        }
    } else if i.f & F_INDEX == 0 {
        return None;
    }
    if i.f & F_REG != 0 && (i.rm >= 15 || i.rs != SH_LSL || i.b > 3) {
        return None;
    }
    match (i.op, i.a) {
        (Op::Load, LS_WORD) => Some((0xb940_0000, 4)),
        (Op::Load, LS_HALF) => Some((0x7940_0000, 2)),
        (Op::Load, LS_BYTE) => Some((0x3940_0000, 1)),
        (Op::Load, LS_SHALF) => Some((0x79c0_0000, 2)),
        (Op::Load, LS_SBYTE) => Some((0x39c0_0000, 1)),
        (Op::Store, LS_WORD) => Some((0xb900_0000, 4)),
        (Op::Store, LS_HALF) => Some((0x7900_0000, 2)),
        (Op::Store, LS_BYTE) => Some((0x3900_0000, 1)),
        _ => None,
    }
}

fn moved_address(code: &mut Vec<u32>, i: &Inst, base: u32, recent: Option<u8>) -> u32 {
    let specialized = matches!(i.op, Op::LoadWord | Op::StoreWord);
    let subtract = !specialized && i.f & F_ADD == 0;
    if !specialized && i.f & F_REG != 0 {
        let offset = operand(code, RIGHT, i.rm, recent);
        let operation = 0x0b00_0000 | u32::from(subtract) << 30 | u32::from(i.b) << 10;
        code.push(reg3(operation, ADDRESS, base, offset));
    } else if i.imm == 0 {
        return base;
    } else {
        arithmetic_imm(code, ADDRESS, base, i.imm, subtract, false);
    }
    ADDRESS
}

/// Only the two TPIDR user thread registers serviced by the interpreter.
fn tls_offset(i: &Inst) -> Option<usize> {
    if i.rd >= 15 || i.rs != 15 || i.a != 0 || i.rn != 13 || i.rm != 0 {
        return None;
    }
    match i.b {
        2 => Some(offset_of!(State, tls_rw)),
        3 => Some(offset_of!(State, tls_ro)),
        _ => None,
    }
}

fn supports_dual(i: &Inst) -> bool {
    if i.rd >= 15
        || i.rs >= 15
        || i.rd == i.rs
        || i.f & !(F_ADD | F_ALIGN_PC | F_INDEX | F_REG | F_WBACK) != 0
        || (i.f & F_REG != 0 && (i.rm >= 15 || i.b != 0))
    {
        return false;
    }
    if i.rn == 15 {
        return i.op == Op::Ldrd && i.f & (F_INDEX | F_REG | F_WBACK) == F_INDEX;
    }
    i.rn < 15 && i.f & F_ALIGN_PC == 0 && (i.f & F_WBACK == 0 || i.rn != i.rd && i.rn != i.rs)
}

fn emit_dual(
    code: &mut Vec<u32>,
    i: &Inst,
    pc: u32,
    thumb: bool,
    recent: Option<u8>,
) -> (Option<usize>, usize) {
    let base = if i.rn == 15 {
        let ahead = pc.wrapping_add(if thumb { 4 } else { 8 });
        let base = if i.f & F_ALIGN_PC != 0 {
            ahead & !3
        } else {
            ahead
        };
        mov32(code, LEFT, base);
        LEFT
    } else {
        operand(code, LEFT, i.rn, recent)
    };
    let moved = moved_address(code, i, base, recent);
    let address = if i.f & F_INDEX != 0 { moved } else { base };
    let write = i.op == Op::Strd;
    // If either word can fault, leave the entire instruction to the interpreter.
    // The interpreter decides whether the first store commits before a second fault.
    let guard = memory_pointer(code, address, 8, write);
    if write {
        let low = operand(code, LEFT, i.rd, recent);
        let high = operand(code, RIGHT, i.rs, recent);
        code.push(memory_word(0xb900_0000, low, ENTRY, 0));
        code.push(memory_word(0xb900_0000, high, ENTRY, 4));
    } else {
        let low = cached_result(i.rd);
        let high = cached_result(i.rs);
        code.push(memory_word(0xb940_0000, low, ENTRY, 0));
        code.push(memory_word(0xb940_0000, high, ENTRY, 4));
        store_reg(code, low, i.rd);
        store_reg(code, high, i.rs);
    }
    if i.f & F_WBACK != 0 && (i.f & F_REG != 0 || i.imm != 0) {
        store_reg(code, moved, i.rn);
    }
    guard
}

/// One-plane NEON structures fill consecutive D registers in memory order for every lane size.
fn contiguous_structure(word: u32) -> Option<u32> {
    if word & 0xff90_0000 != 0xf400_0000 || word >> 16 & 15 == 15 {
        return None;
    }
    match word >> 8 & 15 {
        7 => Some(1),
        10 => Some(2),
        6 => Some(3),
        2 => Some(4),
        _ => None,
    }
}

const V_MAGNITUDE: u32 = 16;
const V_EXPONENT: u32 = 17;
const V_DEFAULT_NAN: u32 = 18;
const V_MASK: u32 = 19;

fn emit_float_masks(code: &mut Vec<u32>) {
    for (register, value) in [
        (V_MAGNITUDE, 0x7fff_ffff),
        (V_EXPONENT, 0x7f80_0000),
        (V_DEFAULT_NAN, 0x7fc0_0000),
    ] {
        mov32(code, SHIFT_HIGH, value);
        code.push(0x4e04_0c00 | SHIFT_HIGH << 5 | register); // dup v.4s, w10
    }
}

fn flush_float_lanes(code: &mut Vec<u32>, value: u32) {
    code.push(reg3(0x4e20_1c00, V_MASK, value, V_EXPONENT)); // and
    code.push(0x4ea0_9800 | V_MASK << 5 | V_MASK); // cmeq v.4s, v.4s, #0
    code.push(reg3(0x4e20_1c00, V_MASK, V_MASK, V_MAGNITUDE)); // and
    code.push(reg3(0x4e60_1c00, value, value, V_MASK)); // bic, preserving negative zero
}

fn emit_float(code: &mut Vec<u32>, i: &Inst) {
    const ADD: u32 = 0x4e20_d400;
    const SUB: u32 = 0x4ea0_d400;
    const MUL: u32 = 0x6e20_dc00;
    let quad = i.b != 0;
    let scale = if quad { 4 } else { 3 };
    let memory = |op, register, d| {
        let offset = (offset_of!(State, d) as u32 + u32::from(d) * 8) >> scale;
        op | offset << 10 | STATE << 5 | register
    };
    // A load of D also clears the upper two lanes of the host vector.
    let load = if quad { 0x3dc0_0000 } else { 0xfd40_0000 };
    let store = if quad { 0x3d80_0000 } else { 0xfd00_0000 };
    code.push(memory(load, 0, i.rn));
    code.push(memory(load, 1, i.rm));
    flush_float_lanes(code, 0);
    flush_float_lanes(code, 1);
    let first = match i.a {
        FLOAT_ADD => ADD,
        FLOAT_SUB => SUB,
        FLOAT_MUL | FLOAT_MLA | FLOAT_MLS => MUL,
        _ => unreachable!(),
    };
    code.push(reg3(first, 2, 0, 1));
    if matches!(i.a, FLOAT_MLA | FLOAT_MLS) {
        // ARMv7 uses the rounded and flushed product, so a host FMA would differ.
        flush_float_lanes(code, 2);
        code.push(memory(load, 0, i.rd));
        flush_float_lanes(code, 0);
        code.push(reg3(if i.a == FLOAT_MLA { ADD } else { SUB }, 2, 0, 2));
    }
    flush_float_lanes(code, 2);
    code.push(reg3(0x4e20_e400, V_MASK, 2, 2)); // fcmeq v.4s, v.4s, v.4s
    code.push(reg3(0x6ee0_1c00, 2, V_DEFAULT_NAN, V_MASK)); // bif, replacing NaN lanes
    code.push(memory(store, 2, i.rd));
}

fn emit_neon_logic(code: &mut Vec<u32>, i: &Inst) {
    const LOGIC: [u32; 8] = [
        0x4e20_1c00, 0x4e60_1c00, 0x4ea0_1c00, 0x4ee0_1c00,
        0x6e20_1c00, 0x6e60_1c00, 0x6ea0_1c00, 0x6ee0_1c00,
    ];
    let quad = i.b != 0;
    let scale = if quad { 4 } else { 3 };
    let memory = |op, register, d| {
        let offset = (offset_of!(State, d) as u32 + u32::from(d) * 8) >> scale;
        op | offset << 10 | STATE << 5 | register
    };
    let load = if quad { 0x3dc0_0000 } else { 0xfd40_0000 };
    let store = if quad { 0x3d80_0000 } else { 0xfd00_0000 };
    code.push(memory(load, 0, i.rn));
    code.push(memory(load, 1, i.rm));
    if i.a >= 5 {
        code.push(memory(load, 2, i.rd));
    }
    code.push(reg3(LOGIC[usize::from(i.a)], 2, 0, 1));
    code.push(memory(store, 2, i.rd));
}

fn emit_vfp_memory(code: &mut Vec<u32>, i: &Inst, recent: Option<u8>) -> (Option<usize>, usize) {
    let base = operand(code, LEFT, i.rn, recent);
    let displacement = i.imm as i32;
    arithmetic_imm(code, ADDRESS, base, displacement.unsigned_abs(), displacement < 0, false);
    let size = 4 << i.b;
    let load = i.a != 0;
    let guard = memory_pointer(code, ADDRESS, size, !load);
    let (read, write) = if i.b == 0 { (0xbd40_0000, 0xbd00_0000) } else { (0xfd40_0000, 0xfd00_0000) };
    let state_slot = (offset_of!(State, d) as u32 / size + u32::from(i.rd)) << 10 | STATE << 5;
    if load {
        code.push(read | ENTRY << 5); // ldr s0/d0, [guest address]
        code.push(write | state_slot);
    } else {
        code.push(read | state_slot);
        code.push(write | ENTRY << 5);
    }
    guard
}

fn emit_structure(code: &mut Vec<u32>, word: u32, recent: Option<u8>) -> (Option<usize>, usize) {
    let groups = contiguous_structure(word).expect("validated contiguous structure");
    let size = groups * 8;
    let write = word & (1 << 21) == 0;
    let rn = (word >> 16 & 15) as u8;
    let rm = (word & 15) as u8;
    let d = ((word >> 22 & 1) << 4) | (word >> 12 & 15);
    let base = operand(code, LEFT, rn, recent);

    // The slow interpreter handles cross-page accesses lane by lane, including partial effects.
    let guard = memory_pointer(code, base, size, write);
    for group in 0..groups {
        let state_offset = offset_of!(State, d) / 8 + ((d + group) & 31) as usize;
        let state_address = (state_offset as u32) << 10 | STATE << 5 | SHIFT_HIGH;
        let memory_address = group << 10 | ENTRY << 5 | SHIFT_HIGH;
        if write {
            code.push(0xf940_0000 | state_address);  // ldr x10, [state, #D offset]
            code.push(0xf900_0000 | memory_address); // str x10, [pointer, #group offset]
        } else {
            code.push(0xf940_0000 | memory_address);
            code.push(0xf900_0000 | state_address);
        }
    }
    match rm {
        15 => {}
        13 => {
            let destination = cached_result(rn);
            arithmetic_imm(code, destination, base, size, false, false);
            store_reg(code, destination, rn);
        }
        rm => {
            let increment = operand(code, RIGHT, rm, recent);
            let destination = cached_result(rn);
            code.push(reg3(0x0b00_0000, destination, base, increment)); // add, base, increment
            store_reg(code, destination, rn);
        }
    }
    guard
}

fn supports_multiple(i: &Inst) -> bool {
    i.rn < 15
        && i.a <= 3
        && (1..1 << 15).contains(&i.imm)
        && (i.f & F_WBACK == 0 || i.imm & (1 << i.rn) == 0)
}

fn emit_multiple(code: &mut Vec<u32>, i: &Inst, recent: Option<u8>) -> (Option<usize>, usize) {
    let size = 4 * i.imm.count_ones();
    let write = i.op == Op::Stm;
    let increment = i.a & 1 != 0;
    let writeback = i.f & F_WBACK != 0;
    let base = operand(code, LEFT, i.rn, recent);
    let offset = match i.a {
        0 => size - 4,
        1 => 0,
        2 => size,
        _ => 4,
    };
    let address = if offset == 0 {
        base
    } else {
        arithmetic_imm(code, ADDRESS, base, offset, !increment, false);
        ADDRESS
    };
    if writeback {
        arithmetic_imm(code, SHIFTED, base, size, !increment, false);
    }

    // The whole span must be fast and stay within one page. Rejected accesses run the
    // interpreter, which applies its precise fault and partial-store behavior.
    let guard = memory_pointer(code, address, size, write);
    let mut list = i.imm;
    let mut offset = 0;
    while list != 0 {
        let guest = list.trailing_zeros() as u8;
        list &= list - 1;
        if write {
            let value = operand(code, LEFT, guest, recent);
            code.push(memory_word(0xb900_0000, value, ENTRY, offset));
        } else if guest == 15 {
            code.push(memory_word(0xb940_0000, LEFT, ENTRY, offset));
        } else {
            let destination = cached_result(guest);
            code.push(memory_word(0xb940_0000, destination, ENTRY, offset));
            store_reg(code, destination, guest);
        }
        offset += 4;
    }
    if writeback {
        store_reg(code, SHIFTED, i.rn);
    }
    guard
}

fn reg3(op: u32, destination: u32, left: u32, right: u32) -> u32 {
    op | right << 16 | left << 5 | destination
}

fn memory_word(op: u32, register: u32, base: u32, byte_offset: usize) -> u32 {
    debug_assert!(byte_offset.is_multiple_of(4) && byte_offset / 4 < 4096);
    op | (byte_offset as u32 / 4) << 10 | base << 5 | register
}

/// Host destination for a guest write. Cached registers can be written in place;
/// everything else uses the shared RESULT temporary and is committed by `store_reg`.
fn cached_result(guest: u8) -> u32 {
    if usize::from(guest) < CACHED_REGS.len() {
        CACHED_REGS[usize::from(guest)]
    } else {
        RESULT
    }
}

/// Conservative set of cached guest registers referenced by this block. Unused
/// fields in a decoded instruction are not guessed at: each opcode lists only
/// the GPR fields its emitter reads or writes.
fn cached_register_mask(ops: &[(u32, Inst)]) -> u16 {
    let mut mask = 0u16;
    let mut add = |register: u8| {
        if usize::from(register) < CACHED_REGS.len() {
            mask |= 1u16 << register;
        }
    };
    for (_, i) in ops {
        match i.op {
            Op::Nop
            | Op::B
            | Op::Bl
            | Op::BlxImm
            | Op::NeonFloat
            | Op::NeonLogic
            | Op::VfpFlags => {}
            Op::Bx | Op::BlxReg => add(i.rm),
            Op::Cbz => add(i.rn),
            Op::Mul => {
                add(i.rd);
                add(i.rn);
                add(i.rm);
            }
            Op::Mla | Op::Mls => {
                add(i.rd);
                add(i.rn);
                add(i.rm);
                add(i.rs);
            }
            Op::Umull | Op::Umlal | Op::Smull | Op::Smlal | Op::Umaal => {
                add(i.rd);
                add(i.rn);
                add(i.rm);
                add(i.rs);
            }
            Op::Adr | Op::Mrc => add(i.rd),
            Op::Mrs => add(i.rd),
            Op::Msr if i.rn != 0xff => add(i.rn),
            Op::Mcr if i.rn == 13 => add(i.rd),
            Op::Clz | Op::Rbit | Op::Rev | Op::Rev16 | Op::Revsh => {
                add(i.rd);
                add(i.rm);
            }
            Op::MovReg => {
                add(i.rd);
                add(i.rm);
            }
            Op::Extend => {
                add(i.rd);
                add(i.rn);
                add(i.rm);
            }
            Op::Pkh => {
                add(i.rd);
                add(i.rn);
                add(i.rm);
            }
            Op::Ssat | Op::Usat => {
                add(i.rd);
                add(i.rn);
            }
            Op::Ssat16 | Op::Usat16 => {
                add(i.rd);
                add(i.rn);
            }
            Op::Qadd => {
                add(i.rd);
                add(i.rn);
                add(i.rm);
            }
            Op::Sel => {
                add(i.rd);
                add(i.rn);
                add(i.rm);
            }
            Op::MovImm | Op::MovImmFlags | Op::Movw | Op::Movt => add(i.rd),
            Op::AddReg | Op::Bfi | Op::Bfc | Op::Ubfx | Op::Sbfx => {
                add(i.rd);
                add(i.rn);
                if i.op == Op::AddReg {
                    add(i.rm);
                }
            }
            Op::CmpReg => {
                add(i.rn);
                add(i.rm);
            }
            Op::Dp => {
                add(i.rd);
                add(i.rn);
                add(i.rm);
                add(i.rs);
            }
            Op::AddImm | Op::SubImm | Op::AddImmFlags | Op::SubImmFlags | Op::CmpImm => {
                add(i.rd);
                add(i.rn);
            }
            Op::LoadWord | Op::StoreWord | Op::Load | Op::Store => {
                add(i.rd);
                add(i.rn);
                add(i.rm);
            }
            Op::Ldrd | Op::Strd => {
                add(i.rd);
                add(i.rn);
                add(i.rm);
                add(i.rs);
            }
            Op::Ldm | Op::Stm => {
                add(i.rn);
                let mut list = i.imm & 0x3fff;
                while list != 0 {
                    add(list.trailing_zeros() as u8);
                    list &= list - 1;
                }
            }
            Op::Simd => {
                add(((i.imm >> 16) & 15) as u8);
                add((i.imm & 15) as u8);
            }
            Op::VfpMemory => add(i.rn),
            _ => {}
        }
    }
    mask
}

/// Registers that a block can actually modify. Returning None asks the caller
/// to flush the full cached mask; this keeps writeback/vector/rare opcodes
/// conservatively handled without duplicating their emitter semantics here.
fn cached_bit(register: u8) -> u16 {
    if usize::from(register) < CACHED_REGS.len() {
        1u16 << register
    } else {
        0
    }
}

fn cached_op_masks(i: &Inst) -> Option<(u16, u16)> {
    let (mut reads, mut writes) = (0, 0);
    match i.op {
        Op::Nop
        | Op::Clrex
        | Op::B
        | Op::Bl
        | Op::BlxImm
        | Op::It
        | Op::NeonFloat
        | Op::NeonLogic
        | Op::VfpFlags => {}
        Op::Bx | Op::BlxReg => reads |= cached_bit(i.rm),
        Op::Cbz => reads |= cached_bit(i.rn),
        Op::Mcr if i.rn == 13 => reads |= cached_bit(i.rd),
        Op::Mcr if i.rn == 7 => {}
        Op::Mul => {
            reads |= cached_bit(i.rn) | cached_bit(i.rm);
            writes |= cached_bit(i.rd);
        }
        Op::Mla | Op::Mls => {
            reads |= cached_bit(i.rn) | cached_bit(i.rm) | cached_bit(i.rs);
            writes |= cached_bit(i.rd);
        }
            Op::Umull | Op::Umlal | Op::Smull | Op::Smlal => {
                reads |= cached_bit(i.rn) | cached_bit(i.rm);
                writes |= cached_bit(i.rd) | cached_bit(i.rs);
            }
            Op::Umaal => {
                reads |= cached_bit(i.rn)
                    | cached_bit(i.rm)
                    | cached_bit(i.rd)
                    | cached_bit(i.rs);
                writes |= cached_bit(i.rd) | cached_bit(i.rs);
            }
        Op::Adr | Op::Mrc => writes |= cached_bit(i.rd),
        Op::Mrs => writes |= cached_bit(i.rd),
        Op::Msr if i.rn != 0xff => reads |= cached_bit(i.rn),
        Op::Msr => {}
        Op::Clz | Op::Rbit | Op::Rev | Op::Rev16 | Op::Revsh => {
            reads |= cached_bit(i.rm);
            writes |= cached_bit(i.rd);
        }
        Op::MovReg => {
            reads |= cached_bit(i.rm);
            writes |= cached_bit(i.rd);
        }
        Op::MovImm | Op::MovImmFlags | Op::Movw => writes |= cached_bit(i.rd),
        Op::Movt => {
            // MOVT only replaces the upper half and preserves the old low half.
            reads |= cached_bit(i.rd);
            writes |= cached_bit(i.rd);
        }
        Op::Extend => {
            reads |= cached_bit(i.rn) | cached_bit(i.rm);
            writes |= cached_bit(i.rd);
        }
        Op::AddReg => {
            reads |= cached_bit(i.rn) | cached_bit(i.rm);
            writes |= cached_bit(i.rd);
        }
        Op::Bfi | Op::Bfc => {
            reads |= cached_bit(i.rd) | cached_bit(i.rn);
            writes |= cached_bit(i.rd);
        }
        Op::Ubfx | Op::Sbfx => {
            reads |= cached_bit(i.rn);
            writes |= cached_bit(i.rd);
        }
        Op::Pkh => {
            reads |= cached_bit(i.rn) | cached_bit(i.rm);
            writes |= cached_bit(i.rd);
        }
        Op::Ssat | Op::Usat => {
            reads |= cached_bit(i.rn);
            writes |= cached_bit(i.rd);
        }
        Op::Ssat16 | Op::Usat16 => {
            reads |= cached_bit(i.rn);
            writes |= cached_bit(i.rd);
        }
        Op::Qadd => {
            reads |= cached_bit(i.rn) | cached_bit(i.rm);
            writes |= cached_bit(i.rd);
        }
        Op::Sel => {
            reads |= cached_bit(i.rn) | cached_bit(i.rm);
            writes |= cached_bit(i.rd);
        }
        Op::CmpReg => reads |= cached_bit(i.rn) | cached_bit(i.rm),
        Op::CmpImm => reads |= cached_bit(i.rn),
        Op::AddImm | Op::SubImm | Op::AddImmFlags | Op::SubImmFlags => {
            reads |= cached_bit(i.rn);
            writes |= cached_bit(i.rd);
        }
        Op::LoadWord | Op::StoreWord => {
            reads |= cached_bit(i.rn);
            if i.f & F_REG != 0 {
                reads |= cached_bit(i.rm);
            }
            if i.op == Op::LoadWord {
                writes |= cached_bit(i.rd);
            } else {
                reads |= cached_bit(i.rd);
            }
        }
        Op::Load => {
            reads |= cached_bit(i.rn);
            if i.f & F_REG != 0 {
                reads |= cached_bit(i.rm);
            }
            writes |= cached_bit(i.rd);
            if i.f & F_WBACK != 0 {
                writes |= cached_bit(i.rn);
            }
        }
        Op::Store => {
            reads |= cached_bit(i.rn) | cached_bit(i.rd);
            if i.f & F_REG != 0 {
                reads |= cached_bit(i.rm);
            }
            if i.f & F_WBACK != 0 {
                writes |= cached_bit(i.rn);
            }
        }
        Op::Ldrd | Op::Strd => {
            reads |= cached_bit(i.rn);
            if i.f & F_REG != 0 {
                reads |= cached_bit(i.rm);
            }
            if i.op == Op::Ldrd {
                writes |= cached_bit(i.rd) | cached_bit(i.rs);
            } else {
                reads |= cached_bit(i.rd) | cached_bit(i.rs);
            }
            if i.f & F_WBACK != 0 {
                writes |= cached_bit(i.rn);
            }
        }
        Op::Ldm | Op::Stm => {
            reads |= cached_bit(i.rn);
            let mut list = i.imm & 0x3fff;
            while list != 0 {
                let register = list.trailing_zeros() as u8;
                list &= list - 1;
                if i.op == Op::Stm {
                    reads |= cached_bit(register);
                } else {
                    writes |= cached_bit(register);
                }
            }
            if i.f & F_WBACK != 0 {
                writes |= cached_bit(i.rn);
            }
        }
        Op::VfpMemory => reads |= cached_bit(i.rn),
        Op::Simd => {
            let rn = ((i.imm >> 16) & 15) as u8;
            let rm = (i.imm & 15) as u8;
            reads |= cached_bit(rn);
            if rm != 15 && rm != 13 {
                reads |= cached_bit(rm);
            }
            if rm != 15 {
                writes |= cached_bit(rn);
            }
        }
        Op::Dp => {
            reads |= cached_bit(i.rn) | cached_bit(i.rm);
            if i.k == K_SHIFT_REG {
                reads |= cached_bit(i.rs);
            }
            if !matches!(i.a, DP_TST | DP_TEQ | DP_CMP | DP_CMN) {
                writes |= cached_bit(i.rd);
            }
        }
        _ => return None,
    }
    Some((reads, writes))
}

fn cached_write_mask(ops: &[(u32, Inst)]) -> Option<u16> {
    let mut mask = 0u16;
    for (_, i) in ops {
        mask |= cached_op_masks(i)?.1;
    }
    Some(mask)
}

fn cached_load_mask(ops: &[(u32, Inst)]) -> Option<u16> {
    let all_writes = cached_write_mask(ops)?;
    let (mut needed, mut defined) = (0u16, 0u16);
    let mut protected_writes = false;
    for (index, (_, i)) in ops.iter().enumerate() {
        if matches!(
            i.op,
            Op::B | Op::Bl | Op::BlxImm | Op::Bx | Op::BlxReg | Op::Cbz | Op::It
        ) && index + 1 != ops.len()
        {
            return None;
        }
        let faulting = matches!(
            i.op,
            Op::LoadWord
                | Op::Load
                | Op::StoreWord
                | Op::Store
                | Op::Ldrd
                | Op::Strd
                | Op::Ldm
                | Op::Stm
                | Op::Simd
                | Op::VfpMemory
        );
        if faulting && !protected_writes {
            // Any cached destination written later in the block has not been
            // committed yet if this guard exits; load its old value up front.
            needed |= all_writes & !defined;
            protected_writes = true;
        }
        let (reads, writes) = cached_op_masks(i)?;
        needed |= reads & !defined;
        if i.cond == 14 {
            defined |= writes;
        } else {
            // A predicated destination may keep its old value, which is still
            // live for the exit flush if the condition is false.
            needed |= writes & !defined;
        }
    }
    Some(needed)
}

fn operand(code: &mut Vec<u32>, host: u32, guest: u8, recent: Option<u8>) -> u32 {
    if usize::from(guest) < CACHED_REGS.len() {
        return CACHED_REGS[usize::from(guest)];
    }
    if recent == Some(guest) {
        return RESULT;
    }
    code.push(memory_word(
        0xb940_0000,
        host,
        STATE,
        offset_of!(State, r) + 4 * usize::from(guest),
    ));
    host
}

fn store_reg(code: &mut Vec<u32>, host: u32, guest: u8) {
    if usize::from(guest) < CACHED_REGS.len() {
        let target = CACHED_REGS[usize::from(guest)];
        if host != target {
            code.push(reg3(0x2a00_0000, target, ZERO, host)); // mov target, host
        }
        return;
    }
    code.push(memory_word(
        0xb900_0000,
        host,
        STATE,
        offset_of!(State, r) + 4 * usize::from(guest),
    ));
}

fn mov32(code: &mut Vec<u32>, register: u32, value: u32) {
    code.push(0x5280_0000 | (value & 0xffff) << 5 | register); // movz
    if value >> 16 != 0 {
        code.push(0x72a0_0000 | (value >> 16) << 5 | register); // movk, lsl #16
    }
}

fn arithmetic_imm(
    code: &mut Vec<u32>,
    destination: u32,
    input: u32,
    value: u32,
    subtract: bool,
    flags: bool,
) {
    let modifiers = (u32::from(subtract) << 30) | (u32::from(flags) << 29);
    if value < 4096 {
        code.push(0x1100_0000 | modifiers | value << 10 | input << 5 | destination);
    } else if value & 0xfff == 0 && value >> 12 < 4096 {
        code.push(0x1140_0000 | modifiers | (value >> 12) << 10 | input << 5 | destination);
    } else {
        mov32(code, RIGHT, value);
        code.push(reg3(0x0b00_0000 | modifiers, destination, input, RIGHT));
    }
}

fn store_flag_register(code: &mut Vec<u32>, offset: usize, register: u32) {
    debug_assert!(offset < 4096);
    code.push(0x3900_0000 | (offset as u32) << 10 | STATE << 5 | register); // strb
}

fn load_flag_register(code: &mut Vec<u32>, offset: usize, register: u32) {
    debug_assert!(offset < 4096);
    code.push(0x3940_0000 | (offset as u32) << 10 | STATE << 5 | register); // ldrb
}

fn store_native_flags(code: &mut Vec<u32>, mask: u8) {
    for (flag, offset, condition) in FLAGS {
        if mask & flag != 0 {
            // CSET w3, condition is CSINC w3, wzr, wzr, invert(condition).
            code.push(reg3(0x1a80_0400 | (condition ^ 1) << 12, RIGHT, ZERO, ZERO));
            store_flag_register(code, offset, RIGHT);
        }
    }
}

fn memory_pointer(
    code: &mut Vec<u32>,
    address: u32,
    size: u32,
    write: bool,
) -> (Option<usize>, usize) {
    code.push(0x5300_0000 | (PAGE_SHIFT - 1) << 10 | address << 5 | OFFSET); // ubfx offset, address, #0, #12
    let cross_page = if size > 1 {
        // The offset has only PAGE_SHIFT bits. A carry into the next bit means
        // the load crosses a page, and checking it leaves host NZCV intact.
        arithmetic_imm(code, ENTRY, OFFSET, size - 1, false, false);
        let branch = code.len();
        code.push(0x3700_0000 | PAGE_SHIFT << 19 | ENTRY); // tbnz w6, PAGE_SHIFT, slow
        Some(branch)
    } else {
        None
    };
    code.push(0x5300_0000 | PAGE_SHIFT << 16 | 31 << 10 | address << 5 | ENTRY); // lsr w6, address, #12
    code.push(reg3(0xf860_7800, ENTRY, TABLE, ENTRY)); // ldr x6, [x1, x6, lsl #3]
    let slow_page = code.len();
    let bit = (if write { FAST_W } else { FAST_R }).trailing_zeros();
    code.push(0x3600_0000 | bit << 19 | ENTRY); // tbz w6, FAST_RW_BIT, slow
    code.push(0xd340_0000 | PAGE_SHIFT << 16 | 63 << 10 | ENTRY << 5 | ENTRY); // lsr x6, x6, #12
    code.push(reg3(0x8b00_0000 | PAGE_SHIFT << 10, ENTRY, OFFSET, ENTRY)); // add x6, x5, x6, lsl #12
    (cross_page, slow_page)
}

fn fix_forward_branch(code: &mut [u32], branch: usize, target: usize) {
    let distance = target - branch; // AArch64 offsets are measured from the branch itself.
    assert!(distance < 1 << 13); // TBZ/TBNZ are the shortest branches we emit.
    code[branch] |= (distance as u32) << 5;
}

fn fix_branch(code: &mut [u32], branch: usize, target: usize) {
    let distance = target as isize - branch as isize;
    assert!((-1 << 18..1 << 18).contains(&distance));
    code[branch] |= ((distance as u32) & ((1 << 19) - 1)) << 5;
}

fn fix_unconditional_branch(code: &mut [u32], branch: usize, target: usize) {
    let distance = target - branch;
    assert!(distance < 1 << 26);
    code[branch] |= distance as u32;
}

fn return_to_host(code: &mut Vec<u32>, pc: u32, retired: u32, adjusted: bool, cached: u16, flush: u16) {
    store_cached_registers(code, flush);
    if adjusted {
        retired_count(code, retired);
        code.push(reg3(0x2a00_0000, STATE, ZERO, ENTRY)); // mov w0, w6
    } else {
        mov32(code, STATE, retired);
    }
    code.push(0xf2c0_0000 | (pc & 0xffff) << 5); // movk x0, pc[15:0], lsl #32
    code.push(0xf2e0_0000 | (pc >> 16) << 5); // movk x0, pc[31:16], lsl #48
    restore_frame(code, cached, false);
    code.push(RET);
}

fn retired_count(code: &mut Vec<u32>, retired: u32) {
    mov32(code, ENTRY, retired);
    code.push(reg3(0x4b00_0000, ENTRY, ENTRY, RETIRED_ADJUST)); // sub w6, w6, w11
}

fn return_to_host_loop(
    code: &mut Vec<u32>,
    pc: u32,
    retired: u32,
    adjusted: bool,
    cached: u16,
    flush: u16,
    add_loop: bool,
) {
    store_cached_registers(code, flush);
    mov32(code, ENTRY, retired);
    if adjusted {
        code.push(reg3(0x4b00_0000, ENTRY, ENTRY, RETIRED_ADJUST)); // sub w6, w6, w11
    }
    if add_loop {
        code.push(reg3(0x0b00_0000, ENTRY, ENTRY, LOOP_RETIRED)); // add w6, w6, w20
    }
    code.push(reg3(0x2a00_0000, STATE, ZERO, ENTRY)); // mov w0, w6
    code.push(0xf2c0_0000 | (pc & 0xffff) << 5); // movk x0, pc[15:0], lsl #32
    code.push(0xf2e0_0000 | (pc >> 16) << 5); // movk x0, pc[31:16], lsl #48
    restore_frame(code, cached, true);
    code.push(RET);
}

fn adjust_sp(code: &mut Vec<u32>, amount: u32, subtract: bool) {
    assert!(amount < 4096);
    let base = if subtract { 0xd100_0000 } else { 0x9100_0000 };
    code.push(base | amount << 10 | 31 << 5 | 31);
}

fn store_pair(code: &mut Vec<u32>, first: u32, second: u32, offset: u32) {
    assert!(offset.is_multiple_of(8) && offset < 512);
    code.push(0xa900_0000 | (offset / 8) << 15 | second << 10 | 31 << 5 | first);
}

fn load_pair(code: &mut Vec<u32>, first: u32, second: u32, offset: u32) {
    assert!(offset.is_multiple_of(8) && offset < 512);
    code.push(0xa940_0000 | (offset / 8) << 15 | second << 10 | 31 << 5 | first);
}

fn store_sp_word(code: &mut Vec<u32>, register: u32, offset: u32) {
    assert!(offset / 4 < 4096 && offset.is_multiple_of(4));
    code.push(0xb900_0000 | (offset / 4) << 10 | 31 << 5 | register);
}

fn load_sp_word(code: &mut Vec<u32>, register: u32, offset: u32) {
    assert!(offset / 4 < 4096 && offset.is_multiple_of(4));
    code.push(0xb940_0000 | (offset / 4) << 10 | 31 << 5 | register);
}

fn shift_left_immediate(code: &mut Vec<u32>, register: u32, amount: u32) {
    assert!(amount < 32);
    if amount != 0 {
        code.push(
            0x5300_0000 | (32 - amount) << 16 | (31 - amount) << 10 | register << 5 | register,
        );
    }
}

fn emit_state_flags_to_slot(code: &mut Vec<u32>, slot: u32) {
    mov32(code, ENTRY, 0);
    for (flag_offset, shift) in [
        (offset_of!(State, n), 31),
        (offset_of!(State, z), 30),
        (offset_of!(State, c), 29),
        (offset_of!(State, v), 28),
    ] {
        load_flag_register(code, flag_offset, RIGHT);
        shift_left_immediate(code, RIGHT, shift);
        code.push(reg3(0x2a00_0000, ENTRY, ENTRY, RIGHT));
    }
    store_sp_word(code, ENTRY, slot);
}

struct FrameLayout {
    frame: u32,
    low: Option<u32>,
    extra: [Option<u32>; 3],
    flags_slot: u32,
}

fn frame_layout(cached: u16, loop_chain: bool) -> FrameLayout {
    if loop_chain {
        let extra = cached & EXTRA_CACHED_MASK != 0;
        let mut offsets = [None; 3];
        for (pair, slot) in offsets.iter_mut().enumerate() {
            if cached & (3 << (8 + 2 * pair)) != 0 {
                *slot = Some(32 + 16 * pair as u32);
            }
        }
        FrameLayout {
            frame: if extra { 96 } else { 48 },
            low: (cached & 0x00c0 != 0).then_some(16),
            extra: offsets,
            flags_slot: if extra { 80 } else { 32 },
        }
    } else {
        let mut frame = 0;
        let low = if cached & 0x00c0 != 0 {
            let offset = frame;
            frame += 16;
            Some(offset)
        } else {
            None
        };
        let mut offsets = [None; 3];
        for (pair, slot) in offsets.iter_mut().enumerate() {
            if cached & (3 << (8 + 2 * pair)) != 0 {
                *slot = Some(frame);
                frame += 16;
            }
        }
        FrameLayout {
            frame,
            low,
            extra: offsets,
            flags_slot: 0,
        }
    }
}

fn restore_frame(code: &mut Vec<u32>, cached: u16, loop_chain: bool) {
    let layout = frame_layout(cached, loop_chain);
    if loop_chain {
        load_pair(code, 19, 20, 0);
    }
    if let Some(offset) = layout.low {
        load_pair(code, 21, 22, offset);
    }
    for (pair, offset) in layout.extra.iter().enumerate() {
        if let Some(offset) = offset {
            let first = 23 + 2 * pair as u32;
            load_pair(code, first, first + 1, *offset);
        }
    }
    if layout.frame != 0 {
        adjust_sp(code, layout.frame, false);
    }
}

fn store_cached_registers(code: &mut Vec<u32>, cached: u16) {
    for (guest, host) in CACHED_REGS.iter().enumerate() {
        if cached & (1 << guest) == 0 {
            continue;
        }
        code.push(memory_word(
            0xb900_0000,
            *host,
            STATE,
            offset_of!(State, r) + 4 * guest,
        ));
    }
}
