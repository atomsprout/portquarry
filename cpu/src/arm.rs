//! ARM (A32) decoder.

use crate::inst::*;

fn undefined() -> Inst {
    Inst::new(Op::Undefined, 4)
}

fn simple(op: Op, rd: u32, rn: u32, rm: u32) -> Inst {
    let mut i = Inst::new(op, 4);
    i.rd = rd as u8;
    i.rn = rn as u8;
    i.rm = rm as u8;
    i
}

fn decode_unconditional(w: u32) -> Inst {
    if w & 0xfe00_0000 == 0xf200_0000 || w & 0xff10_0000 == 0xf400_0000 {
        let mut i = Inst::new(Op::Simd, 4);
        i.imm = w;
        return i;
    }
    if w & 0xfe00_0000 == 0xfa00_0000 {
        let mut i = Inst::new(Op::BlxImm, 4);
        i.imm = sign_extend((w & 0x00ff_ffff) << 2, 26) | ((w >> 23) & 2);
        return i;
    }
    if w & 0xfff0_00f0 == 0xf570_0010 {
        return Inst::new(Op::Clrex, 4);
    }
    match w >> 24 {
        // Preloads, barriers and processor state changes are no-ops for user code.
        0xf1 | 0xf4 | 0xf5 | 0xf6 | 0xf7 => Inst::new(Op::Nop, 4),
        _ => undefined(),
    }
}

pub fn decode(w: u32) -> Inst {
    let cond = w >> 28;
    if cond == 15 {
        return decode_unconditional(w);
    }
    let mut i = decode_conditional(w);
    i.cond = cond as u8;
    i
}

fn dp_shift_operand(mut i: Inst, w: u32) -> Inst {
    i.rm = (w & 15) as u8;
    if w & 0x10 == 0 {
        let (kind, amount) = decode_imm_shift((w >> 5) & 3, (w >> 7) & 31);
        i.k = K_SHIFT_IMM;
        i.rs = kind;
        i.b = amount;
    } else {
        i.k = K_SHIFT_REG;
        i.b = ((w >> 5) & 3) as u8;
        i.rs = ((w >> 8) & 15) as u8;
    }
    i
}

fn dp(w: u32) -> Inst {
    let mut i = Inst::new(Op::Dp, 4);
    i.a = ((w >> 21) & 15) as u8;
    i.s = ((w >> 20) & 1) as u8;
    i.rn = ((w >> 16) & 15) as u8;
    i.rd = ((w >> 12) & 15) as u8;
    i
}

fn decode_conditional(w: u32) -> Inst {
    let rn = (w >> 16) & 15;
    let rd = (w >> 12) & 15;
    let rs = (w >> 8) & 15;
    let rm = w & 15;
    let p = w & (1 << 24) != 0;
    let u = w & (1 << 23) != 0;
    let wb = w & (1 << 21) != 0;
    let load = w & (1 << 20) != 0;
    let addressing = |p: bool, u: bool, wb: bool| -> u8 {
        (if p { F_INDEX } else { 0 }) | (if u { F_ADD } else { 0 }) | (if !p || wb { F_WBACK } else { 0 })
    };
    match (w >> 25) & 7 {
        0 => {
            if w & 0x90 == 0x90 {
                if w & 0x60 == 0 {
                    if w & 0x0fb0_0ff0 == 0x0100_0090 {
                        if rn == 15 || rd == 15 || rm == 15 || rn == rd || rn == rm {
                            return undefined();
                        }
                        let mut i = simple(Op::Swp, rd, rn, rm);
                        i.a = if w & (1 << 22) != 0 { LS_BYTE } else { LS_WORD };
                        return i;
                    }
                    if !p {
                        // Multiplies. `rn` (bits 19:16) is the destination or the high word.
                        let mut i = simple(Op::Mul, rn, rm, rs);
                        i.s = ((w >> 20) & 1) as u8;
                        i.rs = rd as u8;
                        match (w >> 21) & 7 {
                            0 => i.op = Op::Mul,
                            1 => i.op = Op::Mla,
                            2 if !load => i.op = Op::Umaal,
                            3 if !load => i.op = Op::Mls,
                            4 => i.op = Op::Umull,
                            5 => i.op = Op::Umlal,
                            6 => i.op = Op::Smull,
                            7 => i.op = Op::Smlal,
                            _ => return undefined(),
                        }
                        if matches!(i.op, Op::Umaal | Op::Mls) {
                            i.s = 0;
                        }
                        return i;
                    }
                    // Synchronization primitives.
                    let kind = match (w >> 21) & 7 {
                        4 => LS_WORD,
                        5 => LS_DUAL,
                        6 => LS_BYTE,
                        7 => LS_HALF,
                        _ => return undefined(),
                    };
                    let mut i = Inst::new(if load { Op::Ldrex } else { Op::Strex }, 4);
                    i.rn = rn as u8;
                    i.a = kind;
                    if load {
                        i.rd = rd as u8;
                        i.rs = (rd + 1) as u8;
                    } else {
                        i.rd = rd as u8;
                        i.rm = rm as u8;
                        i.rs = (rm + 1) as u8;
                    }
                    return i;
                }
                // Halfword, signed and dual loads and stores.
                let immediate = w & (1 << 22) != 0;
                let (op, kind) = match ((w >> 5) & 3, load) {
                    (1, false) => (Op::Store, LS_HALF),
                    (1, true) => (Op::Load, LS_HALF),
                    (2, false) => (Op::Ldrd, LS_DUAL),
                    (2, true) => (Op::Load, LS_SBYTE),
                    (3, false) => (Op::Strd, LS_DUAL),
                    _ => (Op::Load, LS_SHALF),
                };
                let mut i = Inst::new(op, 4);
                i.a = kind;
                i.rd = rd as u8;
                i.rs = (rd + 1) as u8;
                i.rn = rn as u8;
                i.f = addressing(p, u, wb);
                if immediate {
                    i.imm = ((w >> 4) & 0xf0) | (w & 15);
                } else {
                    i.f |= F_REG;
                    i.rm = rm as u8;
                    if matches!(op, Op::Ldrd | Op::Strd) {
                        // The dual forms keep the second register in `rs`; no shift applies.
                        i.b = 0;
                    } else {
                        i.rs = SH_LSL;
                        i.b = 0;
                    }
                }
                return i;
            }
            if w & 0x0190_0000 == 0x0100_0000 {
                let op = (w >> 21) & 3;
                if w & 0x80 == 0 {
                    return match (w >> 4) & 7 {
                        0 => {
                            if op & 1 == 0 {
                                let mut i = Inst::new(Op::Mrs, 4);
                                i.rd = rd as u8;
                                i
                            } else {
                                let mut i = Inst::new(Op::Msr, 4);
                                i.rn = rm as u8;
                                i.a = ((w >> 18) & 3) as u8;
                                i
                            }
                        }
                        1 if op == 1 => simple(Op::Bx, 0, 0, rm),
                        1 if op == 3 => simple(Op::Clz, rd, 0, rm),
                        2 if op == 1 => simple(Op::Bx, 0, 0, rm),
                        3 if op == 1 => simple(Op::BlxReg, 0, 0, rm),
                        5 => {
                            let mut i = simple(Op::Qadd, rd, rn, rm);
                            i.a = op as u8;
                            i
                        }
                        7 if op == 1 => Inst::new(Op::Bkpt, 4),
                        _ => undefined(),
                    };
                }
                // Halfword multiplies: rd is bits 19:16, ra bits 15:12, rm bits 11:8, rn bits 3:0.
                let x = ((w >> 5) & 1) as u8;
                let y = ((w >> 6) & 1) as u8;
                let mut i = simple(Op::Smulxy, rn, rm, rs);
                i.rs = rd as u8;
                match op {
                    0 => {
                        i.op = Op::Smlaxy;
                        i.a = x | (y << 1);
                    }
                    1 => {
                        i.op = if x != 0 { Op::Smulwy } else { Op::Smlawy };
                        i.a = y << 1;
                    }
                    2 => {
                        // SMLALxy: high word in bits 19:16, low word in bits 15:12.
                        i.op = Op::Smlalxy;
                        i.a = x | (y << 1);
                    }
                    _ => {
                        i.op = Op::Smulxy;
                        i.a = x | (y << 1);
                    }
                }
                return i;
            }
            dp_shift_operand(dp(w), w)
        }
        1 => {
            if w & 0x0190_0000 == 0x0100_0000 {
                return match (w >> 21) & 3 {
                    0 | 2 => {
                        let mut i = Inst::new(if w & (1 << 22) != 0 { Op::Movt } else { Op::Movw }, 4);
                        i.rd = rd as u8;
                        i.imm = (rn << 12) | (w & 0xfff);
                        i
                    }
                    _ => {
                        // MSR with an immediate operand.
                        let mut i = Inst::new(Op::Msr, 4);
                        i.rn = 0xff;
                        i.a = ((w >> 18) & 3) as u8;
                        i.imm = (w & 0xff).rotate_right(((w >> 8) & 15) * 2);
                        i
                    }
                };
            }
            let mut i = dp(w);
            let rotation = ((w >> 8) & 15) * 2;
            i.k = K_IMM;
            i.imm = (w & 0xff).rotate_right(rotation);
            i.b = if rotation == 0 {
                0
            } else if i.imm >> 31 != 0 {
                2
            } else {
                1
            };
            i
        }
        2 | 3 => {
            if (w >> 25) & 7 == 3 && w & 0x10 != 0 {
                return decode_media(w);
            }
            let mut i = Inst::new(if load { Op::Load } else { Op::Store }, 4);
            i.a = if w & (1 << 22) != 0 { LS_BYTE } else { LS_WORD };
            i.rd = rd as u8;
            i.rn = rn as u8;
            i.f = addressing(p, u, wb);
            if (w >> 25) & 7 == 2 {
                i.imm = w & 0xfff;
            } else {
                let (kind, amount) = decode_imm_shift((w >> 5) & 3, (w >> 7) & 31);
                i.f |= F_REG;
                i.rm = rm as u8;
                i.rs = kind;
                i.b = amount;
            }
            i
        }
        4 => {
            let mut i = Inst::new(if load { Op::Ldm } else { Op::Stm }, 4);
            i.rn = rn as u8;
            i.imm = w & 0xffff;
            i.a = (u as u8) | ((p as u8) << 1);
            i.f = if wb { F_WBACK } else { 0 };
            if w & (1 << 22) != 0 {
                return undefined();
            }
            i
        }
        5 => {
            let mut i = Inst::new(if p { Op::Bl } else { Op::B }, 4);
            i.imm = sign_extend((w & 0x00ff_ffff) << 2, 26);
            i
        }
        6 => {
            let coprocessor = (w >> 8) & 15;
            if coprocessor == 10 || coprocessor == 11 {
                let mut i = Inst::new(Op::Simd, 4);
                i.imm = (w & 0x0fff_ffff) | 0xe000_0000;
                return i;
            }
            undefined()
        }
        _ => {
            if p {
                let mut i = Inst::new(Op::Svc, 4);
                i.imm = w & 0x00ff_ffff;
                return i;
            }
            let coprocessor = (w >> 8) & 15;
            if coprocessor == 10 || coprocessor == 11 {
                let mut i = Inst::new(Op::Simd, 4);
                i.imm = (w & 0x0fff_ffff) | 0xe000_0000;
                return i;
            }
            if w & 0x10 != 0 {
                let mut i = Inst::new(if load { Op::Mrc } else { Op::Mcr }, 4);
                i.rd = rd as u8;
                i.rn = rn as u8;
                i.rm = rm as u8;
                i.a = ((w >> 21) & 7) as u8;
                i.b = ((w >> 5) & 7) as u8;
                i.rs = coprocessor as u8;
                return i;
            }
            undefined()
        }
    }
}

fn decode_media(w: u32) -> Inst {
    let rn = (w >> 16) & 15;
    let rd = (w >> 12) & 15;
    let rm = w & 15;
    let op1 = (w >> 20) & 31;
    let op2 = (w >> 5) & 7;
    let imm5 = (w >> 7) & 31;
    match op1 {
        1..=3 | 5..=7 => {
            let operation = match op2 {
                0 => 0,
                1 => 1,
                2 => 2,
                3 => 3,
                4 => 4,
                7 => 7,
                _ => return undefined(),
            };
            let mut i = simple(Op::Parallel, rd, rn, rm);
            i.a = operation;
            i.b = (op1 & 3) as u8 | ((op1 >> 2) as u8) << 2;
            i
        }
        8 | 10 | 11 | 12 | 14 | 15 => {
            if op2 & 1 == 0 {
                if op1 == 8 {
                    let tb = (w >> 6) & 1;
                    let mut i = simple(Op::Pkh, rd, rn, rm);
                    i.a = tb as u8;
                    let (kind, amount) = decode_imm_shift(tb << 1, imm5);
                    i.rs = kind;
                    i.b = amount;
                    return i;
                }
                if op1 == 12 {
                    return undefined();
                }
                // SSAT and USAT; the saturation width overlaps bit 20.
                let unsigned = op1 & 4 != 0;
                let mut i = simple(if unsigned { Op::Usat } else { Op::Ssat }, rd, rm, 0);
                i.imm = (w >> 16) & 31;
                let (kind, amount) = decode_imm_shift(((w >> 6) & 1) << 1, imm5);
                i.rs = kind;
                i.b = amount;
                return i;
            }
            match (op1, op2) {
                (10, 1) | (14, 1) => {
                    let mut i = simple(if op1 == 14 { Op::Usat16 } else { Op::Ssat16 }, rd, rm, 0);
                    i.imm = (w >> 16) & 15;
                    i
                }
                (8, 5) => simple(Op::Sel, rd, rn, rm),
                (11, 1) => simple(Op::Rev, rd, 0, rm),
                (11, 5) => simple(Op::Rev16, rd, 0, rm),
                (15, 1) => simple(Op::Rbit, rd, 0, rm),
                (15, 5) => simple(Op::Revsh, rd, 0, rm),
                (_, 3) => {
                    let kind = match op1 {
                        8 => EXT_SXTB16,
                        10 => EXT_SXTB,
                        11 => EXT_SXTH,
                        12 => EXT_UXTB16,
                        14 => EXT_UXTB,
                        _ => EXT_UXTH,
                    };
                    let mut i = simple(Op::Extend, rd, rn, rm);
                    i.a = kind;
                    i.b = (((w >> 10) & 3) * 8) as u8;
                    i
                }
                _ => undefined(),
            }
        }
        16 | 20 | 21 => {
            // Signed multiplies: rd is bits 19:16, ra bits 15:12, rm bits 11:8, rn bits 3:0.
            let ra = rd;
            let rd = rn;
            let rn = rm;
            let rm = (w >> 8) & 15;
            let mut i = simple(Op::Smuad, rd, rn, rm);
            i.rs = ra as u8;
            match (op1, op2) {
                (16, 0 | 1) => {
                    i.op = if ra == 15 { Op::Smuad } else { Op::Smlad };
                    i.a = (op2 & 1) as u8;
                }
                (16, 2 | 3) => {
                    i.op = if ra == 15 { Op::Smuad } else { Op::Smlad };
                    i.a = (op2 & 1) as u8 | 2;
                }
                (20, 0..=3) => {
                    i.op = Op::Smlald;
                    i.a = (op2 & 1) as u8 | if op2 >= 2 { 2 } else { 0 };
                }
                (21, 0 | 1) => {
                    i.op = if ra == 15 { Op::Smmul } else { Op::Smmla };
                    i.a = (op2 & 1) as u8;
                }
                (21, 6 | 7) => {
                    i.op = Op::Smmla;
                    i.a = (op2 & 1) as u8 | 2;
                }
                _ => return undefined(),
            }
            i
        }
        24 if op2 == 0 => {
            let ra = rd;
            let mut i = simple(if ra == 15 { Op::Usad8 } else { Op::Usada8 }, rn, rm, (w >> 8) & 15);
            i.rs = ra as u8;
            i
        }
        26 | 27 | 30 | 31 if op2 & 3 == 2 => {
            let mut i = simple(if op1 >= 30 { Op::Ubfx } else { Op::Sbfx }, rd, rm, 0);
            i.a = imm5 as u8;
            i.b = (((w >> 16) & 31) + 1) as u8;
            i
        }
        28 | 29 if op2 & 3 == 0 => {
            let msb = (w >> 16) & 31;
            if msb < imm5 {
                return undefined();
            }
            let mut i = simple(if rm == 15 { Op::Bfc } else { Op::Bfi }, rd, rm, 0);
            i.a = imm5 as u8;
            i.b = (msb - imm5 + 1) as u8;
            i
        }
        _ => undefined(),
    }
}
