use pqcpu::cpu::{Cpu, State};
use pqcpu::{state_reg_write, REG_PC_INTERWORK};
use std::collections::VecDeque;
use std::io;

/// Scratch space below the interrupted ARMv7 frame and a stack aligned for guest calls.
#[derive(Clone, Copy)]
pub(crate) struct GuestStack(u32);

impl GuestStack {
    pub(crate) fn from_cpu(cpu: &Cpu) -> io::Result<Self> {
        let stack = cpu.st.r[13]
            .checked_sub(0x400)
            .ok_or_else(|| io::Error::other("guest call stack underflow"))?;
        Ok(Self(stack & !7))
    }

    pub(crate) fn scratch(self) -> u32 {
        self.0 + 0x200
    }

    pub(crate) fn call(
        self,
        cpu: &mut Cpu,
        function: u32,
        arguments: &[u32],
        return_address: u32,
    ) -> io::Result<()> {
        let (registers, rest) = arguments.split_at(arguments.len().min(4));
        let stack = self
            .0
            .checked_sub(rest.len() as u32 * 4)
            .ok_or_else(|| io::Error::other("guest call arguments overflowed the stack"))?
            & !7;
        for (index, argument) in rest.iter().enumerate() {
            if !cpu
                .mem
                .write_raw(stack + index as u32 * 4, &argument.to_le_bytes())
            {
                return Err(io::Error::other("cannot write guest call arguments"));
            }
        }
        cpu.st.r[..registers.len()].copy_from_slice(registers);
        cpu.st.r[13] = stack;
        cpu.st.r[14] = return_address | 1;
        state_reg_write(&mut cpu.st, REG_PC_INTERWORK, u64::from(function));
        Ok(())
    }
}

/// An argument of a call in a `Script`: a number, or what an earlier call of it returned.
#[derive(Clone, Copy)]
pub(crate) enum Argument {
    Number(u32),
    Result(usize),
}

/// Guest functions a runtime routine calls one after another on the interrupted thread, before it
/// returns to the guest. Each call returns to `returned`, a breakpoint whose owner passes it to
/// `returned`, and the thread's registers are restored at the end.
pub(crate) struct Script {
    saved: State,
    stack: GuestStack,
    calls: VecDeque<(u32, Vec<Argument>)>,
    results: Vec<u32>,
    returned: u32,
}

impl Script {
    /// Starts the first call.
    pub(crate) fn start(cpu: &mut Cpu, calls: Vec<(u32, Vec<Argument>)>, returned: u32) -> io::Result<Self> {
        let mut script = Self {
            saved: cpu.st,
            stack: GuestStack::from_cpu(cpu)?,
            calls: calls.into(),
            results: Vec::new(),
            returned,
        };
        script.next(cpu)?;
        Ok(script)
    }

    /// Takes the result of the last call and starts the next. True when the script is done.
    pub(crate) fn returned(&mut self, cpu: &mut Cpu) -> io::Result<bool> {
        self.results.push(cpu.st.r[0]);
        self.next(cpu)
    }

    fn next(&mut self, cpu: &mut Cpu) -> io::Result<bool> {
        let Some((function, arguments)) = self.calls.pop_front() else {
            return Ok(true);
        };
        let arguments: Vec<_> = arguments
            .into_iter()
            .map(|argument| match argument {
                Argument::Number(value) => value,
                Argument::Result(index) => self.results.get(index).copied().unwrap_or(0),
            })
            .collect();
        self.stack.call(cpu, function, &arguments, self.returned)?;
        Ok(false)
    }

    /// Restores the thread as it was when the script started and gives the calls' results.
    pub(crate) fn finish(self, cpu: &mut Cpu) -> Vec<u32> {
        cpu.st = self.saved;
        self.results
    }
}
