use crate::bsd::{EFAULT, EINVAL, ENOMEM, ENOTSUP};
use crate::threads::Thread;
use pqcpu::mem::Memory;

const ESRCH: u32 = 3;
const ENAMETOOLONG: u32 = 63;
const EOVERFLOW: u32 = 84;
const EALREADY: u32 = 37;
const DIRTY_TRACKED: u32 = 1;
const DIRTY_ALLOWS_IDLE_EXIT: u32 = 2;
const DIRTY_IS_DIRTY: u32 = 4;

pub(crate) struct ProcessInfo {
    pid: u32,
    path: Vec<u8>,
    name: [u8; 16],
    dirty: u32,
}

impl ProcessInfo {
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) fn kinfo_proc(&self) -> [u8; 492] {
        // Darwin's 32-bit layout, independent of the host word size.
        let mut info = [0; 492];
        info[20] = 2; // kp_proc.p_stat: SRUN
        info[24..28].copy_from_slice(&self.pid.to_le_bytes()); // kp_proc.p_pid
        info[163..179].copy_from_slice(&self.name); // kp_proc.p_comm
        info
    }

    pub(crate) fn executable(&self) -> &[u8] {
        &self.path[..self.path.len() - 1]
    }

    pub(crate) fn new(pid: u32, argv0: &[u8]) -> Self {
        let mut path = argv0.to_vec();
        path.push(0);
        let component = argv0
            .rsplit(|&byte| byte == b'/')
            .next()
            .unwrap_or_default();
        let length = component.len().min(15);
        let mut name = [0; 16];
        name[..length].copy_from_slice(&component[..length]);
        Self {
            pid,
            path,
            name,
            dirty: 0,
        }
    }

    pub(crate) fn process_name(&self) -> &[u8] {
        let end = self
            .name
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(self.name.len());
        &self.name[..end]
    }

    pub(crate) fn call(
        &mut self,
        memory: &mut Memory,
        thread: &mut Thread,
        open_files: u32,
        [call, pid, flavor, argument, _, buffer, capacity]: [u32; 7],
    ) -> Result<u32, u32> {
        if call == 8 {
            return self.dirty_control(pid, flavor, argument);
        }
        if (call, flavor) == (5, 2) {
            if pid != self.pid {
                return Err(EINVAL);
            }
            if capacity as usize > thread.name.len() {
                return Err(ENAMETOOLONG);
            }
            let mut name = [0; 63];
            if !memory.read_raw(buffer, &mut name[..capacity as usize]) {
                return Err(EFAULT);
            }
            if let Some(end) = name.iter().position(|&byte| byte == 0) {
                name[end..].fill(0);
            }
            thread.name = name;
            return Ok(0);
        }
        if call != 2 || !matches!(flavor, 3 | 11 | 13) {
            return Err(ENOTSUP);
        }
        if pid != self.pid {
            return Err(ESRCH);
        }
        if flavor == 11 {
            if capacity > 4096 {
                return Err(EOVERFLOW);
            }
            if (capacity as usize) < self.path.len().max(1024) {
                return Err(ENOMEM);
            }
            return if memory.write_raw(buffer, &self.path) {
                Ok(0)
            } else {
                Err(EFAULT)
            };
        }
        let mut info = Vec::with_capacity(136);
        if flavor == 3 {
            append_words(
                &mut info,
                &[0, 2, 0, pid, 1, 501, 501, 501, 501, 501, 501, 0],
            );
            info.extend(self.name);
            info.extend([0; 32]);
            append_words(&mut info, &[open_files, pid, 0, u32::MAX, 0, 0]);
            info.extend([0; 16]);
        } else {
            append_words(&mut info, &[pid, 1, pid, 2]);
            info.extend(self.name);
            append_words(&mut info, &[0, 501, 501, 501, 501, 501, 501, 0]);
        }
        if (capacity as usize) < info.len() {
            return Err(ENOMEM);
        }
        if !memory.write_raw(buffer, &info) {
            return Err(EFAULT);
        }
        Ok(info.len() as u32)
    }

    fn dirty_control(&mut self, pid: u32, operation: u32, flags: u32) -> Result<u32, u32> {
        if pid != self.pid {
            return Err(ESRCH);
        }
        match operation {
            1 => {
                let flags = flags & (DIRTY_TRACKED | DIRTY_ALLOWS_IDLE_EXIT);
                if flags == DIRTY_ALLOWS_IDLE_EXIT {
                    return Err(EINVAL);
                }
                self.dirty |= flags;
            }
            2 if self.dirty & DIRTY_TRACKED != 0 => {
                if (self.dirty & DIRTY_IS_DIRTY != 0) == (flags != 0) {
                    return Err(EALREADY);
                }
                self.dirty ^= DIRTY_IS_DIRTY;
            }
            3 => return Ok(self.dirty),
            _ => return Err(EINVAL),
        }
        Ok(0)
    }
}

fn append_words(output: &mut Vec<u8>, words: &[u32]) {
    output.extend(words.iter().flat_map(|word| word.to_le_bytes()));
}
