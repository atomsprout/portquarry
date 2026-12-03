//! Decoded instruction form shared by the ARM and Thumb decoders.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Op {
    Undefined,
    Nop,
    /// Data processing. `a` is the opcode (see `DP_*`), operand two is described by `k`.
    Dp,
    Adr,
    Movw,
    Movt,
    Mul,
    Mla,
    Mls,
    Umull,
    Umlal,
    Smull,
    Smlal,
    Umaal,
    /// Signed 16x16 multiplies; `a` bit 0 selects the top half of rn, bit 1 the top half of rm.
    Smulxy,
    Smlaxy,
    Smulwy,
    Smlawy,
    Smlalxy,
    /// Dual 16-bit multiplies; `a` bit 0 swaps the halves of rm, bit 1 subtracts.
    Smuad,
    Smlad,
    Smlald,
    /// Most significant word multiplies; `a` bit 0 rounds, bit 1 subtracts.
    Smmul,
    Smmla,
    Usad8,
    Usada8,
    Clz,
    Rbit,
    Rev,
    Rev16,
    Revsh,
    /// Extensions; `a` selects the kind (see `EXT_*`), `b` the rotation, rn == 15 means no addend.
    Extend,
    Bfc,
    Bfi,
    Sbfx,
    Ubfx,
    Pkh,
    Ssat,
    Usat,
    Ssat16,
    Usat16,
    /// Parallel add and subtract; `a` is the operation, `b` the prefix.
    Parallel,
    Sel,
    /// Saturating add and subtract; `a` bit 0 subtracts, bit 1 doubles.
    Qadd,
    /// Loads and stores; `a` is the access kind (see `LS_*`).
    Load,
    Store,
    Ldrd,
    Strd,
    /// Load and store multiple; `a` bit 0 selects increment, bit 1 "before".
    Ldm,
    Stm,
    Swp,
    Ldrex,
    Strex,
    Clrex,
    B,
    Bl,
    BlxImm,
    Bx,
    BlxReg,
    Cbz,
    Tb,
    It,
    Svc,
    Bkpt,
    Mrs,
    Msr,
    Mrc,
    Mcr,
    /// VFP and Advanced SIMD; `imm` carries the instruction in its ARM encoding.
    Simd,
    /// A decoded Advanced SIMD single-precision arithmetic instruction.
    NeonFloat,
    /// A decoded Advanced SIMD vector logical instruction.
    NeonLogic,
    /// A VFP load or store with an immediate displacement, without writeback.
    VfpMemory,
    /// Decoded VFP scalar arithmetic and comparisons.
    VfpBinary,
    VfpCompare,
    /// VMRS APSR_nzcv, FPSCR.
    VfpFlags,
    // The commonest forms of `Dp`, `Load` and `Store`, picked out when an instruction enters the
    // decode cache. None of them involves the PC, a shift, write-back or (except the compares) flags.
    MovReg,
    MovImm,
    AddReg,
    AddImm,
    SubImm,
    /// The same three with flags, set as `Inst::s` says.
    MovImmFlags,
    AddImmFlags,
    SubImmFlags,
    CmpReg,
    CmpImm,
    LoadWord,
    StoreWord,
}

pub const DP_AND: u8 = 0;
pub const DP_EOR: u8 = 1;
pub const DP_SUB: u8 = 2;
pub const DP_RSB: u8 = 3;
pub const DP_ADD: u8 = 4;
pub const DP_ADC: u8 = 5;
pub const DP_SBC: u8 = 6;
pub const DP_RSC: u8 = 7;
pub const DP_TST: u8 = 8;
pub const DP_TEQ: u8 = 9;
pub const DP_CMP: u8 = 10;
pub const DP_CMN: u8 = 11;
pub const DP_ORR: u8 = 12;
pub const DP_MOV: u8 = 13;
pub const DP_BIC: u8 = 14;
pub const DP_MVN: u8 = 15;
pub const DP_ORN: u8 = 16;

/// Operand kinds for `Inst::k`.
pub const K_IMM: u8 = 0;
pub const K_SHIFT_IMM: u8 = 1;
pub const K_SHIFT_REG: u8 = 2;

pub const SH_LSL: u8 = 0;
pub const SH_LSR: u8 = 1;
pub const SH_ASR: u8 = 2;
pub const SH_ROR: u8 = 3;
pub const SH_RRX: u8 = 4;

pub const LS_WORD: u8 = 0;
pub const LS_BYTE: u8 = 1;
pub const LS_HALF: u8 = 2;
pub const LS_SBYTE: u8 = 3;
pub const LS_SHALF: u8 = 4;
pub const LS_DUAL: u8 = 5;

pub const EXT_SXTH: u8 = 0;
pub const EXT_UXTH: u8 = 1;
pub const EXT_SXTB16: u8 = 2;
pub const EXT_UXTB16: u8 = 3;
pub const EXT_SXTB: u8 = 4;
pub const EXT_UXTB: u8 = 5;

/// Addressing flags in `Inst::f`.
pub const F_INDEX: u8 = 1; // P
pub const F_ADD: u8 = 2; // U
pub const F_WBACK: u8 = 4; // W
/// The offset is a (shifted) register instead of `imm`.
pub const F_REG: u8 = 8;
/// The base register is the word-aligned PC.
pub const F_ALIGN_PC: u8 = 16;

/// `Inst::s` values.
pub const S_NO: u8 = 0;
pub const S_YES: u8 = 1;
/// Sets flags unless the instruction is inside an IT block.
pub const S_OUTSIDE_IT: u8 = 2;

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Inst {
    pub op: Op,
    pub cond: u8,
    pub len: u8,
    pub s: u8,
    pub rd: u8,
    pub rn: u8,
    pub rm: u8,
    pub rs: u8,
    pub a: u8,
    pub b: u8,
    pub k: u8,
    pub f: u8,
    pub imm: u32,
}

impl Inst {
    pub const fn new(op: Op, len: u8) -> Inst {
        Inst { op, cond: 14, len, s: 0, rd: 0, rn: 0, rm: 0, rs: 0, a: 0, b: 0, k: 0, f: 0, imm: 0 }
    }
}

/// Decodes a five-bit immediate shift as `(type, amount)`.
pub fn decode_imm_shift(kind: u32, imm5: u32) -> (u8, u8) {
    match kind {
        0 => (SH_LSL, imm5 as u8),
        1 => (SH_LSR, if imm5 == 0 { 32 } else { imm5 as u8 }),
        2 => (SH_ASR, if imm5 == 0 { 32 } else { imm5 as u8 }),
        _ => {
            if imm5 == 0 {
                (SH_RRX, 1)
            } else {
                (SH_ROR, imm5 as u8)
            }
        }
    }
}

pub fn sign_extend(value: u32, bits: u32) -> u32 {
    let shift = 32 - bits;
    (((value << shift) as i32) >> shift) as u32
}
