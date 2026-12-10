//! The audio session of an app, which on a phone lives in mediaserverd behind the
//! `com.apple.audio.AudioSession` service. No such daemon runs here, so AudioToolbox's session
//! calls, which AVAudioSession also makes, stop for the runtime: initialisation and activation
//! succeed, the app's settings are kept, and the hardware reads as an iPhone 4's speaker.
//! Without this, games that wait for activation (ObjectAL retries it 40 times, 200 ms apart)
//! stall at launch.

use crate::guest_call::{Argument, Script};
use crate::vm::Vm;
use pqcpu::cpu::Cpu;
use pqcpu::mem::{PAGE_SIZE, PROT_R, PROT_W};
use std::collections::HashMap;
use std::io;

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

// CoreFoundation, which makes the properties that are CF objects from property lists.
const CF_DATA_CREATE: u32 = 0x3219bfb1;
const CF_PROPERTY_LIST_CREATE_FROM_XML_DATA: u32 = 0x32196b6d;
const CF_RELEASE: u32 = 0x321962ad;

/// AudioRoute, 'rout': a CFString naming the route, the speaker's while nothing is plugged in.
const ROUTE: &[u8] = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\">\
<string>Speaker</string></plist>";
/// AudioRouteDescription, 'crar': a CFDictionary of the route's inputs and outputs, each an array
/// of port descriptions: the built-in microphone and the speaker.
const ROUTE_DESCRIPTION: &[u8] = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict>\
<key>RouteDetailedDescription_Inputs</key><array><dict>\
<key>RouteDetailedDescription_Name</key><string>iPhone Microphone</string>\
<key>RouteDetailedDescription_PortType</key><string>MicrophoneBuiltIn</string></dict></array>\
<key>RouteDetailedDescription_Outputs</key><array><dict>\
<key>RouteDetailedDescription_Name</key><string>Speaker</string>\
<key>RouteDetailedDescription_PortType</key><string>Speaker</string></dict></array>\
</dict></plist>";
/// Where the property lists are in the session's page, after the breakpoint the CF calls return to.
const ROUTE_AT: u32 = 0x10;
const ROUTE_DESCRIPTION_AT: u32 = 0x100;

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
/// CF objects, such as the route, are made by `object`.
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

/// The property list of a property that is a CF object, and where it is in the session's page.
fn object(property: u32) -> Option<(u32, &'static [u8])> {
    match &property.to_be_bytes() {
        b"rout" => Some((ROUTE_AT, ROUTE)),
        b"crar" => Some((ROUTE_DESCRIPTION_AT, ROUTE_DESCRIPTION)),
        _ => None,
    }
}

/// What a session call stopped for the runtime does next.
pub(crate) enum Outcome {
    /// Return this status to the caller.
    Return(u32),
    /// The thread runs guest code the session called.
    Running,
}

/// A CF property being made for a caller of AudioSessionGetProperty.
struct Making {
    script: Script,
    size: u32,
    output: u32,
}

pub(crate) struct AudioSession {
    set: HashMap<u32, Vec<u8>>,
    /// The page with the property lists. CF calls return to its start.
    page: u32,
    /// By thread.
    making: HashMap<u32, Making>,
}

impl AudioSession {
    pub(crate) fn install(cpu: &mut Cpu, vm: &mut Vm) -> Option<Self> {
        let page = vm.allocate(&mut cpu.mem, PAGE_SIZE, (PROT_R | PROT_W) as u32).ok()?;
        let written = cpu.mem.write_raw(page, &0xbf00_bf00u32.to_le_bytes())
            && [ROUTE, ROUTE_DESCRIPTION]
                .into_iter()
                .zip([ROUTE_AT, ROUTE_DESCRIPTION_AT])
                .all(|(list, at)| cpu.mem.write_raw(page + at, list));
        if !written || !cpu.mem.protect(page, u64::from(PAGE_SIZE), 5) {
            return None;
        }
        for address in CALLS.into_iter().chain([page]) {
            cpu.breaks.insert(address);
            cpu.mark(address);
        }
        Some(Self { set: HashMap::new(), page, making: HashMap::new() })
    }

    /// Handles a session call stopped at its entry, or a CF call it made returning, on `thread`.
    /// Returns `None` for another address.
    pub(crate) fn call(&mut self, cpu: &mut Cpu, address: u32, thread: u32) -> io::Result<Option<Outcome>> {
        if address == self.page {
            return self.returned(cpu, thread).map(Some);
        }
        if !CALLS.contains(&address) {
            return Ok(None);
        }
        let [property, second, third, ..] = cpu.st.r;
        let status = match address {
            GET_PROPERTY if !self.set.contains_key(&property) && object(property).is_some() => {
                return self.make(cpu, thread, property, second, third).map(Some);
            }
            GET_PROPERTY => self.get(cpu, property, second, third),
            GET_PROPERTY_SIZE => match self.value(property).map(|value| value.len()).or(object(property).map(|_| 4)) {
                Some(size) if cpu.mem.write32(second, size as u32).is_ok() => 0,
                Some(_) => BAD_PARAMETER,
                None => UNSUPPORTED_PROPERTY,
            },
            SET_PROPERTY => self.set(cpu, property, second, third),
            _ => 0,
        };
        Ok(Some(Outcome::Return(status as u32)))
    }

    /// Makes a CF property from its property list: CFDataCreate, then
    /// CFPropertyListCreateFromXMLData, then CFRelease of the data.
    fn make(&mut self, cpu: &mut Cpu, thread: u32, property: u32, size: u32, output: u32) -> io::Result<Outcome> {
        let (at, list) = object(property).unwrap();
        match cpu.mem.read32(size) {
            Ok(room) if room >= 4 => (),
            Ok(_) => return Ok(Outcome::Return(BAD_PROPERTY_SIZE as u32)),
            Err(_) => return Ok(Outcome::Return(BAD_PARAMETER as u32)),
        }
        if self.making.contains_key(&thread) {
            return Ok(Outcome::Return(BAD_PARAMETER as u32));
        }
        use Argument::{Number as N, Result as R};
        let calls = vec![
            (CF_DATA_CREATE, vec![N(0), N(self.page + at), N(list.len() as u32)]),
            (CF_PROPERTY_LIST_CREATE_FROM_XML_DATA, vec![N(0), R(0), N(0), N(0)]),
            (CF_RELEASE, vec![R(0)]),
        ];
        let script = Script::start(cpu, calls, self.page)?;
        self.making.insert(thread, Making { script, size, output });
        Ok(Outcome::Running)
    }

    fn returned(&mut self, cpu: &mut Cpu, thread: u32) -> io::Result<Outcome> {
        let making = self
            .making
            .get_mut(&thread)
            .ok_or_else(|| io::Error::other("unexpected audio session return"))?;
        if !making.script.returned(cpu)? {
            return Ok(Outcome::Running);
        }
        let Making { script, size, output } = self.making.remove(&thread).unwrap();
        let object = script.finish(cpu).get(1).copied().unwrap_or(0);
        let status = if object == 0 {
            UNSUPPORTED_PROPERTY
        } else if cpu.mem.write32(output, object).is_err() || cpu.mem.write32(size, 4).is_err() {
            BAD_PARAMETER
        } else {
            0
        };
        Ok(Outcome::Return(status as u32))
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
        if matches!(&property.to_be_bytes(), b"othr" | b"aiav" | b"choc" | b"chic" | b"chsr" | b"chbd" | b"chov" | b"rout" | b"crar") {
            return 0;
        }
        self.set.insert(property, value);
        0
    }
}
