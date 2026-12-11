//! Element widths and register spacing of the NEON structure transfers.
use pqcpu::cpu::{Cpu, Stop};
const CODE: u32 = 0x10000;
const DATA: u32 = 0x20000;
const SENTINEL: u64 = 0xfedc_ba98_7654_3210;
fn machine(word: u32, thumb: bool) -> Cpu {
    let mut cpu = Cpu::new();
    assert!(cpu.mem.map(CODE, 4096, 5));
    assert!(cpu.mem.map(DATA, 4096, 3));
    let code: Vec<u8> = if thumb {
        // A32 0xf4xx transfers become T32 0xf9xx, then the low halfword.
        [0xf900 | ((word >> 16) as u16 & 0xff), word as u16, 0xdf00]
            .into_iter().flat_map(u16::to_le_bytes).collect()
    } else {
        [word, 0xef00_0080].into_iter().flat_map(u32::to_le_bytes).collect()
    };
    assert!(cpu.mem.write_raw(CODE, &code));
    let data: Vec<u8> = (0..256).map(|i| (i * 73 + 129) as u8).collect();
    assert!(cpu.mem.write_raw(DATA, &data));
    cpu.st.d.fill(SENTINEL);
    cpu.st.r[1] = DATA;
    cpu.st.r[15] = CODE;
    cpu.st.thumb = thumb;
    cpu
}
fn element(cpu: &mut Cpu, offset: u32, bytes: u32) -> u64 {
    (0..bytes).map(|i| u64::from(cpu.mem.read8(DATA + offset + i).unwrap()) << (8 * i)).sum()
}
#[test]
fn replicate_loads_preserve_8_16_and_32_bit_widths() {
    for thumb in [false, true] {
        for size in 0..3 {
            for planes in 1..=4 {
                for t in 0..=1 {
                    let word = 0xf4a1_4c0d | (planes - 1) << 8 | size << 6 | t << 5;
                    let mut cpu = machine(word, thumb);
                    let bytes = 1 << size;
                    let mut expected = [SENTINEL; 32];
                    for plane in 0..planes {
                        let value = element(&mut cpu, plane * bytes, bytes);
                        let repeated = (0..8 / bytes).map(|lane| value << (lane * bytes * 8)).sum();
                        if planes == 1 {
                            expected[4] = repeated;
                            if t == 1 { expected[5] = repeated; }
                        } else {
                            expected[(4 + plane * (t + 1)) as usize] = repeated;
                        }
                    }
                    assert_eq!(cpu.run(100, u32::MAX), Stop::Svc);
                    assert_eq!(cpu.st.d, expected, "{word:08x}, thumb={thumb}");
                    assert_eq!(cpu.st.r[1], DATA + planes * bytes);
                }
            }
        }
    }
}
#[test]
fn single_lane_loads_preserve_other_lanes_and_store_the_selected_width() {
    for thumb in [false, true] {
        for size in 0..3 {
            for planes in 1..=4 {
                let bytes = 1 << size;
                let lane = 8 / bytes - 1;
                let index_align = lane << (size + 1);
                let word = 0xf4a1_400d | (planes - 1) << 8 | size << 10 | index_align << 4;
                let mut cpu = machine(word, thumb);
                let mut expected = [SENTINEL; 32];
                let shift = lane * bytes * 8;
                let mask = ((1u64 << (bytes * 8)) - 1) << shift;
                for plane in 0..planes {
                    expected[(4 + plane) as usize] = (SENTINEL & !mask) | element(&mut cpu, plane * bytes, bytes) << shift;
                }
                assert_eq!(cpu.run(100, u32::MAX), Stop::Svc);
                assert_eq!(cpu.st.d, expected, "{word:08x}, thumb={thumb}");
                assert_eq!(cpu.st.r[1], DATA + planes * bytes);
                let mut store = machine(word & !(1 << 21), thumb);
                store.st.d = expected;
                store.st.r[1] = DATA + 128;
                assert_eq!(store.run(100, u32::MAX), Stop::Svc);
                for at in 0..planes * bytes {
                    assert_eq!(store.mem.read8(DATA + 128 + at).unwrap(), cpu.mem.read8(DATA + at).unwrap());
                }
                assert_eq!(store.st.r[1], DATA + 128 + planes * bytes);
            }
        }
    }
}
#[test]
fn multiple_register_loads_and_stores_keep_all_64_bits() {
    for thumb in [false, true] {
        for (kind, count) in [(7, 1), (10, 2), (6, 3), (2, 4)] {
            let word = 0xf421_40cd | kind << 8; // VLD1.64 {d4..}, [r1]!
            let mut cpu = machine(word, thumb);
            let mut expected = [SENTINEL; 32];
            for register in 0..count {
                expected[(4 + register) as usize] = element(&mut cpu, register * 8, 8);
            }
            assert_eq!(cpu.run(100, u32::MAX), Stop::Svc);
            assert_eq!(cpu.st.d, expected, "{word:08x}, thumb={thumb}");
            assert_eq!(cpu.st.r[1], DATA + count * 8);
            let mut store = machine(word & !(1 << 21), thumb);
            store.st.d = expected;
            store.st.r[1] = DATA + 128;
            assert_eq!(store.run(100, u32::MAX), Stop::Svc);
            for at in 0..count * 8 {
                assert_eq!(store.mem.read8(DATA + 128 + at).unwrap(), cpu.mem.read8(DATA + at).unwrap());
            }
            assert_eq!(store.st.r[1], DATA + 128 + count * 8);
        }
    }
}
