use crate::guest_call::{Argument, GuestStack, Script};
use crate::macho::Image;
use crate::vm::Vm;
use std::collections::HashMap;
use std::io;
use std::time::Duration;
use pqcpu::mem::{PAGE_SIZE, PROT_R, PROT_W};
use pqcpu::{cpu::Cpu, mem::Memory, native};
use sha2::{Digest, Sha256};

const FMOD_CORE_AUDIO_DEFAULT: [u32; 6] = [
    0xe350_0000,
    0x13a0_300e,
    0x03a0_0025,
    0x1580_3000,
    0x13a0_0000,
    0xe12f_ff1e,
];
const FMOD_NO_SOUND_TAG: [u32; 5] = [
    0xe59f_303c,
    0xe08f_3003,
    0xe584_302c,
    0xe3a0_3002,
    0xe584_3040,
];
const BEACH_FMOD_SELECTOR: u32 = 0x0012_3188;
const BEACH_FMOD_CORE_AUDIO_INSTRUCTION: u32 = 0x0012_3190;
const BEACH_FMOD_SELECTOR_BYTES: [u8; 16] = [
    0x01, 0x46, 0x25, 0x20, 0x00, 0x29, 0x1e, 0xbf, 0x0e, 0x20, 0x08, 0x60, 0x00, 0x20, 0x70, 0x47,
];
const BEACH_TEXT_SHA256: &str = "c85e132abe866b655abaf518d519e554987dd5eeb4434232b051e1a9ee7d7c6b";

/// Select the built-in silent mixer in legacy FMOD versions that require an unavailable
/// CoreAudio service. The selector still executes normally and the mixer keeps audio timing.
pub(crate) fn install_fmod_fallback(memory: &mut Memory, image: &Image) -> bool {
    if let Some(address) = fmod_default_selector(image) {
        return memory.read32(address + 4).ok() == Some(FMOD_CORE_AUDIO_DEFAULT[1])
            && memory.write_raw(address + 4, &0x13a0_3002_u32.to_le_bytes());
    }
    let Some(text) = image
        .segments
        .iter()
        .find(|segment| segment.name == "__TEXT" && segment.protection & 4 != 0)
    else {
        return false;
    };
    let mut selector = [0; BEACH_FMOD_SELECTOR_BYTES.len()];
    beach_fmod_verified(text.address, image.segment_bytes(text))
        && memory.read_raw(BEACH_FMOD_SELECTOR, &mut selector)
        && selector == BEACH_FMOD_SELECTOR_BYTES
        && memory.write_raw(BEACH_FMOD_CORE_AUDIO_INSTRUCTION, &0x2002_u16.to_le_bytes())
}

pub(crate) fn beach_fmod_verified(base: u32, text: &[u8]) -> bool {
    let Some(start) = BEACH_FMOD_SELECTOR
        .checked_sub(base)
        .map(|offset| offset as usize)
    else {
        return false;
    };
    // Beach's stripped Thumb FMOD build uses no public ARM symbols. Match its
    // selector and exact executable segment before using its private output ABI.
    base == 0x1000
        && text.get(start..start + BEACH_FMOD_SELECTOR_BYTES.len())
            == Some(&BEACH_FMOD_SELECTOR_BYTES)
        && crate::hash::matches_hex(&Sha256::digest(text), BEACH_TEXT_SHA256)
}

fn fmod_default_selector(image: &Image) -> Option<u32> {
    let segment = image
        .segments
        .iter()
        .find(|segment| segment.name == "__TEXT" && segment.protection & 4 != 0)?;
    let bytes = image.segment_bytes(segment);
    let has_symbols = image.arm_text_symbol(b"_FMOD_System_Create").is_some()
        && image
            .arm_text_symbol(b"__ZN4FMOD6System4initEijPv")
            .is_some();
    if !has_symbols {
        #[cfg(any(target_vendor = "apple", target_os = "android"))]
        if crate::fmod_output::subway_fmod_verified(segment.address, bytes)
            && segment.address.checked_add(
                u32::try_from(unique_arm_pattern(bytes, &FMOD_CORE_AUDIO_DEFAULT)?).ok()?,
            ) == Some(0x008b_dc70)
            && segment
                .address
                .checked_add(u32::try_from(unique_arm_pattern(bytes, &FMOD_NO_SOUND_TAG)?).ok()?)
                == Some(0x008c_0d28)
        {
            return Some(0x008b_dc70);
        }
        return None;
    }
    let selector = unique_arm_pattern(bytes, &FMOD_CORE_AUDIO_DEFAULT)?;
    let backend = unique_arm_pattern(bytes, &FMOD_NO_SOUND_TAG)?;
    // Private FMOD symbols can be stripped. Require matching ARM code for the
    // default selector and a nearby descriptor that registers output type 2.
    if !(selector..selector.checked_add(0x4000)?).contains(&backend) {
        return None;
    }
    segment.address.checked_add(u32::try_from(selector).ok()?)
}

fn unique_arm_pattern(bytes: &[u8], pattern: &[u32]) -> Option<usize> {
    let pattern: Vec<_> = pattern.iter().flat_map(|word| word.to_le_bytes()).collect();
    let mut matches = bytes
        .windows(pattern.len())
        .step_by(4)
        .enumerate()
        .filter_map(|(index, bytes)| (bytes == pattern).then_some(4 * index));
    let offset = matches.next()?;
    matches.next().is_none().then_some(offset)
}

/// The calls that play a system sound by its ID, the first argument. The runtime plays the
/// predefined interface sounds and the ones apps create (see `ui_sound`).
pub(crate) const PLAY: [u32; 3] = [
    0x37753464, // AudioServicesPlaySystemSound
    0x37752d70, // AudioServicesPlayAlertSound
    0x377534bc, // AudioServicesPlaySystemSoundWithVibration
];
/// AudioServicesCreateSystemSoundID(CFURLRef, SystemSoundID *).
pub(crate) const CREATE: u32 = 0x377539f4;
/// AudioServicesDisposeSystemSoundID(SystemSoundID).
pub(crate) const DISPOSE: u32 = 0x37754084;
/// CFURLGetFileSystemRepresentation in the same cache, a Thumb function.
const URL_PATH: u32 = 0x321bb4f5;
/// Where `CREATE_STUB` stops for the runtime, with the path in r1.
pub(crate) const CREATED: u32 = 0x30;
/// AudioServicesCreateSystemSoundID continues here, in Thumb code: it asks CoreFoundation for the
/// URL's path in a buffer on its stack, then calls `CREATED` with r0 the result, r1 the path and
/// r2 the caller's ID pointer, and returns what the runtime returns.
///
/// ```text
/// push {r4, r5, r7, lr}; add r7, sp, #8; sub.w sp, sp, #1024
/// mov r4, r1; movs r1, #1; mov r2, sp; mov.w r3, #1024
/// ldr.w r12, [URL_PATH]; blx r12
/// mov r1, sp; mov r2, r4; ldr.w r12, [CREATED]; blx r12
/// add.w sp, sp, #1024; pop {r4, r5, r7, pc}
/// ```
const CREATE_STUB: [u32; 10] = [
    0xaf02b5b0, 0x6d80f5ad, 0x2101460c, 0xf44f466a, 0xf8df6380, 0x47e0c014, 0x46224669,
    0xc00cf8df, 0xf50d47e0, 0xbdb06d80,
];
pub(crate) const PATH_BYTES: u32 = 1024;
/// AudioServicesAddSystemSoundCompletion(SystemSoundID, CFRunLoopRef, CFStringRef mode,
/// AudioServicesSystemSoundCompletionProc, void *).
pub(crate) const ADD_COMPLETION: u32 = 0x37754f08;
/// AudioServicesRemoveSystemSoundCompletion(SystemSoundID).
pub(crate) const REMOVE_COMPLETION: u32 = 0x377552b8;
/// In the stub page: where the CF calls `Completions` makes return, and the run-loop timer
/// callout that calls a sound's completion.
pub(crate) const RETURNED: u32 = 0x34;
pub(crate) const FIRED: u32 = 0x38;
// CoreFoundation in the same cache.
const RUN_LOOP_GET_MAIN: u32 = 0x321a7abd;
const RUN_LOOP_TIMER_CREATE: u32 = 0x3219d989;
const RUN_LOOP_ADD_TIMER: u32 = 0x3219dc51;
const CF_RELEASE: u32 = 0x321962ad;
/// kCFRunLoopDefaultMode, a CFStringRef variable.
const RUN_LOOP_DEFAULT_MODE: u32 = 0x3997f3a0;
/// Seconds from 1970 to 2001, where CFAbsoluteTime starts.
const ABSOLUTE_TIME_EPOCH: f64 = 978_307_200.0;

/// The verified iOS 6 cache's alert and key-click calls normally contact the system sound daemon.
/// The calls in `PLAY`, `CREATE` and `DISPOSE` stop for the runtime. The other operations
/// complete silently at once. Returns the address of the code `CREATE` continues in.
pub(crate) fn install(cpu: &mut Cpu, vm: &mut Vm) -> Option<u32> {
    for address in PLAY.into_iter().chain([CREATE, DISPOSE, ADD_COMPLETION, REMOVE_COMPLETION]) {
        cpu.breaks.insert(address);
        cpu.mark(address);
    }
    let operations: &[(u32, &[u32])] = &[
        (
            native::SYSTEM_SOUND_SILENT,
            &[
                0x377534a0, // AudioServicesPlaySoundWithBehavior
                0x37753610, // AudioServicesStartSystemSound
                0x3775364c, // AudioServicesStopSystemSound
            ],
        ),
        (
            native::SYSTEM_SOUND_CREATE_UNAVAILABLE,
            &[
                0x3775388c, // AudioServicesCreateSystemSoundIDWithPath
            ],
        ),
        (
            native::SYSTEM_SOUND_UNAVAILABLE,
            &[
                0x37754424, // AudioServicesGetProperty
                0x37754300, // AudioServicesGetPropertyInfo
                0x3775498c, // AudioServicesSetProperty
            ],
        ),
    ];
    for &(routine, addresses) in operations {
        for &address in addresses {
            cpu.natives.insert(address, routine);
            cpu.mark(address);
        }
    }
    let stub = vm.allocate(&mut cpu.mem, PAGE_SIZE, (PROT_R | PROT_W) as u32).ok()?;
    let code: Vec<u8> = CREATE_STUB
        .into_iter()
        .chain([URL_PATH, (stub + CREATED) | 1, 0xbf00_bf00, 0xbf00_bf00, 0xbf00_bf00])
        .flat_map(u32::to_le_bytes)
        .collect();
    if !cpu.mem.write_raw(stub, &code) || !cpu.mem.protect(stub, u64::from(PAGE_SIZE), 5) {
        return None;
    }
    for address in [CREATED, RETURNED, FIRED] {
        cpu.breaks.insert(stub + address);
        cpu.mark(stub + address);
    }
    Some(stub)
}

/// The NUL-terminated path the stub left at `address`.
pub(crate) fn read_path(memory: &mut Memory, address: u32) -> Option<Vec<u8>> {
    let mut path = Vec::new();
    for offset in 0..PATH_BYTES {
        match memory.read8(address.checked_add(offset)?).ok()? {
            0 => return Some(path),
            byte => path.push(byte),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmod_fallback_changes_only_verified_guest_code() {
        let create = b"_FMOD_System_Create\0";
        let init = b"__ZN4FMOD6System4initEijPv\0";
        let mut bytes = vec![0; 512];
        let mut write_words = |offset, words: &[u32]| {
            for (index, word) in words.iter().enumerate() {
                let at = offset + index * 4;
                bytes[at..at + 4].copy_from_slice(&word.to_le_bytes());
            }
        };
        write_words(0, &[0xfeedface, 12, 9, 2, 2, 80, 0]);
        write_words(
            28,
            &[
                1,
                56,
                0x4554_5f5f,
                0x0000_5458,
                0,
                0,
                0x1000,
                4096,
                0,
                512,
                7,
                5,
                0,
                0,
            ],
        );
        write_words(
            84,
            &[2, 24, 112, 2, 140, (create.len() + init.len()) as u32],
        );
        write_words(112, &[0, 0x10e, 0x10f0, create.len() as u32, 0x10e, 0x1118]);
        write_words(256, &FMOD_CORE_AUDIO_DEFAULT);
        bytes[140..140 + create.len()].copy_from_slice(create);
        let init_start = 140 + create.len();
        bytes[init_start..init_start + init.len()].copy_from_slice(init);
        let image = Image::parse(bytes.clone()).unwrap();
        let mut memory = Memory::new();
        assert!(memory.map(0x1000, 4096, 5));
        assert!(memory.write_raw(0x1000, image.bytes()));
        assert!(!install_fmod_fallback(&mut memory, &image));
        assert_eq!(memory.read32(0x1104).unwrap(), 0x13a0_300e);

        for (slot, word) in bytes[400..420]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(FMOD_NO_SOUND_TAG)
        {
            *slot = word.to_le_bytes();
        }
        let image = Image::parse(bytes).unwrap();
        assert!(memory.write_raw(0x1000, image.bytes()));
        assert!(install_fmod_fallback(&mut memory, &image));
        assert!(!install_fmod_fallback(&mut memory, &image));
        assert_eq!(memory.read32(0x1104).unwrap(), 0x13a0_3002);
        assert_eq!(&image.bytes()[260..264], &0x13a0_300e_u32.to_le_bytes());
    }
}

/// A completion an app asked for with AudioServicesAddSystemSoundCompletion.
#[derive(Clone, Copy)]
struct Completion {
    run_loop: u32,
    mode: u32,
    routine: u32,
    data: u32,
}

/// What a system sound call stopped for the runtime does next.
pub(crate) enum Outcome {
    /// Return this to the caller.
    Return(u32),
    /// The thread runs guest code: CF calls, or a completion.
    Running,
}

/// Calls the completions of system sounds when they finish, as iOS does: on the run loop, and in
/// the mode, the app registered (the main run loop and the default mode if it gave none). Each
/// play adds a one-shot CFRunLoopTimer that fires when the sound ends, whose callout is `FIRED`.
#[derive(Default)]
pub(crate) struct Completions {
    registered: HashMap<u32, Completion>,
    /// The sound of each timer still to fire, by the timer's info.
    timers: HashMap<u32, u32>,
    next_timer: u32,
    /// Scripts adding timers, by thread.
    scripts: HashMap<u32, Script>,
}

impl Completions {
    /// Handles a completion call, the CF calls of a script, or a timer firing, stopped at
    /// `address`. `stub` is the page `install` made. Returns `None` for another address.
    pub(crate) fn call(&mut self, cpu: &mut Cpu, stub: u32, address: u32, thread: u32) -> io::Result<Option<Outcome>> {
        let [id, second, third, fourth] = [cpu.st.r[0], cpu.st.r[1], cpu.st.r[2], cpu.st.r[3]];
        let outcome = match address {
            ADD_COMPLETION => {
                let data = cpu.mem.read32(cpu.st.r[13]).unwrap_or(0);
                if fourth == 0 {
                    Outcome::Return(-50i32 as u32)
                } else {
                    let completion = Completion { run_loop: second, mode: third, routine: fourth, data };
                    self.registered.insert(id, completion);
                    Outcome::Return(0)
                }
            }
            REMOVE_COMPLETION => {
                self.registered.remove(&id);
                Outcome::Return(0)
            }
            _ if address == stub + RETURNED => {
                let script = self
                    .scripts
                    .get_mut(&thread)
                    .ok_or_else(|| io::Error::other("unexpected system sound return"))?;
                if !script.returned(cpu)? {
                    return Ok(Some(Outcome::Running));
                }
                self.scripts.remove(&thread).unwrap().finish(cpu);
                Outcome::Return(0)
            }
            _ if address == stub + FIRED => {
                // The callout's second argument is the timer's info.
                let completion = self.timers.remove(&second).and_then(|id| Some((id, *self.registered.get(&id)?)));
                let Some((id, completion)) = completion else {
                    return Ok(Some(Outcome::Return(0)));
                };
                // The completion returns to the run loop in the timer's place.
                cpu.st.r[0] = id;
                cpu.st.r[1] = completion.data;
                pqcpu::state_reg_write(&mut cpu.st, pqcpu::REG_PC_INTERWORK, u64::from(completion.routine));
                Outcome::Running
            }
            _ => return Ok(None),
        };
        Ok(Some(outcome))
    }

    /// Called as `id` starts playing for `length`. Returns `Running` if the thread now adds the
    /// timer for its completion, or `Return(0)` if it has none.
    pub(crate) fn played(&mut self, cpu: &mut Cpu, stub: u32, id: u32, length: Duration, thread: u32) -> io::Result<Outcome> {
        let Some(completion) = self.registered.get(&id).copied() else {
            return Ok(Outcome::Return(0));
        };
        if self.scripts.contains_key(&thread) {
            return Ok(Outcome::Return(0));
        }
        let mode = match completion.mode {
            0 => cpu.mem.read32(RUN_LOOP_DEFAULT_MODE).map_err(|_| io::Error::other("cannot read the default run-loop mode"))?,
            mode => mode,
        };
        let info = self.next_timer;
        self.next_timer = self.next_timer.wrapping_add(1);
        // CFRunLoopTimerContext: version, info, retain, release, copyDescription.
        let context = GuestStack::from_cpu(cpu)?.scratch();
        let words = [0, info, 0, 0, 0].map(u32::to_le_bytes).concat();
        if !cpu.mem.write_raw(context, &words) {
            return Err(io::Error::other("cannot write a system sound timer context"));
        }
        let fire = (crate::semaphore::wall_time() + length).as_secs_f64() - ABSOLUTE_TIME_EPOCH;
        let fire = fire.to_bits();
        use Argument::{Number as N, Result as R};
        let run_loop = match completion.run_loop {
            0 => R(0),
            run_loop => N(run_loop),
        };
        // Darwin's ARMv7 calls pass the fire date in r1 and r2, and the interval in r3 and on the
        // stack, then the flags, order, callout and context.
        let calls = vec![
            (RUN_LOOP_GET_MAIN, vec![]),
            (
                RUN_LOOP_TIMER_CREATE,
                vec![N(0), N(fire as u32), N((fire >> 32) as u32), N(0), N(0), N(0), N(0), N((stub + FIRED) | 1), N(context)],
            ),
            (RUN_LOOP_ADD_TIMER, vec![run_loop, R(1), N(mode)]),
            (CF_RELEASE, vec![R(1)]),
        ];
        self.timers.insert(info, id);
        self.scripts.insert(thread, Script::start(cpu, calls, stub + RETURNED)?);
        Ok(Outcome::Running)
    }

    /// Forgets the completion of a sound the app disposed of.
    pub(crate) fn dispose(&mut self, id: u32) {
        self.registered.remove(&id);
    }
}
