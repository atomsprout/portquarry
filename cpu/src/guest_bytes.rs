//! Fast paths for verified guest libc byte operations.

use crate::cpu::Cpu;
use crate::mem::{Memory, CODE, PAGE_SHIFT, PROT_R, PROT_W, WATCH};
use std::ops::Range;

const MAX_BYTES: usize = 16 * 1024 * 1024;
const CHUNK: usize = 256;

fn checked_range(start: u32, length: usize) -> Option<Range<u64>> {
    let start = u64::from(start);
    let end = start.checked_add(length as u64)?;
    (end <= 1 << 32).then_some(start..end)
}

fn accessible(mem: &Memory, range: &Range<u64>, write: bool) -> bool {
    if range.is_empty() {
        return true;
    }
    let access = if write { PROT_W } else { PROT_R };
    let excluded = WATCH | if write { CODE } else { 0 };
    (range.start >> PAGE_SHIFT..=(range.end - 1) >> PAGE_SHIFT).all(|page| {
        mem.entry(page as usize) & (access | excluded) == access
            && mem
                .host_page((page << PAGE_SHIFT) as u32)
                .is_some_and(|(_, owned)| owned)
    })
}

fn overlaps(a: &Range<u64>, b: &Range<u64>) -> bool {
    a.start < b.end && b.start < a.end
}

const PAGE_BYTES: usize = 1 << PAGE_SHIFT;
const PAGE_MASK: usize = PAGE_BYTES - 1;

fn move_pages(mem: &Memory, destination: u32, source: u32, count: usize) {
    let backwards = destination > source && ((destination - source) as usize) < count;
    let mut copied = 0;
    while copied < count {
        let at = if backwards {
            count - copied - 1
        } else {
            copied
        };
        let from = source + at as u32;
        let to = destination + at as u32;
        let from_offset = from as usize & PAGE_MASK;
        let to_offset = to as usize & PAGE_MASK;
        let (from_page, _) = mem.host_page(from).expect("validated source page");
        let (to_page, _) = mem.host_page(to).expect("validated destination page");
        let size = if backwards {
            (from_offset + 1).min(to_offset + 1).min(count - copied)
        } else {
            (PAGE_BYTES - from_offset)
                .min(PAGE_BYTES - to_offset)
                .min(count - copied)
        };
        let tail = if backwards { size - 1 } else { 0 };
        // Both ranges were validated as owned, accessible and free of hooks.
        // Copy in the direction selected from the guest ranges, including overlap within a page.
        unsafe {
            std::ptr::copy(
                (from_page + from_offset - tail) as *const u8,
                (to_page + to_offset - tail) as *mut u8,
                size,
            );
        }
        copied += size;
    }
}

fn ranges(cpu: &Cpu, first: u32, second: u32, count: usize, write_first: bool) -> Option<()> {
    if cpu.side || !cpu.link.is_null() || count > MAX_BYTES {
        return None;
    }
    let stack = cpu.st.r[13];
    let frame = checked_range(stack.checked_sub(8)?, 8)?;
    let first = checked_range(first, count)?;
    let second = checked_range(second, count)?;
    // The guest pushes r7/lr before using its buffers. Shared or stack-aliasing
    // buffers and watched pages need the original access order and fault behavior.
    (stack.is_multiple_of(4)
        && accessible(&cpu.mem, &frame, true)
        && accessible(&cpu.mem, &frame, false)
        && !overlaps(&frame, &first)
        && !overlaps(&frame, &second)
        && accessible(&cpu.mem, &first, write_first)
        && accessible(&cpu.mem, &second, false))
    .then_some(())
}

pub(crate) fn move_bytes(cpu: &mut Cpu) -> bool {
    let [destination, source, count] = [cpu.st.r[0], cpu.st.r[1], cpu.st.r[2]];
    let count = count as usize;
    if ranges(cpu, destination, source, count, true).is_none() {
        return false;
    }
    if cpu.mem.write_log.is_none() {
        move_pages(&cpu.mem, destination, source, count);
        return true;
    }
    let mut stack = [0; CHUNK];
    let mut heap;
    let bytes = if count <= stack.len() {
        &mut stack[..count]
    } else {
        heap = vec![0; count];
        heap.as_mut_slice()
    };
    if !cpu.mem.read_raw(source, bytes) {
        return false;
    }
    for (offset, &byte) in bytes.iter().enumerate() {
        let result = cpu.mem.write8(destination + offset as u32, byte);
        debug_assert!(result.is_ok());
    }
    true
}

pub(crate) fn compare_bytes(cpu: &mut Cpu) -> bool {
    let [left, right, count] = [cpu.st.r[0], cpu.st.r[1], cpu.st.r[2]];
    let count = count as usize;
    if ranges(cpu, left, right, count, false).is_none() {
        return false;
    }
    let mut a = [0; CHUNK];
    let mut b = [0; CHUNK];
    for offset in (0..count).step_by(CHUNK) {
        let size = CHUNK.min(count - offset);
        if !cpu.mem.read_raw(left + offset as u32, &mut a[..size])
            || !cpu.mem.read_raw(right + offset as u32, &mut b[..size])
        {
            return false;
        }
        if a[..size] == b[..size] {
            continue;
        }
        let Some(index) = (0..size).find(|&index| a[index] != b[index]) else {
            unreachable!();
        };
        let difference = i32::from(a[index]) - i32::from(b[index]);
        // The aligned-word loop returns just the sign. The tail returns the
        // difference between the first unequal bytes.
        let result = if (left | right) & 3 == 0 && offset + index < (count & !3) {
            difference.signum()
        } else {
            difference
        };
        cpu.st.r[0] = result as u32;
        return true;
    }
    cpu.st.r[0] = 0;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cpu(first: u32, second: u32, count: u32) -> Cpu {
        let mut cpu = Cpu::new();
        assert!(cpu.mem.map(0x1000, 0x7000, (PROT_R | PROT_W) as u32));
        cpu.st.r[0] = first;
        cpu.st.r[1] = second;
        cpu.st.r[2] = count;
        cpu.st.r[13] = 0x8000;
        cpu
    }

    #[test]
    fn overlapping_move_copies_across_pages_in_both_directions() {
        let bytes: Vec<u8> = (0..640).map(|index| (index * 13) as u8).collect();
        for (destination, source) in [(0x1f37, 0x1f20), (0x1f20, 0x1f37)] {
            let mut cpu = cpu(destination, source, 610);
            assert!(cpu.mem.write_raw(0x1f20, &bytes));
            assert!(move_bytes(&mut cpu));
            let mut expected = bytes.clone();
            let start = (source - 0x1f20) as usize;
            expected.copy_within(start..start + 610, (destination - 0x1f20) as usize);
            let mut actual = vec![0; 640];
            assert!(cpu.mem.read_raw(0x1f20, &mut actual));
            assert_eq!(actual, expected);
            assert_eq!(cpu.st.r[0], destination);
        }
    }

    #[test]
    fn compare_uses_word_result_or_byte_difference_as_in_guest() {
        for (start, index, result) in [(0x1100, 3, -1i32), (0x1100, 8, -57), (0x1101, 3, -57)] {
            let mut cpu = cpu(start, 0x2200, 10);
            let mut right = [0; 10];
            right[index] = 57;
            assert!(cpu.mem.write_raw(0x2200, &right));
            assert!(compare_bytes(&mut cpu));
            assert_eq!(cpu.st.r[0] as i32, result);
        }
    }

    #[test]
    fn inaccessible_destination_declines_before_writing() {
        let mut cpu = cpu(0x7fe0, 0x1200, 0x40);
        assert!(cpu.mem.write_raw(0x1200, &[11; 0x40]));
        assert!(!move_bytes(&mut cpu));
        let mut head = [1; 0x20];
        assert!(cpu.mem.read_raw(0x7fe0, &mut head));
        assert_eq!(head, [0; 0x20]);
    }
}
