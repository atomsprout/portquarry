//! End-to-end checks of the interpreter on small hand-assembled programs.

use pqcpu::cpu::{Cpu, Stop};

const CODE: u32 = 0x1_0000;
const DATA: u32 = 0x2_0000;

fn machine(code: &[u8], thumb: bool) -> Cpu {
    let mut cpu = Cpu::new();
    assert!(cpu.mem.map(CODE, 0x1000, 5));
    assert!(cpu.mem.map(DATA, 0x1000, 3));
    assert!(cpu.mem.write_raw(CODE, code));
    cpu.st.r[15] = CODE;
    cpu.st.thumb = thumb;
    cpu
}

fn words(list: &[u32]) -> Vec<u8> {
    list.iter().flat_map(|word| word.to_le_bytes()).collect()
}

fn halves(list: &[u16]) -> Vec<u8> {
    list.iter().flat_map(|half| half.to_le_bytes()).collect()
}

#[test]
fn arm_loop_counts_down_through_memory() {
    // ldr r2,[r1]; add r2,#1; str r2,[r1]; subs r0,#1; bne loop; svc 0x80
    let code = words(&[0xe591_2000, 0xe282_2001, 0xe581_2000, 0xe250_0001, 0x1aff_fffa, 0xef00_0080]);
    let mut cpu = machine(&code, false);
    cpu.st.r[0] = 1000;
    cpu.st.r[1] = DATA;
    assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
    assert_eq!(cpu.mem.read32(DATA).unwrap(), 1000);
    assert_eq!(cpu.st.r[0], 0);
    assert!(cpu.st.z && cpu.st.c);
    assert_eq!(cpu.st.r[15], CODE + 24);
    assert_eq!(cpu.executed, 5 * 1000 + 1);
}

#[test]
fn arm_swap_supports_legacy_word_and_byte_locks() {
    // swp r0,r2,[r1]; swpb r3,r3,[r4]; swpeq r5,r2,[r1]; svc 0x80
    let mut cpu = machine(&words(&[0xe101_0092, 0xe144_3093, 0x0101_5092, 0xef00_0080]), false);
    cpu.st.r[1] = DATA;
    cpu.st.r[2] = 0xaabb_ccdd;
    cpu.st.r[3] = 0x1234_5678;
    cpu.st.r[4] = DATA + 1;
    cpu.st.r[5] = 1;
    cpu.mem.write32(DATA, 0x1112_1314).unwrap();
    assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
    assert_eq!(cpu.st.r[0], 0x1112_1314);
    assert_eq!(cpu.st.r[3], 0xcc);
    assert_eq!(cpu.st.r[5], 1);
    assert_eq!(cpu.mem.read32(DATA).unwrap(), 0xaabb_78dd);
}

#[test]
fn unaligned_arm_word_swap_faults_before_writing() {
    let mut cpu = machine(&words(&[0xe101_0092]), false);
    cpu.st.r[1] = DATA + 1;
    cpu.st.r[2] = u32::MAX;
    assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Fault);
    assert_eq!(cpu.last_fault.address, DATA + 1);
    assert_eq!(cpu.st.r[15], CODE);
    assert_eq!(cpu.mem.read64(DATA).unwrap(), 0);
}

#[test]
fn thumb_it_block_selects_one_arm() {
    // cmp r0,#5; ite eq; moveq r1,#1; movne r1,#2; adds r2,r1,#3; svc 0
    let code = halves(&[0x2805, 0xbf0c, 0x2101, 0x2102, 0x1cca, 0xdf00]);
    for (input, chosen) in [(5, 1), (6, 2)] {
        let mut cpu = machine(&code, true);
        cpu.st.r[0] = input;
        assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
        assert_eq!(cpu.st.r[1], chosen);
        assert_eq!(cpu.st.r[2], chosen + 3);
        assert_eq!(cpu.st.it, 0);
    }
}

#[test]
fn interworking_call_returns_to_thumb() {
    // Thumb: blx arm_function; svc 0.  ARM function at +8: add r0,r0,#1; bx lr
    let mut code = halves(&[0xf000, 0xe802, 0xdf00, 0xbf00]);
    code.extend(words(&[0xe280_0001, 0xe12f_ff1e]));
    let mut cpu = machine(&code, true);
    cpu.st.r[0] = 41;
    assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
    assert_eq!(cpu.st.r[0], 42);
    assert!(cpu.st.thumb);
    assert_eq!(cpu.st.r[14], (CODE + 4) | 1);
}

#[test]
fn count_leading_zeros_and_extract_unsigned_fields() {
    // clz r1,r0; ubfx r2,r0,#4,#8; ubfx r3,r0,#0,#32; svc 0x80
    let code = words(&[0xe16f_1f10, 0xe7e7_2250, 0xe7ff_3050, 0xef00_0080]);
    for value in [0u32, 0x1234, 0x8000_07f0, u32::MAX] {
        let mut cpu = machine(&code, false);
        cpu.st.r[0] = value;
        assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
        assert_eq!(cpu.st.r[1], value.leading_zeros());
        assert_eq!(cpu.st.r[2], (value >> 4) & 0xff);
        assert_eq!(cpu.st.r[3], value);
    }
}

#[test]
fn vfp_and_neon_arithmetic() {
    // vadd.f64 d0,d1,d2; vmul.f32 s6,s8,s10; vadd.i32 q8,q9,q10; svc 0x80
    let code = words(&[0xee31_0b02, 0xee24_3a05, 0xf262_08e4, 0xef00_0080]);
    let mut cpu = machine(&code, false);
    cpu.st.d[1] = 1.5f64.to_bits();
    cpu.st.d[2] = 2.25f64.to_bits();
    cpu.st.d[4] = 3.0f32.to_bits() as u64;
    cpu.st.d[5] = 0.5f32.to_bits() as u64;
    cpu.st.d[18] = 0x0000_0002_0000_0001;
    cpu.st.d[19] = 0x0000_0004_0000_0003;
    cpu.st.d[20] = 0x0000_0020_0000_0010;
    cpu.st.d[21] = 0xffff_ffff_0000_0030;
    assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
    assert_eq!(f64::from_bits(cpu.st.d[0]), 3.75);
    assert_eq!(f32::from_bits(cpu.st.d[3] as u32), 1.5);
    assert_eq!(cpu.st.d[16], 0x0000_0022_0000_0011);
    assert_eq!(cpu.st.d[17], 0x0000_0003_0000_0033);
}

#[test]
fn neon_vld4_replicates_aligned_words_in_arm_and_thumb() {
    // VLD4.32 to all lanes uses size=11 for :128 alignment, still four
    // 32-bit elements. Exercise consecutive/spaced registers and writeback.
    for thumb in [false, true] {
        for spaced in [false, true] {
            for (rm, advance) in [(15, 0), (13, 16), (2, 48)] {
                let low = 0x4fd0 | u16::from(spaced) << 5 | rm;
                let code = if thumb {
                    halves(&[0xf9a1, low, 0xdf00])
                } else {
                    words(&[0xf4a1_0000 | u32::from(low), 0xef00_0080])
                };
                let mut cpu = machine(&code, thumb);
                cpu.st.r[1] = DATA;
                cpu.st.r[2] = 48;
                cpu.st.d.fill(0xfeed_face_dead_beef);
                let values = [0x1234_5678u32, 0x89ab_cdef, 0x0102_0304, 0xfedc_ba98];
                assert!(cpu.mem.write_raw(DATA, &words(&values)));
                assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
                let mut expected = [0xfeed_face_dead_beef; 32];
                for (plane, value) in values.into_iter().enumerate() {
                    expected[4 + plane * if spaced { 2 } else { 1 }] =
                        u64::from(value) * 0x1_0000_0001;
                }
                assert_eq!(cpu.st.d, expected, "thumb={thumb} spaced={spaced} rm={rm}");
                assert_eq!(cpu.st.r[1], DATA + advance);
            }
        }
    }
}

#[test]
fn neon_replicate_load_rejects_reserved_size_encodings() {
    // size=11 is only defined for VLD4 with a=1 (:128 alignment).
    for word in [0xf4a1_4ccf, 0xf4a1_4dcf, 0xf4a1_4ecf, 0xf4a1_4fcf] {
        let mut cpu = machine(&words(&[word]), false);
        cpu.st.r[1] = DATA;
        cpu.st.d.fill(u64::MAX);
        assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Undefined);
        assert_eq!(cpu.st.d, [u64::MAX; 32]);
        assert_eq!(cpu.st.r[1], DATA);
    }
}

#[test]
fn neon_reciprocal_estimates_cover_floating_point_and_integer_lanes() {
    // vrecpe.f32 d2,d0; vrecpe.f32 q5,q7; vrecpe.u32 d3,d7; svc 0x80
    let code = words(&[0xf3bb_2500, 0xf3bb_a54e, 0xf3bb_3407, 0xef00_0080]);
    let mut cpu = machine(&code, false);
    cpu.st.d[0] = 0xc000_0000_3f80_0000; // -2.0, 1.0.
    cpu.st.d[7] = 0x8000_0000_7fff_ffff;
    cpu.st.d[14] = 0x7f80_0001_8000_0001; // Signaling NaN, negative denormal.
    cpu.st.d[15] = 0xff80_0000_7e80_0000; // Negative infinity, underflow threshold.
    assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
    assert_eq!(cpu.st.d[2], 0xbeff_8000_3f7f_8000);
    assert_eq!(cpu.st.d[3], 0xff80_0000_ffff_ffff);
    assert_eq!(cpu.st.d[10], 0x7fc0_0000_ff80_0000);
    assert_eq!(cpu.st.d[11], 0x8000_0000_0000_0000);
    assert_eq!(cpu.st.fpscr, 0x8b);
}

#[test]
fn faults_report_the_address_and_leave_the_pc() {
    // ldr r0,[r1]
    let mut cpu = machine(&words(&[0xe591_0000]), false);
    cpu.st.r[1] = 0x4000_0004;
    assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Fault);
    assert_eq!(cpu.last_fault.address, 0x4000_0004);
    assert_eq!(cpu.st.r[15], CODE);
}

#[test]
fn writes_to_code_invalidate_cached_instructions() {
    // mov r0,#1; svc 0x80, then patched to mov r0,#2
    let mut cpu = machine(&words(&[0xe3a0_0001, 0xef00_0080]), false);
    assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
    assert_eq!(cpu.st.r[0], 1);
    assert!(cpu.mem.write_raw(CODE, &0xe3a0_0002u32.to_le_bytes()));
    cpu.st.r[15] = CODE;
    assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
    assert_eq!(cpu.st.r[0], 2);
}

#[test]
fn breakpoints_stop_before_the_instruction_and_can_be_skipped() {
    let mut cpu = machine(&words(&[0xe3a0_0001, 0xe3a0_0002, 0xef00_0080]), false);
    cpu.breaks.insert(CODE + 4);
    cpu.mark(CODE + 4);
    assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Break);
    assert_eq!((cpu.st.r[0], cpu.st.r[15]), (1, CODE + 4));
    cpu.skip_break = true;
    assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
    assert_eq!(cpu.st.r[0], 2);
}

#[test]
fn budget_limits_the_instruction_count() {
    // b .
    let mut cpu = machine(&words(&[0xeaff_fffe]), false);
    assert_eq!(cpu.run(1000, u32::MAX), Stop::Count);
    assert_eq!(cpu.executed, 1000);
}

#[test]
fn a_native_routine_replaces_the_guest_code_at_its_entry() {
    // Thumb: the nearest-neighbour span routine is entered at CODE; the code there would trap.
    let mut cpu = machine(&[0x00, 0xde, 0x00, 0xde], true);
    let (state, image, texels, output) = (0x20_0000u32, 0x20_0100u32, 0x20_1000u32, 0x20_2000u32);
    assert!(cpu.mem.map(0x20_0000, 0x4000, 7));
    cpu.mem.write32(state, image).unwrap();
    for (offset, value) in [(0x20, 0u32), (0x24, 0x1_0000), (0x28, 0), (0x2c, 0)] {
        cpu.mem.write32(state + offset, value).unwrap();
    }
    for (offset, value) in [(0, texels), (4, 16), (0x10, 3 << 16), (0x14, 0)] {
        cpu.mem.write32(image + offset, value).unwrap();
    }
    for index in 0..4 {
        cpu.mem.write32(texels + 4 * index, 0x1111_1111 * (index + 1)).unwrap();
    }
    cpu.natives.insert(CODE, pqcpu::native::SPAN_NEAREST);
    cpu.mark(CODE);
    cpu.st.r[0] = state;
    cpu.st.r[1] = 6;
    cpu.st.r[2] = output;
    cpu.st.r[14] = (CODE + 0x100) | 1;
    assert_eq!(cpu.run(1, u32::MAX), Stop::Count);
    assert_eq!(cpu.st.r[15], CODE + 0x100);
    let drawn: Vec<u32> = (0..6).map(|index| cpu.mem.read32(output + 4 * index).unwrap()).collect();
    // Coordinates past the last texel repeat it.
    assert_eq!(drawn, [0x1111_1111, 0x2222_2222, 0x3333_3333, 0x4444_4444, 0x4444_4444, 0x4444_4444]);
}

#[test]
fn native_bitmap_sampling_preserves_coregraphics_rounding() {
    use pqcpu::native::{BITMAP_ARGB, BITMAP_RGB};

    for (routine, pixel_bytes, expected) in [
        (BITMAP_ARGB, 4, [0x6a05_9574, 0x616f_1f30]),
        (BITMAP_RGB, 3, [0xbb16_ad6c, 0xbb6a_301f]),
    ] {
        let mut cpu = machine(&[0x00, 0xde], true);
        assert!(cpu.mem.map(0x32dc_4000, 0x1000, 5));
        let (image, draw, input, output, columns, stack) = (
            DATA,
            DATA + 0x100,
            DATA + 0x200,
            DATA + 0x300,
            DATA + 0x400,
            DATA + 0xf00,
        );
        assert!(cpu.mem.write_raw(
            input,
            &[
                0x12, 0x30, 0x6a, 0x91, 0x38, 0x27, 0x99, 0x7e, 0xa6, 0xe2, 0x13, 0x89, 0xc9, 0x5c,
                0x71, 0xdc,
            ]
        ));
        for (address, value) in [
            (image + 0x1c, input),
            (image + 0x20, 1),
            (image + 0x64, 1),
            (draw, 1),
            (draw + 8, 187),
            (draw + 0xc, output),
            (draw + 0x10, 2),
            (draw + 0x18, 9),
            (draw + 0x20, 4),
            (draw + 0x28, 16),
            (draw + 0x38, 16),
            (draw + 0x3c, pixel_bytes),
            (draw + 0x40, 8),
            (draw + 0x44, columns),
            (columns, 5),
            (columns + 4, pixel_bytes << 4),
            (stack, 2),
            (stack + 4, 1),
            (0x32dc_45f0 + 4 * 4, 0xf0f0_f0f0),
            (0x32dc_45f0 + 5 * 4, 0xfefe_fefe),
        ] {
            assert!(cpu.mem.write_raw(address, &value.to_le_bytes()));
        }
        assert!(cpu.mem.write_raw(0x32dc_4630 + 9, &[4]));
        cpu.st.r[..4].copy_from_slice(&[image, draw, 0, 0]);
        cpu.st.r[13] = stack;
        cpu.st.r[14] = (CODE + 2) | 1;
        cpu.natives.insert(CODE, routine);
        cpu.mark(CODE);
        assert_eq!(cpu.run(1, u32::MAX), Stop::Count);
        assert_eq!(cpu.st.r[15], CODE + 2);
        let actual = [
            cpu.mem.read32(output).unwrap(),
            cpu.mem.read32(output + 4).unwrap(),
        ];
        assert_eq!(actual, expected);
    }
}

/// Six `add r0,r0,#1` and a supervisor call: one straight run of decoded instructions.
fn straight_run() -> Cpu {
    let mut code = vec![0xe280_0001; 6];
    code.push(0xef00_0080);
    machine(&words(&code), false)
}

#[test]
fn a_budget_or_an_address_stops_inside_a_straight_run() {
    let mut cpu = straight_run();
    assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
    assert_eq!((cpu.st.r[0], cpu.executed), (6, 7));
    // The run is decoded now. Start again and stop part of the way through it.
    cpu.st.r[15] = CODE;
    assert_eq!(cpu.run(4, u32::MAX), Stop::Count);
    assert_eq!((cpu.st.r[0], cpu.st.r[15]), (10, CODE + 16));
    cpu.st.r[15] = CODE;
    assert_eq!(cpu.run(u64::MAX, CODE + 8), Stop::Until);
    assert_eq!((cpu.st.r[0], cpu.st.r[15]), (12, CODE + 8));
    assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
    assert_eq!(cpu.st.r[0], 16);
}

#[test]
fn a_breakpoint_added_later_stops_inside_a_decoded_run() {
    let mut cpu = straight_run();
    assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
    cpu.st.r[15] = CODE;
    cpu.breaks.insert(CODE + 12);
    cpu.mark(CODE + 12);
    assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Break);
    assert_eq!((cpu.st.r[0], cpu.st.r[15]), (9, CODE + 12));
}

#[test]
fn an_it_block_resumes_after_the_budget_ends_inside_it() {
    // cmp r0,#5; ite eq; moveq r1,#1; movne r1,#2; adds r2,r1,#3; svc 0
    let code = halves(&[0x2805, 0xbf0c, 0x2101, 0x2102, 0x1cca, 0xdf00]);
    for stop_after in 1..6 {
        for (input, chosen) in [(5, 1), (6, 2)] {
            let mut cpu = machine(&code, true);
            cpu.st.r[0] = input;
            assert_eq!(cpu.run(stop_after, u32::MAX), Stop::Count);
            assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
            assert_eq!((cpu.st.r[1], cpu.st.r[2], cpu.st.it), (chosen, chosen + 3, 0));
        }
    }
}

#[test]
fn a_branch_leaves_a_decoded_run_early() {
    // mov r0,#1; cmp r0,#1; beq +8 (to the last add); add r0,#16; add r0,#16; add r0,#2; svc
    let code = words(&[0xe3a0_0001, 0xe350_0001, 0x0a00_0001, 0xe280_0010, 0xe280_0010, 0xe280_0002, 0xef00_0080]);
    let mut cpu = machine(&code, false);
    assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
    assert_eq!((cpu.st.r[0], cpu.executed), (3, 5));
}

#[test]
fn pop_pc_interworks_and_commits_only_after_all_reads() {
    for thumb in [true, false] {
        // pop {r4, pc}
        let code = if thumb { halves(&[0xbd10]) } else { words(&[0xe8bd8010]) };
        for target in [CODE + 0x83, CODE + 0x82] {
            let mut cpu = machine(&code, thumb);
            cpu.st.r[13] = DATA;
            cpu.mem.write32(DATA, 123).unwrap();
            cpu.mem.write32(DATA + 4, target).unwrap();
            let pc = if target & 1 != 0 { target & !1 } else { target & !3 };
            assert_eq!(cpu.run(10, pc), Stop::Until);
            assert_eq!(cpu.st.r[4], 123);
            assert_eq!(cpu.st.r[13], DATA + 8);
            assert_eq!(cpu.st.r[15], pc);
            assert_eq!(cpu.st.thumb, target & 1 != 0);
        }
        let mut cpu = machine(&code, thumb);
        cpu.st.r[13] = DATA + 4092;
        cpu.st.r[4] = 456;
        cpu.mem.write32(DATA + 4092, 123).unwrap();
        let before = cpu.st.r;
        assert_eq!(cpu.run(10, u32::MAX), Stop::Fault);
        assert_eq!(cpu.last_fault.address, DATA + 4096);
        assert_eq!(cpu.st.r, before);
        assert_eq!(cpu.st.thumb, thumb);
    }
}

#[test]
fn fused_flag_setters_take_and_skip_their_branch() {
    // adds r0,#1; beq over the next instruction; movs r1,#7; svc 0
    for (input, branch_taken) in [(u32::MAX, true), (0, false)] {
        let mut cpu = machine(&halves(&[0x3001, 0xd000, 0x2107, 0xdf00]), true);
        cpu.st.r[0] = input;
        assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
        assert_eq!((cpu.st.r[0], cpu.st.r[1]), (input.wrapping_add(1), if branch_taken { 0 } else { 7 }));
        assert_eq!(cpu.executed, if branch_taken { 3 } else { 4 });
    }

    // subs r0,#1; bne over the next instruction; movs r1,#7; svc 0
    for (input, branch_taken) in [(2, true), (1, false)] {
        let mut cpu = machine(&halves(&[0x3801, 0xd100, 0x2107, 0xdf00]), true);
        cpu.st.r[0] = input;
        assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
        assert_eq!((cpu.st.r[0], cpu.st.r[1]), (input - 1, if branch_taken { 0 } else { 7 }));
        assert_eq!(cpu.executed, if branch_taken { 3 } else { 4 });
    }

    // movs r0,#0; beq over the next instruction; movs r1,#7; svc 0
    for (value, branch_taken) in [(0u32, true), (5, false)] {
        let mut cpu = machine(&halves(&[0x2000 | value as u16, 0xd000, 0x2107, 0xdf00]), true);
        assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
        assert_eq!((cpu.st.r[0], cpu.st.r[1]), (value, if branch_taken { 0 } else { 7 }));
        assert_eq!(cpu.executed, if branch_taken { 3 } else { 4 });
    }

    // adds r0,r0,r1; beq over the next instruction; movs r2,#7; svc 0
    for (left, right, branch_taken) in [(u32::MAX, 1, true), (0, 0, true), (0, 1, false)] {
        let mut cpu = machine(&halves(&[0x1840, 0xd000, 0x2207, 0xdf00]), true);
        (cpu.st.r[0], cpu.st.r[1]) = (left, right);
        assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
        assert_eq!((cpu.st.r[0], cpu.st.r[2]), (left.wrapping_add(right), if branch_taken { 0 } else { 7 }));
        assert_eq!(cpu.executed, if branch_taken { 3 } else { 4 });
    }

    // subs r0,r0,r1; bne over the next instruction; movs r2,#7; svc 0
    for (left, right, branch_taken) in [(2, 1, true), (1, 1, false)] {
        let mut cpu = machine(&halves(&[0x1a40, 0xd100, 0x2207, 0xdf00]), true);
        (cpu.st.r[0], cpu.st.r[1]) = (left, right);
        assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
        assert_eq!((cpu.st.r[0], cpu.st.r[2]), (left - right, if branch_taken { 0 } else { 7 }));
        assert_eq!(cpu.executed, if branch_taken { 3 } else { 4 });
    }

    // lsls r2,r3,#0 (movs r2,r3); beq over the next instruction; movs r2,#7; svc 0
    for (value, branch_taken) in [(0u32, true), (5, false)] {
        let mut cpu = machine(&halves(&[0x001a, 0xd000, 0x2207, 0xdf00]), true);
        cpu.st.r[3] = value;
        assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
        assert_eq!(cpu.st.r[2], if branch_taken { 0 } else { 7 });
        assert_eq!(cpu.executed, if branch_taken { 3 } else { 4 });
    }
}

#[test]
fn fused_logical_and_shift_instructions_preserve_their_results() {
    // ands r0,r1; beq over the next instruction; movs r2,#7; svc 0
    for (left, right, branch_taken) in [(0xf0, 0x0f, true), (0xff, 0x0f, false)] {
        let mut cpu = machine(&halves(&[0x4008, 0xd000, 0x2207, 0xdf00]), true);
        (cpu.st.r[0], cpu.st.r[1]) = (left, right);
        assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
        assert_eq!((cpu.st.r[0], cpu.st.r[2]), (left & right, if branch_taken { 0 } else { 7 }));
        assert_eq!(cpu.executed, if branch_taken { 3 } else { 4 });
    }

    // lsls r0,r1,#1; beq over the next instruction; movs r2,#7; svc 0
    for (value, result, branch_taken) in [(0x8000_0000u32, 0, true), (0x4000_0000, 0x8000_0000, false)] {
        let mut cpu = machine(&halves(&[0x0048, 0xd000, 0x2207, 0xdf00]), true);
        cpu.st.r[1] = value;
        assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
        assert_eq!((cpu.st.r[0], cpu.st.r[2]), (result, if branch_taken { 0 } else { 7 }));
        assert_eq!(cpu.executed, if branch_taken { 3 } else { 4 });
    }
}
