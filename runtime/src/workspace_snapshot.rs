use crate::{mach::Mach, vm::Vm, DisplayFrame};
use pqcpu::cpu::{Cpu, State};
use pqcpu::mem::PAGE_SIZE;
use pqcpu::{state_reg_write, REG_PC_INTERWORK};
use sha2::{Digest, Sha256};
use std::io;

// SpringBoard and IOSurface from the verified iPhone3,1 build 10A403.
const ZOOM_DOWN_START: u32 = 0x189a2a;
const ZOOM_DOWN_END: u32 = 0x189a2e;
const SNAPSHOT_RETURN: u32 = 0x18e53a;
const IOSURFACE_LOOKUP: u32 = 0x356a65dd;
#[cfg(target_os = "android")]
pub(crate) const HOME_DEFERRED_EVENT: u32 = 0x9b58;
#[cfg(target_os = "android")]
const HOME_DELAY_SECONDS: f64 = 0.3;
const SPRINGBOARD_SHA256: &str = "2d4681440248d5f916e0c95ce8c517921f22c54b75c2d6c0ea9d9a1d0c1f4a8e";

#[derive(Default)]
pub(crate) struct WorkspaceSnapshot {
    pub(crate) frame: Option<DisplayFrame>,
    stub: u32,
    zoom_thread: Option<u32>,
    saved: Option<(u32, State)>,
    surface: Option<u32>,
    #[cfg(target_os = "android")]
    single_press_deadline: Option<std::time::Instant>,
    #[cfg(target_os = "android")]
    coalesce_home_until: Option<std::time::Instant>,
}

impl WorkspaceSnapshot {
    pub(crate) fn supports(executable: &[u8], bytes: &[u8]) -> bool {
        executable == b"/System/Library/CoreServices/SpringBoard.app/SpringBoard"
            && crate::hash::matches_hex(&Sha256::digest(bytes), SPRINGBOARD_SHA256)
    }

    pub(crate) fn install(&mut self, cpu: &mut Cpu, vm: &mut Vm) -> io::Result<()> {
        let stub = vm
            .allocate(&mut cpu.mem, PAGE_SIZE, 3)
            .map_err(snapshot_error)?;
        if !cpu.mem.write_raw(stub, &[0, 0xbf]) || !cpu.mem.protect(stub, u64::from(PAGE_SIZE), 5) {
            return Err(io::Error::other(
                "cannot install the SpringBoard snapshot trampoline",
            ));
        }
        self.stub = stub;
        #[cfg(target_os = "android")]
        {
            // The stock menuButtonUp: call to performSelector:withObject:afterDelay:inModes:.
            const CALL: [u8; 14] = [
                0x00, 0x93, 0x01, 0x90, 0x20, 0x46, 0x00, 0x23, 0x02, 0x95,
                0x07, 0xf2, 0x62, 0xe9,
            ];
            let mut code = [0; CALL.len()];
            if cpu.mem.read_raw(HOME_DEFERRED_EVENT - 10, &mut code) && code == CALL {
                cpu.breaks.insert(HOME_DEFERRED_EVENT);
                cpu.mark(HOME_DEFERRED_EVENT);
            }
        }
        for address in [ZOOM_DOWN_START, ZOOM_DOWN_END, SNAPSHOT_RETURN, stub] {
            cpu.breaks.insert(address);
            cpu.mark(address);
        }
        Ok(())
    }

    #[cfg(target_os = "android")]
    pub(crate) fn arm_single_home(&mut self) {
        self.single_press_deadline = Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
        self.coalesce_home_until = None;
    }

    #[cfg(target_os = "android")]
    pub(crate) fn clear_single_home(&mut self) {
        self.single_press_deadline = None;
    }

    #[cfg(target_os = "android")]
    pub(crate) fn coalescing_single_home(&self) -> bool {
        self.coalesce_home_until.is_some_and(|end| std::time::Instant::now() < end)
    }

    #[cfg(target_os = "android")]
    pub(crate) fn shorten_home_defer(&mut self, cpu: &mut Cpu) -> bool {
        let now = std::time::Instant::now();
        if !self.single_press_deadline.take().is_some_and(|deadline| now < deadline)
            || !cpu.st.thumb
            || cpu.st.it != 0
        {
            return false;
        }
        let stack = cpu.st.r[13];
        let mut delay = [0; 8];
        if !stack.is_multiple_of(4)
            || !crate::vm::range_allows(&cpu.mem, stack, 8, 3)
            || !cpu.mem.read_raw(stack, &mut delay)
            || delay != HOME_DELAY_SECONDS.to_le_bytes()
            || !cpu.mem.write_raw(stack, &[0; 8])
        {
            return false;
        }
        // The shell already coalesces a second Home press while an app is leaving.
        // Preserve that window after moving up the original deferred callback.
        self.coalesce_home_until = Some(now + std::time::Duration::from_secs_f64(HOME_DELAY_SECONDS));
        cpu.skip_break = true;
        true
    }

    pub(crate) fn on_break(
        &mut self,
        cpu: &mut Cpu,
        mach: &mut Mach,
        vm: &mut Vm,
        thread: u32,
    ) -> io::Result<bool> {
        if self.stub == 0 {
            return Ok(false);
        }
        match cpu.st.r[15] {
            ZOOM_DOWN_START => self.zoom_thread = Some(thread),
            ZOOM_DOWN_END if self.zoom_thread == Some(thread) => self.zoom_thread = None,
            ZOOM_DOWN_END => (),
            SNAPSHOT_RETURN => {
                if self.zoom_thread == Some(thread) && self.saved.is_none() && cpu.st.r[0] == 0 {
                    if let Some(frame) = self.frame.take() {
                        let surface = mach
                            .workspace_snapshot_surface(self.surface, &frame, vm, &mut cpu.mem)
                            .map_err(snapshot_error)?;
                        self.surface = Some(surface);
                        let transform: Vec<_> = [1.0f32, 0.0, 0.0, 1.0, 0.0, 0.0]
                            .into_iter()
                            .flat_map(f32::to_le_bytes)
                            .collect();
                        let stack = cpu.st.r[13].checked_add(0x30).ok_or_else(|| {
                            io::Error::other("invalid SpringBoard snapshot stack")
                        })?;
                        if !cpu.mem.write_raw(stack, &transform) {
                            return Err(io::Error::other("invalid SpringBoard snapshot transform"));
                        }
                        self.saved = Some((thread, cpu.st));
                        cpu.st.r[0] = surface;
                        cpu.st.r[14] = self.stub | 1;
                        state_reg_write(&mut cpu.st, REG_PC_INTERWORK, u64::from(IOSURFACE_LOOKUP));
                        return Ok(true);
                    }
                }
            }
            address if address == self.stub => {
                let surface = cpu.st.r[0];
                let (_, state) = self
                    .saved
                    .take()
                    .filter(|&(caller, _)| caller == thread)
                    .ok_or_else(|| io::Error::other("unexpected snapshot trampoline return"))?;
                cpu.st = state;
                cpu.st.r[0] = surface;
            }
            _ => return Ok(false),
        }
        cpu.skip_break = true;
        Ok(true)
    }
}

fn snapshot_error(status: u32) -> io::Error {
    io::Error::other(format!(
        "cannot create the SpringBoard snapshot ({status:#010x})"
    ))
}

#[cfg(all(test, target_os = "android"))]
mod home_tests {
    use super::*;

    #[test]
    fn an_armed_action_reschedules_exactly_one_valid_deferred_callback() {
        let mut cpu = Cpu::new();
        let mut snapshot = WorkspaceSnapshot::default();
        cpu.st.thumb = true;
        cpu.st.r[13] = 0x10ff0;
        assert!(cpu.mem.map(0x10000, u64::from(PAGE_SIZE), 3));
        assert!(cpu.mem.write_raw(cpu.st.r[13], &HOME_DELAY_SECONDS.to_le_bytes()));
        assert!(!snapshot.shorten_home_defer(&mut cpu));
        assert!(!snapshot.coalescing_single_home());
        snapshot.arm_single_home();
        snapshot.clear_single_home();
        assert!(!snapshot.shorten_home_defer(&mut cpu));
        snapshot.single_press_deadline = Some(std::time::Instant::now());
        assert!(!snapshot.shorten_home_defer(&mut cpu));
        snapshot.arm_single_home();
        assert!(snapshot.shorten_home_defer(&mut cpu));
        let mut delay = [0xff; 8];
        assert!(cpu.mem.read_raw(cpu.st.r[13], &mut delay));
        assert_eq!(delay, [0; 8]);
        assert!(cpu.skip_break);
        assert!(snapshot.coalescing_single_home());
        assert!(cpu.mem.write_raw(cpu.st.r[13], &HOME_DELAY_SECONDS.to_le_bytes()));
        assert!(!snapshot.shorten_home_defer(&mut cpu));
        assert!(cpu.mem.read_raw(cpu.st.r[13], &mut delay));
        assert_eq!(delay, HOME_DELAY_SECONDS.to_le_bytes());
    }

    #[test]
    fn unexpected_stack_or_duration_retains_the_stock_event() {
        let mut cpu = Cpu::new();
        let mut snapshot = WorkspaceSnapshot::default();
        cpu.st.thumb = true;
        cpu.st.r[13] = 0x10100;
        assert!(cpu.mem.map(0x10000, u64::from(PAGE_SIZE), 3));
        assert!(cpu.mem.write_raw(cpu.st.r[13], &0.5f64.to_le_bytes()));
        snapshot.arm_single_home();
        assert!(!snapshot.shorten_home_defer(&mut cpu));
        let mut delay = [0xff; 8];
        assert!(cpu.mem.read_raw(cpu.st.r[13], &mut delay));
        assert_eq!(delay, 0.5f64.to_le_bytes());
        assert!(cpu.mem.write_raw(cpu.st.r[13], &HOME_DELAY_SECONDS.to_le_bytes()));
        assert!(cpu.mem.protect(0x10000, u64::from(PAGE_SIZE), 1));
        snapshot.arm_single_home();
        assert!(!snapshot.shorten_home_defer(&mut cpu));
        assert!(cpu.mem.read_raw(cpu.st.r[13], &mut delay));
        assert_eq!(delay, HOME_DELAY_SECONDS.to_le_bytes());
        assert!(!snapshot.coalescing_single_home());
    }
}
