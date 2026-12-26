#![cfg(all(
    feature = "jit",
    target_arch = "aarch64",
    any(target_os = "macos", target_os = "ios", target_os = "android", target_os = "linux")
))]

use pqcpu::cpu::{Cpu, State, Stop};

const CODE: u32 = 0x1_0000;
const DATA: u32 = 0x2_0000;
const CODE_SIZE: u64 = 0x2000;
const DATA_SIZE: u64 = 0x1000;
const UNITS: usize = 60;
const ROUNDS: u32 = 40;

struct Random(u64);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }

    fn below(&mut self, limit: u32) -> u32 {
        self.next() % limit
    }
}

fn plain(r: &mut Random) -> u16 {
    let rd = r.below(7) as u16;
    let rn = r.below(7) as u16;
    let rm = r.below(7) as u16;
    let imm = r.below(256) as u16;
    let imm5 = r.below(32) as u16;
    match r.below(15) {
        0 => 0x2000 | rd << 8 | imm,           // movs rd,#imm
        1 => 0x3000 | rd << 8 | imm,           // adds rd,#imm
        2 => 0x3800 | rd << 8 | imm,           // subs rd,#imm
        3 => 0x1800 | rm << 6 | rn << 3 | rd,  // adds rd,rn,rm
        4 => 0x1a00 | rm << 6 | rn << 3 | rd,  // subs rd,rn,rm
        5 => 0x2800 | rn << 8 | imm,           // cmp rn,#imm
        6 => 0x4280 | rm << 3 | rn,            // cmp rn,rm
        7 => 0x4600 | rm << 3 | rd,            // mov rd,rm
        8 => 0x6000 | imm5 << 6 | 7 << 3 | rd, // str rd,[r7,#imm5*4]
        9 => 0x6800 | imm5 << 6 | 7 << 3 | rd, // ldr rd,[r7,#imm5*4]
        10 => 0x7000 | imm5 << 6 | 7 << 3 | rd,// strb rd,[r7,#imm5]
        11 => 0x7800 | imm5 << 6 | 7 << 3 | rd,// ldrb rd,[r7,#imm5]
        12 => 0x4000 | rm << 3 | rd,           // ands rd,rm
        13 => 0x4300 | rm << 3 | rd,           // orrs rd,rm
        _ => 0x4040 | rm << 3 | rd,            // eors rd,rm
    }
}

enum Unit {
    Plain(u16),
    Branch { cond: Option<u16>, target: usize },
}

fn program(seed: u64) -> Vec<u8> {
    let mut random = Random(seed | 1);
    let mut units: Vec<Unit> = Vec::with_capacity(UNITS + 1);
    for index in 0..UNITS {
        if index + 2 < UNITS && random.below(4) == 0 {
            let last = UNITS.min(index + 4);
            let target = index + 2 + random.below((last - index - 1) as u32) as usize;
            let cond = (random.below(4) != 0).then(|| random.below(14) as u16);
            units.push(Unit::Branch { cond, target });
        } else {
            units.push(Unit::Plain(plain(&mut random)));
        }
    }
    units.push(Unit::Plain(0xdf00)); // svc 0
    let halves: Vec<u16> = units
        .iter()
        .enumerate()
        .map(|(index, unit)| match unit {
            Unit::Plain(word) => *word,
            Unit::Branch { cond, target } => {
                let offset = (target - index - 2) as u16;
                match cond {
                    Some(cond) => 0xd000 | cond << 8 | offset,
                    None => 0xe000 | offset,
                }
            }
        })
        .collect();
    halves.iter().flat_map(|half| half.to_le_bytes()).collect()
}

fn initial_state(seed: u64) -> (State, Vec<u8>) {
    let mut random = Random(seed ^ 0x5a5a_1234_9876_fedc);
    let mut st = State::new();
    for reg in &mut st.r[..7] {
        *reg = random.below(0x40);
    }
    st.r[7] = DATA;
    st.r[13] = DATA + 0x800;
    st.r[15] = CODE;
    st.thumb = true;
    let data: Vec<u8> = (0..DATA_SIZE).map(|_| random.next() as u8).collect();
    (st, data)
}

fn machine(code: &[u8], st: State, data: &[u8]) -> Cpu {
    let mut cpu = Cpu::new();
    assert!(cpu.mem.map(CODE, CODE_SIZE, 5)); // read + execute
    assert!(cpu.mem.map(DATA, DATA_SIZE, 3)); // read + write
    assert!(cpu.mem.write_raw(CODE, code));
    assert!(cpu.mem.write_raw(DATA, data));
    cpu.st = st;
    cpu
}

fn outcome(cpu: &mut Cpu) -> (Vec<u32>, u32, bool, Vec<u8>) {
    let mut data = vec![0; DATA_SIZE as usize];
    assert!(cpu.mem.read_raw(DATA, &mut data));
    (cpu.st.r.to_vec(), cpu.st.cpsr(), cpu.st.thumb, data)
}

fn bounded_run(cpu: &mut Cpu, seed: u64) -> Stop {
    for _ in 0..10_000 {
        let stop = cpu.run(64, u32::MAX);
        if stop != Stop::Count {
            return stop;
        }
    }
    panic!("seed {seed} did not terminate: pc={:08x} executed={}", cpu.st.r[15], cpu.executed);
}

#[test]
fn random_forward_branch_programs_match_the_interpreter() {
    for seed in 1..201u64 {
        let code = program(seed * 0x9e37_79b9_7f4a_7c15);
        let (st, data) = initial_state(seed);
        let mut reference = machine(&code, st, &data);
        let stop = reference.run(u64::MAX, u32::MAX);
        let executed = reference.executed;
        let expected = outcome(&mut reference);

        let mut candidate = machine(&code, st, &data);
        for _ in 0..ROUNDS {
            candidate.st = st;
            assert!(candidate.mem.write_raw(DATA, &data));
            bounded_run(&mut candidate, seed);
        }
        assert!(candidate.jit_active(), "seed {seed}: no compiled block ran");
        candidate.st = st;
        candidate.executed = 0;
        assert!(candidate.mem.write_raw(DATA, &data));
        let actual_stop = bounded_run(&mut candidate, seed);
        assert_eq!(actual_stop, stop, "seed {seed}");
        assert_eq!(candidate.executed, executed, "seed {seed}");
        assert_eq!(outcome(&mut candidate), expected, "seed {seed}");
    }
}
