//! The audio session of an app, which on a phone lives in mediaserverd behind the
//! `com.apple.audio.AudioSession` service. No such daemon runs here, so AudioToolbox's session
//! calls, which AVAudioSession also makes, stop for the runtime: initialisation and activation
//! succeed, the app's settings are kept, and the hardware reads as an iPhone 4's speaker.
//! Without this, games that wait for activation (ObjectAL retries it 40 times, 200 ms apart)
//! stall at launch.

use pqcpu::cpu::Cpu;
use std::collections::HashMap;

// AudioToolbox exports in the verified iPhone3,1 10A403 shared cache.
const INITIALIZE: u32 = 0x376ce088;
const SET_ACTIVE: u32 = 0x376daf70;
const SET_ACTIVE_WITH_FLAGS: u32 = 0x3778e744;
const GET_PROPERTY: u32 = 0x376db92c;
const GET_PROPERTY_SIZE: u32 = 0x3778e7e0;
const SET_PROPERTY: u32 = 0x376ceb00;
const ADD_LISTENER: u32 = 0x376cf5c4;
const REMOVE_LISTENER: u32 = 0x3778ec48;
const REMOVE_LISTENER_WITH_DATA: u32 = 0x3778ec88;
const CALLS: [u32; 9] = [
    INITIALIZE,
    SET_ACTIVE,
    SET_ACTIVE_WITH_FLAGS,
    GET_PROPERTY,
    GET_PROPERTY_SIZE,
    SET_PROPERTY,
    ADD_LISTENER,
    REMOVE_LISTENER,
    REMOVE_LISTENER_WITH_DATA,
];

const BAD_PARAMETER: i32 = -50;
/// kAudioSessionUnsupportedPropertyError, 'pty?'.
const UNSUPPORTED_PROPERTY: i32 = 0x7074_793f;
/// kAudioSessionBadPropertySizeError, '!siz'.
const BAD_PROPERTY_SIZE: i32 = 0x2173_697a;
/// The most bytes a property value the app sets is kept with.
const MAX_VALUE: u32 = 64;

const fn code(name: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*name)
}

/// What an iPhone 4 on its speaker answers before the app changes anything. Properties that are
/// CF objects, such as the route, are not offered.
fn default(property: u32) -> Option<Vec<u8>> {
    let word = |value: u32| Some(value.to_le_bytes().to_vec());
    match &property.to_be_bytes() {
        b"acat" => word(code(b"solo")),     // AudioCategory: solo ambient
        b"mode" => word(code(b"dflt")),     // Mode: default
        b"othr" => word(0),                 // OtherAudioIsPlaying
        b"aiav" => word(1),                 // AudioInputAvailable
        b"choc" => word(2),                 // CurrentHardwareOutputNumberChannels
        b"chic" => word(1),                 // CurrentHardwareInputNumberChannels
        b"cmix" | b"ovrd" | b"dfsp" | b"cblt" | b"duck" => word(0), // overrides, all off
        b"chsr" | b"hwsr" => Some(44_100f64.to_le_bytes().to_vec()), // hardware sample rate
        b"chbd" | b"iobd" => Some(0.023f32.to_le_bytes().to_vec()),  // IO buffer duration
        b"chov" => Some(1f32.to_le_bytes().to_vec()),                // output volume
        _ => None,
    }
}

#[derive(Default)]
pub(crate) struct AudioSession {
    set: HashMap<u32, Vec<u8>>,
}

impl AudioSession {
    pub(crate) fn install(cpu: &mut Cpu) -> Self {
        for address in CALLS {
            cpu.breaks.insert(address);
            cpu.mark(address);
        }
        Self::default()
    }

    /// Handles a session call stopped at its entry. Returns its status, or `None` for another address.
    pub(crate) fn call(&mut self, cpu: &mut Cpu, address: u32) -> Option<u32> {
        if !CALLS.contains(&address) {
            return None;
        }
        let [property, second, third, ..] = cpu.st.r;
        let status = match address {
            GET_PROPERTY => self.get(cpu, property, second, third),
            GET_PROPERTY_SIZE => match self.value(property) {
                Some(value) if cpu.mem.write32(second, value.len() as u32).is_ok() => 0,
                Some(_) => BAD_PARAMETER,
                None => UNSUPPORTED_PROPERTY,
            },
            SET_PROPERTY => self.set(cpu, property, second, third),
            _ => 0,
        };
        Some(status as u32)
    }

    fn value(&self, property: u32) -> Option<Vec<u8>> {
        self.set.get(&property).cloned().or_else(|| default(property))
    }

    fn get(&self, cpu: &mut Cpu, property: u32, size: u32, output: u32) -> i32 {
        let Some(value) = self.value(property) else {
            return UNSUPPORTED_PROPERTY;
        };
        let Ok(room) = cpu.mem.read32(size) else {
            return BAD_PARAMETER;
        };
        if (room as usize) < value.len() {
            return BAD_PROPERTY_SIZE;
        }
        if !cpu.mem.write_raw(output, &value) || cpu.mem.write32(size, value.len() as u32).is_err() {
            return BAD_PARAMETER;
        }
        0
    }

    fn set(&mut self, cpu: &mut Cpu, property: u32, size: u32, input: u32) -> i32 {
        if size > MAX_VALUE {
            return BAD_PROPERTY_SIZE;
        }
        let mut value = vec![0; size as usize];
        if !cpu.mem.read_raw(input, &mut value) {
            return BAD_PARAMETER;
        }
        // The hardware's own state stays what it is.
        if matches!(&property.to_be_bytes(), b"othr" | b"aiav" | b"choc" | b"chic" | b"chsr" | b"chbd" | b"chov") {
            return 0;
        }
        self.set.insert(property, value);
        0
    }
}
