//! Calls into the guest to manage EAGLSharegroup and CoreVideo objects.

use crate::{guest_call::GuestStack, vm::Vm};
use pqcpu::{
    cpu::{Cpu, State},
    mem::PAGE_SIZE,
};
use std::{collections::HashMap, io};

pub(super) const MESSAGE: u32 = 0x31a225a1;
pub(super) const RETAIN: u32 = 0x31a24521;
pub(super) const RELEASE: u32 = 0x31a24f21;
pub(super) const SHAREGROUP_CLASS: u32 = 0x3a1794a0;
pub(super) const ALLOC: u32 = 0x30c9d557;

#[derive(Default)]
pub(super) struct Calls {
    returned: u32,
    pending: HashMap<u32, Vec<(State, Result)>>,
}

pub(super) enum Result {
    Allocated(u32),
    Return(u32),
    Video(super::video::Pending),
    Continue,
}

impl Calls {
    pub(super) fn returned(&self, address: u32) -> bool {
        self.returned != 0 && self.returned == address
    }

    pub(super) fn start(
        &mut self,
        cpu: &mut Cpu,
        vm: &mut Vm,
        thread: u32,
        function: u32,
        args: &[u32],
        result: Result,
    ) -> io::Result<()> {
        if self.returned == 0 {
            let address = vm.allocate(&mut cpu.mem, PAGE_SIZE, 3).map_err(|status| {
                io::Error::other(format!(
                    "cannot allocate the graphics callback: {status:#x}"
                ))
            })?;
            if !cpu.mem.protect(address, u64::from(PAGE_SIZE), 5) {
                let _ = vm.deallocate(&mut cpu.mem, address, PAGE_SIZE);
                return Err(io::Error::other("cannot install the graphics callback"));
            }
            cpu.breaks.insert(address);
            cpu.mark(address);
            self.returned = address;
        }
        let caller = cpu.st;
        GuestStack::from_cpu(cpu)?.call(cpu, function, args, self.returned)?;
        self.pending
            .entry(thread)
            .or_default()
            .push((caller, result));
        Ok(())
    }

    pub(super) fn finish(&mut self, cpu: &mut Cpu, thread: u32) -> io::Result<(Result, u32)> {
        let pending = self
            .pending
            .get_mut(&thread)
            .ok_or_else(|| io::Error::other("unexpected graphics callback"))?;
        let (caller, result) = pending.pop().unwrap();
        if pending.is_empty() {
            self.pending.remove(&thread);
        }
        let value = cpu.st.r[0];
        cpu.st = caller;
        Ok((result, value))
    }
}
