//! Measures blocks that define cached registers before ever reading them.
//! `cargo run --release --manifest-path cpu/Cargo.toml --features android-jit --example jit-writeonly-speed`

use pqcpu::cpu::{Cpu, Stop};
use std::time::Instant;

const CODE: u32 = 0x1_0000;

fn main() {
    // loop: mov r6,#7; adds r2,#1; adds r3,#1; bl func; mov r7,#11; cmp r8,#0;
    // subs r0,#1; add r4,r4,#1; bne loop; svc 0;
    // func: mov r9,#13; adds r1,#1; add r5,r5,#1; cmp r7,#0; bx lr
    let code = [
        0xe3a0_6007_u32,
        0xe292_2001,
        0xe293_3001,
        0xeB00_0005,
        0xe3a0_700b,
        0xe358_0000,
        0xe250_0001,
        0xe284_4001,
        0x1aff_fff6,
        0xef00_0000,
        0xe3a0_900d,
        0xe291_1001,
        0xe285_5001,
        0xe357_0000,
        0xe12f_ff1e,
    ];
    let bytes: Vec<u8> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
    let iterations = 5_000_000;
    let mut best = f64::MAX;
    for _ in 0..5 {
        let mut cpu = Cpu::new();
        assert!(cpu.mem.map(CODE, 0x1000, 5));
        assert!(cpu.mem.write_raw(CODE, &bytes));
        cpu.st.r[15] = CODE;
        cpu.st.r[0] = iterations;
        cpu.st.r[8] = 13;
        let start = Instant::now();
        assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
        let seconds = start.elapsed().as_secs_f64();
        assert_eq!(
            (cpu.st.r[1], cpu.st.r[2], cpu.st.r[3], cpu.st.r[4], cpu.st.r[5]),
            (iterations, iterations, iterations, iterations, iterations)
        );
        assert_eq!((cpu.st.r[6], cpu.st.r[7], cpu.st.r[9]), (7, 11, 13));
        assert!(cpu.jit_active());
        best = best.min(seconds);
    }
    let instructions = f64::from(iterations) * 14.0;
    println!(
        "{:.1} million instructions a second, {:.2} ns each",
        instructions / best / 1e6,
        best / instructions * 1e9
    );
}
