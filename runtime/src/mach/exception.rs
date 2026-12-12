use super::{Mach, HEADER_SIZE, KERN_INVALID_ARGUMENT, NDR, TASK_PORT};
use crate::macho::word;
use pqcpu::{cpu::State, mem::Fault};

const BAD_ACCESS: u32 = 1;
const BAD_ACCESS_MASK: u32 = 1 << BAD_ACCESS;
const DEFAULT_BEHAVIOR: u32 = 1;
const EXCEPTION_RAISE: u32 = 2401;

pub(super) struct Exception {
    handler: u32,
    receiver: u32,
    send_once: u32,
    fault: Fault,
    pub(super) state: State,
}

impl Mach {
    pub(super) fn set_bad_access_port(&mut self, thread: u32, body: &[u8]) -> u32 {
        let port = word(body, 4);
        if word(body, 0) != 1
            || body[14..16] != [19, 0]
            || body[16..24] != NDR
            || word(body, 24) != BAD_ACCESS_MASK
            || port != 0
                && (word(body, 28) != DEFAULT_BEHAVIOR
                    || !self.has_send(port)
                    || !self.replies.contains_key(&port))
        {
            return KERN_INVALID_ARGUMENT;
        }
        if port == 0 {
            self.bad_access_ports.remove(&thread);
        } else {
            self.bad_access_ports.insert(thread, (port, word(body, 32)));
        }
        0
    }

    pub(super) fn get_bad_access_port(&mut self, thread: u32, mask: u32, reply: &mut Vec<u8>) {
        let handler = self
            .bad_access_ports
            .get(&thread)
            .copied()
            .filter(|&(port, _)| mask & BAD_ACCESS_MASK != 0 && self.replies.contains_key(&port));
        // The iOS 6 MIG client expects a fixed array of 32 port descriptors.
        reply.extend(32u32.to_le_bytes());
        let first = handler.map_or(0, |(port, _)| self.issue_send(port));
        for port in std::iter::once(first).chain(std::iter::repeat_n(0, 31)) {
            reply.extend(port.to_le_bytes());
            reply.extend([0, 0, 0, 0, 0, 0, 17, 0]);
        }
        reply.extend(NDR);
        reply.extend(u32::from(handler.is_some()).to_le_bytes());
        if let Some((_, flavor)) = handler {
            reply.extend(
                [BAD_ACCESS_MASK, DEFAULT_BEHAVIOR, flavor]
                    .into_iter()
                    .flat_map(u32::to_le_bytes),
            );
        }
    }

    pub(crate) fn raise_bad_access(
        &mut self,
        thread: u32,
        state: State,
        fault: Fault,
    ) -> Option<()> {
        let &(handler, _) = self.bad_access_ports.get(&thread)?;
        let queue = self.replies.get(&handler)?;
        if queue.messages.len() >= queue.queue_limit {
            return None;
        }
        self.next_port.checked_add(8)?;
        let receiver = self.allocate_receive()?;
        let send_once = self.allocate_name()?;
        self.send_once.insert(send_once, receiver);
        let mut message = [0x80001112u32, 76, send_once, handler, 0, EXCEPTION_RAISE, 2]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        for port in [thread, TASK_PORT] {
            message.extend(self.issue_send(port).to_le_bytes());
            message.extend([0, 0, 0, 0, 0, 0, 17, 0]);
        }
        message.extend(NDR);
        let code = if fault.protection { 2 } else { 1 };
        message.extend(
            [BAD_ACCESS, 2, code, fault.address]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        self.enqueue(handler, message);
        self.exceptions.insert(
            thread,
            Exception {
                handler,
                receiver,
                send_once,
                fault,
                state,
            },
        );
        Some(())
    }

    pub(super) fn exception_state(&self, thread: u32) -> Option<[u32; 3]> {
        let fault = self.exceptions.get(&thread)?.fault;
        let prefetch = fault.access == pqcpu::mem::ACCESS_FETCH;
        let abort = if prefetch { 3 } else { 4 };
        let status = if fault.protection { 0xf } else { 0x7 };
        let write = u32::from(fault.access == pqcpu::mem::ACCESS_WRITE) << 11;
        Some([abort, status | write, fault.address])
    }

    pub(crate) fn finish_exception(&mut self, thread: u32) -> Option<(State, Option<Fault>)> {
        let exception = self.exceptions.get(&thread)?;
        let reply = self
            .replies
            .get(&exception.receiver)
            .and_then(|port| port.messages.front())
            .map(|message| message.bytes.as_slice());
        if reply.is_none()
            && self.send_once.contains_key(&exception.send_once)
            && self.replies.contains_key(&exception.handler)
        {
            return None;
        }
        // The kernel checks the reply ID and return code. Some exception servers leave NDR unset.
        let handled = reply.is_some_and(|reply| {
            reply.len() == HEADER_SIZE + 12
                && word(reply, 20) == EXCEPTION_RAISE + 100
                && word(reply, HEADER_SIZE + 8) == 0
        });
        let exception = self.exceptions.remove(&thread).unwrap();
        self.replies.remove(&exception.receiver);
        self.send_once.remove(&exception.send_once);
        Some((exception.state, (!handled).then_some(exception.fault)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{mach::THREAD_PORT, vm::Vm};
    use pqcpu::mem::{Memory, ACCESS_READ};

    #[test]
    fn bad_access_waits_for_the_handlers_reply() {
        let mut mach = Mach::new(false);
        let handler = mach.allocate_receive().unwrap();
        mach.make_send(handler);
        let mut registration = Vec::new();
        super::super::append_port(&mut registration, handler, 19);
        registration.extend(NDR);
        registration.extend(
            [BAD_ACCESS_MASK, DEFAULT_BEHAVIOR, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        assert_eq!(mach.set_bad_access_port(THREAD_PORT, &registration), 0);

        let fault = Fault {
            address: 0x1234,
            access: ACCESS_READ,
            size: 4,
            protection: true,
        };
        let mut state = State::new();
        state.r[15] = 0x2340;
        assert_eq!(mach.raise_bad_access(THREAD_PORT, state, fault), Some(()));
        assert!(mach.finish_exception(THREAD_PORT).is_none());
        let message = &mach.replies[&handler].messages.front().unwrap().bytes;
        assert_eq!(word(message, 20), EXCEPTION_RAISE);
        assert_eq!(word(message, 28), THREAD_PORT);
        assert_eq!(word(message, 68), 2);
        assert_eq!(word(message, 72), fault.address);
        assert_eq!(mach.exception_state(THREAD_PORT).unwrap()[2], fault.address);

        let reply = [18u32, 36, word(message, 8), 0, 0, EXCEPTION_RAISE + 100]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .chain([0; 12])
            .collect::<Vec<_>>();
        mach.send_local(&reply, &mut Memory::new(), &mut Vm::default())
            .unwrap();
        let (restored, unhandled) = mach.finish_exception(THREAD_PORT).unwrap();
        assert_eq!(restored.r, state.r);
        assert!(unhandled.is_none());
    }
}
