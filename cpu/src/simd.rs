//! VFPv3 and Advanced SIMD.
//!
//! Instructions arrive in their ARM encodings; the Thumb decoder rewrites its
//! prefixes so both instruction sets share this module.

use crate::cpu::{Cpu, State, Trap};
use crate::inst::{Inst, Op};

pub(crate) const FLOAT_ADD: u8 = 0;
pub(crate) const FLOAT_SUB: u8 = 1;
pub(crate) const FLOAT_MUL: u8 = 2;
pub(crate) const FLOAT_MLA: u8 = 3;
pub(crate) const FLOAT_MLS: u8 = 4;

pub(crate) fn specialize(i: &mut Inst) {
    let word = i.imm;
    if word & 0x0fff_ffff == 0x0ef1_fa10 {
        i.op = Op::VfpFlags;
        return;
    }
    let base = (word >> 16 & 15) as u8;
    if word & 0x0f20_0e00 == 0x0d00_0a00 && base < 15 {
        let double = (word >> 8 & 1) as u8;
        let vd = (word >> 12 & 15) as u8;
        let d = (word >> 22 & 1) as u8;
        i.op = Op::VfpMemory;
        i.rd = if double != 0 { d << 4 | vd } else { vd << 1 | d };
        i.rn = base;
        i.a = (word >> 20 & 1) as u8;
        i.b = double;
        let displacement = (word & 0xff) << 2;
        i.imm = if word >> 23 & 1 != 0 { displacement } else { displacement.wrapping_neg() };
        return;
    }
    if word & 0x0f00_0e10 == 0x0e00_0a00 {
        let opc = (word >> 20 & 0xb) as u8;
        let low = (word >> 6 & 1) as u8;
        let compare = opc == 0xb && low != 0 && matches!(base, 4 | 5);
        if let Some(op) = binary_kind(opc, low).or_else(|| compare.then(|| base - 4)) {
            let double = word & 0x100 != 0;
            let register = |value, high| {
                if double { high << 4 | value } else { value << 1 | high }
            };
            i.op = if compare { Op::VfpCompare } else { Op::VfpBinary };
            i.rd = register((word >> 12 & 15) as u8, (word >> 22 & 1) as u8);
            i.rn = register(base, (word >> 7 & 1) as u8);
            i.rm = register((word & 15) as u8, (word >> 5 & 1) as u8);
            i.a = op;
            i.b = u8::from(double);
            return;
        }
    }
    specialize_neon(i);
}

fn binary_kind(opc: u8, low: u8) -> Option<u8> {
    match (opc, low) {
        (0..=3, _) => Some(opc * 2 + low),
        (8, 0) => Some(8),
        _ => None,
    }
}

#[inline(always)]
pub(crate) fn execute_binary(st: &mut State, i: &Inst) {
    let mode = vfp_mode(st);
    macro_rules! evaluate {
        ($apply:ident, $sign:expr, $a:expr, $b:expr, $acc:expr) => {{
            let a = $a;
            let b = $b;
            match i.a {
                0..=3 => {
                    let accumulator = $acc ^ if i.a & 2 == 0 { 0 } else { $sign };
                    let product = $apply(a, b, mode, |x, y| x * y)
                        ^ if matches!(i.a, 1 | 3) { $sign } else { 0 };
                    $apply(accumulator, product, mode, |x, y| x + y)
                }
                4 => $apply(a, b, mode, |x, y| x * y),
                5 => $apply(a, b, mode, |x, y| x * y) ^ $sign,
                6 => $apply(a, b, mode, |x, y| x + y),
                7 => $apply(a, b, mode, |x, y| x - y),
                _ => $apply(a, b, mode, |x, y| x / y),
            }
        }};
    }
    if i.b == 0 {
        let d = u32::from(i.rd);
        let result = evaluate!(op32, 1 << 31, s_get(st, u32::from(i.rn)), s_get(st, u32::from(i.rm)), s_get(st, d));
        s_set(st, d, result);
    } else {
        let d = usize::from(i.rd) & 31;
        st.d[d] = evaluate!(op64, 1 << 63, st.d[usize::from(i.rn) & 31], st.d[usize::from(i.rm) & 31], st.d[d]);
    }
}

#[inline(always)]
pub(crate) fn execute_compare(st: &mut State, i: &Inst) {
    let mode = vfp_mode(st);
    let compare_zero = i.a != 0;
    let flags = if i.b == 0 {
        let left = in32(s_get(st, u32::from(i.rd)), mode);
        let right = if compare_zero { 0.0 } else { in32(s_get(st, u32::from(i.rm)), mode) };
        compare_flags(left < right, left == right, left.is_nan() || right.is_nan())
    } else {
        let left = in64(st.d[usize::from(i.rd) & 31], mode);
        let right = if compare_zero { 0.0 } else { in64(st.d[usize::from(i.rm) & 31], mode) };
        compare_flags(left < right, left == right, left.is_nan() || right.is_nan())
    };
    st.fpscr = (st.fpscr & 0x0fff_ffff) | flags << 28;
}

#[test]
fn specialized_scalar_operations_match_the_general_decoder() {
    let mut reference = Cpu::new();
    let mut optimized = Cpu::new();
    let modes = [0, 1 << 24, 1 << 25, 3 << 22];
    let registers = [
        [0x3ff0_0000_3f80_0000, 0x4000_0000_4000_0000],
        [0x8000_0000_8000_0000, 0x0000_0001_0000_0001],
        [0x7ff8_0000_7fc0_0000, 0x7ff0_0000_7f80_0000],
    ];
    for double in [0, 0x100] {
        for opcode in [0, 1, 2, 3, 8] {
            for low in [0, 0x40] {
                if opcode == 8 && low != 0 {
                    continue;
                }
                let word = 0xee00_0a01 | opcode << 20 | double | low;
                check_scalar(word, Op::VfpBinary, &mut reference, &mut optimized, &modes, &registers);
            }
        }
        for register in [0, 1 << 22] {
            for word in [0xeeb4_0a41, 0xeeb5_0ac0] {
                check_scalar(word | double | register, Op::VfpCompare, &mut reference, &mut optimized, &modes, &registers);
            }
        }
    }
}

#[cfg(test)]
fn check_scalar(word: u32, kind: Op, reference: &mut Cpu, optimized: &mut Cpu, modes: &[u32], registers: &[[u64; 2]]) {
    let mut inst = Inst::new(Op::Simd, 4);
    inst.imm = word;
    specialize(&mut inst);
    assert_eq!(inst.op, kind, "{word:08x}");
    for &mode in modes {
        for &values in registers {
            reference.st.d[..2].copy_from_slice(&values);
            reference.st.fpscr = mode | 0xa000_0008;
            optimized.st = reference.st;
            vfp(reference, word).unwrap();
            match kind {
                Op::VfpBinary => execute_binary(&mut optimized.st, &inst),
                Op::VfpCompare => execute_compare(&mut optimized.st, &inst),
                _ => unreachable!(),
            }
            assert_eq!(reference.st.d, optimized.st.d, "{word:08x}, {mode:08x}");
            assert_eq!(reference.st.fpscr, optimized.st.fpscr, "{word:08x}, {mode:08x}");
        }
    }
}

#[inline(always)]
pub(crate) fn execute_memory(cpu: &mut Cpu, i: &Inst) -> R {
    let address = cpu.st.r[usize::from(i.rn) & 15].wrapping_add(i.imm);
    let register = usize::from(i.rd) & 31;
    match (i.a, i.b) {
        (1, 0) => s_set(&mut cpu.st, u32::from(i.rd), cpu.mem.read32(address)?),
        (0, 0) => cpu.mem.write32(address, s_get(&cpu.st, u32::from(i.rd)))?,
        (1, 1) => cpu.st.d[register] = cpu.mem.read64(address)?,
        (0, 1) => cpu.mem.write64(address, cpu.st.d[register])?,
        _ => return Err(Trap::Undefined),
    }
    Ok(())
}

fn specialize_neon(i: &mut Inst) {
    let word = i.imm;
    // The three-register encodings share the same register fields in ARM and
    // Thumb, since the Thumb decoder has already rewritten the prefix.
    if word & 0xfe80_0000 != 0xf200_0000 {
        return;
    }
    let unsigned = word >> 24 & 1;
    let (opcode, operation) = match word & 0xf10 {
        0x110 => (Op::NeonLogic, (unsigned << 2 | (word >> 20 & 3)) as u8),
        0xd00 | 0xd10 => {
            let operation = match (unsigned, word >> 4 & 1, word >> 21 & 1) {
                (0, 0, 0) => FLOAT_ADD,
                (0, 0, 1) => FLOAT_SUB,
                (1, 1, 0) => FLOAT_MUL,
                (0, 1, 0) => FLOAT_MLA,
                (0, 1, 1) => FLOAT_MLS,
                _ => return,
            };
            (Op::NeonFloat, operation)
        }
        _ => return,
    };
    let d = ((word >> 22 & 1) << 4 | (word >> 12 & 15)) as u8;
    let n = ((word >> 7 & 1) << 4 | (word >> 16 & 15)) as u8;
    let m = ((word >> 5 & 1) << 4 | (word & 15)) as u8;
    let quad = (word >> 6 & 1) as u8;
    // Preserve the interpreter's treatment of odd register pairs.
    if quad != 0 && (d | n | m) & 1 != 0 {
        return;
    }
    i.op = opcode;
    i.rd = d;
    i.rn = n;
    i.rm = m;
    i.a = operation;
    i.b = quad;
}

#[inline(always)]
pub(crate) fn execute_logic(st: &mut State, i: &Inst) {
    let quad = i.b != 0;
    let n = rq(st, u32::from(i.rn), quad);
    let m = rq(st, u32::from(i.rm), quad);
    let result = match i.a {
        0 => n & m,
        1 => n & !m,
        2 => n | m,
        3 => n | !m,
        4 => n ^ m,
        op => {
            let d = rq(st, u32::from(i.rd), quad);
            match op {
                5 => (n & d) | (m & !d),
                6 => (n & m) | (d & !m),
                _ => (d & m) | (n & !m),
            }
        }
    };
    wq(st, u32::from(i.rd), quad, result);
}

pub(crate) fn execute_float(st: &mut State, i: &Inst) {
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    // Each pair has been validated and the guest uses the ARM Advanced SIMD
    // defaults. Enable those rules on vector operands and results explicitly.
    unsafe {
        float_aarch64(st, i);
    }
    #[cfg(not(all(target_arch = "aarch64", target_endian = "little")))]
    float_portable(st, i);
}

#[cfg(any(test, not(all(target_arch = "aarch64", target_endian = "little"))))]
fn float_portable(st: &mut State, i: &Inst) {
    let quad = i.b != 0;
    let count = if quad { 4 } else { 2 };
    let n = rq(st, u32::from(i.rn), quad);
    let m = rq(st, u32::from(i.rm), quad);
    let result = match i.a {
        FLOAT_ADD => float_lanes(n, m, count, |x, y| x + y),
        FLOAT_SUB => float_lanes(n, m, count, |x, y| x - y),
        FLOAT_MUL => float_lanes(n, m, count, |x, y| x * y),
        op => {
            let d = rq(st, u32::from(i.rd), quad);
            let product = float_lanes(n, m, count, |x, y| x * y);
            if op == FLOAT_MLA {
                float_lanes(d, product, count, |x, y| x + y)
            } else {
                float_lanes(d, product, count, |x, y| x - y)
            }
        }
    };
    wq(st, u32::from(i.rd), quad, result);
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
unsafe fn float_aarch64(st: &mut State, i: &Inst) {
    use std::arch::aarch64::*;

    #[inline(always)]
    unsafe fn flush(bits: uint32x4_t) -> float32x4_t {
        let exponents = vandq_u32(bits, vdupq_n_u32(0x7f80_0000));
        let no_magnitude = vceqzq_u32(exponents);
        let sign = vandq_u32(bits, vdupq_n_u32(0x8000_0000));
        vreinterpretq_f32_u32(vbslq_u32(no_magnitude, sign, bits))
    }

    #[inline(always)]
    unsafe fn load(st: &State, index: u8, quad: bool) -> float32x4_t {
        let register = usize::from(index) & if quad { 30 } else { 31 };
        let address = st.d.as_ptr().add(register);
        let bits = if quad {
            vld1q_u64(address)
        } else {
            vcombine_u64(vld1_u64(address), vdup_n_u64(0))
        };
        flush(vreinterpretq_u32_u64(bits))
    }

    let quad = i.b != 0;
    let n = load(st, i.rn, quad);
    let m = load(st, i.rm, quad);
    let result = match i.a {
        FLOAT_ADD => vaddq_f32(n, m),
        FLOAT_SUB => vsubq_f32(n, m),
        FLOAT_MUL => vmulq_f32(n, m),
        op => {
            let d = load(st, i.rd, quad);
            // ARMv7 multiply-accumulate rounds (and flushes) the product first.
            let product = flush(vreinterpretq_u32_f32(vmulq_f32(n, m)));
            if op == FLOAT_MLA { vaddq_f32(d, product) } else { vsubq_f32(d, product) }
        }
    };
    let finite_or_infinite = vceqq_f32(result, result);
    let bits = vreinterpretq_u32_f32(flush(vreinterpretq_u32_f32(result)));
    let canonical = vbslq_u32(finite_or_infinite, bits, vdupq_n_u32(0x7fc0_0000));
    let output = vreinterpretq_u64_u32(canonical);
    let register = usize::from(i.rd) & if quad { 30 } else { 31 };
    let address = st.d.as_mut_ptr().add(register);
    if quad {
        vst1q_u64(address, output);
    } else {
        vst1_u64(address, vget_low_u64(output));
    }
}

#[cfg(test)]
#[test]
fn specialized_float_matches_the_scalar_lanes() {
    let values: [u32; 13] = [
        0, 0x8000_0000, 1, 0x8000_0001, 0x0080_0000, 0x7f80_0000,
        0xff80_0000, 0x7f80_0001, 0x7fc0_1234, 0x3f80_0000, 0x3f80_0001,
        0xbf7f_ffff, 0x7f7f_ffff,
    ];
    for operation in [FLOAT_ADD, FLOAT_SUB, FLOAT_MUL, FLOAT_MLA, FLOAT_MLS] {
        for (quad, d, n, m) in [(0, 31, 31, 7), (1, 30, 26, 30)] {
            for offset in 0..values.len() * 2 {
                let mut original = State::new();
                for (index, slot) in original.d.iter_mut().enumerate() {
                    let low = values[(index + offset) % values.len()];
                    let high = values[(index * 5 + offset * 3 + 3) % values.len()];
                    *slot = u64::from(low) | u64::from(high) << 32;
                }
                let mut instruction = Inst::new(Op::NeonFloat, 4);
                instruction.a = operation;
                instruction.b = quad;
                instruction.rd = d;
                instruction.rn = n;
                instruction.rm = m;
                let mut expected = original;
                float_portable(&mut expected, &instruction);
                execute_float(&mut original, &instruction);
                assert_eq!(original.d, expected.d, "{instruction:?}, case {offset}");
            }
        }
    }
}

const QC: u32 = 1 << 27;

type R = Result<(), Trap>;

#[inline(always)]
fn s_get(st: &State, index: u32) -> u32 {
    (st.d[(index >> 1) as usize & 31] >> ((index & 1) * 32)) as u32
}

#[inline(always)]
fn s_set(st: &mut State, index: u32, value: u32) {
    let slot = &mut st.d[(index >> 1) as usize & 31];
    let shift = (index & 1) * 32;
    *slot = (*slot & !(0xffff_ffffu64 << shift)) | (value as u64) << shift;
}

/// Floating-point behaviour selected by FPSCR, or the fixed Advanced SIMD defaults.
#[derive(Clone, Copy)]
struct Mode {
    default_nan: bool,
    flush: bool,
}

const NEON_MODE: Mode = Mode { default_nan: true, flush: true };

fn vfp_mode(st: &State) -> Mode {
    Mode { default_nan: st.fpscr >> 25 & 1 != 0, flush: st.fpscr >> 24 & 1 != 0 }
}

#[inline(always)]
fn in32(bits: u32, mode: Mode) -> f32 {
    if mode.flush && bits & 0x7f80_0000 == 0 {
        f32::from_bits(bits & 0x8000_0000)
    } else {
        f32::from_bits(bits)
    }
}

#[inline(always)]
fn out32(value: f32, mode: Mode) -> u32 {
    let bits = value.to_bits();
    if value.is_nan() {
        if mode.default_nan {
            0x7fc0_0000
        } else {
            bits
        }
    } else if mode.flush && bits & 0x7f80_0000 == 0 {
        bits & 0x8000_0000
    } else {
        bits
    }
}

#[inline(always)]
fn in64(bits: u64, mode: Mode) -> f64 {
    if mode.flush && bits & 0x7ff0_0000_0000_0000 == 0 {
        f64::from_bits(bits & 0x8000_0000_0000_0000)
    } else {
        f64::from_bits(bits)
    }
}

#[inline(always)]
fn out64(value: f64, mode: Mode) -> u64 {
    let bits = value.to_bits();
    if value.is_nan() {
        if mode.default_nan {
            0x7ff8_0000_0000_0000
        } else {
            bits
        }
    } else if mode.flush && bits & 0x7ff0_0000_0000_0000 == 0 {
        bits & 0x8000_0000_0000_0000
    } else {
        bits
    }
}

#[inline(always)]
fn op32(a: u32, b: u32, mode: Mode, f: impl Fn(f32, f32) -> f32) -> u32 {
    out32(f(in32(a, mode), in32(b, mode)), mode)
}

fn op64(a: u64, b: u64, mode: Mode, f: impl Fn(f64, f64) -> f64) -> u64 {
    out64(f(in64(a, mode), in64(b, mode)), mode)
}

fn expand_imm32(imm8: u32) -> u32 {
    let sign = imm8 >> 7 & 1;
    let b6 = imm8 >> 6 & 1;
    let exponent = ((b6 ^ 1) << 7) | (if b6 != 0 { 0x7c } else { 0 }) | (imm8 >> 4 & 3);
    sign << 31 | exponent << 23 | (imm8 & 15) << 19
}

fn expand_imm64(imm8: u32) -> u64 {
    let sign = (imm8 >> 7 & 1) as u64;
    let b6 = (imm8 >> 6 & 1) as u64;
    let exponent = ((b6 ^ 1) << 10) | (if b6 != 0 { 0x3fc } else { 0 }) | (imm8 >> 4 & 3) as u64;
    sign << 63 | exponent << 52 | ((imm8 & 15) as u64) << 48
}

fn compare_flags(less: bool, equal: bool, unordered: bool) -> u32 {
    if unordered {
        0x3
    } else if equal {
        0x6
    } else if less {
        0x8
    } else {
        0x2
    }
}

/// Converts with the rounding mode from FPSCR bits 23:22.
fn round_mode(value: f64, mode: u32) -> f64 {
    match mode {
        0 => value.round_ties_even(),
        1 => value.ceil(),
        2 => value.floor(),
        _ => value.trunc(),
    }
}

fn to_int(value: f64, unsigned: bool, bits: u32) -> u64 {
    if value.is_nan() {
        return 0;
    }
    if unsigned {
        let high = if bits == 64 { u64::MAX as f64 } else { ((1u64 << bits) - 1) as f64 };
        if value <= 0.0 {
            0
        } else if value >= high {
            if bits == 64 {
                u64::MAX
            } else {
                (1u64 << bits) - 1
            }
        } else {
            value as u64
        }
    } else {
        let high = (1u64 << (bits - 1)) as f64;
        if value >= high {
            (1u64 << (bits - 1)) - 1
        } else if value < -high {
            (1u64 << (bits - 1)).wrapping_neg() & mask(bits)
        } else {
            (value as i64 as u64) & mask(bits)
        }
    }
}

pub fn execute(cpu: &mut Cpu, w: u32) -> R {
    if w & 0xfe00_0000 == 0xf200_0000 {
        return neon_data(cpu, w);
    }
    if w & 0xff10_0000 == 0xf400_0000 {
        return neon_memory(cpu, w);
    }
    vfp(cpu, w)
}

fn vfp(cpu: &mut Cpu, w: u32) -> R {
    let double = w & 0x100 != 0;
    let vd = w >> 12 & 15;
    let vn = w >> 16 & 15;
    let vm = w & 15;
    let d_bit = w >> 22 & 1;
    let n_bit = w >> 7 & 1;
    let m_bit = w >> 5 & 1;
    let (d, n, m) = if double {
        (d_bit << 4 | vd, n_bit << 4 | vn, m_bit << 4 | vm)
    } else {
        (vd << 1 | d_bit, vn << 1 | n_bit, vm << 1 | m_bit)
    };

    if w & 0x0e00_0000 == 0x0c00_0000 {
        let rn = (w >> 16 & 15) as u8;
        let imm8 = w & 0xff;
        if w & 0x0fe0_0000 == 0x0c40_0000 {
            // Two core registers to or from a double or a pair of singles.
            let rt = (w >> 12 & 15) as usize;
            let rt2 = (w >> 16 & 15) as usize;
            let to_core = w >> 20 & 1 != 0;
            if w & 0xd0 != 0x10 {
                return Err(Trap::Undefined);
            }
            if double {
                let index = (m_bit << 4 | vm) as usize;
                if to_core {
                    let value = cpu.st.d[index];
                    cpu.st.r[rt] = value as u32;
                    cpu.st.r[rt2] = (value >> 32) as u32;
                } else {
                    cpu.st.d[index] = (cpu.st.r[rt2] as u64) << 32 | cpu.st.r[rt] as u64;
                }
            } else {
                let index = vm << 1 | m_bit;
                if to_core {
                    cpu.st.r[rt] = s_get(&cpu.st, index);
                    cpu.st.r[rt2] = s_get(&cpu.st, index + 1);
                } else {
                    let (low, high) = (cpu.st.r[rt], cpu.st.r[rt2]);
                    s_set(&mut cpu.st, index, low);
                    s_set(&mut cpu.st, index + 1, high);
                }
            }
            return Ok(());
        }
        let p = w >> 24 & 1 != 0;
        let u = w >> 23 & 1 != 0;
        let wback = w >> 21 & 1 != 0;
        let load = w >> 20 & 1 != 0;
        if p && !wback {
            // VLDR and VSTR.
            let base = if rn == 15 { cpu.reg(15) & !3 } else { cpu.reg(rn) };
            let address = if u { base.wrapping_add(imm8 << 2) } else { base.wrapping_sub(imm8 << 2) };
            if double {
                if load {
                    cpu.st.d[d as usize] = cpu.mem.read64(address)?;
                } else {
                    cpu.mem.write64(address, cpu.st.d[d as usize])?;
                }
            } else if load {
                let value = cpu.mem.read32(address)?;
                s_set(&mut cpu.st, d, value);
            } else {
                cpu.mem.write32(address, s_get(&cpu.st, d))?;
            }
            return Ok(());
        }
        if p == u {
            return Err(Trap::Undefined);
        }
        // VLDM, VSTM, VPUSH and VPOP.
        let bytes = imm8 << 2;
        let base = cpu.reg(rn);
        let mut address = if u { base } else { base.wrapping_sub(bytes) };
        let count = if double { imm8 >> 1 } else { imm8 };
        for index in 0..count {
            if double {
                let register = ((d + index) & 31) as usize;
                if load {
                    cpu.st.d[register] = cpu.mem.read64(address)?;
                } else {
                    cpu.mem.write64(address, cpu.st.d[register])?;
                }
                address = address.wrapping_add(8);
            } else {
                if load {
                    let value = cpu.mem.read32(address)?;
                    s_set(&mut cpu.st, d + index, value);
                } else {
                    cpu.mem.write32(address, s_get(&cpu.st, d + index))?;
                }
                address = address.wrapping_add(4);
            }
        }
        if wback {
            cpu.st.r[rn as usize] = if u { base.wrapping_add(bytes) } else { base.wrapping_sub(bytes) };
        }
        return Ok(());
    }
    if w & 0x0f00_0000 != 0x0e00_0000 {
        return Err(Trap::Undefined);
    }

    if w & 0x10 != 0 {
        // Transfers between core and extension registers.
        let rt = (w >> 12 & 15) as usize;
        let to_core = w >> 20 & 1 != 0;
        let a = w >> 21 & 7;
        if !double {
            let index = vn << 1 | n_bit;
            match a {
                0 => {
                    if to_core {
                        cpu.st.r[rt] = s_get(&cpu.st, index);
                    } else {
                        let value = cpu.reg(rt as u8);
                        s_set(&mut cpu.st, index, value);
                    }
                }
                7 => {
                    let register = w >> 16 & 15;
                    if to_core {
                        let value = match register {
                            1 => cpu.st.fpscr,
                            0 => 0x410330c0, // FPSID of a Cortex-A8 class VFPv3
                            6 => 0x00011111, // MVFR1
                            7 => 0x11110222, // MVFR0
                            8 => cpu.st.fpexc,
                            _ => return Err(Trap::Unimplemented),
                        };
                        if rt == 15 {
                            if register != 1 {
                                return Err(Trap::Undefined);
                            }
                            cpu.st.n = value >> 31 != 0;
                            cpu.st.z = value >> 30 & 1 != 0;
                            cpu.st.c = value >> 29 & 1 != 0;
                            cpu.st.v = value >> 28 & 1 != 0;
                        } else {
                            cpu.st.r[rt] = value;
                        }
                    } else {
                        let value = cpu.reg(rt as u8);
                        match register {
                            1 => cpu.st.fpscr = value,
                            8 => cpu.st.fpexc = value,
                            _ => return Err(Trap::Unimplemented),
                        }
                    }
                }
                _ => return Err(Trap::Undefined),
            }
            return Ok(());
        }
        let register = (n_bit << 4 | vn) as usize;
        let opc1 = w >> 21 & 3;
        let opc2 = w >> 5 & 3;
        if !to_core && w >> 23 & 1 != 0 {
            // VDUP from a core register.
            if opc2 & 2 != 0 {
                return Err(Trap::Undefined);
            }
            let value = cpu.reg(rt as u8) as u64;
            let lane = match (w >> 22 & 1, opc2 & 1) {
                (0, 0) => value << 32 | value,
                (0, 1) => (value & 0xffff) * 0x0001_0001_0001_0001,
                (1, 0) => (value & 0xff) * 0x0101_0101_0101_0101,
                _ => return Err(Trap::Undefined),
            };
            cpu.st.d[register] = lane;
            if w >> 21 & 1 != 0 {
                cpu.st.d[(register + 1) & 31] = lane;
            }
            return Ok(());
        }
        let (bits, index) = if opc1 & 2 != 0 {
            (8, (opc1 & 1) << 2 | opc2)
        } else if opc2 & 1 != 0 {
            (16, (opc1 & 1) << 1 | opc2 >> 1)
        } else if opc2 == 0 {
            (32, opc1 & 1)
        } else {
            return Err(Trap::Undefined);
        };
        let shift = index * bits;
        let lane_mask = mask(bits);
        if to_core {
            let raw = cpu.st.d[register] >> shift & lane_mask;
            let unsigned = w >> 23 & 1 != 0;
            cpu.st.r[rt] = if unsigned || bits == 32 { raw as u32 } else { sx(raw, bits) as u32 };
        } else {
            let value = cpu.reg(rt as u8) as u64 & lane_mask;
            let slot = &mut cpu.st.d[register];
            *slot = (*slot & !(lane_mask << shift)) | value << shift;
        }
        return Ok(());
    }

    // Floating-point data processing.
    let mode = vfp_mode(&cpu.st);
    let opc1 = (w >> 20 & 0xb) as u8;
    let bit6 = w >> 6 & 1 != 0;
    macro_rules! binary {
        ($single:expr, $double:expr) => {{
            if double {
                let a = cpu.st.d[n as usize];
                let b = cpu.st.d[m as usize];
                let acc = cpu.st.d[d as usize];
                let f: fn(u64, u64, u64, Mode) -> u64 = $double;
                cpu.st.d[d as usize] = f(a, b, acc, mode);
            } else {
                let a = s_get(&cpu.st, n);
                let b = s_get(&cpu.st, m);
                let acc = s_get(&cpu.st, d);
                let f: fn(u32, u32, u32, Mode) -> u32 = $single;
                let value = f(a, b, acc, mode);
                s_set(&mut cpu.st, d, value);
            }
            return Ok(());
        }};
    }
    match (opc1, bit6) {
        (0, false) => binary!(
            |a, b, acc, m| op32(acc, op32(a, b, m, |x, y| x * y), m, |x, y| x + y),
            |a, b, acc, m| op64(acc, op64(a, b, m, |x, y| x * y), m, |x, y| x + y)
        ),
        (0, true) => binary!(
            |a, b, acc, m| op32(acc, op32(a, b, m, |x, y| x * y) ^ 0x8000_0000, m, |x, y| x + y),
            |a, b, acc, m| op64(acc, op64(a, b, m, |x, y| x * y) ^ (1 << 63), m, |x, y| x + y)
        ),
        (1, false) => binary!(
            |a, b, acc, m| op32(acc ^ 0x8000_0000, op32(a, b, m, |x, y| x * y), m, |x, y| x + y),
            |a, b, acc, m| op64(acc ^ (1 << 63), op64(a, b, m, |x, y| x * y), m, |x, y| x + y)
        ),
        (1, true) => binary!(
            |a, b, acc, m| op32(acc ^ 0x8000_0000, op32(a, b, m, |x, y| x * y) ^ 0x8000_0000, m, |x, y| x + y),
            |a, b, acc, m| op64(acc ^ (1 << 63), op64(a, b, m, |x, y| x * y) ^ (1 << 63), m, |x, y| x + y)
        ),
        (2, false) => binary!(|a, b, _, m| op32(a, b, m, |x, y| x * y), |a, b, _, m| op64(a, b, m, |x, y| x * y)),
        (2, true) => binary!(
            |a, b, _, m| op32(a, b, m, |x, y| x * y) ^ 0x8000_0000,
            |a, b, _, m| op64(a, b, m, |x, y| x * y) ^ (1 << 63)
        ),
        (3, false) => binary!(|a, b, _, m| op32(a, b, m, |x, y| x + y), |a, b, _, m| op64(a, b, m, |x, y| x + y)),
        (3, true) => binary!(|a, b, _, m| op32(a, b, m, |x, y| x - y), |a, b, _, m| op64(a, b, m, |x, y| x - y)),
        (8, false) => binary!(|a, b, _, m| op32(a, b, m, |x, y| x / y), |a, b, _, m| op64(a, b, m, |x, y| x / y)),
        (0xb, _) => {}
        _ => return Err(Trap::Unimplemented),
    }

    if !bit6 {
        let imm8 = (w >> 12 & 0xf0) | (w & 15);
        if double {
            cpu.st.d[d as usize] = expand_imm64(imm8);
        } else {
            s_set(&mut cpu.st, d, expand_imm32(imm8));
        }
        return Ok(());
    }
    let opc2 = w >> 16 & 15;
    let bit7 = w >> 7 & 1 != 0;
    match opc2 {
        0 | 1 => {
            if double {
                let value = cpu.st.d[m as usize];
                cpu.st.d[d as usize] = match (opc2, bit7) {
                    (0, false) => value,
                    (0, true) => value & !(1 << 63),
                    (1, false) => value ^ (1 << 63),
                    _ => out64(in64(value, mode).sqrt(), mode),
                };
            } else {
                let value = s_get(&cpu.st, m);
                let result = match (opc2, bit7) {
                    (0, false) => value,
                    (0, true) => value & 0x7fff_ffff,
                    (1, false) => value ^ 0x8000_0000,
                    _ => out32(in32(value, mode).sqrt(), mode),
                };
                s_set(&mut cpu.st, d, result);
            }
        }
        4 | 5 => {
            let flags = if double {
                let a = in64(cpu.st.d[d as usize], mode);
                let b = if opc2 == 5 { 0.0 } else { in64(cpu.st.d[m as usize], mode) };
                compare_flags(a < b, a == b, a.is_nan() || b.is_nan())
            } else {
                let a = in32(s_get(&cpu.st, d), mode);
                let b = if opc2 == 5 { 0.0 } else { in32(s_get(&cpu.st, m), mode) };
                compare_flags(a < b, a == b, a.is_nan() || b.is_nan())
            };
            cpu.st.fpscr = (cpu.st.fpscr & 0x0fff_ffff) | flags << 28;
        }
        7 if bit7 => {
            if double {
                // Double to single: the destination is a single register.
                let source = in64(cpu.st.d[m as usize], mode);
                let target = vd << 1 | d_bit;
                s_set(&mut cpu.st, target, out32(source as f32, mode));
            } else {
                let source = in32(s_get(&cpu.st, m), mode);
                let target = (d_bit << 4 | vd) as usize;
                cpu.st.d[target] = out64(source as f64, mode);
            }
        }
        8 => {
            // Integer in a single register to floating point.
            let raw = s_get(&cpu.st, vm << 1 | m_bit);
            if double {
                cpu.st.d[d as usize] = if bit7 { raw as i32 as f64 } else { raw as f64 }.to_bits();
            } else {
                let value = if bit7 { raw as i32 as f32 } else { raw as f32 };
                s_set(&mut cpu.st, d, value.to_bits());
            }
        }
        12 | 13 => {
            // Floating point to an integer in a single register.
            let source = if double { in64(cpu.st.d[m as usize], mode) } else { in32(s_get(&cpu.st, m), mode) as f64 };
            let rounded = if bit7 { source.trunc() } else { round_mode(source, cpu.st.fpscr >> 22 & 3) };
            let value = to_int(rounded, opc2 == 12, 32) as u32;
            s_set(&mut cpu.st, vd << 1 | d_bit, value);
        }
        10 | 11 | 14 | 15 => {
            // Fixed point; the operand and result share one register.
            let unsigned = opc2 & 1 != 0;
            let size = if bit7 { 32 } else { 16 };
            let fraction = size as i32 - ((w & 15) << 1 | (w >> 5 & 1)) as i32;
            if fraction < 0 {
                return Err(Trap::Undefined);
            }
            let scale = (2.0f64).powi(fraction);
            if opc2 & 4 != 0 {
                let source = if double { in64(cpu.st.d[d as usize], mode) } else { in32(s_get(&cpu.st, d), mode) as f64 };
                let fixed = to_int((source * scale).trunc(), unsigned, size);
                let extended = if unsigned { fixed } else { sx(fixed, size) as u64 };
                if double {
                    cpu.st.d[d as usize] = extended;
                } else {
                    s_set(&mut cpu.st, d, extended as u32);
                }
            } else {
                let raw = if double { cpu.st.d[d as usize] } else { s_get(&cpu.st, d) as u64 } & mask(size);
                let integer = if unsigned { raw as f64 } else { sx(raw, size) as f64 };
                if double {
                    cpu.st.d[d as usize] = (integer / scale).to_bits();
                } else {
                    let value = if unsigned { raw as f32 } else { sx(raw, size) as f32 } / scale as f32;
                    s_set(&mut cpu.st, d, value.to_bits());
                }
            }
        }
        _ => return Err(Trap::Unimplemented),
    }
    Ok(())
}

#[inline(always)]
fn mask(bits: u32) -> u64 {
    if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}

#[inline(always)]
fn sx(value: u64, bits: u32) -> i64 {
    ((value << (64 - bits)) as i64) >> (64 - bits)
}

#[inline(always)]
fn el(vector: u128, bits: u32, index: u32) -> u64 {
    (vector >> (index * bits)) as u64 & mask(bits)
}

fn build(bits: u32, count: u32, mut f: impl FnMut(u32) -> u64) -> u128 {
    let mut result = 0u128;
    for index in 0..count {
        result |= ((f(index) & mask(bits)) as u128) << (index * bits);
    }
    result
}

fn rq(st: &State, register: u32, quad: bool) -> u128 {
    let low = st.d[register as usize & 31] as u128;
    if quad {
        low | (st.d[(register as usize + 1) & 31] as u128) << 64
    } else {
        low
    }
}

fn wq(st: &mut State, register: u32, quad: bool, value: u128) {
    st.d[register as usize & 31] = value as u64;
    if quad {
        st.d[(register as usize + 1) & 31] = (value >> 64) as u64;
    }
}

fn sat_signed(value: i128, bits: u32) -> (u64, bool) {
    let high = (1i128 << (bits - 1)) - 1;
    let low = -(1i128 << (bits - 1));
    if value > high {
        (high as u64 & mask(bits), true)
    } else if value < low {
        (low as u64 & mask(bits), true)
    } else {
        (value as u64 & mask(bits), false)
    }
}

fn sat_unsigned(value: i128, bits: u32) -> (u64, bool) {
    let high = (1i128 << bits) - 1;
    if value > high {
        (high as u64, true)
    } else if value < 0 {
        (0, true)
    } else {
        (value as u64, false)
    }
}

/// Shifts left for positive amounts and right for negative ones.
fn shift_value(value: i128, shift: i32, bits: u32, unsigned: bool, round: bool, saturate: bool) -> (u64, bool) {
    if shift >= 0 {
        if saturate {
            if value == 0 {
                return (0, false);
            }
            if shift >= bits as i32 {
                return if unsigned { sat_unsigned(i128::MAX, bits) } else { sat_signed(if value < 0 { i128::MIN } else { i128::MAX }, bits) };
            }
            let wide = value << shift;
            return if unsigned { sat_unsigned(wide, bits) } else { sat_signed(wide, bits) };
        }
        if shift >= bits as i32 {
            return (0, false);
        }
        ((value << shift) as u64 & mask(bits), false)
    } else {
        let amount = (-shift).min(100) as u32;
        let rounded = if round { value + (1i128 << (amount - 1)) } else { value };
        let result = rounded >> amount;
        if saturate {
            return if unsigned { sat_unsigned(result, bits) } else { sat_signed(result, bits) };
        }
        (result as u64 & mask(bits), false)
    }
}

fn polynomial(a: u64, b: u64, bits: u32) -> u64 {
    let mut result = 0u64;
    for bit in 0..bits {
        if a >> bit & 1 != 0 {
            result ^= b << bit;
        }
    }
    result
}

fn float_max(a: f32, b: f32, minimum: bool) -> f32 {
    if a.is_nan() || b.is_nan() {
        return f32::NAN;
    }
    if a == 0.0 && b == 0.0 {
        let negative = if minimum { a.is_sign_negative() || b.is_sign_negative() } else { a.is_sign_negative() && b.is_sign_negative() };
        return if negative { -0.0 } else { 0.0 };
    }
    if (a < b) == minimum {
        a
    } else {
        b
    }
}

/// One single-precision operation as Advanced SIMD computes it.
#[inline(always)]
pub(crate) fn neon32(a: u32, b: u32, f: impl Fn(f32, f32) -> f32) -> u32 {
    op32(a, b, NEON_MODE, f)
}

/// `vcvt.s32.f32` of Advanced SIMD: towards zero, saturating, zero for a NaN.
#[inline(always)]
pub(crate) fn neon_to_s32(bits: u32) -> u32 {
    to_int((in32(bits, NEON_MODE) as f64).trunc(), false, 32) as u32
}

/// A single-precision operand as `vcmpe` reads it under the current FPSCR.
#[inline(always)]
pub(crate) fn vfp32(st: &State, bits: u32) -> f32 {
    in32(bits, vfp_mode(st))
}

/// `vdiv.f32` under the current FPSCR.
#[inline(always)]
pub(crate) fn vfp_div32(st: &State, a: u32, b: u32) -> u32 {
    op32(a, b, vfp_mode(st), |x, y| x / y)
}

/// The NZCV bits `vcmpe.f32` puts in FPSCR, in the low four bits.
#[inline(always)]
pub(crate) fn vfp_compare32(st: &State, a: u32, b: u32) -> u32 {
    let mode = vfp_mode(st);
    let (x, y) = (in32(a, mode), in32(b, mode));
    compare_flags(x < y, x == y, x.is_nan() || y.is_nan())
}

/// `vcvt.f64.f32` under the current FPSCR.
#[inline(always)]
pub(crate) fn vfp_to_double(st: &State, bits: u32) -> u64 {
    let mode = vfp_mode(st);
    out64(in32(bits, mode) as f64, mode)
}

/// `vcvt.f32.f64` under the current FPSCR.
#[inline(always)]
pub(crate) fn vfp_to_single(st: &State, bits: u64) -> u32 {
    let mode = vfp_mode(st);
    out32(in64(bits, mode) as f32, mode)
}

/// `vcvt.u32.f64`, towards zero, under the current FPSCR.
#[inline(always)]
pub(crate) fn vfp_to_u32(st: &State, bits: u64) -> u32 {
    to_int(in64(bits, vfp_mode(st)).trunc(), true, 32) as u32
}

/// `vcvt.s32.f64`, towards zero, under the current FPSCR.
#[inline(always)]
pub(crate) fn vfp_to_s32(st: &State, bits: u64) -> u32 {
    to_int(in64(bits, vfp_mode(st)).trunc(), false, 32) as u32
}

/// `vmax.f32` (or `vmin.f32`) of Advanced SIMD on one lane.
#[inline(always)]
pub(crate) fn neon_max32(a: u32, b: u32, minimum: bool) -> u32 {
    op32(a, b, NEON_MODE, |x, y| float_max(x, y, minimum))
}

/// A double-precision operation under the current FPSCR.
#[inline(always)]
pub(crate) fn vfp64(st: &State, a: u64, b: u64, f: impl Fn(f64, f64) -> f64) -> u64 {
    op64(a, b, vfp_mode(st), f)
}

/// The NZCV bits `vcmpe.f64` puts in FPSCR, in the low four bits.
#[inline(always)]
pub(crate) fn vfp_compare64(st: &State, a: u64, b: u64) -> u32 {
    let mode = vfp_mode(st);
    let (x, y) = (in64(a, mode), in64(b, mode));
    compare_flags(x < y, x == y, x.is_nan() || y.is_nan())
}

/// `vcvt.f32.s32` of Advanced SIMD on one lane.
#[inline(always)]
pub(crate) fn s32_to_float(bits: u32) -> u32 {
    (bits as i32 as f32).to_bits()
}

/// A two-lane single-precision operation on D registers, as Advanced SIMD computes it.
#[inline(always)]
pub(crate) fn float_pair(a: u64, b: u64, f: impl Fn(f32, f32) -> f32) -> u64 {
    op32(a as u32, b as u32, NEON_MODE, &f) as u64 | (op32((a >> 32) as u32, (b >> 32) as u32, NEON_MODE, &f) as u64) << 32
}

fn float_lanes(a: u128, b: u128, count: u32, f: impl Fn(f32, f32) -> f32) -> u128 {
    let low = u128::from(float_pair(a as u64, b as u64, &f));
    if count == 4 {
        let high = float_pair((a >> 64) as u64, (b >> 64) as u64, &f);
        low | u128::from(high) << 64
    } else {
        low
    }
}

#[cfg(test)]
#[test]
fn floating_lanes_keep_neon_nan_and_flush_to_zero_rules() {
    let pack = |lanes: [u32; 4]| {
        lanes.into_iter().enumerate().fold(0u128, |bits, (index, lane)| {
            bits | u128::from(lane) << (32 * index)
        })
    };
    let a = pack([1.5f32.to_bits(), 0x8000_0001, 0x7f80_0001, (-2.0f32).to_bits()]);
    let b = pack([2.0f32.to_bits(), 2.0f32.to_bits(), 1.0f32.to_bits(), 4.0f32.to_bits()]);
    let expected = pack([3.0f32.to_bits(), 0x8000_0000, 0x7fc0_0000, (-8.0f32).to_bits()]);
    assert_eq!(float_lanes(a, b, 2, |x, y| x * y), u128::from(expected as u64));
    assert_eq!(float_lanes(a, b, 4, |x, y| x * y), expected);
}

fn reciprocal_estimate(scaled: u32) -> u32 {
    // The nine-bit input represents a bin in [0.5, 1). Take the reciprocal of its
    // midpoint and round in units of 1/256, using integer arithmetic for exactness.
    let denominator = 2 * scaled + 1;
    ((1 << 18) + scaled) / denominator
}

fn reciprocal_estimate_f32(raw: u32, fpscr: &mut u32) -> u32 {
    let sign = raw & 0x8000_0000;
    let exponent = (raw >> 23) & 0xff;
    let fraction = raw & 0x007f_ffff;
    match exponent {
        0 => {
            *fpscr |= 1 << 1; // Divide by zero.
            if fraction != 0 {
                *fpscr |= 1 << 7; // NEON flushes denormal inputs.
            }
            sign | 0x7f80_0000
        }
        255 if fraction == 0 => sign,
        255 => {
            if fraction & 0x0040_0000 == 0 {
                *fpscr |= 1; // Signaling NaN.
            }
            0x7fc0_0000
        }
        253..=254 => {
            *fpscr |= 1 << 3; // Underflow to signed zero.
            sign
        }
        _ => {
            let significand = reciprocal_estimate(256 | (fraction >> 15));
            sign | ((253 - exponent) << 23) | ((significand - 256) << 15)
        }
    }
}

fn float_compare(a: u128, b: u128, count: u32, f: impl Fn(f32, f32) -> bool) -> u128 {
    build(32, count, |i| {
        let x = in32(el(a, 32, i) as u32, NEON_MODE);
        let y = in32(el(b, 32, i) as u32, NEON_MODE);
        if f(x, y) {
            u64::MAX
        } else {
            0
        }
    })
}

fn pairwise(n: u128, m: u128, bits: u32, count: u32, f: impl Fn(u64, u64) -> u64) -> u128 {
    let half = count / 2;
    build(bits, count, |i| {
        let (source, index) = if i < half { (n, i) } else { (m, i - half) };
        f(el(source, bits, 2 * index), el(source, bits, 2 * index + 1))
    })
}

fn neon_data(cpu: &mut Cpu, w: u32) -> R {
    let u = w >> 24 & 1;
    let d = (w >> 22 & 1) << 4 | (w >> 12 & 15);
    let n = (w >> 7 & 1) << 4 | (w >> 16 & 15);
    let m = (w >> 5 & 1) << 4 | (w & 15);
    let quad = w >> 6 & 1 != 0;
    if w >> 23 & 1 == 0 {
        return three_same(cpu, w, u, d, n, m, quad);
    }
    if w & 0x10 != 0 {
        if w >> 19 & 7 == 0 && w >> 7 & 1 == 0 {
            return modified_immediate(cpu, w, d, quad);
        }
        return shift_immediate(cpu, w, u, d, m, quad);
    }
    if w >> 20 & 3 != 3 {
        if w >> 6 & 1 == 0 {
            return different_lengths(cpu, w, u, d, n, m);
        }
        return scalar(cpu, w, u, d, n);
    }
    if u == 0 {
        // VEXT.
        let position = (w >> 8 & 15) * 8;
        let width = if quad { 128 } else { 64 };
        if position >= width {
            return Err(Trap::Undefined);
        }
        let low = rq(&cpu.st, n, quad);
        let high = rq(&cpu.st, m, quad);
        let result = if position == 0 { low } else { low >> position | high << (width - position) };
        wq(&mut cpu.st, d, quad, if quad { result } else { result & u64::MAX as u128 });
        return Ok(());
    }
    if w >> 11 & 1 == 0 {
        return two_misc(cpu, w, d, m, quad);
    }
    if w >> 10 & 3 == 2 {
        // VTBL and VTBX.
        let length = (w >> 8 & 3) + 1;
        let indices = cpu.st.d[m as usize];
        let previous = cpu.st.d[d as usize];
        let mut result = 0u64;
        for lane in 0..8 {
            let index = (indices >> (lane * 8)) as u32 & 0xff;
            let byte = if index < 8 * length {
                cpu.st.d[((n + index / 8) & 31) as usize] >> ((index & 7) * 8) & 0xff
            } else if w >> 6 & 1 != 0 {
                previous >> (lane * 8) & 0xff
            } else {
                0
            };
            result |= byte << (lane * 8);
        }
        cpu.st.d[d as usize] = result;
        return Ok(());
    }
    if w >> 7 & 0x1f == 0x18 {
        // VDUP from a scalar.
        let imm4 = w >> 16 & 15;
        let (bits, index) = if imm4 & 1 != 0 {
            (8, imm4 >> 1)
        } else if imm4 & 2 != 0 {
            (16, imm4 >> 2)
        } else if imm4 & 4 != 0 {
            (32, imm4 >> 3)
        } else {
            return Err(Trap::Undefined);
        };
        let value = el(cpu.st.d[m as usize] as u128, bits, index);
        let width = if quad { 128 } else { 64 };
        let result = build(bits, width / bits, |_| value);
        wq(&mut cpu.st, d, quad, result);
        return Ok(());
    }
    Err(Trap::Unimplemented)
}

fn three_same(cpu: &mut Cpu, w: u32, u: u32, d: u32, n: u32, m: u32, quad: bool) -> R {
    let a = w >> 8 & 15;
    let b = w >> 4 & 1;
    let size = w >> 20 & 3;
    let bits = 8 << size;
    let width = if quad { 128 } else { 64 };
    let count = width / bits;
    let vn = rq(&cpu.st, n, quad);
    let vm = rq(&cpu.st, m, quad);
    let vd = rq(&cpu.st, d, quad);
    let unsigned = u != 0;
    let wide = |value: u64| -> i128 {
        if unsigned {
            value as i128
        } else {
            sx(value, bits) as i128
        }
    };
    let mut saturated = false;
    let all = |condition: bool| if condition { u64::MAX } else { 0 };
    let result = match (a, b) {
        (0, 0) => build(bits, count, |i| ((wide(el(vn, bits, i)) + wide(el(vm, bits, i))) >> 1) as u64),
        (1, 0) => build(bits, count, |i| ((wide(el(vn, bits, i)) + wide(el(vm, bits, i)) + 1) >> 1) as u64),
        (2, 0) => build(bits, count, |i| ((wide(el(vn, bits, i)) - wide(el(vm, bits, i))) >> 1) as u64),
        (0, 1) | (2, 1) => build(bits, count, |i| {
            let (x, y) = (wide(el(vn, bits, i)), wide(el(vm, bits, i)));
            let value = if a == 0 { x + y } else { x - y };
            let (r, q) = if unsigned { sat_unsigned(value, bits) } else { sat_signed(value, bits) };
            saturated |= q;
            r
        }),
        (1, 1) => match (u, size) {
            (0, 0) => vn & vm,
            (0, 1) => vn & !vm,
            (0, 2) => vn | vm,
            (0, _) => vn | !vm,
            (_, 0) => vn ^ vm,
            (_, 1) => (vn & vd) | (vm & !vd),
            (_, 2) => (vn & vm) | (vd & !vm),
            _ => (vd & vm) | (vn & !vm),
        },
        (3, 0) => build(bits, count, |i| all(wide(el(vn, bits, i)) > wide(el(vm, bits, i)))),
        (3, 1) => build(bits, count, |i| all(wide(el(vn, bits, i)) >= wide(el(vm, bits, i)))),
        (4, _) | (5, _) => build(bits, count, |i| {
            let shift = el(vn, bits, i) as i8 as i32;
            let (r, q) = shift_value(wide(el(vm, bits, i)), shift, bits, unsigned, a == 5, b == 1);
            saturated |= q;
            r
        }),
        (6, 0) => build(bits, count, |i| wide(el(vn, bits, i)).max(wide(el(vm, bits, i))) as u64),
        (6, 1) => build(bits, count, |i| wide(el(vn, bits, i)).min(wide(el(vm, bits, i))) as u64),
        (7, 0) => build(bits, count, |i| (wide(el(vn, bits, i)) - wide(el(vm, bits, i))).unsigned_abs() as u64),
        (7, 1) => build(bits, count, |i| el(vd, bits, i).wrapping_add((wide(el(vn, bits, i)) - wide(el(vm, bits, i))).unsigned_abs() as u64)),
        (8, 0) => build(bits, count, |i| if unsigned { el(vn, bits, i).wrapping_sub(el(vm, bits, i)) } else { el(vn, bits, i).wrapping_add(el(vm, bits, i)) }),
        (8, 1) => build(bits, count, |i| if unsigned { all(el(vn, bits, i) == el(vm, bits, i)) } else { all(el(vn, bits, i) & el(vm, bits, i) != 0) }),
        (9, 0) => build(bits, count, |i| {
            let product = el(vn, bits, i).wrapping_mul(el(vm, bits, i));
            if unsigned {
                el(vd, bits, i).wrapping_sub(product)
            } else {
                el(vd, bits, i).wrapping_add(product)
            }
        }),
        (9, 1) => build(bits, count, |i| if unsigned { polynomial(el(vn, bits, i), el(vm, bits, i), bits) } else { el(vn, bits, i).wrapping_mul(el(vm, bits, i)) }),
        (10, _) => {
            if quad {
                return Err(Trap::Undefined);
            }
            pairwise(vn, vm, bits, count, |x, y| if b == 0 { wide(x).max(wide(y)) as u64 } else { wide(x).min(wide(y)) as u64 })
        }
        (11, 0) => build(bits, count, |i| {
            let product = 2 * sx(el(vn, bits, i), bits) as i128 * sx(el(vm, bits, i), bits) as i128;
            let rounded = if unsigned { product + (1i128 << (bits - 1)) } else { product };
            let (r, q) = sat_signed(rounded >> bits, bits);
            saturated |= q;
            r
        }),
        (11, 1) => {
            if quad || unsigned {
                return Err(Trap::Undefined);
            }
            pairwise(vn, vm, bits, count, |x, y| x.wrapping_add(y))
        }
        (13..=15, _) => {
            let lanes = width / 32;
            let low = size & 2 == 0;
            match (a, b, u, low) {
                (13, 0, 0, true) => float_lanes(vn, vm, lanes, |x, y| x + y),
                (13, 0, 0, false) => float_lanes(vn, vm, lanes, |x, y| x - y),
                (13, 0, 1, true) => {
                    if quad {
                        return Err(Trap::Undefined);
                    }
                    pairwise(vn, vm, 32, lanes, |x, y| op32(x as u32, y as u32, NEON_MODE, |p, q| p + q) as u64)
                }
                (13, 0, 1, false) => float_lanes(vn, vm, lanes, |x, y| (x - y).abs()),
                (13, 1, 0, _) => {
                    let product = float_lanes(vn, vm, lanes, |x, y| x * y);
                    if low {
                        float_lanes(vd, product, lanes, |x, y| x + y)
                    } else {
                        float_lanes(vd, product, lanes, |x, y| x - y)
                    }
                }
                (13, 1, 1, true) => float_lanes(vn, vm, lanes, |x, y| x * y),
                (14, 0, 0, true) => float_compare(vn, vm, lanes, |x, y| x == y),
                (14, 0, 1, true) => float_compare(vn, vm, lanes, |x, y| x >= y),
                (14, 0, 1, false) => float_compare(vn, vm, lanes, |x, y| x > y),
                (14, 1, 1, true) => float_compare(vn, vm, lanes, |x, y| x.abs() >= y.abs()),
                (14, 1, 1, false) => float_compare(vn, vm, lanes, |x, y| x.abs() > y.abs()),
                (15, 0, 0, _) => float_lanes(vn, vm, lanes, |x, y| float_max(x, y, !low)),
                (15, 0, 1, _) => {
                    if quad {
                        return Err(Trap::Undefined);
                    }
                    pairwise(vn, vm, 32, lanes, |x, y| out32(float_max(in32(x as u32, NEON_MODE), in32(y as u32, NEON_MODE), !low), NEON_MODE) as u64)
                }
                (15, 1, 0, true) => float_lanes(vn, vm, lanes, |x, y| if (x.is_infinite() && y == 0.0) || (y.is_infinite() && x == 0.0) { 2.0 } else { 2.0 - x * y }),
                (15, 1, 0, false) => float_lanes(vn, vm, lanes, |x, y| if (x.is_infinite() && y == 0.0) || (y.is_infinite() && x == 0.0) { 1.5 } else { (3.0 - x * y) / 2.0 }),
                _ => return Err(Trap::Unimplemented),
            }
        }
        _ => return Err(Trap::Unimplemented),
    };
    if saturated {
        cpu.st.fpscr |= QC;
    }
    wq(&mut cpu.st, d, quad, result);
    Ok(())
}

fn modified_immediate(cpu: &mut Cpu, w: u32, d: u32, quad: bool) -> R {
    let imm8 = ((w >> 24 & 1) << 7 | (w >> 16 & 7) << 4 | (w & 15)) as u64;
    let cmode = w >> 8 & 15;
    let op = w >> 5 & 1;
    let imm64 = match cmode >> 1 {
        0 => imm8 * 0x0000_0001_0000_0001,
        1 => (imm8 << 8) * 0x0000_0001_0000_0001,
        2 => (imm8 << 16) * 0x0000_0001_0000_0001,
        3 => (imm8 << 24) * 0x0000_0001_0000_0001,
        4 => imm8 * 0x0001_0001_0001_0001,
        5 => (imm8 << 8) * 0x0001_0001_0001_0001,
        6 => {
            let word = if cmode & 1 == 0 { imm8 << 8 | 0xff } else { imm8 << 16 | 0xffff };
            word * 0x0000_0001_0000_0001
        }
        _ => {
            if cmode & 1 == 0 {
                if op == 0 {
                    imm8 * 0x0101_0101_0101_0101
                } else {
                    let mut value = 0u64;
                    for bit in 0..8 {
                        if imm8 >> bit & 1 != 0 {
                            value |= 0xff << (bit * 8);
                        }
                    }
                    value
                }
            } else {
                if op != 0 {
                    return Err(Trap::Undefined);
                }
                (expand_imm32(imm8 as u32) as u64) * 0x0000_0001_0000_0001
            }
        }
    };
    let immediate = (imm64 as u128) << 64 | imm64 as u128;
    let current = rq(&cpu.st, d, quad);
    let bitwise = cmode < 12 && cmode & 1 != 0;
    let result = if bitwise {
        if op == 0 {
            current | immediate
        } else {
            current & !immediate
        }
    } else if op == 1 && cmode < 14 {
        !immediate
    } else {
        immediate
    };
    wq(&mut cpu.st, d, quad, result);
    Ok(())
}

fn shift_immediate(cpu: &mut Cpu, w: u32, u: u32, d: u32, m: u32, quad: bool) -> R {
    let imm6 = w >> 16 & 0x3f;
    let long = w >> 7 & 1 != 0;
    let a = w >> 8 & 15;
    let unsigned = u != 0;
    let (bits, base) = if long {
        (64, 0)
    } else if imm6 & 0x20 != 0 {
        (32, 32)
    } else if imm6 & 0x10 != 0 {
        (16, 16)
    } else {
        (8, 8)
    };
    let right = (if long { 64 } else { 2 * base }) as i32 - imm6 as i32;
    let left = (imm6 - base) as i32;
    let width = if quad { 128 } else { 64 };
    let mut saturated = false;
    let wide = |value: u64, bits: u32, unsigned: bool| -> i128 {
        if unsigned {
            value as i128
        } else {
            sx(value, bits) as i128
        }
    };
    match a {
        0..=7 => {
            let count = width / bits;
            let vm = rq(&cpu.st, m, quad);
            let vd = rq(&cpu.st, d, quad);
            let result = match a {
                0 | 2 => build(bits, count, |i| shift_value(wide(el(vm, bits, i), bits, unsigned), -right, bits, unsigned, a == 2, false).0),
                1 | 3 => build(bits, count, |i| el(vd, bits, i).wrapping_add(shift_value(wide(el(vm, bits, i), bits, unsigned), -right, bits, unsigned, a == 3, false).0)),
                4 if unsigned => build(bits, count, |i| {
                    let keep = if right as u32 >= bits { u64::MAX } else { !(mask(bits) >> right) };
                    let moved = if right as u32 >= bits { 0 } else { el(vm, bits, i) >> right };
                    (el(vd, bits, i) & keep) | moved
                }),
                5 if !unsigned => build(bits, count, |i| el(vm, bits, i) << left),
                5 => build(bits, count, |i| (el(vd, bits, i) & !(mask(bits) << left)) | el(vm, bits, i) << left),
                6 if unsigned => build(bits, count, |i| {
                    let (r, q) = shift_value(sx(el(vm, bits, i), bits) as i128, left, bits, true, false, true);
                    saturated |= q;
                    r
                }),
                7 => build(bits, count, |i| {
                    let (r, q) = shift_value(wide(el(vm, bits, i), bits, unsigned), left, bits, unsigned, false, true);
                    saturated |= q;
                    r
                }),
                _ => return Err(Trap::Undefined),
            };
            wq(&mut cpu.st, d, quad, result);
        }
        8 | 9 => {
            // Narrowing right shifts: a quadword source and a doubleword result.
            if long {
                return Err(Trap::Undefined);
            }
            let round = w >> 6 & 1 != 0;
            let source = rq(&cpu.st, m, true);
            let result = build(bits, 64 / bits, |i| {
                let element = el(source, 2 * bits, i);
                if a == 8 && !unsigned {
                    return shift_value(element as i128, -right, 2 * bits, true, round, false).0;
                }
                let signed_source = a == 8 || !unsigned;
                let value = wide(element, 2 * bits, !signed_source);
                let shifted = if round { (value + (1i128 << (right - 1))) >> right } else { value >> right };
                let (r, q) = if unsigned { sat_unsigned(shifted, bits) } else { sat_signed(shifted, bits) };
                saturated |= q;
                r
            });
            cpu.st.d[d as usize] = result as u64;
        }
        10 => {
            if long || w >> 6 & 1 != 0 {
                return Err(Trap::Undefined);
            }
            let source = cpu.st.d[m as usize] as u128;
            let result = build(2 * bits, 64 / bits, |i| (wide(el(source, bits, i), bits, unsigned) << left) as u64);
            wq(&mut cpu.st, d, true, result);
        }
        14 | 15 => {
            if bits != 32 {
                return Err(Trap::Undefined);
            }
            let fraction = 64 - imm6 as i32;
            let scale = (2.0f64).powi(fraction);
            let vm = rq(&cpu.st, m, quad);
            let result = build(32, width / 32, |i| {
                let raw = el(vm, 32, i) as u32;
                if a == 14 {
                    let integer = if unsigned { raw as f64 } else { raw as i32 as f64 };
                    ((integer / scale) as f32).to_bits() as u64
                } else {
                    to_int((in32(raw, NEON_MODE) as f64 * scale).trunc(), unsigned, 32)
                }
            });
            wq(&mut cpu.st, d, quad, result);
        }
        _ => return Err(Trap::Unimplemented),
    }
    if saturated {
        cpu.st.fpscr |= QC;
    }
    Ok(())
}

fn different_lengths(cpu: &mut Cpu, w: u32, u: u32, d: u32, n: u32, m: u32) -> R {
    let a = w >> 8 & 15;
    let size = w >> 20 & 3;
    let bits = 8 << size;
    let count = 64 / bits;
    let unsigned = u != 0;
    let wide = |value: u64| -> i128 {
        if unsigned {
            value as i128
        } else {
            sx(value, bits) as i128
        }
    };
    let mut saturated = false;
    match a {
        4 | 6 => {
            // Narrowing high half of a sum or difference.
            let vn = rq(&cpu.st, n, true);
            let vm = rq(&cpu.st, m, true);
            let result = build(bits, count, |i| {
                let (x, y) = (el(vn, 2 * bits, i) as i128, el(vm, 2 * bits, i) as i128);
                let value = if a == 4 { x + y } else { x - y };
                let rounded = if unsigned { value + (1i128 << (bits - 1)) } else { value };
                (rounded >> bits) as u64
            });
            cpu.st.d[d as usize] = result as u64;
            return Ok(());
        }
        1 | 3 => {
            let vn = rq(&cpu.st, n, true);
            let vm = cpu.st.d[m as usize] as u128;
            let result = build(2 * bits, count, |i| {
                let (x, y) = (el(vn, 2 * bits, i), wide(el(vm, bits, i)) as u64);
                if a == 1 {
                    x.wrapping_add(y)
                } else {
                    x.wrapping_sub(y)
                }
            });
            wq(&mut cpu.st, d, true, result);
            return Ok(());
        }
        _ => {}
    }
    let vn = cpu.st.d[n as usize] as u128;
    let vm = cpu.st.d[m as usize] as u128;
    let vd = rq(&cpu.st, d, true);
    let result = build(2 * bits, count, |i| {
        let (x, y) = (wide(el(vn, bits, i)), wide(el(vm, bits, i)));
        let acc = el(vd, 2 * bits, i);
        match a {
            0 => (x + y) as u64,
            2 => (x - y) as u64,
            5 => acc.wrapping_add((x - y).unsigned_abs() as u64),
            7 => (x - y).unsigned_abs() as u64,
            8 => acc.wrapping_add((x * y) as u64),
            10 => acc.wrapping_sub((x * y) as u64),
            12 => (x * y) as u64,
            14 => polynomial(el(vn, bits, i), el(vm, bits, i), bits),
            9 | 11 | 13 => {
                let (doubled, q) = sat_signed(2 * sx(el(vn, bits, i), bits) as i128 * sx(el(vm, bits, i), bits) as i128, 2 * bits);
                saturated |= q;
                if a == 13 {
                    doubled
                } else {
                    let product = sx(doubled, 2 * bits) as i128;
                    let total = sx(acc, 2 * bits) as i128;
                    let (r, q) = sat_signed(if a == 9 { total + product } else { total - product }, 2 * bits);
                    saturated |= q;
                    r
                }
            }
            _ => 0,
        }
    });
    if !matches!(a, 0 | 2 | 5 | 7 | 8 | 9 | 10 | 11 | 12 | 13 | 14) {
        return Err(Trap::Undefined);
    }
    if saturated {
        cpu.st.fpscr |= QC;
    }
    wq(&mut cpu.st, d, true, result);
    Ok(())
}

fn scalar(cpu: &mut Cpu, w: u32, u: u32, d: u32, n: u32) -> R {
    let a = w >> 8 & 15;
    let size = w >> 20 & 3;
    let bits = 8 << size;
    let (m, index) = match size {
        1 => (w & 7, (w >> 5 & 1) << 1 | (w >> 3 & 1)),
        2 => (w & 15, w >> 5 & 1),
        _ => return Err(Trap::Undefined),
    };
    let element = el(cpu.st.d[m as usize] as u128, bits, index);
    let mut saturated = false;
    if matches!(a, 2 | 3 | 6 | 7 | 10 | 11) {
        // Long forms: doubleword source, quadword result; `u` selects unsigned.
        let unsigned = u != 0;
        let wide = |value: u64| -> i128 {
            if unsigned {
                value as i128
            } else {
                sx(value, bits) as i128
            }
        };
        let vn = cpu.st.d[n as usize] as u128;
        let vd = rq(&cpu.st, d, true);
        let result = build(2 * bits, 64 / bits, |i| {
            let acc = el(vd, 2 * bits, i);
            let product = wide(el(vn, bits, i)) * wide(element);
            match a {
                2 => acc.wrapping_add(product as u64),
                6 => acc.wrapping_sub(product as u64),
                10 => product as u64,
                _ => {
                    let (doubled, q) = sat_signed(2 * sx(el(vn, bits, i), bits) as i128 * sx(element, bits) as i128, 2 * bits);
                    saturated |= q;
                    if a == 11 {
                        doubled
                    } else {
                        let total = sx(acc, 2 * bits) as i128;
                        let value = sx(doubled, 2 * bits) as i128;
                        let (r, q) = sat_signed(if a == 3 { total + value } else { total - value }, 2 * bits);
                        saturated |= q;
                        r
                    }
                }
            }
        });
        wq(&mut cpu.st, d, true, result);
    } else {
        // Same-length forms: bit 24 selects the quadword variant.
        let quad = u != 0;
        let width = if quad { 128 } else { 64 };
        let count = width / bits;
        let vn = rq(&cpu.st, n, quad);
        let vd = rq(&cpu.st, d, quad);
        let float = a & 1 != 0 && a < 12;
        if float && bits != 32 {
            return Err(Trap::Undefined);
        }
        let result = build(bits, count, |i| {
            let x = el(vn, bits, i);
            let acc = el(vd, bits, i);
            match a {
                0 => acc.wrapping_add(x.wrapping_mul(element)),
                4 => acc.wrapping_sub(x.wrapping_mul(element)),
                8 => x.wrapping_mul(element),
                1 | 5 => {
                    let product = op32(x as u32, element as u32, NEON_MODE, |p, q| p * q);
                    op32(acc as u32, product, NEON_MODE, |p, q| if a == 1 { p + q } else { p - q }) as u64
                }
                9 => op32(x as u32, element as u32, NEON_MODE, |p, q| p * q) as u64,
                _ => {
                    let product = 2 * sx(x, bits) as i128 * sx(element, bits) as i128;
                    let rounded = if a == 13 { product + (1i128 << (bits - 1)) } else { product };
                    let (r, q) = sat_signed(rounded >> bits, bits);
                    saturated |= q;
                    r
                }
            }
        });
        if !matches!(a, 0 | 1 | 4 | 5 | 8 | 9 | 12 | 13) {
            return Err(Trap::Undefined);
        }
        wq(&mut cpu.st, d, quad, result);
    }
    if saturated {
        cpu.st.fpscr |= QC;
    }
    Ok(())
}

fn two_misc(cpu: &mut Cpu, w: u32, d: u32, m: u32, quad: bool) -> R {
    let size = w >> 18 & 3;
    let a = w >> 16 & 3;
    let b = w >> 7 & 15;
    let bits = 8 << size;
    let width = if quad { 128 } else { 64 };
    let count = width / bits;
    let vm = rq(&cpu.st, m, quad);
    let vd = rq(&cpu.st, d, quad);
    let all = |condition: bool| if condition { u64::MAX } else { 0 };
    let mut saturated = false;
    let result = match (a, b) {
        (0, 0..=2) => {
            // VREV64, VREV32 and VREV16 reverse elements inside each container.
            let container = 64 >> b;
            if bits >= container {
                return Err(Trap::Undefined);
            }
            let per = container / bits;
            build(bits, count, |i| el(vm, bits, (i / per) * per + (per - 1 - i % per)))
        }
        (0, 4 | 5) | (0, 12 | 13) => {
            let unsigned = b & 1 != 0;
            build(2 * bits, count / 2, |i| {
                let (x, y) = (el(vm, bits, 2 * i), el(vm, bits, 2 * i + 1));
                let sum = if unsigned { x + y } else { (sx(x, bits) + sx(y, bits)) as u64 };
                if b >= 12 {
                    el(vd, 2 * bits, i).wrapping_add(sum)
                } else {
                    sum
                }
            })
        }
        (0, 8) => build(bits, count, |i| {
            let value = sx(el(vm, bits, i), bits);
            let magnitude = if value < 0 { !value } else { value };
            ((magnitude as u64) << (64 - bits)).leading_zeros().min(bits) as u64 - 1
        }),
        (0, 9) => build(bits, count, |i| (el(vm, bits, i) << (64 - bits)).leading_zeros().min(bits) as u64),
        (0, 10) => build(8, width / 8, |i| el(vm, 8, i).count_ones() as u64),
        (0, 11) => !vm,
        (0, 14 | 15) => build(bits, count, |i| {
            let value = sx(el(vm, bits, i), bits) as i128;
            let (r, q) = sat_signed(if b == 14 { value.abs() } else { -value }, bits);
            saturated |= q;
            r
        }),
        (1, _) => {
            let float = b & 8 != 0;
            if float && bits != 32 {
                return Err(Trap::Undefined);
            }
            build(bits, count, |i| {
                let raw = el(vm, bits, i);
                if float {
                    let value = in32(raw as u32, NEON_MODE);
                    match b & 7 {
                        0 => all(value > 0.0),
                        1 => all(value >= 0.0),
                        2 => all(value == 0.0),
                        3 => all(value <= 0.0),
                        4 => all(value < 0.0),
                        6 => raw & 0x7fff_ffff,
                        _ => raw ^ 0x8000_0000,
                    }
                } else {
                    let value = sx(raw, bits);
                    match b & 7 {
                        0 => all(value > 0),
                        1 => all(value >= 0),
                        2 => all(value == 0),
                        3 => all(value <= 0),
                        4 => all(value < 0),
                        6 => value.wrapping_abs() as u64,
                        _ => value.wrapping_neg() as u64,
                    }
                }
            })
        }
        (2, 0) => {
            wq(&mut cpu.st, m, quad, vd);
            vm
        }
        (2, 1) => {
            // VTRN.
            let first = build(bits, count, |i| if i & 1 == 0 { el(vd, bits, i) } else { el(vm, bits, i - 1) });
            let second = build(bits, count, |i| if i & 1 == 0 { el(vd, bits, i + 1) } else { el(vm, bits, i) });
            wq(&mut cpu.st, m, quad, second);
            first
        }
        (2, 2) | (2, 3) => {
            // VUZP and VZIP treat the pair as one double-length vector, d low.
            let pick = |index: u32| if index < count { el(vd, bits, index) } else { el(vm, bits, index - count) };
            let (first, second) = if b == 2 {
                (build(bits, count, |i| pick(2 * i)), build(bits, count, |i| pick(2 * i + 1)))
            } else {
                let half = count / 2;
                (
                    build(bits, count, |i| if i & 1 == 0 { el(vd, bits, i / 2) } else { el(vm, bits, i / 2) }),
                    build(bits, count, |i| if i & 1 == 0 { el(vd, bits, half + i / 2) } else { el(vm, bits, half + i / 2) }),
                )
            };
            wq(&mut cpu.st, m, quad, second);
            first
        }
        (2, 4) | (2, 5) => {
            // VMOVN, VQMOVUN and VQMOVN narrow a quadword into a doubleword.
            let source = rq(&cpu.st, m, true);
            let kind = w >> 6 & 3;
            let narrowed = build(bits, 64 / bits, |i| {
                let raw = el(source, 2 * bits, i);
                match (b, kind) {
                    (4, 0) => raw,
                    (4, _) => {
                        let (r, q) = sat_unsigned(sx(raw, 2 * bits) as i128, bits);
                        saturated |= q;
                        r
                    }
                    (_, 2) => {
                        let (r, q) = sat_signed(sx(raw, 2 * bits) as i128, bits);
                        saturated |= q;
                        r
                    }
                    _ => {
                        let (r, q) = sat_unsigned(raw as i128, bits);
                        saturated |= q;
                        r
                    }
                }
            });
            if saturated {
                cpu.st.fpscr |= QC;
            }
            cpu.st.d[d as usize] = narrowed as u64;
            return Ok(());
        }
        (2, 6) if w >> 6 & 1 == 0 => {
            // VSHLL by the element size.
            let source = cpu.st.d[m as usize] as u128;
            let widened = build(2 * bits, 64 / bits, |i| el(source, bits, i) << bits);
            wq(&mut cpu.st, d, true, widened);
            return Ok(());
        }
        (3, 8 | 10) => {
            if bits != 32 || quad && (d | m) & 1 != 0 {
                return Err(Trap::Undefined);
            }
            build(32, count, |i| {
                let raw = el(vm, 32, i) as u32;
                let estimate = if b == 10 {
                    reciprocal_estimate_f32(raw, &mut cpu.st.fpscr)
                } else if raw < 0x8000_0000 {
                    u32::MAX
                } else {
                    reciprocal_estimate(raw >> 23) << 23
                };
                u64::from(estimate)
            })
        }
        (3, 12..=15) => {
            if bits != 32 {
                return Err(Trap::Undefined);
            }
            build(32, count, |i| {
                let raw = el(vm, 32, i) as u32;
                match w >> 7 & 3 {
                    0 => (raw as i32 as f32).to_bits() as u64,
                    1 => (raw as f32).to_bits() as u64,
                    2 => to_int((in32(raw, NEON_MODE) as f64).trunc(), false, 32),
                    _ => to_int((in32(raw, NEON_MODE) as f64).trunc(), true, 32),
                }
            })
        }
        _ => return Err(Trap::Unimplemented),
    };
    if saturated {
        cpu.st.fpscr |= QC;
    }
    wq(&mut cpu.st, d, quad, result);
    Ok(())
}

fn neon_memory(cpu: &mut Cpu, w: u32) -> R {
    let load = w >> 21 & 1 != 0;
    let rn = (w >> 16 & 15) as u8;
    let rm = (w & 15) as u8;
    let d = (w >> 22 & 1) << 4 | (w >> 12 & 15);
    let base = cpu.reg(rn);
    let mut address = base;
    if w >> 23 & 1 == 0 {
        // Multiple structures: `planes` registers per structure, `groups` structures in sequence.
        let size = w >> 6 & 3;
        let (planes, groups, step) = match w >> 8 & 15 {
            7 => (1, 1, 1),
            10 => (1, 2, 1),
            6 => (1, 3, 1),
            2 => (1, 4, 1),
            8 => (2, 1, 1),
            9 => (2, 1, 2),
            3 => (2, 2, 2),
            4 => (3, 1, 1),
            5 => (3, 1, 2),
            0 => (4, 1, 1),
            1 => (4, 1, 2),
            _ => return Err(Trap::Undefined),
        };
        let bits = 8 << size;
        let bytes = bits / 8;
        let elements = 64 / bits;
        for group in 0..groups {
            for element in 0..elements {
                for plane in 0..planes {
                    let register = ((d + group + plane * step) & 31) as usize;
                    let shift = element * bits;
                    if load {
                        let value = match bytes {
                            1 => cpu.mem.read8(address)? as u64,
                            2 => cpu.mem.read16(address)? as u64,
                            4 => cpu.mem.read32(address)? as u64,
                            _ => cpu.mem.read64(address)?,
                        };
                        let slot = &mut cpu.st.d[register];
                        *slot = (*slot & !(mask(bits) << shift)) | value << shift;
                    } else {
                        let value = cpu.st.d[register] >> shift & mask(bits);
                        match bytes {
                            1 => cpu.mem.write8(address, value as u8)?,
                            2 => cpu.mem.write16(address, value as u16)?,
                            4 => cpu.mem.write32(address, value as u32)?,
                            _ => cpu.mem.write64(address, value)?,
                        }
                    }
                    address = address.wrapping_add(bytes);
                }
            }
        }
    } else {
        let size = w >> 10 & 3;
        let planes = (w >> 8 & 3) + 1;
        if size == 3 {
            // Load one structure and replicate it to all lanes.
            if !load {
                return Err(Trap::Undefined);
            }
            let size = w >> 6 & 3;
            // VLD4's size=11, a=1 encoding is four 32-bit elements with
            // 128-bit alignment, not 64-bit elements.
            if size == 3 && (planes != 4 || w & 0x10 == 0) {
                return Err(Trap::Undefined);
            }
            let bits = if size == 3 { 32 } else { 8 << size };
            let t = w >> 5 & 1;
            let (step, copies) = if planes == 1 { (1, t + 1) } else { (t + 1, 1) };
            for plane in 0..planes {
                let value = match bits {
                    8 => cpu.mem.read8(address)? as u64,
                    16 => cpu.mem.read16(address)? as u64,
                    _ => cpu.mem.read32(address)? as u64,
                };
                address = address.wrapping_add(bits / 8);
                let replicated = build(bits, 64 / bits, |_| value) as u64;
                for copy in 0..copies {
                    cpu.st.d[((d + plane * step + copy) & 31) as usize] = replicated;
                }
            }
        } else {
            let bits = 8 << size;
            let index_align = w >> 4 & 15;
            let (index, step) = match size {
                0 => (index_align >> 1, 1),
                1 => (index_align >> 2, if index_align & 2 != 0 { 2 } else { 1 }),
                _ => (index_align >> 3, if index_align & 4 != 0 { 2 } else { 1 }),
            };
            let shift = index * bits;
            for plane in 0..planes {
                let register = ((d + plane * step) & 31) as usize;
                if load {
                    let value = match bits {
                        8 => cpu.mem.read8(address)? as u64,
                        16 => cpu.mem.read16(address)? as u64,
                        _ => cpu.mem.read32(address)? as u64,
                    };
                    let slot = &mut cpu.st.d[register];
                    *slot = (*slot & !(mask(bits) << shift)) | value << shift;
                } else {
                    let value = cpu.st.d[register] >> shift & mask(bits);
                    match bits {
                        8 => cpu.mem.write8(address, value as u8)?,
                        16 => cpu.mem.write16(address, value as u16)?,
                        _ => cpu.mem.write32(address, value as u32)?,
                    }
                }
                address = address.wrapping_add(bits / 8);
            }
        }
    }
    if rm != 15 {
        let advance = if rm == 13 { address.wrapping_sub(base) } else { cpu.reg(rm) };
        cpu.st.r[rn as usize] = base.wrapping_add(advance);
    }
    Ok(())
}
