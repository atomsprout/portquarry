use crate::{vm::Vm, Firmware};
use pqcpu::cpu::{Cpu, State};
use pqcpu::mem::PAGE_SIZE;
use pqcpu::{state_reg_write, REG_PC_INTERWORK};
use std::ffi::CStr;
use std::io;
use std::path::PathBuf;

// Verified SpringBoard and CoreFoundation from iPhone3,1 build 10A403.
const ICON_CLOSE_BOX_TAPPED: u32 = 0xaf65c;
const ICON_VIEW_CLASS: u32 = 0x254b54;
const ICON_VIEW_ICON_IVAR: u32 = 0x26b318;
const APPLICATION_ICON_CLASS: u32 = 0x252a98;
const DISPLAY_IDENTIFIER_IVAR: u32 = 0x26a01c;
const CF_STRING_GET_C_STRING: u32 = 0x3219c7c5;
const UTF8: u32 = 0x08000100;
const IDENTIFIER_CAPACITY: usize = 256;

pub(crate) struct SpringBoardUninstall {
    trampoline: u32,
    buffer: u32,
    caller: Option<(u32, State)>,
    request: Option<PathBuf>,
}

impl SpringBoardUninstall {
    pub(crate) fn install(cpu: &mut Cpu, vm: &mut Vm) -> io::Result<Self> {
        let trampoline = vm
            .allocate(&mut cpu.mem, 2 * PAGE_SIZE, 3)
            .map_err(|error| {
                io::Error::other(format!(
                    "cannot allocate app removal trampoline: {error:#x}"
                ))
            })?;
        if !cpu.mem.write_raw(trampoline, &[0, 0xbf])
            || !cpu.mem.protect(trampoline, u64::from(PAGE_SIZE), 5)
        {
            return Err(io::Error::other("cannot install app removal trampoline"));
        }
        for address in [ICON_CLOSE_BOX_TAPPED, trampoline] {
            cpu.breaks.insert(address);
            cpu.mark(address);
        }
        Ok(Self {
            trampoline,
            buffer: trampoline + PAGE_SIZE,
            caller: None,
            request: None,
        })
    }

    pub(crate) fn take_request(&mut self) -> Option<PathBuf> {
        self.request.take()
    }

    pub(crate) fn on_break(&mut self, cpu: &mut Cpu, firmware: &Firmware, thread: u32) -> bool {
        let address = cpu.st.r[15];
        if address == ICON_CLOSE_BOX_TAPPED {
            let read_word = |address| {
                let mut bytes = [0; 4];
                cpu.mem
                    .read_raw(address, &mut bytes)
                    .then(|| u32::from_le_bytes(bytes))
            };
            let is_kind_of = |object, expected_class| {
                std::iter::successors(read_word(object), |class| {
                    class
                        .checked_add(4)
                        .and_then(read_word)
                        .filter(|&class| class != 0)
                })
                .take(8)
                .any(|class| class == expected_class)
            };
            let read_ivar = |object: u32, slot| {
                // libobjc can adjust ivar offsets when it realizes a class.
                let offset = read_word(slot).filter(|offset| (4..=1024).contains(offset))?;
                object.checked_add(offset).and_then(read_word)
            };
            let view = cpu.st.r[2];
            if self.caller.is_some() || !is_kind_of(view, ICON_VIEW_CLASS) {
                cpu.skip_break = true;
                return true;
            }
            let Some(icon) = read_ivar(view, ICON_VIEW_ICON_IVAR)
                .filter(|&icon| is_kind_of(icon, APPLICATION_ICON_CLASS))
            else {
                cpu.skip_break = true;
                return true;
            };
            let Some(identifier) =
                read_ivar(icon, DISPLAY_IDENTIFIER_IVAR).filter(|&value| value != 0)
            else {
                cpu.skip_break = true;
                return true;
            };
            // Ask the guest to decode its NSString before deciding whether to handle this icon.
            self.caller = Some((thread, cpu.st));
            cpu.st.r[..4].copy_from_slice(&[
                identifier,
                self.buffer,
                IDENTIFIER_CAPACITY as u32,
                UTF8,
            ]);
            cpu.st.r[14] = self.trampoline | 1;
            state_reg_write(
                &mut cpu.st,
                REG_PC_INTERWORK,
                u64::from(CF_STRING_GET_C_STRING),
            );
            return true;
        }
        if address != self.trampoline {
            return false;
        }
        if !self
            .caller
            .as_ref()
            .is_some_and(|(caller, _)| *caller == thread)
        {
            return false;
        }
        let (_, state) = self.caller.take().unwrap();
        let mut buffer = [0; IDENTIFIER_CAPACITY];
        let source = if cpu.st.r[0] & 0xff != 0 && cpu.mem.read_raw(self.buffer, &mut buffer) {
            CStr::from_bytes_until_nul(&buffer)
                .ok()
                .and_then(|identifier| identifier.to_str().ok())
                .and_then(|identifier| firmware.managed_application_source(identifier))
        } else {
            None
        };
        cpu.st = state;
        if let Some(source) = source {
            self.request = Some(source.to_owned());
            // PortQuarry presents the confirmation for this imported copy.
            state_reg_write(&mut cpu.st, REG_PC_INTERWORK, u64::from(state.r[14]));
        } else {
            cpu.skip_break = true;
        }
        true
    }
}
