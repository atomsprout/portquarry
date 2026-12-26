use crate::cpu::{Cpu, Stop};
use crate::mem::{ACCESS_FETCH, ACCESS_READ, ACCESS_WRITE, PROT_R, PROT_W, PROT_X};

const CODE: u32 = 0x1_0000;
const DATA: u32 = 0x2_0000;
const PAGE: u64 = 0x1000;
const NO_STOP_ADDRESS: u32 = u32::MAX;
const WARM_RUNS: u32 = super::HOT_VISITS as u32 + 4;

fn arm(instructions: &[u32]) -> Vec<u8> {
    instructions
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect()
}

fn thumb(instructions: &[u16]) -> Vec<u8> {
    instructions
        .iter()
        .flat_map(|half| half.to_le_bytes())
        .collect()
}

fn install(cpu: &mut Cpu, code: &[u8]) {
    assert!(cpu.mem.map(CODE, PAGE, (PROT_R | PROT_W | PROT_X) as u32));
    assert!(cpu.mem.write_raw(CODE, code));
    assert!(cpu.mem.protect(CODE, PAGE, (PROT_R | PROT_X) as u32));
}

fn machine(code: &[u8], thumb_mode: bool) -> Cpu {
    let mut cpu = Cpu::new();
    install(&mut cpu, code);
    cpu.st.thumb = thumb_mode;
    cpu
}

fn run_from_entry(cpu: &mut Cpu, budget: u64, until: u32) -> (Stop, u64) {
    cpu.st.r[15] = CODE;
    let before = cpu.executed;
    let stop = cpu.run(budget, until);
    (stop, cpu.executed - before)
}

fn warm(cpu: &mut Cpu, instructions: u64) {
    for _ in 0..WARM_RUNS {
        assert_eq!(
            run_from_entry(cpu, 64, NO_STOP_ADDRESS),
            (Stop::Svc, instructions)
        );
    }
    assert!(
        cpu.jit_active(),
        "the repeated block should have been compiled"
    );
}

#[test]
fn jit_can_compile_instructions_already_cached_by_the_interpreter() {
    let mut cpu = machine(&thumb(&[0x2001, 0x3002, 0x3004, 0xdf00]), true);
    cpu.mem.write_log = Some(Vec::new());
    for _ in 0..WARM_RUNS {
        assert_eq!(run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS), (Stop::Svc, 4));
        assert_eq!(cpu.st.r[0], 7);
    }
    assert!(!cpu.jit_active());

    cpu.mem.write_log = None;
    warm(&mut cpu, 4);
    assert_eq!(cpu.st.r[0], 7);
}

#[test]
fn compiled_neon_arithmetic_preserves_float_rules_in_arm_and_thumb() {
    let arm_code = arm(&[
        0xf202_0d44, 0xf300_6d54, 0xf204_0d56, 0xf224_0d56, 0xf26f_fd81, 0xf24d_edae,
        0xef00_0000,
    ]);
    let thumb_code = thumb(&[
        0xef02, 0x0d44, 0xff00, 0x6d54, 0xef04, 0x0d56, 0xef24, 0x0d56,
        0xef6f, 0xfd81, 0xef4d, 0xedae, 0xdf00,
    ]);
    for (code, thumb_mode) in [(&arm_code, false), (&thumb_code, true)] {
        let mut cpu = machine(code, thumb_mode);
        let mut initial = cpu.st;
        initial.d[2] = 0x8000_0001_3f80_0000;
        initial.d[3] = 0x7f80_0001_0080_0000;
        initial.d[4] = 0x8000_0001_bf7f_ffff;
        initial.d[5] = 0x3f80_0001_8080_0000;
        initial.d[29] = 0x8000_0001_40c0_0000;
        initial.d[30] = 0x8000_0001_c0a0_0000;
        initial.d[31] = 0x7f80_0000_8000_0001;
        cpu.st = initial;
        assert_eq!(run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS), (Stop::Svc, 7));
        let expected = cpu.st.d;
        for _ in 0..WARM_RUNS {
            cpu.st = initial;
            assert_eq!(run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS), (Stop::Svc, 7));
            assert_eq!(cpu.st.d, expected);
        }
        assert!(cpu.jit_active());
    }
}

#[test]
fn compiled_vfp_transfers_flags_and_neon_logic_match_cold_execution() {
    let code = arm(&[
        0xedd0_0a01, 0xed10_3b02, 0xedc0_0a03, 0xed80_3b04, 0xeef1_fa10,
        0x03a0_2001, 0x1a00_0003, 0xf222_0154, 0xf320_2154, 0xf330_6111,
        0xf312_4150, 0xef00_0000,
    ]);
    let mut cpu = machine(&code, false);
    assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
    let mut initial = cpu.st;
    initial.r[0] = DATA + 32;
    initial.fpscr = 0x4000_0000;
    initial.q = true;
    for (index, register) in initial.d.iter_mut().enumerate() {
        *register = 0xa001_0662_7c13_2912u64.rotate_left(index as u32 * 3);
    }
    cpu.mem.write64(DATA + 24, 0xff00_5a10_1234_abcd).unwrap();
    cpu.mem.write32(DATA + 36, 0x8765_4321).unwrap();
    cpu.st = initial;
    assert_eq!(run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS), (Stop::Svc, 12));
    let expected = cpu.st;
    for _ in 0..WARM_RUNS {
        cpu.st = initial;
        assert_eq!(run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS), (Stop::Svc, 12));
        assert_eq!(cpu.st.d, expected.d);
        assert_eq!(cpu.st.apsr(), expected.apsr());
        assert_eq!(cpu.st.r[2], 1);
        assert_eq!(cpu.mem.read32(DATA + 44).unwrap(), 0x8765_4321);
        assert_eq!(cpu.mem.read64(DATA + 48).unwrap(), 0xff00_5a10_1234_abcd);
    }
    assert!(cpu.jit_active());
    cpu.st = initial;
    cpu.st.r[0] = DATA + PAGE as u32 - 4;
    assert_eq!(run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS), (Stop::Fault, 0));
    assert_eq!(cpu.last_fault.address, DATA + PAGE as u32);
    assert_eq!(cpu.st.r[15], CODE);
}

#[test]
fn compiled_block_respects_interior_stops_and_new_breakpoints() {
    // mov r0,#1; add r0,r0,#2; add r0,r0,#4; add r0,r0,#8; svc 0
    let mut cpu = machine(
        &arm(&[
            0xe3a0_0001,
            0xe280_0002,
            0xe280_0004,
            0xe280_0008,
            0xef00_0000,
        ]),
        false,
    );
    warm(&mut cpu, 5);
    assert_eq!(cpu.st.r[0], 15);

    let middle = CODE + 8;
    assert_eq!(run_from_entry(&mut cpu, 64, middle), (Stop::Until, 2));
    assert_eq!((cpu.st.r[15], cpu.st.r[0]), (middle, 3));
    assert_eq!(
        run_from_entry(&mut cpu, 2, NO_STOP_ADDRESS),
        (Stop::Count, 2)
    );
    assert_eq!((cpu.st.r[15], cpu.st.r[0]), (middle, 3));

    cpu.breaks.insert(middle);
    cpu.mark(middle);
    assert_eq!(
        run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
        (Stop::Break, 2)
    );
    assert_eq!((cpu.st.r[15], cpu.st.r[0]), (middle, 3));
    cpu.skip_break = true;
    let before = cpu.executed;
    assert_eq!(cpu.run(64, NO_STOP_ADDRESS), Stop::Svc);
    assert_eq!(cpu.executed - before, 3);
    assert_eq!(cpu.st.r[0], 15);
}

#[test]
fn aliased_decode_cache_indices_keep_distinct_compiled_pcs() {
    let other = CODE + (1 << 20);
    let mut cpu = machine(
        &arm(&[0xe3a0_0001, 0xe280_0002, 0xe280_0004, 0xef00_0000]),
        false,
    );
    assert!(cpu.mem.map(other, PAGE, (PROT_R | PROT_W | PROT_X) as u32));
    assert!(cpu.mem.write_raw(
        other,
        &arm(&[0xe3a0_0010, 0xe280_0002, 0xe280_0004, 0xef00_0000])
    ));
    assert!(cpu.mem.protect(other, PAGE, (PROT_R | PROT_X) as u32));

    warm(&mut cpu, 4);
    assert_eq!((cpu.st.r[15], cpu.st.r[0]), (CODE + 16, 7));
    for _ in 0..WARM_RUNS {
        cpu.st.r[15] = other;
        assert_eq!(cpu.run(64, NO_STOP_ADDRESS), Stop::Svc);
        assert_eq!((cpu.st.r[15], cpu.st.r[0]), (other + 16, 22));
    }
    assert_eq!(
        run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
        (Stop::Svc, 4)
    );
    assert_eq!((cpu.st.r[15], cpu.st.r[0]), (CODE + 16, 7));
}

#[test]
fn compiled_code_does_not_survive_patches_protection_or_remapping() {
    // mov r0,#1; add r0,r0,#4; add r0,r0,#8; svc 0
    let mut cpu = machine(
        &arm(&[0xe3a0_0001, 0xe280_0004, 0xe280_0008, 0xef00_0000]),
        false,
    );
    warm(&mut cpu, 4);
    assert_eq!(cpu.st.r[0], 13);

    assert!(cpu.mem.write_raw(CODE, &0xe3a0_0002u32.to_le_bytes())); // mov r0,#2
    assert_eq!(
        run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
        (Stop::Svc, 4)
    );
    assert_eq!(cpu.st.r[0], 14);
    warm(&mut cpu, 4);

    assert!(cpu.mem.protect(CODE, PAGE, PROT_R as u32));
    assert_eq!(
        run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
        (Stop::Fault, 0)
    );
    assert_eq!(cpu.st.r[15], CODE);
    assert_eq!(
        (cpu.last_fault.address, cpu.last_fault.access),
        (CODE, ACCESS_FETCH)
    );
    assert!(cpu.last_fault.protection);

    assert!(cpu.mem.protect(CODE, PAGE, (PROT_R | PROT_X) as u32));
    warm(&mut cpu, 4);
    assert!(cpu.mem.unmap(CODE, PAGE));
    install(
        &mut cpu,
        &arm(&[0xe3a0_0003, 0xe280_0004, 0xe280_0008, 0xef00_0000]),
    );
    assert_eq!(
        run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
        (Stop::Svc, 4)
    );
    assert_eq!(cpu.st.r[0], 15);
}

#[test]
fn memory_fallback_keeps_the_retired_prefix_and_fault_address() {
    // add r0,r0,#1; ldr r2,[r1]; add r2,r2,#1; str r2,[r1]; svc 0
    let mut cpu = machine(
        &arm(&[
            0xe280_0001,
            0xe591_2000,
            0xe282_2001,
            0xe581_2000,
            0xef00_0000,
        ]),
        false,
    );
    assert!(cpu.mem.map(DATA, 2 * PAGE, (PROT_R | PROT_W) as u32));
    cpu.st.r[1] = DATA;
    warm(&mut cpu, 5);
    assert_eq!(cpu.mem.read32(DATA).unwrap(), WARM_RUNS);

    let across_pages = DATA + PAGE as u32 - 2;
    cpu.mem.write32(across_pages, 0x12ff_ffff).unwrap();
    cpu.st.r[0] = 0;
    cpu.st.r[1] = across_pages;
    assert_eq!(
        run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
        (Stop::Svc, 5)
    );
    assert_eq!(cpu.st.r[0], 1);
    assert_eq!(cpu.mem.read32(across_pages).unwrap(), 0x1300_0000);

    cpu.st.r[0] = 0;
    cpu.st.r[1] = DATA;
    assert!(cpu.mem.protect(DATA, PAGE, PROT_R as u32));
    assert_eq!(
        run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
        (Stop::Fault, 3)
    );
    assert_eq!(
        (cpu.st.r[0], cpu.st.r[2], cpu.st.r[15]),
        (1, WARM_RUNS + 1, CODE + 12)
    );
    assert_eq!(cpu.mem.read32(DATA).unwrap(), WARM_RUNS);
    assert_eq!(
        (cpu.last_fault.address, cpu.last_fault.access),
        (DATA, ACCESS_WRITE)
    );
    assert!(cpu.last_fault.protection);
}

#[test]
fn compiled_immediate_writeback_handles_pre_and_post_indexing() {
    // mov r0,r6; strb r1,[r0,#1]!; ldrb r2,[r0],#3; strh r3,[r0,#-2]!;
    // ldr r5,[r0],#-1; add r6,r0,#4; svc 0
    let arm_code = arm(&[
        0xe1a0_0006,
        0xe5e0_1001,
        0xe4d0_2003,
        0xe160_30b2,
        0xe410_5001,
        0xe280_6004,
        0xef00_0000,
    ]);
    let thumb_code = thumb(&[
        0x4630, 0xf800, 0x1f01, 0xf810, 0x2b03, 0xf820, 0x3d02, 0xf850, 0x5901, 0xf100, 0x0604,
        0xdf00,
    ]);
    for (code, thumb_mode) in [(arm_code, false), (thumb_code, true)] {
        let mut cpu = machine(&code, thumb_mode);
        assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
        cpu.st.r[1] = 0x80;
        cpu.st.r[3] = 0x4512;
        for _ in 0..WARM_RUNS {
            assert!(cpu
                .mem
                .write_raw(DATA, &[0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]));
            cpu.st.r[6] = DATA;
            assert_eq!(
                run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
                (Stop::Svc, 7)
            );
            let mut bytes = [0; 6];
            assert!(cpu.mem.read_raw(DATA, &mut bytes));
            assert_eq!(bytes, [0xaa, 0x80, 0x12, 0x45, 0xee, 0xff]);
            assert_eq!((cpu.st.r[0], cpu.st.r[2]), (DATA + 1, 0x80));
            assert_eq!((cpu.st.r[5], cpu.st.r[6]), (0xffee_4512, DATA + 5));
        }
        assert!(cpu.jit_active());
    }
}

#[test]
fn compiled_writeback_defers_base_update_until_access_succeeds() {
    // mov r0,r6; ldrh r2,[r0,#1]!; add r5,r0,#4; svc 0
    let arm_code = arm(&[0xe1a0_0006, 0xe1f0_20b1, 0xe280_5004, 0xef00_0000]);
    let thumb_code = thumb(&[0x4630, 0xf830, 0x2f01, 0xf100, 0x0504, 0xdf00]);
    for (code, thumb_mode, prefix_size) in [(arm_code, false, 4), (thumb_code, true, 2)] {
        let mut cpu = machine(&code, thumb_mode);
        assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
        cpu.st.r[6] = DATA;
        warm(&mut cpu, 4);

        // The first byte is mapped, but the second byte belongs to an unmapped page.
        let base = DATA + PAGE as u32 - 2;
        cpu.st.r[6] = base;
        cpu.st.r[2] = 0x1234;
        cpu.st.r[5] = 0x5678;
        assert_eq!(
            run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
            (Stop::Fault, 1)
        );
        assert_eq!(cpu.st.r[15], CODE + prefix_size);
        assert_eq!(
            (cpu.st.r[0], cpu.st.r[2], cpu.st.r[5]),
            (base, 0x1234, 0x5678)
        );
        assert_eq!(
            (cpu.last_fault.address, cpu.last_fault.access),
            (DATA + PAGE as u32, ACCESS_READ)
        );
    }
}

#[test]
fn compiled_predicated_writeback_skips_memory_and_base_on_false_condition() {
    // cmp r3,#0; mov r0,r6; strhne r1,[r0],#2; add r5,r0,#4; svc 0
    let mut cpu = machine(
        &arm(&[
            0xe353_0000,
            0xe1a0_0006,
            0x10c0_10b2,
            0xe280_5004,
            0xef00_0000,
        ]),
        false,
    );
    assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
    cpu.st.r[1] = 0x45ab;
    cpu.st.r[3] = 1;
    cpu.st.r[6] = DATA;
    warm(&mut cpu, 5);
    assert_eq!((cpu.st.r[0], cpu.st.r[5]), (DATA + 2, DATA + 6));
    assert_eq!(cpu.mem.read16(DATA).unwrap(), 0x45ab);

    assert!(cpu.mem.protect(DATA, PAGE, PROT_R as u32));
    cpu.st.r[3] = 0;
    assert_eq!(
        run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
        (Stop::Svc, 5)
    );
    assert_eq!((cpu.st.r[0], cpu.st.r[5]), (DATA, DATA + 4));
    assert!(cpu.st.z);
    cpu.st.r[3] = 1;
    assert_eq!(
        run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
        (Stop::Fault, 2)
    );
    assert_eq!((cpu.st.r[15], cpu.st.r[0]), (CODE + 8, DATA));
    assert_eq!(
        (cpu.last_fault.address, cpu.last_fault.access),
        (DATA, ACCESS_WRITE)
    );
    assert!(!cpu.st.z);
}

#[test]
fn compiled_multiple_transfers_preserve_order_and_writeback() {
    // Use differing lists so word order, skipped registers and base updates are observable.
    // mov r0,r6; stmdb r0!,{r1,r3,r8}; ldmia r0!,{r2,r4,r5}; ...
    let arm_code = arm(&[
        0xe1a0_0006,
        0xe920_010a,
        0xe8b0_0034,
        0xe9a0_010a,
        0xe830_0034,
        0xe280_7004,
        0xef00_0000,
    ]);
    let thumb_code = thumb(&[0x4630, 0xe920, 0x010a, 0xc834, 0xf100, 0x0704, 0xdf00]);
    let values = [0x1122_3344, 0x5566_7788, 0xaabb_ccdd];
    for (code, thumb_mode, instructions) in [(arm_code, false, 7), (thumb_code, true, 5)] {
        let mut cpu = machine(&code, thumb_mode);
        assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
        (cpu.st.r[1], cpu.st.r[3], cpu.st.r[8]) = (values[0], values[1], values[2]);
        for run in 0..WARM_RUNS {
            // Match the interpreter's unaligned behavior as well as the usual aligned case.
            let base = DATA + 0x40 + run % 2;
            cpu.st.r[6] = base;
            assert_eq!(
                run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
                (Stop::Svc, instructions)
            );
            assert_eq!((cpu.st.r[0], cpu.st.r[7]), (base, base + 4));
            assert_eq!([cpu.st.r[2], cpu.st.r[4], cpu.st.r[5]], values);
            for (index, value) in values.into_iter().enumerate() {
                let offset = 4 * index as u32;
                assert_eq!(cpu.mem.read32(base - 12 + offset).unwrap(), value);
                if !thumb_mode {
                    assert_eq!(cpu.mem.read32(base + 4 + offset).unwrap(), value);
                }
            }
        }
        assert!(cpu.jit_active());
    }
}

#[test]
fn compiled_multiple_transfers_preserve_interpreter_partial_faults() {
    for write in [false, true] {
        // mov r0,r6; ldm/stm r0!,{r1-r3}; add r7,r0,#4; svc 0
        let arm_multiple = if write { 0xe8a0_000e } else { 0xe8b0_000e };
        let thumb_multiple = if write { 0xc00e } else { 0xc80e };
        let arm_code = arm(&[0xe1a0_0006, arm_multiple, 0xe280_7004, 0xef00_0000]);
        let thumb_code = thumb(&[0x4630, thumb_multiple, 0xf100, 0x0704, 0xdf00]);
        for (code, thumb_mode, prefix_size) in [(arm_code, false, 4), (thumb_code, true, 2)] {
            let mut cpu = machine(&code, thumb_mode);
            assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
            cpu.st.r[6] = DATA;
            warm(&mut cpu, 4);

            let base = DATA + PAGE as u32 - 4;
            let registers = [0x1234_5678, 0xabcd_ef01, 0x2468_1357];
            cpu.st.r[6] = base;
            cpu.st.r[1..4].copy_from_slice(&registers);
            cpu.st.r[7] = 0;
            cpu.mem.write32(base, 0xaaa0_5555).unwrap();
            assert_eq!(
                run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
                (Stop::Fault, 1)
            );
            assert_eq!(
                (cpu.st.r[15], cpu.st.r[0], cpu.st.r[7]),
                (CODE + prefix_size, base, 0)
            );
            assert_eq!(&cpu.st.r[1..4], &registers);
            let (access, memory) = if write {
                (ACCESS_WRITE, registers[0])
            } else {
                (ACCESS_READ, 0xaaa0_5555)
            };
            assert_eq!(
                (cpu.last_fault.address, cpu.last_fault.access),
                (base + 4, access)
            );
            assert_eq!(cpu.mem.read32(base).unwrap(), memory);
        }
    }
}

#[test]
fn native_stack_return_matches_sampled_arm_thumb_pops_and_live_targets() {
    for (mask, form) in [
        (0x80f0, 0), (0x80b0, 0), (0x8090, 0), (0x8080, 0),
        (0x8070, 1), (0x8080, 1), (0x80f0, 2),
    ] {
        let thumb_mode = form != 1;
        let (bytes, pop_pc) = match form {
            // ADDS r0,#1; MOV SP,r1; POP; an instruction the block must not include.
            0 => (thumb(&[0x3001, 0x468d, 0xbd00 | (mask & 0xff) as u16, 0x2255]), CODE + 4),
            1 => (arm(&[0xe290_0001, 0xe1a0_d001, 0xe8bd_0000 | mask, 0xe3a0_2055]), CODE + 8),
            _ => (thumb(&[0x3001, 0x468d, 0xe8bd, mask as u16, 0x2255]), CODE + 4),
        };
        let mut candidate = machine(&bytes, thumb_mode);
        let mut reference = machine(&bytes, thumb_mode);
        reference.mem.write_log = Some(Vec::new());
        for cpu in [&mut candidate, &mut reference] {
            assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
        }
        let (mut jit, epoch, id) = compile_test_block(&mut candidate);
        let count = mask.count_ones();
        let stack = DATA + 3; // The interpreter supports same-page unaligned reads.
        for target in [0x30_002, 0x30_003, 0xffff_ffff] {
            candidate.st.r[..15].fill(0x2222_1111);
            candidate.st.r[0] = 0x7fff_ffff;
            candidate.st.r[1] = stack;
            candidate.st.r[15] = CODE;
            candidate.st.thumb = thumb_mode;
            reference.st = candidate.st;
            for cpu in [&mut candidate, &mut reference] {
                for i in 0..count - 1 {
                    cpu.mem.write32(stack + 4 * i, 0x8877_6600 + i).unwrap();
                }
                cpu.mem.write32(stack + 4 * (count - 1), target).unwrap();
            }
            assert_eq!(candidate.mem.code_epoch(), epoch);
            assert_eq!(jit.execute(&candidate.mem, &mut candidate.st, pop_pc, 64, epoch, id), None);
            assert_eq!(jit.execute(&candidate.mem, &mut candidate.st, NO_STOP_ADDRESS, 2, epoch, id), None);

            assert_eq!(reference.run(3, NO_STOP_ADDRESS), Stop::Count);
            assert_eq!(jit.execute(&candidate.mem, &mut candidate.st, NO_STOP_ADDRESS, 64, epoch, id),
                Some((reference.st.r[15], 3)), "mask={mask:04x} form={form} target={target:08x}");
            assert_eq!(candidate.st.r[..15], reference.st.r[..15]);
            assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
            assert_eq!(candidate.st.r[13], stack + count * 4);
            assert_eq!(candidate.st.r[14], 0x2222_1111);
            assert_eq!(candidate.st.thumb, target & 1 != 0);
            assert_eq!(reference.st.r[15], target & if target & 1 == 0 { !3 } else { !1 });
        }
    }
}

#[test]
fn native_stack_return_fallback_has_no_partial_load_or_writeback() {
    // MOV r0,#1; MOV r2,#7; POP {r4-r7,pc}.
    let bytes = thumb(&[0x2001, 0x2207, 0xbdf0]);
    let mut candidate = machine(&bytes, true);
    let mut reference = machine(&bytes, true);
    reference.mem.write_log = Some(Vec::new());
    let second = DATA + PAGE as u32;
    let stack = second - 16;
    for cpu in [&mut candidate, &mut reference] {
        assert!(cpu.mem.map(DATA, 2 * PAGE, (PROT_R | PROT_W) as u32));
        for i in 0..4 {
            cpu.mem.write32(stack + 4 * i, 0x80 + i).unwrap();
        }
        cpu.mem.write32(second, 0x30_002).unwrap();
    }
    let (mut jit, epoch, id) = compile_test_block(&mut candidate);
    for allowed in [true, false] {
        candidate.st.r[..15].fill(0x1234_5678);
        candidate.st.r[13] = stack;
        candidate.st.r[15] = CODE;
        candidate.st.thumb = true;
        reference.st = candidate.st;
        for cpu in [&mut candidate, &mut reference] {
            if !allowed {
                assert!(cpu.mem.protect(second, PAGE, PROT_W as u32));
            }
        }
        assert_eq!(candidate.mem.code_epoch(), epoch);
        assert_eq!(jit.execute(&candidate.mem, &mut candidate.st, NO_STOP_ADDRESS, 64, epoch, id),
            Some((CODE + 4, 2)));
        assert_eq!(candidate.st.r[4..8], [0x1234_5678; 4]);
        assert_eq!(candidate.st.r[13], stack);
        assert!(candidate.st.thumb);

        // Reference executes the complete sequence. Candidate resumes at the
        // rejected POP, which now retires or traps in the original interpreter.
        candidate.st.r[15] = CODE + 4;
        let expected = if allowed { Stop::Count } else { Stop::Fault };
        assert_eq!(reference.run(3, NO_STOP_ADDRESS), expected);
        assert_eq!(candidate.run(1, NO_STOP_ADDRESS), expected);
        assert_eq!(candidate.st.r, reference.st.r);
        assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
        if allowed {
            assert_eq!(candidate.st.r[4..8], [0x80, 0x81, 0x82, 0x83]);
            assert_eq!((candidate.st.r[13], candidate.st.r[15]), (stack + 20, 0x30_000));
            assert!(!candidate.st.thumb);
        } else {
            assert_eq!(candidate.st.r[4..8], [0x1234_5678; 4]);
            assert_eq!(candidate.st.r[13], stack);
            assert!(candidate.st.thumb);
            assert_eq!((candidate.last_fault.address, candidate.last_fault.access), (second, ACCESS_READ));
            assert!(candidate.last_fault.protection);
        }
    }
}

#[test]
fn native_stack_return_leaves_other_pc_transfer_forms_interpreted() {
    for word in [
        0x08bd_80f0, // conditional
        0xe8b0_80f0, // not SP
        0xe89d_80f0, // no writeback
        0xe9bd_80f0, // increment before
        0xe8bd_a0f0, // SP also in the list
        0xe8bd_c0f0, // LR also in the list
        0xe8ad_80f0, // store multiple
    ] {
        let instruction = crate::cpu::specialize(crate::arm::decode(word));
        assert!(!super::emit::supports(&instruction), "{word:08x} {instruction:?}");
    }
}

#[test]
fn native_stack_return_respects_same_page_read_watches() {
    use crate::mem::WATCH;

    unsafe extern "C" fn read_log(user: *mut core::ffi::c_void, address: u32, size: u32) {
        let log = unsafe { &mut *user.cast::<Vec<(u32, u32)>>() };
        log.push((address, size));
    }

    // MOVS r0,#1; MOVS r2,#7; POP {r7,pc}.
    let bytes = thumb(&[0x2001, 0x2207, 0xbd80]);
    let mut cpu = machine(&bytes, true);
    assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
    cpu.mem.write32(DATA, 0x1234).unwrap();
    cpu.mem.write32(DATA + 4, 0x30_003).unwrap();
    cpu.st.r[13] = DATA;
    cpu.st.r[15] = CODE;
    let (mut jit, epoch, id) = compile_test_block(&mut cpu);
    let mut log = Vec::<(u32, u32)>::new();
    cpu.mem.read_hook = Some(read_log);
    cpu.mem.hook_user = (&mut log as *mut Vec<(u32, u32)>).cast();
    cpu.mem.set_page_flag(DATA, PAGE, WATCH, true);

    assert_eq!(jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 64, epoch, id),
        Some((CODE + 4, 2)));
    assert!(log.is_empty());
    assert_eq!(cpu.st.r[13], DATA);

    cpu.st.r[15] = CODE + 4;
    assert_eq!(cpu.run(1, NO_STOP_ADDRESS), Stop::Count);
    cpu.mem.read_hook = None;
    cpu.mem.hook_user = std::ptr::null_mut();
    assert_eq!(log, [(DATA, 4), (DATA + 4, 4)]);
    assert_eq!((cpu.st.r[7], cpu.st.r[13], cpu.st.r[15]), (0x1234, DATA + 8, 0x30_002));
    assert!(cpu.st.thumb);
}

#[test]
fn arm_conditions_observe_flags_produced_by_native_code() {
    // adds r0,r0,#1; mov r3,#0x80000000; mov r4,r3; addvs r1,r1,#1;
    // addvc r1,r1,#2; addcs r2,r2,#4; svc 0
    let mut cpu = machine(
        &arm(&[
            0xe290_0001,
            0xe3a0_3102,
            0xe1a0_4003,
            0x6281_1001,
            0x7281_1002,
            0x2282_2004,
            0xef00_0000,
        ]),
        false,
    );
    warm(&mut cpu, 7);
    for (input, result, chosen, carry_add, flags) in [
        (0x7fff_ffff, 0x8000_0000, 1, 0, (true, false, false, true)),
        (0xffff_ffff, 0, 2, 4, (false, true, true, false)),
    ] {
        cpu.st.r[..3].copy_from_slice(&[input, 0, 0]);
        assert_eq!(
            run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
            (Stop::Svc, 7)
        );
        assert_eq!(
            &cpu.st.r[..5],
            &[result, chosen, carry_add, 0x8000_0000, 0x8000_0000]
        );
        assert_eq!((cpu.st.n, cpu.st.z, cpu.st.c, cpu.st.v), flags);
    }
}

#[test]
fn thumb_it_arms_are_interpreted_using_compiled_compare_flags() {
    // adds r0,#1; mov r3,r0; cmp r0,#5; ite eq; moveq r1,#1; movne r1,#2;
    // adds r2,r1,#3; svc 0
    let mut cpu = machine(
        &thumb(&[
            0x3001, 0x4603, 0x2805, 0xbf0c, 0x2101, 0x2102, 0x1cca, 0xdf00,
        ]),
        true,
    );
    warm(&mut cpu, 8);
    for (input, chosen) in [(4, 1), (5, 2)] {
        cpu.st.r[0] = input;
        assert_eq!(
            run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
            (Stop::Svc, 8)
        );
        assert_eq!(&cpu.st.r[..4], &[input + 1, chosen, chosen + 3, input + 1]);
        assert_eq!(cpu.st.r[15], CODE + 16);
        assert_eq!(cpu.st.it, 0);
        assert!(cpu.st.thumb);
    }
}

#[test]
fn compiled_branch_keeps_precise_budgets_and_conditions() {
    // subs r1,r1,#1; add r0,r0,#1; bne CODE; svc 0
    let mut cpu = machine(
        &arm(&[0xe251_1001, 0xe280_0001, 0x1aff_fffc, 0xef00_0000]),
        false,
    );
    for _ in 0..WARM_RUNS {
        cpu.st.r[1] = 2;
        assert_eq!(
            run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
            (Stop::Svc, 7)
        );
    }
    assert!(cpu.jit_active());

    cpu.st.r[0] = 0;
    cpu.st.r[1] = 2;
    assert_eq!(
        run_from_entry(&mut cpu, 3, NO_STOP_ADDRESS),
        (Stop::Count, 3)
    );
    assert_eq!((cpu.st.r[15], cpu.st.r[0], cpu.st.r[1]), (CODE, 1, 1));
    assert!(!cpu.st.z);
    cpu.st.r[1] = 1;
    assert_eq!(
        run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
        (Stop::Svc, 4)
    );
    assert_eq!((cpu.st.r[15], cpu.st.r[0], cpu.st.r[1]), (CODE + 16, 2, 0));
    assert!(cpu.st.z);
    cpu.st.r[1] = 2;
    assert_eq!(run_from_entry(&mut cpu, 64, CODE + 8), (Stop::Until, 2));
    assert_eq!((cpu.st.r[15], cpu.st.r[0], cpu.st.r[1]), (CODE + 8, 3, 1));
}

#[test]
fn cached_block_chain_respects_target_breakpoints_and_interior_stops() {
    // First block adds (1, 2) to (r0, r1) and jumps to +0x20. The second adds (4, 8)
    // and jumps back. Warming both helps the chained path reach each stop condition.
    let mut code = [0xe1a0_0000u32; 11];
    code[..3].copy_from_slice(&[0xe280_0001, 0xe281_1002, 0xea00_0004]);
    code[8..11].copy_from_slice(&[0xe280_0004, 0xe281_1008, 0xeaff_fff4]);
    let mut cpu = machine(&arm(&code), false);
    for _ in 0..WARM_RUNS {
        assert_eq!(
            run_from_entry(&mut cpu, 6, NO_STOP_ADDRESS),
            (Stop::Count, 6)
        );
        assert_eq!(cpu.st.r[15], CODE);
    }
    assert!(cpu.jit_active());

    cpu.st.r[..2].fill(0);
    assert_eq!(
        run_from_entry(&mut cpu, 5, NO_STOP_ADDRESS),
        (Stop::Count, 5)
    );
    assert_eq!(
        (cpu.st.r[15], cpu.st.r[0], cpu.st.r[1]),
        (CODE + 0x28, 5, 10)
    );
    cpu.st.r[..2].fill(0);
    assert_eq!(run_from_entry(&mut cpu, 64, CODE + 0x24), (Stop::Until, 4));
    assert_eq!(
        (cpu.st.r[15], cpu.st.r[0], cpu.st.r[1]),
        (CODE + 0x24, 5, 2)
    );

    cpu.mark(CODE + 0x20);
    cpu.breaks.insert(CODE + 0x20);
    for _ in 0..WARM_RUNS {
        cpu.st.r[..2].fill(0);
        assert_eq!(
            run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
            (Stop::Break, 3)
        );
        assert_eq!(
            (cpu.st.r[15], cpu.st.r[0], cpu.st.r[1]),
            (CODE + 0x20, 1, 2)
        );
    }
}

#[test]
fn compiled_thumb_branches_use_the_condition_or_register() {
    for encoding in [0xd101, 0xb908, 0xb108] {
        // mov r2,r0; cmp r0,#0; bne/cbnz/cbz +2; svc 0; nop; svc 0
        let mut cpu = machine(
            &thumb(&[0x4602, 0x2800, encoding, 0xdf00, 0xbf00, 0xdf00]),
            true,
        );
        warm(&mut cpu, 4);
        for (input, nonzero) in [(0, false), (19, true)] {
            let taken = nonzero ^ (encoding == 0xb108);
            cpu.st.r[0] = input;
            assert_eq!(
                run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
                (Stop::Svc, 4)
            );
            assert_eq!(cpu.st.r[2], input);
            assert_eq!(cpu.st.r[15], CODE + if taken { 12 } else { 8 });
            assert_eq!(cpu.st.z, !nonzero);
            assert!(cpu.st.thumb);
        }
    }
}

#[test]
fn a_forward_conditional_branch_stays_inside_its_jit_block() {
    // mov r0,r0; cmp r0,#0; beq over the next instruction; add r0,r0,#4; add r0,r0,#8; svc 0
    let mut cpu = machine(
        &arm(&[0xe1a0_0000, 0xe350_0000, 0x0a00_0000, 0xe280_0004, 0xe280_0008, 0xef00_0080]),
        false,
    );
    for _ in 0..WARM_RUNS {
        cpu.st.r[0] = 0;
        assert_eq!(
            run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
            (Stop::Svc, 5)
        );
        assert_eq!(cpu.st.r[0], 8);
        assert!(cpu.st.z);
    }
    assert!(cpu.jit_active());

    // The taken path skips one instruction in the block. Its four retirements leave one
    // instruction of the budget for SVC; the fall-through path retires all five.
    cpu.st.r[0] = 0;
    assert_eq!(
        run_from_entry(&mut cpu, 5, NO_STOP_ADDRESS),
        (Stop::Svc, 5)
    );
    assert_eq!((cpu.st.r[0], cpu.st.r[15], cpu.st.z), (8, CODE + 24, true));
    cpu.st.r[0] = 1;
    assert_eq!(
        run_from_entry(&mut cpu, 5, NO_STOP_ADDRESS),
        (Stop::Count, 5)
    );
    assert_eq!((cpu.st.r[0], cpu.st.r[15], cpu.st.z), (13, CODE + 20, false));
}

#[test]
fn a_forward_branch_exit_keeps_the_retired_prefix_precise() {
    // cmp r0,#0; beq over the next instruction; add r0,r0,#4; ldr r1,[r2]; svc 0
    let mut cpu = machine(
        &arm(&[0xe350_0000, 0x0a00_0000, 0xe280_0004, 0xe592_1000, 0xef00_0080]),
        false,
    );
    assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
    cpu.mem.write32(DATA, 123).unwrap();
    for _ in 0..WARM_RUNS {
        cpu.st.r[0] = 0;
        cpu.st.r[2] = DATA;
        assert_eq!(
            run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
            (Stop::Svc, 4)
        );
        assert_eq!((cpu.st.r[0], cpu.st.r[1]), (0, 123));
    }
    assert!(cpu.jit_active());

    // The taken branch skipped one instruction before the memory guard exited. The
    // interpreter resumes at the load with only cmp and beq retired.
    cpu.st.r[0] = 0;
    cpu.st.r[1] = 77;
    cpu.st.r[2] = 0;
    assert_eq!(
        run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
        (Stop::Fault, 2)
    );
    assert_eq!((cpu.st.r[0], cpu.st.r[1], cpu.st.r[15]), (0, 77, CODE + 12));
    assert_eq!(cpu.last_fault.address, 0);
}

#[test]
fn forward_thumb_cbz_branches_stay_in_the_jit_block() {
    for (encoding, cbz) in [(0xb100, true), (0xb900, false)] {
        // cbz/cbnz r0, over the next instruction; adds r2,#1; adds r2,#2; svc 0
        let mut cpu = machine(&thumb(&[encoding, 0x3201, 0x3202, 0xdf00]), true);
        for _ in 0..WARM_RUNS {
            cpu.st.r[0] = 0;
            cpu.st.r[2] = 10;
            assert_eq!(
                run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
                (Stop::Svc, if cbz { 3 } else { 4 })
            );
            assert_eq!(cpu.st.r[2], if cbz { 12 } else { 13 });
        }
        assert!(cpu.jit_active());

        cpu.st.r[0] = 1;
        cpu.st.r[2] = 10;
        assert_eq!(
            run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
            (Stop::Svc, if cbz { 4 } else { 3 })
        );
        assert_eq!(cpu.st.r[2], if cbz { 13 } else { 12 });
    }
}

#[test]
fn dropping_an_undecoded_forward_target_also_drops_earlier_branches() {
    // add r1,#1; cmp r0,#0; beq A; add r0,#1; bne B; add r0,#2; A: add r0,#4;
    // svc 0; B: add r0,#8; svc 0
    let mut cpu = machine(
        &arm(&[
            0xe281_1001,
            0xe350_0000,
            0x0a00_0002,
            0xe280_0001,
            0x1a00_0002,
            0xe280_0002,
            0xe280_0004,
            0xef00_0000,
            0xe280_0008,
            0xef00_0000,
        ]),
        false,
    );
    for _ in 0..WARM_RUNS {
        cpu.st.r[0] = 1;
        cpu.st.r[1] = 0;
        assert_eq!(
            run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
            (Stop::Svc, 7)
        );
        assert_eq!((cpu.st.r[0], cpu.st.r[1]), (10, 1));
    }
    assert!(cpu.jit_active());

    cpu.st.r[0] = 0;
    cpu.st.r[1] = 0;
    assert_eq!(
        run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
        (Stop::Svc, 5)
    );
    assert_eq!((cpu.st.r[0], cpu.st.r[1]), (4, 1));
}

#[test]
fn compiled_link_and_exchange_preserve_pc_alignment_and_old_lr() {
    for (encoding, link) in [(0xe12f_ff1e, false), (0xe12f_ff3e, true)] {
        // mov r0,#1; add r0,r0,#2; bx/blx lr; svc 0; [pad; thumb svc 0].
        let mut cpu = machine(
            &arm(&[0xe3a0_0001, 0xe280_0002, encoding, 0xef00_0000, 0xdf00_0000]),
            false,
        );
        for _ in 0..WARM_RUNS {
            cpu.st.r[14] = CODE + 14;
            assert_eq!(
                run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
                (Stop::Svc, 4)
            );
        }
        assert!(cpu.jit_active());

        for (target, thumb, exit) in [(CODE + 14, false, CODE + 16), (CODE + 19, true, CODE + 20)] {
            cpu.st.thumb = false;
            cpu.st.r[14] = target;
            assert_eq!(
                run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
                (Stop::Svc, 4)
            );
            assert_eq!((cpu.st.r[0], cpu.st.r[15], cpu.st.thumb), (3, exit, thumb));
            assert_eq!(cpu.st.r[14], if link { CODE + 12 } else { target });
        }
    }
}

#[test]
fn compiled_immediate_calls_link_before_branching() {
    for (encoding, thumb, exit) in [
        (0xeb00_0000, false, CODE + 20), // bl to CODE + 16 in ARM mode
        (0xfb00_0000, true, CODE + 20),  // blx to CODE + 18 in Thumb mode
    ] {
        // mov r0,#1; add r0,r0,#2; bl/blx; skipped svc; svc 0 in ARM and Thumb.
        let mut code = arm(&[0xe3a0_0001, 0xe280_0002, encoding, 0xef00_0000, 0xef00_0000]);
        if thumb {
            code[18..20].copy_from_slice(&0xdf00u16.to_le_bytes());
        }
        let mut cpu = machine(&code, false);
        for _ in 0..WARM_RUNS {
            cpu.st.thumb = false;
            assert_eq!(
                run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
                (Stop::Svc, 4)
            );
        }
        assert!(cpu.jit_active());
        assert_eq!(
            (cpu.st.r[0], cpu.st.r[14], cpu.st.r[15]),
            (3, CODE + 12, exit)
        );
        assert_eq!(cpu.st.thumb, thumb);
    }
}

fn compile_test_block(cpu: &mut Cpu) -> (super::Jit, u64, u32) {
    let mut jit = super::Jit::default();
    let epoch = cpu.mem.code_epoch();
    let block = jit
        .compile(&mut cpu.mem, CODE, cpu.st.thumb, epoch, None, false)
        .expect("entire test entry needs a compiled block");
    (jit, epoch, block)
}

#[test]
fn shifted_logical_carry_and_nz_match_interpreter() {
    // adds r4,r4,#1; movs r2,r3,<shift>; nop. Verify both flag setters compile.
    for (kind, amount) in [
        (0, 0),
        (0, 1),
        (0, 31),
        (1, 0),
        (1, 1),
        (1, 31),
        (2, 0),
        (2, 1),
        (2, 31),
        (3, 1),
        (3, 31),
    ] {
        let shift = 0xe1b0_2003 | amount << 7 | kind << 5;
        let bytes = arm(&[0xe294_4001, shift, 0xe1a0_0000, 0xef00_0000]);
        let mut cpu = machine(&bytes, false);
        let (mut jit, epoch, block) = compile_test_block(&mut cpu);
        let mut reference = machine(&bytes, false);
        reference.mem.write_log = Some(Vec::new());
        for input in [
            0u32,
            1,
            2,
            0x4000_0000,
            0x7fff_ffff,
            0x8000_0000,
            0xffff_ffff,
        ] {
            for first in [0u32, 0x7fff_ffff, 0xffff_ffff] {
                cpu.st.r[3] = input;
                cpu.st.r[4] = first;
                cpu.st.r[15] = CODE;
                reference.st = cpu.st;
                assert_eq!(
                    jit.execute(&cpu.mem, &mut cpu.st, CODE + 12, 64, epoch, block),
                    Some((CODE + 12, 3)),
                );
                assert_eq!(reference.run(64, CODE + 12), Stop::Until);
                assert_eq!(cpu.st.r[..15], reference.st.r[..15]);
                assert_eq!(cpu.st.cpsr(), reference.st.cpsr());
            }
        }
    }

    // The exact last-key path instruction. Consume C immediately in a branch.
    let bytes = thumb(&[0x085a, 0xbf00, 0xd200, 0x2006, 0xdf00]);
    let mut cpu = machine(&bytes, true);
    let (mut jit, epoch, block) = compile_test_block(&mut cpu);
    for input in [0u32, 1, 2, 3, 0x8000_0001, 0xffff_ffff] {
        cpu.st.r[3] = input;
        cpu.st.r[15] = CODE;
        let next = if input & 1 != 0 { CODE + 8 } else { CODE + 6 };
        assert_eq!(
            jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 64, epoch, block),
            Some((next, 3)),
        );
        assert_eq!(cpu.st.r[2], input >> 1);
        assert_eq!(cpu.st.c, input & 1 != 0);
    }
}

#[test]
fn compiled_dual_transfers_and_tls_reads_use_live_state() {
    // Thumb adr r4,#0x20; mrc p15,0,r0,c13,c0,3; mrc p15,0,r1,c13,c0,2;
    // strd r0,r1,[r3,#8]!; ldrd r2,r5,[r3],#8; strd r0,r1,[r3,#0]!; svc.
    let bytes = thumb(&[
        0xa408, 0xee1d, 0x0f70, 0xee1d, 0x1f50, 0xe9e3, 0x0102, 0xe8f3, 0x2502, 0xe9e3, 0x0100,
        0xdf00,
    ]);
    let mut cpu = machine(&bytes, true);
    assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
    let (mut jit, epoch, block) = compile_test_block(&mut cpu);
    let mut reference = machine(&bytes, true);
    assert!(reference.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
    reference.mem.write_log = Some(Vec::new());
    for offset in [0, 1, 2, 3, 4, 0xfe8] {
        cpu.st.r[15] = CODE;
        cpu.st.r[3] = DATA + offset;
        cpu.st.tls_ro = 0x8901_abcd ^ offset;
        cpu.st.tls_rw = 0x7654_3210 ^ offset;
        reference.st = cpu.st;
        assert_eq!(
            jit.execute(&cpu.mem, &mut cpu.st, CODE + 22, 64, epoch, block),
            Some((CODE + 22, 6)),
        );
        assert_eq!(reference.run(64, CODE + 22), Stop::Until);
        assert_eq!(cpu.st.r[..15], reference.st.r[..15]);
        assert_eq!(cpu.st.r[4], CODE + 0x24);
        assert_eq!(cpu.st.r[3], DATA + offset + 16);
        assert_eq!(cpu.st.r[2], cpu.st.tls_ro);
        assert_eq!(cpu.st.r[5], cpu.st.tls_rw);
        for relative in [8, 12, 16, 20] {
            assert_eq!(
                cpu.mem.read32(DATA + offset + relative).unwrap(),
                reference.mem.read32(DATA + offset + relative).unwrap()
            );
        }
    }
}

#[test]
fn dual_transfer_cross_page_guard_preserves_partial_faults() {
    // movs r0,#3; movs r1,#4; strd r0,r1,[r3]; svc.
    let bytes = thumb(&[0x2003, 0x2104, 0xe9c3, 0x0100, 0xdf00]);
    let mut cpu = machine(&bytes, true);
    assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
    let (mut jit, epoch, block) = compile_test_block(&mut cpu);
    cpu.st.r[15] = CODE;
    let boundary = DATA + PAGE as u32;
    cpu.st.r[3] = boundary - 4;
    assert_eq!(
        jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 64, epoch, block),
        Some((CODE + 4, 2)),
    );
    assert_eq!(cpu.mem.read32(boundary - 4).unwrap(), 0);
    cpu.st.r[15] = CODE + 4;
    assert_eq!(cpu.run(64, NO_STOP_ADDRESS), Stop::Fault);
    assert_eq!(cpu.last_fault.address, boundary);
    assert_eq!(cpu.mem.read32(boundary - 4).unwrap(), 3);

    // movs r0,#3; movs r1,#4; ldrd r0,r1,[r3]; svc.
    let bytes = thumb(&[0x2003, 0x2104, 0xe9d3, 0x0100, 0xdf00]);
    let mut cpu = machine(&bytes, true);
    assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
    assert!(cpu.mem.write32(boundary - 4, 199).is_ok());
    let (mut jit, epoch, block) = compile_test_block(&mut cpu);
    cpu.st.r[15] = CODE;
    cpu.st.r[3] = boundary - 4;
    assert_eq!(
        jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 64, epoch, block),
        Some((CODE + 4, 2)),
    );
    cpu.st.r[15] = CODE + 4;
    assert_eq!(cpu.run(64, NO_STOP_ADDRESS), Stop::Fault);
    assert_eq!(cpu.last_fault.address, boundary);
    assert_eq!(&cpu.st.r[..2], &[3, 4]);
}

#[test]
fn native_uniform_it_alu_matches_objc_search_paths() {
    // cmp r0,r1; itttt lo and the four arithmetic arms from the stock method search.
    // LSRS immediately overwrites the shared condition after the join.
    let bytes = thumb(&[
        0x4288, 0xbf3f, 0xeb02, 0x0242, 0xeb0c, 0x0082, 0xf100, 0x0c0c, 0x3b01, 0x085b, 0xdf00,
    ]);
    let mut cpu = machine(&bytes, true);
    let (mut jit, epoch, block) = compile_test_block(&mut cpu);
    let mut reference = machine(&bytes, true);
    reference.mem.write_log = Some(Vec::new());
    for (lhs, rhs) in [(0, 1), (1, 0), (0, 0), (1, u32::MAX), (u32::MAX, 1)] {
        for initial in [0u32, 1, 2, 0x7fff_ffff, 0x8000_0000, u32::MAX] {
            cpu.st.r[0] = lhs;
            cpu.st.r[1] = rhs;
            cpu.st.r[2] = initial;
            cpu.st.r[3] = initial;
            cpu.st.r[12] = initial;
            cpu.st.r[15] = CODE;
            reference.st = cpu.st;
            assert_eq!(
                jit.execute(&cpu.mem, &mut cpu.st, CODE + 20, 64, epoch, block),
                Some((CODE + 20, 7)),
            );
            assert_eq!(reference.run(64, CODE + 20), Stop::Until);
            assert_eq!(cpu.st.r[..15], reference.st.r[..15]);
            assert_eq!(cpu.st.cpsr(), reference.st.cpsr());
        }
    }
    // Guest instructions and IT state remain observable if stepping inside the group.
    assert_eq!(
        jit.execute(&cpu.mem, &mut cpu.st, CODE + 8, 64, epoch, block),
        None
    );
}

#[test]
fn native_uniform_it_excludes_pc_loads_and_mixed_predicates() {
    for bytes in [
        thumb(&[0x4288, 0xbf14, 0x2203, 0x2204, 0xdf00]), // ITE NE
        thumb(&[0x4288, 0xbf1c, 0xf8d3, 0xf000, 0x2204, 0xdf00]), // LDR PC
    ] {
        let mut cpu = machine(&bytes, true);
        let mut jit = super::Jit::default();
        let epoch = cpu.mem.code_epoch();
        assert_eq!(jit.compile(&mut cpu.mem, CODE, true, epoch, None, false), None);
    }
}

#[test]
fn single_it_load_can_exit_before_access_or_skip_an_unmapped_address() {
    // CMP r0,#0 / IT EQ / LDREQ r2,[r3] / MOV r2,r1 / SVC
    let mut cpu = machine(&thumb(&[0x2800, 0xbf08, 0x681a, 0x460a, 0xdf00]), true);
    let (mut jit, epoch, block) = compile_test_block(&mut cpu);
    cpu.st.r[15] = CODE;
    cpu.st.r[0] = 1;
    cpu.st.r[1] = 7;
    assert_eq!(
        jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 4, epoch, block),
        Some((CODE + 8, 4))
    );
    assert_eq!((cpu.st.r[2], cpu.st.it), (7, 0));
    cpu.st.r[0] = 0;
    assert_eq!(
        jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 4, epoch, block),
        Some((CODE + 4, 2))
    );
    assert_eq!((cpu.st.it, cpu.st.z), (0x08, true));
}

#[test]
fn thumb_it_memory_skips_false_predicates_and_resumes_at_either_access() {
    // CMP r0,#0 / ITT NE / LDRNE r2,[r3] / STRNE r2,[r4] / SVC
    let mut cpu = machine(&thumb(&[0x2800, 0xbf1c, 0x681a, 0x6022, 0xdf00]), true);
    warm(&mut cpu, 5); // Both addresses are unmapped, but neither is touched.
    assert!(cpu.mem.map(DATA, 2 * PAGE, (PROT_R | PROT_W) as u32));
    let cross = DATA + PAGE as u32 - 2;
    cpu.mem.write32(cross, 0x12345678).unwrap();
    cpu.st.r[0] = 1;
    cpu.st.r[3] = cross;
    cpu.st.r[4] = DATA;
    assert_eq!(run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS), (Stop::Svc, 5));
    assert_eq!(cpu.mem.read32(DATA).unwrap(), 0x12345678);
    assert_eq!(cpu.st.it, 0);
    cpu.st.r[3] = DATA;
    cpu.st.r[4] = 0;
    cpu.st.r[2] = 0;
    assert_eq!(run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS), (Stop::Fault, 3));
    assert_eq!((cpu.st.r[2], cpu.st.r[15], cpu.st.it), (0x12345678, CODE + 6, 0x18));
    assert_eq!(cpu.last_fault.access, ACCESS_WRITE);
    cpu.st.it = 0;
    cpu.st.r[3] = 0;
    assert_eq!(run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS), (Stop::Fault, 2));
    assert_eq!((cpu.st.r[15], cpu.st.it, cpu.last_fault.access), (CODE + 4, 0x1c, ACCESS_READ));
}

#[test]
fn thumb_it_palette_lookup_compiles_both_halfword_accesses() {
    // LDRB r3,[r4,#1] / CMP r3,#0 / ITT NE / LDRH r2,[r5,r3,LSL #1] / STRH r2,[r8,#2]
    let code = thumb(&[0x7863, 0x2b00, 0xbf1c, 0xf835, 0x2013, 0xf8a8, 0x2002, 0xdf00]);
    let mut cpu = machine(&code, true);
    assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
    cpu.st.r[4] = DATA;
    cpu.st.r[5] = DATA + 16;
    cpu.st.r[8] = DATA + 1024;
    let (mut jit, epoch, block) = compile_test_block(&mut cpu);
    for index in [0, 255, 1, 0] {
        cpu.st.r[15] = CODE;
        cpu.mem.write8(DATA + 1, index).unwrap();
        cpu.mem.write16(DATA + 16 + 2 * u32::from(index), 0xf807).unwrap();
        cpu.mem.write16(DATA + 1026, 0xabcd).unwrap();
        assert_eq!(
            jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 5, epoch, block),
            Some((CODE + 14, 5))
        );
        assert_eq!(cpu.st.z, index == 0);
        assert_eq!(cpu.mem.read16(DATA + 1026).unwrap(), if index == 0 { 0xabcd } else { 0xf807 });
    }
}

#[test]
fn thumb_it_guard_preserves_prior_store_and_writeback() {
    // CMP r0,#0 / ITT NE / STRNE r2,[r3],#4 / LDRNE r1,[r4] / SVC
    let mut cpu = machine(&thumb(&[0x2800, 0xbf1c, 0xf843, 0x2b04, 0x6821, 0xdf00]), true);
    assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
    let (mut jit, epoch, block) = compile_test_block(&mut cpu);
    cpu.st.r[15] = CODE;
    cpu.st.r[0] = 1;
    cpu.st.r[2] = 42;
    cpu.st.r[3] = DATA;
    assert_eq!(
        jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 64, epoch, block),
        Some((CODE + 8, 3))
    );
    assert_eq!((cpu.st.it, cpu.st.z), (0x18, false));
    cpu.st.r[15] = CODE + 8;
    cpu.st.r[4] = DATA;
    assert_eq!(cpu.run(64, NO_STOP_ADDRESS), Stop::Svc);
    assert_eq!((cpu.st.r[1], cpu.st.r[3], cpu.st.it), (42, DATA + 4, 0));
}

#[test]
fn warms_sequential_block_after_an_untranslated_instruction() {
    // clz r0,r1; add r0,#2; add r0,#4; add r0,#8; svc 0
    let bytes = arm(&[0xe16f_0f11, 0xe280_0002, 0xe280_0004, 0xe280_0008, 0xef00_0000]);
    let mut cpu = machine(&bytes, false);
    cpu.st.r[1] = 0x8000;
    warm(&mut cpu, 5);
    assert_eq!(cpu.st.r[0], 30);
    assert_eq!(run_from_entry(&mut cpu, 64, CODE + 8), (Stop::Until, 2));
    assert_eq!(cpu.st.r[0], 18);
}

#[test]
fn warms_only_after_the_last_thumb_predicate() {
    // cmp r0,#0; it eq; moveq r1,#7; adds r2,#1; adds r2,#2; adds r2,#4; svc.
    let bytes = thumb(&[0x2800, 0xbf08, 0x2107, 0x3201, 0x3202, 0x3204, 0xdf00]);
    let mut cpu = machine(&bytes, true);
    warm(&mut cpu, 7);
    assert_eq!((cpu.st.r[1], cpu.st.r[2], cpu.st.it), (7, WARM_RUNS * 7, 0));
    cpu.st.r[0] = 1;
    cpu.st.r[1] = 0;
    assert_eq!(run_from_entry(&mut cpu, 64, CODE + 8), (Stop::Until, 4));
    assert_eq!((cpu.st.r[1], cpu.st.r[2], cpu.st.it), (0, WARM_RUNS * 7 + 1, 0));
}

#[test]
fn published_blocks_survive_decode_index_eviction_but_not_a_code_patch() {
    let mut cpu = machine(&arm(&[0xe3a0_0001, 0xe280_0002, 0xe280_0004, 0xef00_0000]), false);
    let alias = CODE + (1 << 20);
    assert!(cpu.mem.map(alias, PAGE, (PROT_R | PROT_W | PROT_X) as u32));
    assert!(cpu.mem.write_raw(alias, &arm(&[0xe3a0_0010, 0xe280_0002, 0xe280_0004, 0xef00_0000])));
    assert!(cpu.mem.protect(alias, PAGE, (PROT_R | PROT_X) as u32));
    warm(&mut cpu, 4);
    cpu.st.r[15] = alias;
    assert_eq!(cpu.run(64, NO_STOP_ADDRESS), Stop::Svc);
    assert_eq!(cpu.st.r[0], 22);
    let restored = cpu.jit_restored();
    assert_eq!(run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS), (Stop::Svc, 4));
    assert_eq!(cpu.st.r[0], 7);
    assert_eq!(cpu.jit_restored(), restored + 1);

    assert!(cpu.mem.write_raw(CODE, &0xe3a0_0002u32.to_le_bytes()));
    assert_eq!(run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS), (Stop::Svc, 4));
    assert_eq!(cpu.st.r[0], 8);
    assert_eq!(cpu.jit_restored(), restored + 1);
}

#[test]
fn contiguous_structure_matches_scalar_lanes_and_address_updates() {
    for load in [false, true] {
        for kind in [7u32, 10, 6, 2] {
            for scale in 0..4 {
                for offset_register in [2, 12, 13, 15] {
                    // Use the last D register so the interpreter's modulo-32 ordering is tested.
                    let structure = 0xf44c_f000 | u32::from(load) << 21 | kind << 8
                        | scale << 6 | offset_register;
                    let bytes = arm(&[0xe1a0_0000, 0xe1a0_0000, structure, 0xef00_0000]);
                    let mut cpu = machine(&bytes, false);
                    let mut reference = machine(&bytes, false);
                    for machine in [&mut cpu, &mut reference] {
                        assert!(machine.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
                        let data: Vec<u8> = (41..105).collect();
                        assert!(machine.mem.write_raw(DATA, &data));
                        machine.st.r[2] = 135;
                        machine.st.r[12] = DATA + 5;
                        for (index, reg) in machine.st.d.iter_mut().enumerate() {
                            *reg = 0x0123_4567_89ab_cdefu64.rotate_right(index as u32);
                        }
                    }
                    reference.mem.write_log = Some(Vec::new());
                    let (mut jit, epoch, block) = compile_test_block(&mut cpu);
                    cpu.st.r[15] = CODE;
                    assert_eq!(
                        jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 64, epoch, block),
                        Some((CODE + 12, 3)),
                    );
                    assert_eq!(run_from_entry(&mut reference, 3, NO_STOP_ADDRESS), (Stop::Count, 3));
                    assert_eq!(&cpu.st.r[..15], &reference.st.r[..15]);
                    assert_eq!(cpu.st.d, reference.st.d);
                    for offset in 0..8 {
                        assert_eq!(cpu.mem.read64(DATA + offset * 8).unwrap(), reference.mem.read64(DATA + offset * 8).unwrap());
                    }
                }
            }
        }
    }
}

#[test]
fn contiguous_structure_cross_page_preserves_partial_guest_access() {
    let boundary = DATA + PAGE as u32;
    for load in [false, true] {
        let structure = 0xf40c_022d | u32::from(load) << 21;
        let bytes = arm(&[0xe1a0_0000, 0xe1a0_0000, structure, 0xef00_0000]);
        let mut cpu = machine(&bytes, false);
        assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
        assert!(cpu.mem.write32(boundary - 4, 0x8765_4321).is_ok());
        cpu.st.r[12] = boundary - 4;
        cpu.st.d[0] = 0xaaaa_bbbb_cccc_dddd;
        let (mut jit, epoch, block) = compile_test_block(&mut cpu);
        cpu.st.r[15] = CODE;
        assert_eq!(
            jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 64, epoch, block),
            Some((CODE + 8, 2)),
        );
        assert_eq!(cpu.st.d[0], 0xaaaa_bbbb_cccc_dddd);
        assert_eq!(cpu.mem.read32(boundary - 4).unwrap(), 0x8765_4321);
        cpu.st.r[15] = CODE + 8;
        assert_eq!(cpu.run(64, NO_STOP_ADDRESS), Stop::Fault);
        assert_eq!(cpu.last_fault.address, boundary);
        assert_eq!(cpu.st.r[12], boundary - 4);
        if load {
            assert_eq!(cpu.st.d[0], 0xaaaa_bbbb_8765_4321);
        } else {
            assert_eq!(cpu.mem.read32(boundary - 4).unwrap(), 0xcccc_dddd);
        }
    }
}

#[test]
fn contiguous_thumb_structures_match_the_stock_instruction_words() {
    let bytes = thumb(&[
        0x4600, 0x4600, 0xf90c, 0x022d, 0xf921, 0x022d, 0xf961, 0x222d, 0xdf00,
    ]);
    let mut cpu = machine(&bytes, true);
    assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
    let source: Vec<u8> = (0..64).collect();
    assert!(cpu.mem.write_raw(DATA + 129, &source));
    let original = [0x1234, 0x5678, 0x9abc, 0xdef0];
    cpu.st.d[..4].copy_from_slice(&original);
    cpu.st.r[1] = DATA + 129;
    cpu.st.r[12] = DATA + 3;
    cpu.st.c = true;
    let (mut jit, epoch, block) = compile_test_block(&mut cpu);
    cpu.st.r[15] = CODE;
    assert_eq!(
        jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 64, epoch, block),
        Some((CODE + 16, 5)),
    );
    for (index, expected) in original.into_iter().enumerate() {
        assert_eq!(cpu.mem.read64(DATA + 3 + 8 * index as u32).unwrap(), expected);
    }
    for (index, bytes) in source.chunks_exact(8).enumerate() {
        let register = if index < 4 { index } else { index + 14 };
        assert_eq!(cpu.st.d[register], u64::from_le_bytes(bytes.try_into().unwrap()));
    }
    assert_eq!(cpu.st.r[12], DATA + 35);
    assert_eq!(cpu.st.r[1], DATA + 193);
    assert!(cpu.st.c);
}

#[test]
fn native_pc_relative_add_sub_and_literal_match_interpreter() {
    // ARM: ldr r0,[pc,#-12]; add r1,pc,r0; sub r2,pc,#4; sub r3,r0,pc; svc.
    let arm_code = arm(&[0xe51f_000c, 0xe08f_1000, 0xe24f_2004, 0xe040_300f, 0xef00_0000]);
    // Thumb: nop; ldr.w r0,[pc,#4092]; add r0,pc; nop; svc. The ADD's PC is
    // two bytes past a word boundary, while the preceding LDR aligns its PC.
    let thumb_code = thumb(&[0xbf00, 0xf8df, 0x0ffc, 0x4478, 0xbf00, 0xdf00]);
    for (bytes, thumb_mode, literal, until) in [
        (arm_code, false, CODE - 4, CODE + 16),
        (thumb_code, true, CODE + PAGE as u32, CODE + 10),
    ] {
        let mut next = machine(&bytes, thumb_mode);
        let mut reference = machine(&bytes, thumb_mode);
        reference.mem.write_log = Some(Vec::new());
        let page = literal & !(PAGE as u32 - 1);
        for cpu in [&mut next, &mut reference] {
            assert!(cpu.mem.map(page, PAGE, (PROT_R | PROT_W) as u32));
        }
        let (mut jit, epoch, id) = compile_test_block(&mut next);
        for value in [0x0000_1234, 0xffff_fedc] {
            next.st.r[..4].fill(0);
            next.st.r[15] = CODE;
            next.st.n = true;
            next.st.c = true;
            next.st.v = true;
            reference.st = next.st;
            for cpu in [&mut next, &mut reference] {
                cpu.mem.write32(literal, value).unwrap();
            }
            assert_eq!(next.mem.code_epoch(), epoch);
            assert_eq!(jit.execute(&next.mem, &mut next.st, until, 64, epoch, id), Some((until, 4)));
            assert_eq!(reference.run(64, until), Stop::Until);
            assert_eq!(next.st.r[..15], reference.st.r[..15]);
            assert_eq!(next.st.cpsr(), reference.st.cpsr());
            if thumb_mode {
                assert_eq!(next.st.r[0], value.wrapping_add(CODE + 10));
            } else {
                assert_eq!(&next.st.r[..4], &[value, value.wrapping_add(CODE + 12), CODE + 12, value.wrapping_sub(CODE + 20)]);
            }
        }
        for cpu in [&mut next, &mut reference] {
            assert!(cpu.mem.protect(page, PAGE, PROT_W as u32));
            cpu.st.r[15] = CODE;
        }
        assert_eq!(next.mem.code_epoch(), epoch);
        assert_eq!(
            jit.execute(&next.mem, &mut next.st, NO_STOP_ADDRESS, 64, epoch, id),
            thumb_mode.then_some((CODE + 2, 1))
        );
        assert_eq!(reference.run(64, NO_STOP_ADDRESS), Stop::Fault);
        assert_eq!(reference.last_fault.address, literal);
        assert_eq!(reference.last_fault.access, ACCESS_READ);
        assert!(reference.last_fault.protection);
    }
}

#[test]
fn native_pc_relative_literal_continues_through_valid_cross_page_slow_path() {
    // mov r1,#42; ldr r0,[pc,#4083]; add r2,r0,#4; svc.
    let bytes = arm(&[0xe3a0_102a, 0xe59f_0ff3, 0xe280_2004, 0xef00_0000]);
    let mut cpu = machine(&bytes, false);
    let second = CODE + PAGE as u32;
    assert!(cpu.mem.map(second, PAGE, (PROT_R | PROT_W) as u32));
    assert!(cpu.mem.write_raw(second - 1, &[0x11, 0x22, 0x33, 0x44]));
    let (mut jit, epoch, id) = compile_test_block(&mut cpu);
    cpu.st.r[15] = CODE;
    assert_eq!(jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 64, epoch, id), Some((CODE + 4, 1)));
    assert_eq!(cpu.st.r[1], 42);
    warm(&mut cpu, 4);
    assert_eq!(&cpu.st.r[..3], &[0x4433_2211, 42, 0x4433_2215]);

    assert!(cpu.mem.unmap(second, PAGE));
    assert_eq!(cpu.mem.code_epoch(), epoch);
    cpu.st.r[..3].fill(0);
    assert_eq!(run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS), (Stop::Fault, 1));
    assert_eq!(cpu.st.r[15], CODE + 4);
    assert_eq!(&cpu.st.r[..3], &[0, 42, 0]);
    assert_eq!((cpu.last_fault.address, cpu.last_fault.access), (second, ACCESS_READ));
}

#[test]
fn native_import_thunk_loads_live_target_and_switches_arm_thumb_precisely() {
    // The stock import shape reads its own displacement, adds its visible PC,
    // then reads the mutable symbol target through the resulting pointer.
    let bytes = arm(&[
        0xe59f_c004, 0xe08f_c00c, 0xe59c_f000, DATA.wrapping_sub(CODE + 12),
    ]);
    let mut next = machine(&bytes, false);
    let mut reference = machine(&bytes, false);
    reference.mem.write_log = Some(Vec::new());
    for cpu in [&mut next, &mut reference] {
        assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
    }
    let (mut jit, epoch, id) = compile_test_block(&mut next);
    for target in [0x30_002, 0x30_003, 0xffff_ffff] {
        next.st.r[15] = CODE;
        next.st.r[14] = 123;
        next.st.thumb = false;
        next.st.z = true;
        next.st.v = true;
        reference.st = next.st;
        for cpu in [&mut next, &mut reference] {
            cpu.mem.write32(DATA, target).unwrap();
        }
        assert_eq!(next.mem.code_epoch(), epoch);
        assert_eq!(reference.run(3, NO_STOP_ADDRESS), Stop::Count);
        assert_eq!(jit.execute(&next.mem, &mut next.st, NO_STOP_ADDRESS, 64, epoch, id),
            Some((reference.st.r[15], 3)));
        assert_eq!(next.st.r[..15], reference.st.r[..15]);
        assert_eq!(next.st.cpsr(), reference.st.cpsr());
        assert_eq!(next.st.thumb, target & 1 != 0);
        assert_eq!(reference.st.r[15], target & if target & 1 == 0 { !3 } else { !1 });
    }

    next.st.r[15] = CODE;
    next.st.thumb = false;
    assert_eq!(jit.execute(&next.mem, &mut next.st, CODE + 8, 64, epoch, id), None);
    assert_eq!(jit.execute(&next.mem, &mut next.st, NO_STOP_ADDRESS, 2, epoch, id), None);
    assert!(next.mem.protect(DATA, PAGE, PROT_W as u32));
    assert_eq!(next.mem.code_epoch(), epoch);
    assert_eq!(jit.execute(&next.mem, &mut next.st, NO_STOP_ADDRESS, 64, epoch, id),
        Some((CODE + 8, 2)));
    assert_eq!((next.st.r[12], next.st.r[14], next.st.thumb), (DATA, 123, false));
    next.st.r[15] = CODE + 8;
    assert_eq!(next.run(64, NO_STOP_ADDRESS), Stop::Fault);
    assert_eq!((next.last_fault.address, next.last_fault.access), (DATA, ACCESS_READ));
    assert!(next.last_fault.protection);
}

#[test]
fn native_thumb_load_pc_preserves_mode_on_a_cross_page_fallback() {
    // nop; nop; ldr.w pc,[r0]
    let bytes = thumb(&[0xbf00, 0xbf00, 0xf8d0, 0xf000]);
    let mut cpu = machine(&bytes, true);
    assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
    let (mut jit, epoch, id) = compile_test_block(&mut cpu);
    cpu.st.r[15] = CODE;
    cpu.st.r[0] = DATA + PAGE as u32 - 1;
    assert_eq!(jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 64, epoch, id),
        Some((CODE + 4, 2)));
    assert!(cpu.st.thumb);
    cpu.st.r[0] = DATA;
    cpu.mem.write32(DATA, 0x30_002).unwrap();
    assert_eq!(jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 64, epoch, id),
        Some((0x30_000, 3)));
    assert!(!cpu.st.thumb);
}

#[test]
fn native_single_it_matches_taken_and_skipped_infallible_arm() {
    // cmp r0,#0; it eq; moveq r1,#7; mov r2,r1; svc 0.
    // The 16-bit MOV must preserve CMP's flags inside IT even though it sets flags outside IT.
    let code = thumb(&[0x2800, 0xbf08, 0x2107, 0x460a, 0xdf00]);
    let mut cpu = machine(&code, true);
    let (mut jit, epoch, block) = compile_test_block(&mut cpu);
    let mut reference = machine(&code, true);
    reference.mem.write_log = Some(Vec::new());
    for (value, result) in [(0, 7), (1, 0x8000_0000), (u32::MAX, 0x8000_0000)] {
        cpu.st.r[..3].copy_from_slice(&[value, 0x8000_0000, 0]);
        cpu.st.r[15] = CODE;
        cpu.st.q = true;
        cpu.st.ge = 0b1011;
        reference.st = cpu.st;
        assert_eq!(
            jit.execute(&cpu.mem, &mut cpu.st, CODE + 8, 64, epoch, block),
            Some((CODE + 8, 4))
        );
        assert_eq!(reference.run(64, CODE + 8), Stop::Until);
        assert_eq!(&cpu.st.r[..3], &[value, result, result]);
        assert_eq!(cpu.st.r[..15], reference.st.r[..15]);
        assert_eq!(cpu.st.cpsr(), reference.st.cpsr());
        assert_eq!(cpu.st.it, 0);
    }
}

#[test]
fn native_single_it_exposes_interior_stop_budget_and_breakpoint() {
    let code = thumb(&[0x2800, 0xbf08, 0x2107, 0x460a, 0xdf00]);
    let mut cpu = machine(&code, true);
    warm(&mut cpu, 5);
    let arm = CODE + 4;
    for input in [0, 1] {
        cpu.st.it = 0;
        cpu.st.r[0] = input;
        cpu.st.r[1] = 81;
        assert_eq!(run_from_entry(&mut cpu, 64, arm), (Stop::Until, 2));
        assert_eq!((cpu.st.r[15], cpu.st.r[1], cpu.st.it), (arm, 81, 0x08));
        cpu.st.it = 0;
        assert_eq!(
            run_from_entry(&mut cpu, 2, NO_STOP_ADDRESS),
            (Stop::Count, 2)
        );
        assert_eq!((cpu.st.r[15], cpu.st.r[1], cpu.st.it), (arm, 81, 0x08));
    }
    cpu.breaks.insert(arm);
    cpu.mark(arm);
    for (input, result) in [(0, 7), (1, 81)] {
        // Finish each stopped arm before resetting the entry; its IT state belongs to the arm.
        cpu.st.it = 0;
        cpu.st.r[0] = input;
        cpu.st.r[1] = 81;
        assert_eq!(
            run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS),
            (Stop::Break, 2)
        );
        assert_eq!((cpu.st.r[15], cpu.st.r[1], cpu.st.it), (arm, 81, 0x08));
        cpu.skip_break = true;
        assert_eq!(cpu.run(64, NO_STOP_ADDRESS), Stop::Svc);
        assert_eq!((cpu.st.r[1], cpu.st.r[2], cpu.st.it), (result, result, 0));
    }
}

#[test]
fn native_single_it_keeps_existing_block_size_and_arm_guards() {
    for code in [
        thumb(&[0xbf08, 0x2107, 0xdf00]), // only IT and one infallible instruction
        thumb(&[0x2800, 0xbf08, 0x2903, 0x460a, 0xdf00]), // explicit flag-writing CMP arm
    ] {
        let mut cpu = machine(&code, true);
        let mut jit = super::Jit::default();
        let epoch = cpu.mem.code_epoch();
        assert_eq!(
            jit.compile(&mut cpu.mem, CODE, true, epoch, None, false),
            None
        );
    }

    // A following infallible instruction makes three, even when compilation starts on IT.
    let mut cpu = machine(&thumb(&[0xbf08, 0x2107, 0x460a, 0xdf00]), true);
    let (mut jit, epoch, block) = compile_test_block(&mut cpu);
    cpu.st.r[15] = CODE;
    cpu.st.z = true;
    assert_eq!(
        jit.execute(&cpu.mem, &mut cpu.st, CODE + 6, 64, epoch, block),
        Some((CODE + 6, 3))
    );
    assert_eq!((cpu.st.r[1], cpu.st.r[2], cpu.st.it), (7, 7, 0));
}

#[test]
fn compiled_sampled_thumb_bitfields_produce_expected_values() {
    // These BFI, BFC and UBFX encodings were sampled in the iOS 6 tiny allocator.
    // MOV places the source in the emitter's cached-result register before the insertion.
    let bytes = thumb(&[
        0x4639, 0xf361, 0x0013, 0xf36f, 0x0213, 0xf3c1, 0x1304, 0xdf00,
    ]);
    let mut cpu = machine(&bytes, true);
    let (mut jit, epoch, block) = compile_test_block(&mut cpu);
    cpu.st.r[15] = CODE;
    cpu.st.r[0] = 305_419_896;
    cpu.st.r[2] = 2_882_400_001;
    cpu.st.r[7] = 3_735_928_559;
    cpu.st.n = true;
    cpu.st.c = true;
    cpu.st.v = true;
    cpu.st.q = true;
    cpu.st.ge = 0b1011;
    let flags = cpu.st.cpsr();
    assert_eq!(
        jit.execute(&cpu.mem, &mut cpu.st, CODE + 14, 64, epoch, block),
        Some((CODE + 14, 4))
    );
    assert_eq!(
        &cpu.st.r[..4],
        &[306_036_463, 3_735_928_559, 2_881_486_848, 14]
    );
    assert_eq!(cpu.st.cpsr(), flags);
}

#[test]
fn compiled_arm_and_thumb_bitfields_match_every_field_width() {
    let mut random = 0x9a04_61f7u32;
    let mut next_word = || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random
    };
    for thumb_mode in [false, true] {
        let mut cpu = machine(&[0; 40], thumb_mode);
        let mut reference = machine(&[0; 40], thumb_mode);
        reference.mem.write_log = Some(Vec::new());
        for lsb in 0..32u32 {
            for width in 1..=32 - lsb {
                let msb = lsb + width - 1;
                let bytes = if thumb_mode {
                    let position = (lsb >> 2) << 12 | (lsb & 3) << 6;
                    thumb(&[
                        0xf361,
                        (position | msb) as u16, // bfi r0,r1
                        0xf36f,
                        (position | 2 << 8 | msb) as u16, // bfc r2
                        0xf3ce,
                        (position | 14 << 8 | (width - 1)) as u16, // ubfx lr,lr
                        0xdf00,
                    ])
                } else {
                    arm(&[
                        0xe7c0_0011 | msb << 16 | lsb << 7,         // bfi r0,r1
                        0xe7c0_201f | msb << 16 | lsb << 7,         // bfc r2
                        0xe7e0_e05e | (width - 1) << 16 | lsb << 7, // ubfx lr,lr
                        0xef00_0000,
                    ])
                };
                assert!(cpu.mem.write_raw(CODE, &bytes));
                assert!(reference.mem.write_raw(CODE, &bytes));
                let (mut jit, epoch, block) = compile_test_block(&mut cpu);
                for register in &mut cpu.st.r[..15] {
                    *register = next_word();
                }
                cpu.st.r[15] = CODE;
                cpu.st.set_apsr(next_word(), true, true);
                reference.st = cpu.st;
                let mask = ((1u64 << width) - 1) as u32;
                let expected = [
                    (cpu.st.r[0] & !(mask << lsb)) | ((cpu.st.r[1] & mask) << lsb),
                    cpu.st.r[2] & !(mask << lsb),
                    cpu.st.r[14] >> lsb & mask,
                ];
                let flags = cpu.st.cpsr();
                assert_eq!(
                    jit.execute(&cpu.mem, &mut cpu.st, CODE + 12, 64, epoch, block),
                    Some((CODE + 12, 3))
                );
                assert_eq!(reference.run(64, CODE + 12), Stop::Until);
                assert_eq!([cpu.st.r[0], cpu.st.r[2], cpu.st.r[14]], expected);
                assert_eq!(cpu.st.r[..15], reference.st.r[..15]);
                assert_eq!(cpu.st.cpsr(), reference.st.cpsr());
                assert_eq!(cpu.st.cpsr(), flags);
            }
        }
    }
}

#[test]
fn compiled_arm_bitfields_preserve_pending_flags_and_self_insert() {
    // ADDS leaves native NZCV live and caches its result in r3. The NE BFI aliases
    // its operands in r3, while the EQ BFC must run only on the opposite path.
    let bytes = arm(&[
        0xe290_3001,
        0x17c7_3213,
        0x07c7_421f,
        0xe7e3_50d3,
        0xef00_0000,
    ]);
    let mut cpu = machine(&bytes, false);
    let (mut jit, epoch, block) = compile_test_block(&mut cpu);
    let mut reference = machine(&bytes, false);
    reference.mem.write_log = Some(Vec::new());
    for input in [0, u32::MAX, i32::MAX as u32, 0x8000_0000] {
        cpu.st.r[15] = CODE;
        cpu.st.r[..6].copy_from_slice(&[input, 0, 0, 0x1234_5678, 0x8765_4321, 0]);
        reference.st = cpu.st;
        assert_eq!(
            jit.execute(&cpu.mem, &mut cpu.st, CODE + 16, 64, epoch, block),
            Some((CODE + 16, 4))
        );
        assert_eq!(reference.run(64, CODE + 16), Stop::Until);
        assert_eq!(cpu.st.r[..15], reference.st.r[..15]);
        assert_eq!(cpu.st.cpsr(), reference.st.cpsr());
    }
}

#[test]
fn bitfield_jit_rejects_invalid_widths_and_guest_pc_or_sp() {
    use crate::inst::{Inst, Op};
    for op in [Op::Bfi, Op::Bfc, Op::Ubfx] {
        let mut i = Inst::new(op, 4);
        assert!(!super::emit::supports(&i));
        i.b = 32;
        assert!(super::emit::supports(&i));
        i.a = 1;
        assert!(!super::emit::supports(&i));
        i.a = 32;
        i.b = 1;
        assert!(!super::emit::supports(&i));
        i.a = 31;
        assert!(super::emit::supports(&i));
        for excluded in [13, 15] {
            i.rd = excluded;
            assert!(!super::emit::supports(&i));
            i.rd = 14;
            i.rn = excluded;
            assert_eq!(super::emit::supports(&i), op == Op::Bfc);
        }
    }
}

#[test]
fn native_extend_matches_arm_thumb_rotations_addends_aliases_and_conditions() {
    use crate::inst::{Op, EXT_SXTB, EXT_SXTH, EXT_UXTB, EXT_UXTB16, EXT_UXTH};

    for (kind, arm_kind) in [
        (EXT_SXTH, 11),
        (EXT_UXTH, 15),
        (EXT_SXTB, 10),
        (EXT_UXTB, 14),
        (EXT_UXTB16, 12),
    ] {
        for rotate in 0..4 {
            for (rd, rn, rm) in [(3, 15, 0), (0, 15, 0), (0, 1, 0), (1, 1, 0), (0, 0, 0)] {
                if kind == EXT_UXTB16 && rn != 15 {
                    continue;
                }
                for (thumb_mode, condition) in [(true, 14), (false, 0), (false, 14)] {
                    let code = if thumb_mode {
                        let first = 0xfa00 | u16::from(kind) << 4 | rn as u16;
                        let second = 0xf080 | (rd as u16) << 8 | (rotate as u16) << 4 | rm as u16;
                        let decoded = crate::thumb::decode32(u32::from(first), u32::from(second));
                        assert_eq!((decoded.op, decoded.a, decoded.b), (Op::Extend, kind, rotate as u8 * 8));
                        // Move the source to itself, leaving its value in the emitter's result register.
                        thumb(&[0x4600 | (rm as u16) << 3 | rm as u16, first, second, 0xbf00, 0xdf00])
                    } else {
                        let word = (condition as u32) << 28 | 0x0600_0070
                            | (arm_kind as u32) << 20 | (rn as u32) << 16 | (rd as u32) << 12
                            | (rotate as u32) << 10 | rm as u32;
                        let decoded = crate::arm::decode(word);
                        assert_eq!((decoded.op, decoded.a, decoded.b), (Op::Extend, kind, rotate as u8 * 8));
                        arm(&[0xe1a0_0000 | (rm as u32) << 12 | rm as u32, word, 0xe1a0_2002, 0xef00_0000])
                    };
                    let exit = CODE + if thumb_mode { 8 } else { 12 };
                    let mut candidate = machine(&code, thumb_mode);
                    let mut reference = machine(&code, thumb_mode);
                    reference.mem.write_log = Some(Vec::new());
                    let (mut jit, epoch, id) = compile_test_block(&mut candidate);
                    for (source, addend, z) in [
                        (0xfe12_80f1, 0xffff_ffff, true),
                        (0x7280_ab15, 0x1000_0000, false),
                        (0xff00_ff00, 0x0000_1177, false),
                        (0, 0, true),
                    ] {
                        candidate.st.r[0] = source;
                        candidate.st.r[1] = addend;
                        candidate.st.r[3] = 0x1234_5678;
                        candidate.st.r[15] = CODE;
                        candidate.st.z = z;
                        candidate.st.n = true;
                        candidate.st.c = true;
                        candidate.st.v = false;
                        reference.st = candidate.st;
                        assert_eq!(jit.execute(&candidate.mem, &mut candidate.st, exit, 64, epoch, id),
                            Some((exit, 3)));
                        assert_eq!(reference.run(64, exit), Stop::Until);
                        assert_eq!(candidate.st.r[..15], reference.st.r[..15],
                            "kind={kind} rotate={rotate} Thumb={thumb_mode} rd={rd} rn={rn} rm={rm}");
                        assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
                    }
                }
            }
        }
    }
}

#[test]
fn native_multiply_matches_wrapping_math_aliases_flags_and_arm_conditions() {
    use crate::inst::{Op, S_OUTSIDE_IT};

    for (rd, rn, rm, ra) in [(3, 0, 1, 2), (0, 0, 1, 2), (1, 0, 1, 0), (2, 0, 1, 2), (0, 0, 0, 0)] {
        for accumulator in [false, true] {
            let op = if accumulator { Op::Mla } else { Op::Mul };
            for (thumb_mode, condition, set_flags) in
                [(true, 14, false), (false, 14, false), (false, 14, true), (false, 0, true),
                    (false, 1, true), (false, 6, false)]
            {
                let arm_exit = CODE + 24;
                let thumb_exit = CODE + 10;
                let (code, exit, retired) = if thumb_mode {
                    let first = 0xfb00 | rn as u16;
                    let second = ((if accumulator { ra } else { 15 }) as u16) << 12
                        | (rd as u16) << 8 | rm as u16;
                    let decoded = crate::thumb::decode32(u32::from(first), u32::from(second));
                    assert_eq!((decoded.op, decoded.rd, decoded.rn, decoded.rm), (op, rd, rn, rm));
                    if accumulator {
                        assert_eq!(decoded.rs, ra);
                    }
                    // ADDS produces pending C/V. The following MOV supplies a
                    // recent value both as a multiply input and, in some cases, accumulator.
                    let recent = if accumulator { ra } else { rn };
                    let move_reg = 0x4600 | (recent as u16) << 3 | recent as u16;
                    (thumb(&[0x3701, move_reg, first, second, 0xbf00, 0xdf00]), thumb_exit, 4)
                } else {
                    let word = (condition as u32) << 28 | u32::from(accumulator) << 21
                        | u32::from(set_flags) << 20 | (rd as u32) << 16
                        | ((if accumulator { ra } else { 0 }) as u32) << 12
                        | (rm as u32) << 8 | 0x90 | rn as u32;
                    let decoded = crate::arm::decode(word);
                    assert_eq!((decoded.op, decoded.rd, decoded.rn, decoded.rm), (op, rd, rn, rm));
                    assert_eq!(decoded.s != 0, set_flags);
                    if accumulator {
                        assert_eq!(decoded.rs, ra);
                    }
                    let recent = u32::from(if accumulator { ra } else { rn });
                    // ADDS; MOV; multiply; MOVCS; MOVVS; MOVNE; SVC. Observe
                    // both the new N/Z and the prior C/V in guest registers.
                    (arm(&[0xe297_7001, 0xe1a0_0000 | recent << 12 | recent, word,
                        0x23a0_8007, 0x63a0_9009, 0x13a0_a00b, 0xef00_0000]), arm_exit, 6)
                };
                let mut candidate = machine(&code, thumb_mode);
                let mut reference = machine(&code, thumb_mode);
                reference.mem.write_log = Some(Vec::new());
                let (mut jit, epoch, id) = compile_test_block(&mut candidate);
                for (operands, prior) in [
                    ([0xffff_ffff, 2, 0xffff_ffff], 0xffff_ffff),
                    ([0x8000_0000, 0, 7], 0x7fff_ffff),
                    ([0x8000_0000, 2, 0xffff_ffff], 0x8000_0000),
                    ([0x4000_0000, 4, 0], 0),
                    ([0, 0, 0], 0x7fff_ffff),
                ] {
                    candidate.st.r[..15].fill(0x1234_5678);
                    candidate.st.r[..3].copy_from_slice(&operands);
                    candidate.st.r[7] = prior;
                    candidate.st.r[15] = CODE;
                    reference.st = candidate.st;
                    assert_eq!(jit.execute(&candidate.mem, &mut candidate.st, exit, 64, epoch, id),
                        Some((exit, retired)));
                    assert_eq!(reference.run(64, exit), Stop::Until);
                    assert_eq!(candidate.st.r[..15], reference.st.r[..15],
                        "Thumb={thumb_mode} cond={condition} flags={set_flags} rd={rd} rn={rn} rm={rm} ra={ra}");
                    assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
                }
            }
        }
    }

    for halfword in [0x4348, 0x4340] {
        let decoded = crate::thumb::decode16(halfword);
        assert_eq!((decoded.op, decoded.s), (Op::Mul, S_OUTSIDE_IT));
        // adds r7,#1; muls r0,rN,r0; nop; svc.
        let code = thumb(&[0x3701, halfword as u16, 0xbf00, 0xdf00]);
        let mut candidate = machine(&code, true);
        let mut reference = machine(&code, true);
        reference.mem.write_log = Some(Vec::new());
        let (mut jit, epoch, id) = compile_test_block(&mut candidate);
        for (left, right, prior) in [(0xffff_ffff, 2, 0xffff_ffff), (0x8000_0000, 2, 0x7fff_ffff),
            (0, 3, 0xffff_ffff), (0x8000_0000, 1, 0x7fff_ffff)]
        {
            candidate.st.r[0] = left;
            candidate.st.r[1] = right;
            candidate.st.r[7] = prior;
            candidate.st.r[15] = CODE;
            reference.st = candidate.st;
            assert_eq!(jit.execute(&candidate.mem, &mut candidate.st, CODE + 6, 64, epoch, id),
                Some((CODE + 6, 3)));
            assert_eq!(reference.run(64, CODE + 6), Stop::Until);
            assert_eq!(candidate.st.r[..15], reference.st.r[..15]);
            assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
        }
    }
}

#[test]
fn muls_in_thumb_it_keeps_the_interpreter_flags() {
    // cmp r7,#0; it eq; mulseq r0,r1,r0; mov r2,r2; svc.
    let code = thumb(&[0x2f00, 0xbf08, 0x4348, 0x4612, 0xdf00]);
    let mut cpu = machine(&code, true);
    for _ in 0..WARM_RUNS {
        cpu.st.r[0] = 0xffff_ffff;
        cpu.st.r[1] = 2;
        cpu.st.r[7] = 0;
        assert_eq!(run_from_entry(&mut cpu, 64, NO_STOP_ADDRESS), (Stop::Svc, 5));
        assert_eq!(cpu.st.r[0], 0xffff_fffe);
        assert!(cpu.st.z && cpu.st.c && !cpu.st.n && !cpu.st.v);
    }
}

#[test]
fn batched_backward_loop_keeps_skips_and_retired_counts_precise() {
    // loop: adds r1,#1; cmp r1,#3; beq skip; adds r2,#1; skip: subs r0,#1;
    //       bne loop; svc 0
    // Only the r1==3 iteration skips the r2 increment.
    let code = thumb(&[0x3101, 0x2903, 0xd000, 0x3201, 0x3801, 0xd1f9, 0xdf00]);
    let mut cpu = machine(&code, true);
    cpu.st.r[0] = 100;
    let initial = cpu.st;
    let mut reference = machine(&code, true);
    reference.st = initial;
    reference.disable_jit_for_test();
    reference.st.r[15] = CODE;
    assert_eq!(reference.run(u64::MAX, CODE + 12), Stop::Until);
    assert_eq!(reference.executed, 599);
    assert_eq!((reference.st.r[0], reference.st.r[1], reference.st.r[2]), (0, 100, 99));

    let (mut jit, epoch, id) = compile_test_block(&mut cpu);
    let result = jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 1024, epoch, id);
    assert_eq!(result, Some((CODE + 12, 599)));
    cpu.st.r[15] = CODE + 12;
    assert_eq!(cpu.st.r[..15], reference.st.r[..15]);
    assert_eq!(cpu.st.cpsr(), reference.st.cpsr());
    assert_eq!(cpu.st.thumb, reference.st.thumb);

    // A shorter budget stops at a loop boundary rather than overshooting it.
    let mut limited = machine(&code, true);
    limited.st.r[0] = 1000;
    let (mut jit, epoch, id) = compile_test_block(&mut limited);
    assert_eq!(
        jit.execute(&limited.mem, &mut limited.st, NO_STOP_ADDRESS, 256, epoch, id),
        Some((CODE, 251))
    );
    assert_eq!((limited.st.r[0], limited.st.r[1], limited.st.r[2]), (958, 42, 41));
}

#[test]
fn batched_loop_memory_exit_reports_all_completed_iterations() {
    // loop: ldr r2,[r1]; adds r1,#4; subs r0,#1; bne loop; svc 0
    let code = thumb(&[0x680a, 0x3104, 0x3801, 0xd1fb, 0xdf00]);
    let mut cpu = machine(&code, true);
    assert!(cpu.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
    cpu.mem.write32(DATA + PAGE as u32 - 4, 0xaabb_ccdd).unwrap();
    cpu.st.r[0] = 100;
    cpu.st.r[1] = DATA + PAGE as u32 - 4;
    cpu.st.r[15] = CODE;
    let (mut jit, epoch, id) = compile_test_block(&mut cpu);
    assert_eq!(
        jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 1024, epoch, id),
        Some((CODE, 4))
    );
    assert_eq!((cpu.st.r[0], cpu.st.r[1], cpu.st.r[2]), (99, DATA + PAGE as u32, 0xaabb_ccdd));

    // A fresh full run warms the block and then batches it; compare with an
    // interpreter-only reference.
    let mut fresh = machine(&code, true);
    assert!(fresh.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
    fresh.mem.write32(DATA + PAGE as u32 - 4, 0xaabb_ccdd).unwrap();
    fresh.st.r[0] = 2000;
    fresh.st.r[1] = DATA;
    fresh.st.r[15] = CODE;
    let mut reference = machine(&code, true);
    assert!(reference.mem.map(DATA, PAGE, (PROT_R | PROT_W) as u32));
    reference.mem.write32(DATA + PAGE as u32 - 4, 0xaabb_ccdd).unwrap();
    reference.st = fresh.st;
    reference.disable_jit_for_test();
    let candidate_stop = fresh.run(u64::MAX, NO_STOP_ADDRESS);
    let reference_stop = reference.run(u64::MAX, NO_STOP_ADDRESS);
    assert_eq!(candidate_stop, Stop::Fault);
    assert_eq!(candidate_stop, reference_stop);
    assert_eq!(fresh.executed, reference.executed);
    assert_eq!(fresh.st.r[..15], reference.st.r[..15]);
    assert_eq!(fresh.st.cpsr(), reference.st.cpsr());
}

#[test]
fn unconditional_forward_branch_reaches_its_label_in_the_same_block() {
    // adds r0,#1; b skip; adds r0,#100; skip: adds r1,#1; svc 0
    let code = thumb(&[0x3001, 0xe000, 0x3064, 0x3101, 0xdf00]);
    let mut cpu = machine(&code, true);
    cpu.st.r[15] = CODE;
    let (mut jit, epoch, id) = compile_test_block(&mut cpu);
    assert_eq!(
        jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 64, epoch, id),
        Some((CODE + 8, 3))
    );
    assert_eq!((cpu.st.r[0], cpu.st.r[1]), (1, 1));
}

#[test]
fn batched_loop_can_start_after_a_block_prefix() {
    // movs r3,#0; loop: adds r2,#1; subs r0,#1; bne loop; adds r3,#1; svc 0
    let code = thumb(&[0x2300, 0x3201, 0x3801, 0xd1fc, 0x3301, 0xdf00]);
    let mut cpu = machine(&code, true);
    cpu.st.r[0] = 100;
    let (mut jit, epoch, id) = compile_test_block(&mut cpu);
    assert_eq!(
        jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 1024, epoch, id),
        Some((CODE + 8, 301))
    );
    assert_eq!((cpu.st.r[0], cpu.st.r[2], cpu.st.r[3]), (0, 100, 0));

    let mut limited = machine(&code, true);
    limited.st.r[0] = 1000;
    let (mut jit, epoch, id) = compile_test_block(&mut limited);
    assert_eq!(
        jit.execute(&limited.mem, &mut limited.st, NO_STOP_ADDRESS, 256, epoch, id),
        Some((CODE + 2, 256))
    );
    assert_eq!((limited.st.r[0], limited.st.r[2]), (915, 85));
}

#[test]
fn cached_high_registers_roundtrip_and_flush() {
    // add r8,r0,#1; add r9,r8,#2; ...; add r14,r13,#64; svc 0
    let code = arm(&[
        0xe280_8001,
        0xe288_9002,
        0xe289_a004,
        0xe28a_b008,
        0xe28b_c010,
        0xe28c_d020,
        0xe28d_e040,
        0xef00_0000,
    ]);
    let mut cpu = machine(&code, false);
    cpu.st.r[0] = 10;
    cpu.st.r[15] = CODE;
    let (mut jit, epoch, id) = compile_test_block(&mut cpu);
    assert_eq!(
        jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 64, epoch, id),
        Some((CODE + 28, 7))
    );
    assert_eq!(
        [cpu.st.r[8], cpu.st.r[9], cpu.st.r[10], cpu.st.r[11], cpu.st.r[12], cpu.st.r[13], cpu.st.r[14]],
        [11, 13, 17, 25, 41, 73, 137]
    );
}

#[test]
fn extended_loop_frame_batches_host_r8_counter() {
    // mov r8,r0; loop: subs r8,r8,#1; bne loop; svc 0
    let code = arm(&[0xe1a0_8000, 0xe258_8001, 0x1aff_fffd, 0xef00_0000]);
    let mut cpu = machine(&code, false);
    cpu.st.r[0] = 100;
    cpu.st.r[15] = CODE;
    let (mut jit, epoch, id) = compile_test_block(&mut cpu);
    assert_eq!(
        jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 1024, epoch, id),
        Some((CODE + 12, 201))
    );
    assert_eq!(cpu.st.r[8], 0);
}

#[test]
fn loop_head_partial_flag_writer_preserves_carry_and_overflow() {
    // loop: sub r0,r0,#1 (no flags); tst r0,r0 (writes NZ only); bne loop; svc
    let code = arm(&[0xe240_0001, 0xe110_0000, 0x1aff_fffc, 0xef00_0000]);
    let mut cpu = machine(&code, false);
    cpu.st.r[0] = 100;
    cpu.st.n = true;
    cpu.st.z = true;
    cpu.st.c = true;
    cpu.st.v = true;
    cpu.st.r[15] = CODE;
    let (mut jit, epoch, id) = compile_test_block(&mut cpu);
    assert_eq!(
        jit.execute(&cpu.mem, &mut cpu.st, NO_STOP_ADDRESS, 1024, epoch, id),
        Some((CODE + 12, 300))
    );
    assert_eq!(cpu.st.r[0], 0);
    assert!(cpu.st.c && cpu.st.v && cpu.st.z && !cpu.st.n);
}

#[test]
fn compiled_count_bits_reverse_bits_extract_and_multiply_subtract() {
    // clz r1,r0; rev r2,r0; rev16 r3,r0; rbit r4,r0; revsh r5,r0;
    // sbfx r6,r0,#4,#8; mls r7,r8,r9,r10; svc
    let bytes = arm(&[
        0xe16f_1f10,
        0xe6bf_2f30,
        0xe6bf_3fb0,
        0xe6ff_4f30,
        0xe6ff_5fb0,
        0xe7a7_6250,
        0xe067_a998,
        0xef00_0000,
    ]);
    for input in [0, 1, 0x1234_5678, 0x8000_0007, u32::MAX] {
        let mut candidate = machine(&bytes, false);
        let (mut jit, epoch, id) = compile_test_block(&mut candidate);
        let mut reference = machine(&bytes, false);
        reference.disable_jit_for_test();
        for cpu in [&mut candidate, &mut reference] {
            cpu.st.r[0] = input;
            cpu.st.r[8] = 7;
            cpu.st.r[9] = 11;
            cpu.st.r[10] = 100;
            cpu.st.r[15] = CODE;
        }
        assert_eq!(
            jit.execute(&candidate.mem, &mut candidate.st, NO_STOP_ADDRESS, 64, epoch, id),
            Some((CODE + 28, 7))
        );
        assert_eq!(reference.run(64, CODE + 28), Stop::Until);
        assert_eq!(candidate.st.r[..15], reference.st.r[..15]);
        assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
        assert_eq!(candidate.st.r[7], 100u32.wrapping_sub(7 * 11));
    }
}

#[test]
fn compiled_long_multiplies_match_interpreter_and_preserve_flags() {
    // umull r2,r3,r0,r1; umlal r2,r3,r0,r1; smull r4,r5,r0,r1; smlal r4,r5,r0,r1; svc
    let bytes = arm(&[
        0xe082_3190,
        0xe0a2_3190,
        0xe0c4_5190,
        0xe0e4_5190,
        0xef00_0000,
    ]);
    for (a, b) in [(1u32, 2u32), (u32::MAX, 2), (0x8000_0000, 3), (0, 0), (0x7fff_ffff, u32::MAX)] {
        let mut candidate = machine(&bytes, false);
        let (mut jit, epoch, id) = compile_test_block(&mut candidate);
        let mut reference = machine(&bytes, false);
        reference.disable_jit_for_test();
        for cpu in [&mut candidate, &mut reference] {
            cpu.st.r[0] = a;
            cpu.st.r[1] = b;
            cpu.st.r[15] = CODE;
        }
        assert_eq!(
            jit.execute(&candidate.mem, &mut candidate.st, NO_STOP_ADDRESS, 64, epoch, id),
            Some((CODE + 16, 4))
        );
        assert_eq!(reference.run(64, CODE + 16), Stop::Until);
        assert_eq!(candidate.st.r[..15], reference.st.r[..15]);
        assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
    }

    // umulls r2,r3,r0,r1; smulls r4,r5,r0,r1; mov r6,r0; svc (N/Z from the 64-bit result)
    let flags = arm(&[0xe092_3190, 0xe0d4_5190, 0xe1a0_6000, 0xef00_0000]);
    let mut candidate = machine(&flags, false);
    candidate.st.c = true;
    candidate.st.v = true;
    let (mut jit, epoch, id) = compile_test_block(&mut candidate);
    let mut reference = machine(&flags, false);
    reference.st = candidate.st;
    reference.disable_jit_for_test();
    for cpu in [&mut candidate, &mut reference] {
        cpu.st.r[0] = 0xffff_ffff;
        cpu.st.r[1] = 2;
        cpu.st.r[15] = CODE;
    }
    assert_eq!(
        jit.execute(&candidate.mem, &mut candidate.st, NO_STOP_ADDRESS, 64, epoch, id),
        Some((CODE + 12, 3))
    );
    assert_eq!(reference.run(64, CODE + 12), Stop::Until);
    assert_eq!(candidate.st.r[..15], reference.st.r[..15]);
    assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
}

#[test]
fn compiled_mcr_tls_write_and_cp15_barriers_match_interpreter() {
    // mcr p15,0,r1,c13,c0,2; mcr p15,0,r0,c7,c10,4; mcr p15,0,r0,c7,c10,4; svc
    let bytes = arm(&[
        0xee0d_1f50,
        0xee07_0f9a,
        0xee07_0f9a,
        0xef00_0000,
    ]);
    let mut candidate = machine(&bytes, false);
    let (mut jit, epoch, id) = compile_test_block(&mut candidate);
    let mut reference = machine(&bytes, false);
    reference.disable_jit_for_test();
    for cpu in [&mut candidate, &mut reference] {
        cpu.st.r[0] = u32::MAX;
        cpu.st.r[1] = 0x1234_5678;
        cpu.st.tls_rw = 0xdead_beef;
        cpu.st.r[15] = CODE;
    }
    assert_eq!(
        jit.execute(&candidate.mem, &mut candidate.st, NO_STOP_ADDRESS, 64, epoch, id),
        Some((CODE + 12, 3))
    );
    assert_eq!(reference.run(64, CODE + 12), Stop::Until);
    assert_eq!(candidate.st.r[..15], reference.st.r[..15]);
    assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
    assert_eq!(candidate.st.tls_rw, 0x1234_5678);
    assert_eq!(candidate.st.tls_rw, reference.st.tls_rw);
}

#[test]
fn compiled_pack_halfword_matches_interpreter_and_preserves_flags() {
    // pkhbt r0,r1,r2,lsl #16; pkhtb r3,r4,r5,asr #8; pkhbt r6,r7,r8; svc
    let bytes = arm(&[
        0xe681_0812,
        0xe684_3455,
        0xe687_6018,
        0xef00_0000,
    ]);
    for (r2, r5, r8) in [
        (0x9abc_def0, 0xdead_beef, 0x5566_7788),
        (0, 0xffff_ffff, 0x8000_0001),
    ] {
        let mut candidate = machine(&bytes, false);
        let (mut jit, epoch, id) = compile_test_block(&mut candidate);
        let mut reference = machine(&bytes, false);
        reference.disable_jit_for_test();
        for cpu in [&mut candidate, &mut reference] {
            cpu.st.r[1] = 0x1234_5678;
            cpu.st.r[2] = r2;
            cpu.st.r[4] = 0x0bad_f00d;
            cpu.st.r[5] = r5;
            cpu.st.r[7] = 0x1122_3344;
            cpu.st.r[8] = r8;
            cpu.st.n = true;
            cpu.st.c = true;
            cpu.st.v = true;
            cpu.st.r[15] = CODE;
        }
        assert_eq!(
            jit.execute(&candidate.mem, &mut candidate.st, NO_STOP_ADDRESS, 64, epoch, id),
            Some((CODE + 12, 3))
        );
        assert_eq!(reference.run(64, CODE + 12), Stop::Until);
        assert_eq!(candidate.st.r[..15], reference.st.r[..15]);
        assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
    }
}

#[test]
fn compiled_umaal_matches_interpreter() {
    // umaal r2,r3,r0,r1; umaal r5,r6,r0,r1; mov r7,r2; svc
    let bytes = arm(&[0xe043_2190, 0xe046_5190, 0xe1a0_7002, 0xef00_0000]);
    for (a, b, high) in [
        (u32::MAX, 2, 5u32),
        (0x8000_0000, 3, 0x1234_5678),
        (0, 0, 0xffff_fffe),
    ] {
        let mut candidate = machine(&bytes, false);
        let (mut jit, epoch, id) = compile_test_block(&mut candidate);
        let mut reference = machine(&bytes, false);
        reference.disable_jit_for_test();
        for cpu in [&mut candidate, &mut reference] {
            cpu.st.r[0] = a;
            cpu.st.r[1] = b;
            cpu.st.r[2] = high;
            cpu.st.r[3] = 0x89ab_cdef;
            cpu.st.r[5] = !high;
            cpu.st.r[6] = 0x1357_9bdf;
            cpu.st.n = true;
            cpu.st.v = true;
            cpu.st.r[15] = CODE;
        }
        assert_eq!(
            jit.execute(&candidate.mem, &mut candidate.st, NO_STOP_ADDRESS, 64, epoch, id),
            Some((CODE + 12, 3))
        );
        assert_eq!(reference.run(64, CODE + 12), Stop::Until);
        assert_eq!(candidate.st.r[..15], reference.st.r[..15]);
        assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
    }
}

#[test]
fn compiled_sxtb16_matches_interpreter() {
    // sxtb16 r2,r0; sxtb16 r3,r0,ror #8; mov r7,r2; svc
    let bytes = arm(&[0xe68f_2070, 0xe68f_3470, 0xe1a0_7002, 0xef00_0000]);
    for input in [0x80ff_7f01u32, 0x8080_8080, 0xffff_ffff, 0] {
        let mut candidate = machine(&bytes, false);
        let (mut jit, epoch, id) = compile_test_block(&mut candidate);
        let mut reference = machine(&bytes, false);
        reference.disable_jit_for_test();
        for cpu in [&mut candidate, &mut reference] {
            cpu.st.r[0] = input;
            cpu.st.c = true;
            cpu.st.v = true;
            cpu.st.r[15] = CODE;
        }
        assert_eq!(
            jit.execute(&candidate.mem, &mut candidate.st, NO_STOP_ADDRESS, 64, epoch, id),
            Some((CODE + 12, 3))
        );
        assert_eq!(reference.run(64, CODE + 12), Stop::Until);
        assert_eq!(candidate.st.r[..15], reference.st.r[..15]);
        assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
    }
}

#[test]
fn compiled_clrex_clears_the_exclusive_monitor() {
    // clrex; mov r1,#5; mov r2,r1; svc
    let bytes = arm(&[0xf57f_f01f, 0xe3a0_1005, 0xe1a0_2001, 0xef00_0000]);
    let mut candidate = machine(&bytes, false);
    let (mut jit, epoch, id) = compile_test_block(&mut candidate);
    let mut reference = machine(&bytes, false);
    reference.disable_jit_for_test();
    for cpu in [&mut candidate, &mut reference] {
        cpu.st.excl_valid = true;
        cpu.st.excl_addr = 0x1234;
        cpu.st.excl_value = 0xfeed_face;
        cpu.st.r[15] = CODE;
    }
    assert_eq!(
        jit.execute(&candidate.mem, &mut candidate.st, NO_STOP_ADDRESS, 64, epoch, id),
        Some((CODE + 12, 3))
    );
    assert_eq!(reference.run(64, CODE + 12), Stop::Until);
    assert_eq!(candidate.st.r[..15], reference.st.r[..15]);
    assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
    assert!(!candidate.st.excl_valid);
}

#[test]
fn compiled_extend_byte16_addend_matches_interpreter() {
    // sxtb16 r2,r0,r3,ror #8; uxtb16 r4,r1,r5,ror #16; mov r7,r2; svc
    let bytes = arm(&[0xe683_2470, 0xe6c5_4870, 0xe1a0_7002, 0xef00_0000]);
    for (value, addend) in [
        (0x80ff_7f01u32, 0x1234_abcd),
        (0x8080_8080, 0xffff_ffff),
        (0x0000_0000, 0x0001_ffff),
    ] {
        let mut candidate = machine(&bytes, false);
        let (mut jit, epoch, id) = compile_test_block(&mut candidate);
        let mut reference = machine(&bytes, false);
        reference.disable_jit_for_test();
        for cpu in [&mut candidate, &mut reference] {
            cpu.st.r[0] = value;
            cpu.st.r[1] = value;
            cpu.st.r[3] = addend;
            cpu.st.r[5] = addend;
            cpu.st.r[15] = CODE;
        }
        assert_eq!(
            jit.execute(&candidate.mem, &mut candidate.st, NO_STOP_ADDRESS, 64, epoch, id),
            Some((CODE + 12, 3))
        );
        assert_eq!(reference.run(64, CODE + 12), Stop::Until);
        assert_eq!(candidate.st.r[..15], reference.st.r[..15]);
        assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
    }
}

#[test]
fn compiled_mrs_msr_roundtrip_apsr_flags() {
    // mrs r2,apsr; msr apsr_nzcvq,r3; mrs r4,apsr; mov r7,r2; svc
    let bytes = arm(&[
        0xe10f_2000,
        0xe128_f003,
        0xe10f_4000,
        0xe1a0_7002,
        0xef00_0000,
    ]);
    let mut candidate = machine(&bytes, false);
    let (mut jit, epoch, id) = compile_test_block(&mut candidate);
    let mut reference = machine(&bytes, false);
    reference.disable_jit_for_test();
    for cpu in [&mut candidate, &mut reference] {
        cpu.st.n = true;
        cpu.st.z = false;
        cpu.st.c = true;
        cpu.st.v = true;
        cpu.st.q = true;
        cpu.st.ge = 0xb;
        cpu.st.r[3] = 0x9000_0000;
        cpu.st.r[15] = CODE;
    }
    assert_eq!(
        jit.execute(&candidate.mem, &mut candidate.st, NO_STOP_ADDRESS, 64, epoch, id),
        Some((CODE + 16, 4))
    );
    assert_eq!(reference.run(64, CODE + 16), Stop::Until);
    assert_eq!(candidate.st.r[..15], reference.st.r[..15]);
    assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
}

#[test]
fn compiled_ssat_usat_saturate_and_set_q() {
    // ssat r2,#8,r0,lsl #2; usat r3,#8,r1,asr #4; ssat r4,#1,r0; svc
    let bytes = arm(&[
        0xe6a7_2110,
        0xe6e8_3251,
        0xe6a0_4010,
        0xef00_0000,
    ]);
    for (r0, r1) in [
        (0x1234_5678u32, 0xffff_ffffu32),
        (0xffff_ffff, 0x0000_1234),
        (0, 0),
    ] {
        let mut candidate = machine(&bytes, false);
        let (mut jit, epoch, id) = compile_test_block(&mut candidate);
        let mut reference = machine(&bytes, false);
        reference.disable_jit_for_test();
        for cpu in [&mut candidate, &mut reference] {
            cpu.st.r[0] = r0;
            cpu.st.r[1] = r1;
            cpu.st.r[2] = 0;
            cpu.st.r[3] = 0;
            cpu.st.r[4] = 0;
            cpu.st.r[15] = CODE;
        }
        assert_eq!(
            jit.execute(&candidate.mem, &mut candidate.st, NO_STOP_ADDRESS, 64, epoch, id),
            Some((CODE + 12, 3))
        );
        assert_eq!(reference.run(64, CODE + 12), Stop::Until);
        assert_eq!(candidate.st.r[..15], reference.st.r[..15]);
        assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
    }
}

#[test]
fn compiled_qadd_family_saturates_and_sets_q() {
    // qadd r2,r0,r1; qsub r3,r0,r1; qdadd r4,r0,r1; qdsub r5,r0,r1; svc
    let bytes = arm(&[
        0xe101_2050,
        0xe121_3050,
        0xe141_4050,
        0xe161_5050,
        0xef00_0000,
    ]);
    for (r0, r1) in [
        (0x7fff_ffffu32, 1u32),
        (0x8000_0000, 1),
        (0x4000_0000, 0x4000_0000),
        (0xffff_ffff, 1),
        (0x1234_5678, 0),
    ] {
        let mut candidate = machine(&bytes, false);
        let (mut jit, epoch, id) = compile_test_block(&mut candidate);
        let mut reference = machine(&bytes, false);
        reference.disable_jit_for_test();
        for cpu in [&mut candidate, &mut reference] {
            cpu.st.r[0] = r0;
            cpu.st.r[1] = r1;
            cpu.st.r[2] = 0;
            cpu.st.r[3] = 0;
            cpu.st.r[4] = 0;
            cpu.st.r[5] = 0;
            cpu.st.r[15] = CODE;
        }
        assert_eq!(
            jit.execute(&candidate.mem, &mut candidate.st, NO_STOP_ADDRESS, 64, epoch, id),
            Some((CODE + 16, 4))
        );
        assert_eq!(reference.run(64, CODE + 16), Stop::Until);
        assert_eq!(candidate.st.r[..15], reference.st.r[..15]);
        assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
    }
}

#[test]
fn compiled_sel_uses_ge_byte_masks() {
    // sel r2,r0,r1; sel r3,r0,r1; mov r7,r2; svc
    let bytes = arm(&[0xe680_2fb1, 0xe680_3fb1, 0xe1a0_7002, 0xef00_0000]);
    for (x, y) in [
        (0x1122_3344u32, 0x5566_7788u32),
        (0xffff_ffff, 0),
        (0, 0xffff_ffff),
    ] {
        for ge in [0u8, 1, 2, 4, 8, 0xa, 0xf] {
            let mut candidate = machine(&bytes, false);
            let (mut jit, epoch, id) = compile_test_block(&mut candidate);
            let mut reference = machine(&bytes, false);
            reference.disable_jit_for_test();
            for cpu in [&mut candidate, &mut reference] {
                cpu.st.r[0] = x;
                cpu.st.r[1] = y;
                cpu.st.ge = ge;
                cpu.st.n = true;
                cpu.st.c = true;
                cpu.st.r[15] = CODE;
            }
            assert_eq!(
                jit.execute(&candidate.mem, &mut candidate.st, NO_STOP_ADDRESS, 64, epoch, id),
                Some((CODE + 12, 3))
            );
            assert_eq!(reference.run(64, CODE + 12), Stop::Until);
            assert_eq!(candidate.st.r[..15], reference.st.r[..15]);
            assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
        }
    }
}

#[test]
fn compiled_ssat16_usat16_saturate_both_lanes() {
    // ssat16 r2,#8,r0; usat16 r3,#8,r1; mov r7,r2; svc
    let bytes = arm(&[0xe6a7_2f30, 0xe6e8_3f31, 0xe1a0_7002, 0xef00_0000]);
    for (r0, r1) in [
        (0x807f_1234u32, 0xffff_7fffu32),
        (0x0102_0304, 0x0000_0000),
        (0xff80_7f7f, 0x8000_0001),
    ] {
        let mut candidate = machine(&bytes, false);
        let (mut jit, epoch, id) = compile_test_block(&mut candidate);
        let mut reference = machine(&bytes, false);
        reference.disable_jit_for_test();
        for cpu in [&mut candidate, &mut reference] {
            cpu.st.r[0] = r0;
            cpu.st.r[1] = r1;
            cpu.st.r[2] = 0;
            cpu.st.r[3] = 0;
            cpu.st.r[7] = 0;
            cpu.st.r[15] = CODE;
        }
        assert_eq!(
            jit.execute(&candidate.mem, &mut candidate.st, NO_STOP_ADDRESS, 64, epoch, id),
            Some((CODE + 12, 3))
        );
        assert_eq!(reference.run(64, CODE + 12), Stop::Until);
        assert_eq!(candidate.st.r[..15], reference.st.r[..15]);
        assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
    }
}

#[test]
fn compiled_movt_preserves_low_half_at_block_start() {
    // movt r2,#0x1234; movt r3,#0x5678; mov r7,r2; svc
    let bytes = arm(&[0xe341_2234, 0xe345_3678, 0xe1a0_7002, 0xef00_0000]);
    let mut candidate = machine(&bytes, false);
    let (mut jit, epoch, id) = compile_test_block(&mut candidate);
    let mut reference = machine(&bytes, false);
    reference.disable_jit_for_test();
    for cpu in [&mut candidate, &mut reference] {
        cpu.st.r[2] = 0x0000_beef;
        cpu.st.r[3] = 0x0000_cafe;
        cpu.st.r[15] = CODE;
    }
    assert_eq!(
        jit.execute(&candidate.mem, &mut candidate.st, NO_STOP_ADDRESS, 64, epoch, id),
        Some((CODE + 12, 3))
    );
    assert_eq!(reference.run(64, CODE + 12), Stop::Until);
    assert_eq!(candidate.st.r[..15], reference.st.r[..15]);
    assert_eq!(candidate.st.cpsr(), reference.st.cpsr());
}
