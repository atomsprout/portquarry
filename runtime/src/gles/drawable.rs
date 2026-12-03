//! Read the geometry of the guest CAEAGLLayer before allocating its host drawable.

use crate::{guest_call::GuestStack, vm::Vm};
use pqcpu::cpu::{Cpu, State};
use pqcpu::mem::PAGE_SIZE;
use std::collections::HashMap;
use std::io;

// Entry points in the iPhone3,1 iOS 6.0 cache verified before these hooks are installed.
const REGISTER_SELECTOR: u32 = 0x31a209e1;
const MESSAGE: u32 = 0x31a225a1;
const MESSAGE_STRET: u32 = 0x31a22681;
const UI_APP: u32 = 0x39f1cd28;
const SELECTORS: [&[u8]; 3] = [b"bounds\0", b"contentsScale\0", b"statusBarOrientation\0"];

pub(super) type Extent = (i32, i32);

#[derive(Clone, Copy)]
pub(super) enum Rotation {
    None,
    Clockwise,
    Counterclockwise,
}

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub(super) extent: Extent,
    pub(super) rotation: Rotation,
}

#[derive(Default)]
pub(super) struct Queries {
    returned: u32,
    selectors: [u32; 3],
    pending: HashMap<u32, Query>,
}

struct Query {
    saved: State,
    stack: GuestStack,
    phase: Phase,
    size: [f32; 2],
    extent: Extent,
}

enum Phase {
    Selector(usize),
    Bounds,
    Scale,
    Orientation,
}

pub(super) enum Progress {
    Running,
    Complete(Option<Layout>),
}

impl Queries {
    pub(super) fn returned(&self, address: u32) -> bool {
        self.returned != 0 && self.returned == address
    }

    pub(super) fn start(&mut self, cpu: &mut Cpu, vm: &mut Vm, thread: u32) -> io::Result<()> {
        if self.returned == 0 {
            let address = vm.allocate(&mut cpu.mem, PAGE_SIZE, 3).map_err(|status| {
                io::Error::other(format!("cannot allocate EAGL callback: {status:#010x}"))
            })?;
            if !cpu.mem.write_raw(address, &[0x00, 0xbf])
                || !cpu.mem.protect(address, u64::from(PAGE_SIZE), 5)
            {
                let _ = vm.deallocate(&mut cpu.mem, address, PAGE_SIZE);
                return Err(io::Error::other("cannot install EAGL callback"));
            }
            cpu.breaks.insert(address);
            cpu.mark(address);
            self.returned = address;
        }
        let mut query = Query {
            saved: cpu.st,
            stack: GuestStack::from_cpu(cpu)?,
            phase: Phase::Bounds,
            size: [0.0; 2],
            extent: (0, 0),
        };
        self.begin_bounds(cpu, &mut query)?;
        self.pending.insert(thread, query);
        Ok(())
    }

    pub(super) fn advance(&mut self, cpu: &mut Cpu, thread: u32) -> io::Result<Progress> {
        let mut query = self
            .pending
            .remove(&thread)
            .ok_or_else(|| io::Error::other("unexpected return from the EAGL drawable query"))?;
        let result = cpu.st.r[0];
        match query.phase {
            Phase::Selector(index) => {
                if result == 0 {
                    cpu.st = query.saved;
                    return Ok(Progress::Complete(None));
                }
                self.selectors[index] = result;
                match index {
                    0 => self.begin_bounds(cpu, &mut query)?,
                    1 => self.begin_scale(cpu, &mut query)?,
                    _ => self.begin_orientation(cpu, &mut query)?,
                }
            }
            Phase::Bounds => {
                let size = super::words::<4>(&cpu.mem, query.stack.scratch())
                    .ok_or_else(|| io::Error::other("cannot read the EAGL drawable bounds"))?;
                query.size = [f32::from_bits(size[2]), f32::from_bits(size[3])];
                self.begin_scale(cpu, &mut query)?;
            }
            Phase::Scale => {
                let Some(extent) = extent(query.size, f32::from_bits(result)) else {
                    cpu.st = query.saved;
                    return Ok(Progress::Complete(None));
                };
                if extent.0 <= extent.1 {
                    cpu.st = query.saved;
                    return Ok(Progress::Complete(Some(Layout {
                        extent,
                        rotation: Rotation::None,
                    })));
                }
                query.extent = extent;
                self.begin_orientation(cpu, &mut query)?;
            }
            Phase::Orientation => {
                cpu.st = query.saved;
                // UIKit landscape-left places the physical Home button on the left.
                let rotation = if result == 4 {
                    Rotation::Counterclockwise
                } else {
                    Rotation::Clockwise
                };
                return Ok(Progress::Complete(Some(Layout {
                    extent: query.extent,
                    rotation,
                })));
            }
        }
        self.pending.insert(thread, query);
        Ok(Progress::Running)
    }

    fn begin_bounds(&self, cpu: &mut Cpu, query: &mut Query) -> io::Result<()> {
        if self.selectors[0] == 0 {
            return self.register(cpu, query, 0);
        }
        query.phase = Phase::Bounds;
        query.stack.call(
            cpu,
            MESSAGE_STRET,
            &[query.stack.scratch(), query.saved.r[3], self.selectors[0]],
            self.returned,
        )
    }

    fn begin_scale(&self, cpu: &mut Cpu, query: &mut Query) -> io::Result<()> {
        if self.selectors[1] == 0 {
            return self.register(cpu, query, 1);
        }
        query.phase = Phase::Scale;
        query.stack.call(
            cpu,
            MESSAGE,
            &[query.saved.r[3], self.selectors[1]],
            self.returned,
        )
    }

    fn begin_orientation(&self, cpu: &mut Cpu, query: &mut Query) -> io::Result<()> {
        if self.selectors[2] == 0 {
            return self.register(cpu, query, 2);
        }
        query.phase = Phase::Orientation;
        let application =
            super::words::<1>(&cpu.mem, UI_APP).map_or(0, |[application]| application);
        query.stack.call(
            cpu,
            MESSAGE,
            &[application, self.selectors[2]],
            self.returned,
        )
    }

    fn register(&self, cpu: &mut Cpu, query: &mut Query, index: usize) -> io::Result<()> {
        query.phase = Phase::Selector(index);
        let address = query.stack.scratch();
        if !cpu.mem.write_raw(address, SELECTORS[index]) {
            return Err(io::Error::other("cannot write the EAGL drawable selector"));
        }
        query
            .stack
            .call(cpu, REGISTER_SELECTOR, &[address], self.returned)
    }
}

fn extent([width, height]: [f32; 2], scale: f32) -> Option<Extent> {
    if scale <= 0.0 || width <= 0.0 || height <= 0.0 {
        return None;
    }
    let width = (width * scale).round();
    let height = (height * scale).round();
    if !(1.0..=4096.0).contains(&width)
        || !(1.0..=4096.0).contains(&height)
        || width * height > 4.0 * 1024.0 * 1024.0
    {
        return None;
    }
    Some((width as i32, height as i32))
}

#[cfg(test)]
mod tests {
    use super::extent;

    #[test]
    fn layer_bounds_use_the_requested_display_scale() {
        assert_eq!(extent([320.0, 480.0], 1.0), Some((320, 480)));
        assert_eq!(extent([320.0, 480.0], 2.0), Some((640, 960)));
        assert_eq!(extent([480.0, 320.0], 2.0), Some((960, 640)));
        assert_eq!(extent([0.0, 480.0], 2.0), None);
        assert_eq!(extent([320.0, 480.0], f32::NAN), None);
        assert_eq!(extent([4096.0, 4096.0], 1.0), None);
    }
}
