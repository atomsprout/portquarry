//! Times flag-setting logical operations and immediate shifts in a Thumb-1 loop.

use pqcpu::cpu::{Cpu, Stop};
use std::time::Instant;

const CODE: u32 = 0x1_0000;

fn main() {
    let code: Vec<u8> = [
        0x401a_u16, // ands r2, r3
        0x431a,     // orrs r2, r3
        0x405a,     // eors r2, r3
        0x0064,     // lsls r4, r4, #1
        0x0864,     // lsrs r4, r4, #1
        0x1064,     // asrs r4, r4, #1
        0x3801,     // subs r0, #1
        0xd1f7,     // bne loop
        0xdf00,     // svc 0
    ]
    .iter()
    .flat_map(|half| half.to_le_bytes())
    .collect();
    let iterations = 30_000_000;
    let mut best = f64::MAX;
    for _ in 0..5 {
        let mut cpu = Cpu::new();
        assert!(cpu.mem.map(CODE, 0x1000, 5));
        assert!(cpu.mem.write_raw(CODE, &code));
        cpu.st.r[15] = CODE;
        cpu.st.thumb = true;
        cpu.st.r[0] = iterations;
        cpu.st.r[2] = 0x1234_5678;
        cpu.st.r[3] = 0x0f0f_f0f0;
        cpu.st.r[4] = 0x8000_0001;
        let start = Instant::now();
        assert_eq!(cpu.run(u64::MAX, u32::MAX), Stop::Svc);
        let seconds = start.elapsed().as_secs_f64();
        assert_eq!(cpu.st.r[0], 0);
        best = best.min(seconds);
    }
    let instructions = f64::from(iterations) * 9.0;
    println!("{:.1} million instructions a second, {:.2} ns each", instructions / best / 1e6, best / instructions * 1e9);
}
