//! Play the original PCM produced by verified FMOD polling backends.

#[cfg(target_os = "android")]
use crate::android_audio::PcmStream;
#[cfg(target_vendor = "apple")]
use crate::openal::PcmStream;
use crate::{
    macho::Image,
    system_sound,
    vm::{range_allows, Vm},
};
use pqcpu::{
    cpu::Cpu,
    mem::{PAGE_SIZE, PROT_R},
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

const UNLOCK_SLOT: u32 = 0x30;
const PCM16: u32 = 2;
const MAX_BLOCK_BYTES: usize = 128 * 1024;
const MAX_OUTPUTS: usize = 8;

struct Profile {
    descriptor_return: u32,
    descriptor: u32,
    init: u32,
    lock: u32,
    close: u32,
    fingerprint: Fingerprint,
}

enum Fingerprint {
    Arm {
        descriptor_code: u32,
        init_impl: u32,
        digest: &'static str,
    },
    BeachThumb,
}

const SUBWAY_SURFERS: Profile = Profile {
    // Subway Surfers 1.4.0, ARMv7.
    descriptor_return: 0x008c_0d44,
    descriptor: 0x00d1_e29c,
    init: 0x008c_0c1c,
    lock: 0x008c_0984,
    close: 0x008c_0a64,
    fingerprint: Fingerprint::Arm {
        descriptor_code: 0x008c_0ca0,
        init_impl: 0x008c_0a70,
        digest: "1bd614a4ce43433050d08c0997fc9a636da817cea1cf004b28378d87c24e2d75",
    },
};

pub(crate) fn subway_fmod_verified(base: u32, text: &[u8]) -> bool {
    SUBWAY_SURFERS.recognizes(base, text)
}

// Hash the complete ARM descriptor, init implementation, and three callback wrappers
// before assuming their ABI. The stripped Beach build uses a complete text hash.
const PROFILES: [Profile; 4] = [
    Profile {
        // Where's My Water? Free 1.0.2, ARMv7.
        descriptor_return: 0x0018_36fc,
        descriptor: 0x0035_90e0,
        init: 0x0018_35d4,
        lock: 0x0018_333c,
        close: 0x0018_341c,
        fingerprint: Fingerprint::Arm {
            descriptor_code: 0x0018_3658,
            init_impl: 0x0018_3428,
            digest: "250556053947841cb5ab5fdfb9db225d92f85fbdb364cb3df6fb6e8d6ea161f9",
        },
    },
    Profile {
        // Tekken Bowl 1.0, ARMv7.
        descriptor_return: 0x00b3_a44c,
        descriptor: 0x00ef_b314,
        init: 0x00b3_a324,
        lock: 0x00b3_a090,
        close: 0x00b3_a170,
        fingerprint: Fingerprint::Arm {
            descriptor_code: 0x00b3_a3a8,
            init_impl: 0x00b3_a17c,
            digest: "552f0b350a0897cc01bb993dff29c383cb223727d4fdaf6ec4840133eb869074",
        },
    },
    Profile {
        // Beach Buggy Blitz 1.0, Thumb ARMv7.
        descriptor_return: 0x0012_5190,
        descriptor: 0x002a_916c,
        init: 0x0012_51c4,
        lock: 0x0012_5274,
        close: 0x0012_51f4,
        fingerprint: Fingerprint::BeachThumb,
    },
    SUBWAY_SURFERS,
];

impl Profile {
    fn recognizes(&self, base: u32, text: &[u8]) -> bool {
        let Fingerprint::Arm {
            descriptor_code,
            init_impl,
            digest: expected,
        } = self.fingerprint
        else {
            return system_sound::beach_fmod_verified(base, text);
        };
        let mut digest = Sha256::new();
        for (address, length) in [
            (descriptor_code, 0xd0),
            (self.init, 0x50),
            (init_impl, self.init - init_impl),
            (self.lock, 0x30),
            (self.close, 0xc),
        ] {
            let Some(start) = address.checked_sub(base) else {
                return false;
            };
            let Some(bytes) = text.get(start as usize..(start + length) as usize) else {
                return false;
            };
            digest.update(bytes);
        }
        crate::hash::matches_hex(&digest.finalize(), expected)
    }

    fn callback(&self, address: u32) -> u32 {
        address | u32::from(matches!(self.fingerprint, Fingerprint::BeachThumb))
    }
}

#[derive(Clone, Copy)]
struct Format {
    sample_rate: u32,
    channels: u32,
}

pub(crate) enum FmodOutputStop {
    PassThrough,
    Return(u32),
}

pub(crate) struct FmodOutput {
    profile: &'static Profile,
    unlock: u32,
    formats: HashMap<u32, Format>,
    enabled: bool,
    stream: PcmStream,
    #[cfg(target_os = "android")]
    mixer_thread: Option<u32>,
    #[cfg(target_os = "android")]
    next_mix_request: std::time::Instant,
}

impl FmodOutput {
    pub(crate) fn install(
        cpu: &mut Cpu,
        vm: &mut Vm,
        image: &Image,
        enabled: bool,
    ) -> Option<Self> {
        let text = image
            .segments
            .iter()
            .find(|segment| segment.name == "__TEXT" && segment.protection & 4 != 0)?;
        let profile = PROFILES
            .iter()
            .find(|profile| profile.recognizes(text.address, image.segment_bytes(text)))?;
        let unlock = vm.allocate(&mut cpu.mem, PAGE_SIZE, 3).ok()?;
        if !cpu.mem.write_raw(unlock, &0xe12f_ff1e_u32.to_le_bytes())
            || !cpu.mem.protect(unlock, u64::from(PAGE_SIZE), 5)
        {
            let _ = vm.deallocate(&mut cpu.mem, unlock, PAGE_SIZE);
            return None;
        }
        for address in [
            profile.descriptor_return,
            profile.init,
            profile.close,
            unlock,
        ] {
            cpu.breaks.insert(address);
            cpu.mark(address);
        }
        Some(Self {
            profile,
            unlock,
            formats: HashMap::new(),
            enabled,
            stream: PcmStream::new(enabled),
            #[cfg(target_os = "android")]
            mixer_thread: None,
            #[cfg(target_os = "android")]
            next_mix_request: std::time::Instant::now(),
        })
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        self.stream.set_enabled(enabled);
    }

    pub(crate) fn invoke(&mut self, cpu: &mut Cpu, address: u32, _thread: u32) -> Option<FmodOutputStop> {
        match address {
            address if address == self.profile.descriptor_return => self.connect(cpu),
            address if address == self.profile.init => self.read_format(cpu),
            address if address == self.profile.close => {
                self.formats.remove(&cpu.st.r[0]);
            }
            address if address == self.unlock => {
                let _submitted = self.submit(cpu);
                #[cfg(target_os = "android")]
                if _submitted {
                    self.mixer_thread = Some(_thread);
                }
                return Some(FmodOutputStop::Return(0)); // FMOD_OK.
            }
            _ => return None,
        }
        Some(FmodOutputStop::PassThrough)
    }

    #[cfg(target_os = "android")]
    pub(crate) fn audio_thread_to_schedule(&mut self) -> Option<u32> {
        let mixer = self.mixer_thread?;
        if !self.stream.needs_samples() {
            return None;
        }
        let now = std::time::Instant::now();
        if now < self.next_mix_request {
            return None;
        }
        // Give the mixer a turn when the PCM queue is low. Leave the guest's
        // normal scheduling in control between requests.
        self.next_mix_request = now + std::time::Duration::from_millis(8);
        Some(mixer)
    }

    fn connect(&self, cpu: &mut Cpu) {
        let descriptor = cpu.st.r[0];
        // The NoSound descriptor must be a polling backend with an empty unlock slot.
        if descriptor == self.profile.descriptor
            && cpu.mem.read32(descriptor + 0x08).ok() == Some(1)
            && cpu.mem.read32(descriptor + 0x18).ok()
                == Some(self.profile.callback(self.profile.init))
            && cpu.mem.read32(descriptor + 0x1c).ok()
                == Some(self.profile.callback(self.profile.close))
            && cpu.mem.read32(descriptor + 0x2c).ok()
                == Some(self.profile.callback(self.profile.lock))
            && cpu.mem.read32(descriptor + UNLOCK_SLOT).ok() == Some(0)
            && cpu.mem.read32(descriptor + 0x40).ok() == Some(2)
        {
            let _ = cpu.mem.write32(descriptor + UNLOCK_SLOT, self.unlock);
        }
    }

    fn read_format(&mut self, cpu: &mut Cpu) {
        let state = cpu.st.r[0];
        self.formats.remove(&state);
        if state == 0 || self.formats.len() >= MAX_OUTPUTS {
            return;
        }
        // ARMv7 init(state, driver, flags, &rate, channels, &format, ...).
        let stack = cpu.st.r[13];
        let Some(format_ptr) = stack
            .checked_add(4)
            .and_then(|address| cpu.mem.read32(address).ok())
        else {
            return;
        };
        let (Ok(sample_rate), Ok(channels), Ok(sample_format)) = (
            cpu.mem.read32(cpu.st.r[3]),
            cpu.mem.read32(stack),
            cpu.mem.read32(format_ptr),
        ) else {
            return;
        };
        if sample_format == PCM16
            && matches!(channels, 1 | 2)
            && (8_000..=192_000).contains(&sample_rate)
        {
            self.formats.insert(
                state,
                Format {
                    sample_rate,
                    channels,
                },
            );
        }
    }

    fn submit(&mut self, cpu: &mut Cpu) -> bool {
        if !self.enabled {
            return false;
        }
        let [state, first, second, first_len] = cpu.st.r[..4].try_into().unwrap();
        let Some(format) = self.formats.get(&state).copied() else {
            return false;
        };
        // ARMv7 unlock(state, ptr1, ptr2, len1, len2); lengths are in bytes.
        let Ok(second_len) = cpu.mem.read32(cpu.st.r[13]) else {
            return false;
        };
        let frame_bytes = format.channels * 2;
        if first_len % frame_bytes != 0 || second_len % frame_bytes != 0 {
            return false;
        }
        let first_len = first_len as usize;
        let Some(length) = first_len.checked_add(second_len as usize) else {
            return false;
        };
        if length == 0 || length > MAX_BLOCK_BYTES {
            return false;
        }
        let readable = |address, size| {
            size == 0 || range_allows(&cpu.mem, address, size as u64, PROT_R as u32)
        };
        if !readable(first, first_len) || !readable(second, second_len as usize) {
            return false;
        }
        let mut data = vec![0; length];
        let (leading, trailing) = data.split_at_mut(first_len);
        if (!leading.is_empty() && !cpu.mem.read_raw(first, leading))
            || (!trailing.is_empty() && !cpu.mem.read_raw(second, trailing))
        {
            return false;
        }
        self.stream.submit(&data, format.sample_rate, format.channels)
    }
}
