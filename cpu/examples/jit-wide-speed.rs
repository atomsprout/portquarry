//! Measures a loop with 22 straight-line guest instructions per iteration, longer than the
//! current 16-instruction JIT block limit.
//! `cargo run --release --manifest-path cpu/Cargo.toml --features android-jit --example jit-wide-speed`

use pqcpu::cpu::{Cpu, Stop};
use std::time::Instant;

const CODE: u32 = 0x1_0000;

fn main() {
    let mut code = Vec::new();
    for _ in 0..10 {
        code.extend([0x3201_u16, 0x3301]); // adds r2,#1; adds r3,#1
    }
    code.extend([0x3801, 0xd1e9, 0xdf00]); // subs r0,#1; bne loop; svc 0
    let code: Vec<u8> = code.iter().flat_map(|half| half.to_le_bytes()).collect();
    let iterations = 20_000_000;
    let mut best = f64::MAX;
    for _ in 0..5 {
        let mut cpu = Cpu::new();
        assert!(cpu.mem.map(CODE, 0x1000, 5));
        assert!(cpu.mem.write_raw(CODE, &code));
        cpu.st.r[15] = CODE;
        cpu.st.thumb = true;
        cpu.st.r[0] = iterations;
        let start = Instant::now();
        assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
        let seconds = start.elapsed().as_secs_f64();
        assert_eq!((cpu.st.r[2], cpu.st.r[3]), (iterations * 10, iterations * 10));
        assert!(cpu.jit_active());
        best = best.min(seconds);
    }
    let instructions = f64::from(iterations) * 22.0;
    println!("{:.1} million instructions a second, {:.2} ns each", instructions / best / 1e6, best / instructions * 1e9);
}
