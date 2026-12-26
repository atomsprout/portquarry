//! Measures generic byte loads/stores across three blocks per iteration.
//! `cargo run --release --manifest-path cpu/Cargo.toml --features android-jit --example jit-byte-speed`

use pqcpu::cpu::{Cpu, Stop};
use std::time::Instant;

const CODE: u32 = 0x1_0000;
const DATA: u32 = 0x2_0000;

fn main() {
    // loop: ldrb r2,[r6]; ldrb r3,[r6]; bl func; strb r2,[r6]; subs r0,#1;
    // bne loop; svc 0; func: ldrb r1,[r7]; strb r3,[r7]; bx lr
    let code = [
        0xe5d6_2000_u32,
        0xe5d6_3000,
        0xeB00_0003,
        0xe5c6_2000,
        0xe250_0001,
        0x1aff_fff9,
        0xef00_0000,
        0xe5d7_1000,
        0xe5c7_3000,
        0xe12f_ff1e,
    ];
    let bytes: Vec<u8> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
    let iterations = 5_000_000;
    let mut best = f64::MAX;
    for _ in 0..5 {
        let mut cpu = Cpu::new();
        assert!(cpu.mem.map(CODE, 0x1000, 5));
        assert!(cpu.mem.map(DATA, 0x1000, 3));
        assert!(cpu.mem.write_raw(CODE, &bytes));
        assert!(cpu.mem.write_raw(DATA, &[0x42, 0x43, 0, 0]));
        cpu.st.r[15] = CODE;
        cpu.st.r[0] = iterations;
        cpu.st.r[6] = DATA;
        cpu.st.r[7] = DATA + 1;
        let start = Instant::now();
        assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
        let seconds = start.elapsed().as_secs_f64();
        // The callee loads [r7] before storing r3 there, so after the first pass
        // it keeps seeing the byte written by the previous iteration.
        assert_eq!((cpu.st.r[1], cpu.st.r[2], cpu.st.r[3]), (0x42, 0x42, 0x42));
        assert_eq!(cpu.mem.read8(DATA + 1).unwrap(), 0x42);
        assert!(cpu.jit_active());
        best = best.min(seconds);
    }
    let instructions = f64::from(iterations) * 9.0;
    println!(
        "{:.1} million instructions a second, {:.2} ns each",
        instructions / best / 1e6,
        best / instructions * 1e9
    );
}
