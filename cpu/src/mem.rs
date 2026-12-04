//! Guest memory: a flat table of host pointers, one per 4 KiB guest page.

use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};

pub const PAGE_SHIFT: u32 = 12;
pub const PAGE_SIZE: u32 = 1 << PAGE_SHIFT;
pub const PAGE_MASK: u32 = PAGE_SIZE - 1;
pub const PAGES: usize = 1 << (32 - PAGE_SHIFT);

pub const PROT_R: usize = 1;
pub const PROT_W: usize = 2;
pub const PROT_X: usize = 4;
/// Reads of this page call the read hook first.
pub const WATCH: usize = 8;
/// The page holds decoded instructions; writes must invalidate them.
pub const CODE: usize = 16;
/// A breakpoint lies in this page.
pub const BREAK: usize = 32;
pub const FAST_R: usize = 64;
pub const FAST_W: usize = 128;
pub const FLAG_MASK: usize = PAGE_MASK as usize;

pub const ACCESS_READ: u32 = 0;
pub const ACCESS_WRITE: u32 = 1;
pub const ACCESS_FETCH: u32 = 2;

#[derive(Clone, Copy, Debug)]
pub struct Fault {
    pub address: u32,
    pub access: u32,
    pub size: u32,
    /// The page exists but its protection forbids the access.
    pub protection: bool,
}

struct Block {
    pointer: *mut u8,
    length: usize,
    pages: u32,
    owned: bool,
}

pub type ReadHook = unsafe extern "C" fn(user: *mut core::ffi::c_void, address: u32, size: u32);

pub struct Memory {
    /// `PAGES` entries of `host page pointer | flags`.
    table: *mut usize,
    /// Owning block of each page, plus one; zero for unmapped pages.
    owner: *mut u32,
    blocks: Vec<Option<Block>>,
    free_blocks: Vec<u32>,
    pub read_hook: Option<ReadHook>,
    pub hook_user: *mut core::ffi::c_void,
    /// Bumped whenever decoded code may be stale. Shared with the views of this memory.
    epoch: *const AtomicU64,
    /// A second core's view: the same pages, owned by the memory it was made from.
    view: bool,
    /// While set, every guest write appends the address and the byte it replaced.
    pub write_log: Option<Vec<(u32, u8)>>,
    /// Mapped ranges as `(start, end, protection)`, split like the reference engine splits them.
    regions: Vec<(u64, u64, u32)>,
    /// Address ranges whose reads call the read hook, whether or not they are mapped yet.
    watches: Vec<(u32, u32)>,
}

pub(crate) fn host_page() -> usize {
    unsafe { libc_sysconf_pagesize() }
}

extern "C" {
    fn mmap(addr: *mut core::ffi::c_void, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut core::ffi::c_void;
    fn munmap(addr: *mut core::ffi::c_void, len: usize) -> i32;
    fn getpagesize() -> i32;
}

unsafe fn libc_sysconf_pagesize() -> usize {
    getpagesize() as usize
}

const HOST_PROT_READ: i32 = 1;
const HOST_PROT_WRITE: i32 = 2;
const HOST_MAP_PRIVATE: i32 = 2;
#[cfg(any(target_os = "macos", target_os = "ios"))]
const HOST_MAP_ANON: i32 = 0x1000;
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
const HOST_MAP_ANON: i32 = 0x20;

pub(crate) unsafe fn host_alloc(length: usize) -> *mut u8 {
    let pointer = mmap(core::ptr::null_mut(), length, HOST_PROT_READ | HOST_PROT_WRITE, HOST_MAP_PRIVATE | HOST_MAP_ANON, -1, 0);
    if pointer as isize == -1 {
        core::ptr::null_mut()
    } else {
        pointer as *mut u8
    }
}

/// Set before any memory is mapped when every write has to take the slow path, where it can be
/// recorded. Only the native-routine check uses this.
pub static LOG_WRITES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn fast_bits(entry: usize) -> usize {
    let mut flags = entry & !(FAST_R | FAST_W);
    if flags & PROT_R != 0 && flags & WATCH == 0 {
        flags |= FAST_R;
    }
    if flags & PROT_W != 0 && flags & CODE == 0 && !LOG_WRITES.load(std::sync::atomic::Ordering::Relaxed) {
        flags |= FAST_W;
    }
    flags
}

impl Memory {
    pub fn new() -> Memory {
        unsafe {
            let table = host_alloc(PAGES * core::mem::size_of::<usize>()) as *mut usize;
            let owner = host_alloc(PAGES * 4) as *mut u32;
            assert!(!table.is_null() && !owner.is_null(), "cannot allocate the guest page table");
            Memory {
                table,
                owner,
                blocks: Vec::new(),
                free_blocks: Vec::new(),
                read_hook: None,
                hook_user: core::ptr::null_mut(),
                epoch: Box::into_raw(Box::new(AtomicU64::new(1))),
                view: false,
                write_log: None,
                regions: Vec::new(),
                watches: Vec::new(),
            }
        }
    }

    #[inline(always)]
    pub fn entry(&self, page: usize) -> usize {
        unsafe { *self.table.add(page) }
    }

    #[cfg(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")))]
    pub(crate) fn jit_table(&self) -> *const usize {
        self.table
    }

    #[inline(always)]
    pub fn code_epoch(&self) -> u64 {
        unsafe { (*self.epoch).load(Ordering::Relaxed) }
    }

    pub(crate) fn bump_epoch(&self) {
        unsafe { (*self.epoch).fetch_add(1, Ordering::SeqCst) };
    }

    /// The same guest memory for a second core. It reads and writes the pages and marks code
    /// pages, but never maps or unmaps; reads that would call the read hook fault instead, so
    /// that the first core repeats them. The view must not outlive `self`.
    pub fn view(&self) -> Memory {
        Memory {
            table: self.table,
            owner: self.owner,
            blocks: Vec::new(),
            free_blocks: Vec::new(),
            read_hook: None,
            hook_user: core::ptr::null_mut(),
            epoch: self.epoch,
            view: true,
            write_log: None,
            regions: Vec::new(),
            watches: Vec::new(),
        }
    }

    /// Changes a page's flags while another core may be changing them too.
    fn update_entry(&self, page: usize, change: impl Fn(usize) -> usize) -> usize {
        let cell = unsafe { &*(self.table.add(page) as *const AtomicUsize) };
        let mut old = cell.load(Ordering::Relaxed);
        loop {
            let new = change(old);
            if new == old {
                return old;
            }
            match cell.compare_exchange_weak(old, new, Ordering::SeqCst, Ordering::Relaxed) {
                Ok(_) => return old,
                Err(current) => old = current,
            }
        }
    }

    /// Stores `value` if the memory still holds `expected`, as one step where the host can do
    /// that: this is what makes the guest's exclusive stores safe with two cores.
    pub fn compare_exchange(&mut self, address: u32, size: u32, expected: u64, value: u64) -> Result<bool, Fault> {
        if address & (size - 1) == 0 {
            if let Some(pointer) = self.fast_pointer(address, size, FAST_W) {
                let (success, failure) = (Ordering::SeqCst, Ordering::SeqCst);
                return Ok(unsafe {
                    match size {
                        1 => (*(pointer as *const AtomicU8)).compare_exchange(expected as u8, value as u8, success, failure).is_ok(),
                        2 => (*(pointer as *const AtomicU16)).compare_exchange(expected as u16, value as u16, success, failure).is_ok(),
                        4 => (*(pointer as *const AtomicU32)).compare_exchange(expected as u32, value as u32, success, failure).is_ok(),
                        _ => (*(pointer as *const AtomicU64)).compare_exchange(expected, value, success, failure).is_ok(),
                    }
                });
            }
        }
        let current = match size {
            1 => self.read8(address)? as u64,
            2 => self.read16(address)? as u64,
            4 => self.read32(address)? as u64,
            _ => self.read64(address)?,
        };
        if current != expected {
            return Ok(false);
        }
        match size {
            1 => self.write8(address, value as u8)?,
            2 => self.write16(address, value as u16)?,
            4 => self.write32(address, value as u32)?,
            _ => self.write64(address, value)?,
        }
        Ok(true)
    }

    /// Replaces a byte or aligned word atomically and returns its previous value.
    pub(crate) fn swap(&mut self, address: u32, byte: bool, value: u32) -> Result<u32, Fault> {
        let size = if byte { 1 } else { 4 };
        if address & (size - 1) != 0 {
            return Err(Fault { address, access: ACCESS_READ, size, protection: false });
        }

        let pointer = if let Some(pointer) = self.fast_pointer(address, size, FAST_R | FAST_W) {
            pointer
        } else {
            // Honor watched reads, write protection and code-cache invalidation on the slow path.
            self.read_slow(address, &mut [0; 4][..size as usize], ACCESS_READ)?;
            let page = (address >> PAGE_SHIFT) as usize;
            let entry = self.entry(page);
            if entry & PROT_W == 0 {
                return Err(Fault { address, access: ACCESS_WRITE, size, protection: entry != 0 });
            }
            if entry & CODE != 0 {
                self.invalidate_page(page);
            }
            ((entry & !FLAG_MASK) + (address & PAGE_MASK) as usize) as *mut u8
        };

        let previous = if byte {
            u32::from(unsafe { (*(pointer as *const AtomicU8)).swap(value as u8, Ordering::SeqCst) })
        } else {
            u32::from_le(unsafe { (*(pointer as *const AtomicU32)).swap(value.to_le(), Ordering::SeqCst) })
        };
        if let Some(log) = self.write_log.as_mut() {
            for (offset, byte) in previous.to_le_bytes().into_iter().take(size as usize).enumerate() {
                log.push((address + offset as u32, byte));
            }
        }
        Ok(previous)
    }

    #[inline(always)]
    fn set_entry(&mut self, page: usize, value: usize) {
        unsafe { *self.table.add(page) = value }
    }

    fn new_block(&mut self, block: Block) -> u32 {
        if let Some(index) = self.free_blocks.pop() {
            self.blocks[index as usize] = Some(block);
            index
        } else {
            self.blocks.push(Some(block));
            (self.blocks.len() - 1) as u32
        }
    }

    fn is_free(&self, address: u32, size: u64) -> bool {
        let first = (address >> PAGE_SHIFT) as usize;
        let count = (size >> PAGE_SHIFT) as usize;
        (first..first + count).all(|page| self.entry(page) == 0)
    }

    fn valid_range(address: u32, size: u64) -> bool {
        size != 0 && address & PAGE_MASK == 0 && size & PAGE_MASK as u64 == 0 && address as u64 + size <= 1 << 32
    }

    /// Maps fresh zero-filled memory. Returns false if the range is invalid or occupied.
    pub fn map(&mut self, address: u32, size: u64, prot: u32) -> bool {
        if !Self::valid_range(address, size) || !self.is_free(address, size) {
            return false;
        }
        let host = host_page();
        let length = (size as usize + host - 1) & !(host - 1);
        let pointer = unsafe { host_alloc(length) };
        if pointer.is_null() {
            return false;
        }
        self.install(address, size, prot, pointer, length, true);
        true
    }

    /// Maps caller-owned host memory.
    pub fn map_ptr(&mut self, address: u32, size: u64, prot: u32, pointer: *mut u8) -> bool {
        if !Self::valid_range(address, size) || !self.is_free(address, size) || pointer.is_null() {
            return false;
        }
        if pointer as usize & FLAG_MASK != 0 {
            return false;
        }
        self.install(address, size, prot, pointer, size as usize, false);
        true
    }

    fn install(&mut self, address: u32, size: u64, prot: u32, pointer: *mut u8, length: usize, owned: bool) {
        let count = (size >> PAGE_SHIFT) as u32;
        let block = self.new_block(Block { pointer, length, pages: count, owned });
        let first = (address >> PAGE_SHIFT) as usize;
        for index in 0..count as usize {
            let host = pointer as usize + (index << PAGE_SHIFT);
            let page = ((first + index) << PAGE_SHIFT) as u32;
            let watched = self.watches.iter().any(|(low, high)| *low <= page | PAGE_MASK && page <= *high);
            let flags = (prot as usize & 7) | if watched { WATCH } else { 0 };
            self.set_entry(first + index, fast_bits(host | flags));
            unsafe { *self.owner.add(first + index) = block + 1 }
        }
        let position = self.regions.partition_point(|region| region.0 < address as u64);
        self.regions.insert(position, (address as u64, address as u64 + size, prot & 7));
    }

    /// Splits recorded regions so that `start` and `end` fall on region boundaries.
    fn split_regions(&mut self, start: u64, end: u64) {
        for boundary in [start, end] {
            if let Some(index) = self.regions.iter().position(|region| region.0 < boundary && boundary < region.1) {
                let (low, high, prot) = self.regions[index];
                self.regions[index] = (low, boundary, prot);
                self.regions.insert(index + 1, (boundary, high, prot));
            }
        }
    }

    pub fn watch(&mut self, first: u32, last: u32, on: bool) {
        if on {
            if !self.watches.contains(&(first, last)) {
                self.watches.push((first, last));
            }
        } else {
            self.watches.retain(|range| *range != (first, last));
        }
        self.set_page_flag(first, last as u64 - first as u64 + 1, WATCH, on);
        if !on {
            for (low, high) in self.watches.clone() {
                self.set_page_flag(low, high as u64 - low as u64 + 1, WATCH, true);
            }
        }
    }

    pub fn unmap(&mut self, address: u32, size: u64) -> bool {
        if !Self::valid_range(address, size) {
            return false;
        }
        let first = (address >> PAGE_SHIFT) as usize;
        let count = (size >> PAGE_SHIFT) as usize;
        if (first..first + count).any(|page| self.entry(page) == 0) {
            return false;
        }
        let mut invalidates_code = !cfg!(all(feature = "jit", target_arch = "aarch64", any(target_os = "android", target_os = "ios", target_os = "macos")));
        for page in first..first + count {
            // Every decoded or translated instruction marks its source page. A data-only
            // unmap cannot invalidate these blocks and need not discard the JIT cache.
            invalidates_code |= self.entry(page) & CODE != 0;
            self.set_entry(page, 0);
            let owner = unsafe { *self.owner.add(page) };
            unsafe { *self.owner.add(page) = 0 }
            if owner != 0 {
                let slot = (owner - 1) as usize;
                let mut release = false;
                if let Some(block) = self.blocks[slot].as_mut() {
                    block.pages -= 1;
                    release = block.pages == 0;
                }
                if release {
                    let block = self.blocks[slot].take().unwrap();
                    if block.owned {
                        unsafe { munmap(block.pointer as *mut _, block.length) };
                    }
                    self.free_blocks.push(slot as u32);
                }
            }
        }
        if invalidates_code {
            self.bump_epoch();
        }
        let (start, end) = (address as u64, address as u64 + size);
        self.split_regions(start, end);
        self.regions.retain(|region| region.1 <= start || region.0 >= end);
        true
    }

    pub fn protect(&mut self, address: u32, size: u64, prot: u32) -> bool {
        if !Self::valid_range(address, size) {
            return false;
        }
        let first = (address >> PAGE_SHIFT) as usize;
        let count = (size >> PAGE_SHIFT) as usize;
        if (first..first + count).any(|page| self.entry(page) == 0) {
            return false;
        }
        for page in first..first + count {
            let entry = self.entry(page);
            if entry & CODE != 0 && entry & 7 != prot as usize & 7 {
                self.bump_epoch();
            }
            self.set_entry(page, fast_bits((entry & !7) | (prot as usize & 7)));
        }
        let (start, end) = (address as u64, address as u64 + size);
        self.split_regions(start, end);
        for region in self.regions.iter_mut() {
            if region.0 >= start && region.1 <= end {
                region.2 = prot & 7;
            }
        }
        true
    }

    /// Lists mapped ranges as `(first, last, protection)`.
    pub fn regions(&self) -> Vec<(u32, u32, u32)> {
        self.regions.iter().map(|(start, end, prot)| (*start as u32, (*end - 1) as u32, *prot)).collect()
    }

    pub fn set_page_flag(&mut self, address: u32, size: u64, flag: usize, on: bool) {
        let first = (address >> PAGE_SHIFT) as usize;
        let last = ((address as u64 + size.max(1) - 1) >> PAGE_SHIFT) as usize;
        for page in first..=last.min(PAGES - 1) {
            self.update_entry(page, |entry| if entry == 0 { 0 } else { fast_bits(if on { entry | flag } else { entry & !flag }) });
        }
    }

    /// Host access without protection checks, for the embedding API.
    pub fn read_raw(&self, address: u32, out: &mut [u8]) -> bool {
        let mut done = 0usize;
        while done < out.len() {
            let at = address as u64 + done as u64;
            if at >> 32 != 0 {
                return false;
            }
            let entry = self.entry((at >> PAGE_SHIFT) as usize);
            if entry == 0 {
                return false;
            }
            let offset = at as usize & FLAG_MASK;
            let chunk = (PAGE_SIZE as usize - offset).min(out.len() - done);
            unsafe {
                core::ptr::copy_nonoverlapping(((entry & !FLAG_MASK) + offset) as *const u8, out.as_mut_ptr().add(done), chunk);
            }
            done += chunk;
        }
        true
    }

    pub fn write_raw(&mut self, address: u32, data: &[u8]) -> bool {
        let mut done = 0usize;
        while done < data.len() {
            let at = address as u64 + done as u64;
            if at >> 32 != 0 {
                return false;
            }
            let page = (at >> PAGE_SHIFT) as usize;
            let entry = self.entry(page);
            if entry == 0 {
                return false;
            }
            if entry & CODE != 0 {
                self.invalidate_page(page);
            }
            let offset = at as usize & FLAG_MASK;
            let chunk = (PAGE_SIZE as usize - offset).min(data.len() - done);
            unsafe {
                core::ptr::copy_nonoverlapping(data.as_ptr().add(done), ((entry & !FLAG_MASK) + offset) as *mut u8, chunk);
            }
            done += chunk;
        }
        true
    }

    pub fn invalidate_page(&mut self, page: usize) {
        let old = self.update_entry(page, |entry| if entry & CODE != 0 { fast_bits(entry & !CODE) } else { entry });
        if old & CODE != 0 {
            self.bump_epoch();
        }
    }

    pub fn invalidate_range(&mut self, address: u32, size: u64) {
        let first = (address >> PAGE_SHIFT) as usize;
        let last = ((address as u64 + size.max(1) - 1) >> PAGE_SHIFT) as usize;
        for page in first..=last.min(PAGES - 1) {
            self.invalidate_page(page);
        }
    }

    #[cold]
    #[inline(never)]
    fn read_slow(&mut self, address: u32, out: &mut [u8], access: u32) -> Result<(), Fault> {
        let size = out.len() as u32;
        let need = if access == ACCESS_FETCH { PROT_X } else { PROT_R };
        let last = address.wrapping_add(size - 1);
        let mut watched = false;
        for page in [address >> PAGE_SHIFT, last >> PAGE_SHIFT] {
            let entry = self.entry(page as usize);
            if entry & need == 0 {
                let at = if page == address >> PAGE_SHIFT { address } else { page << PAGE_SHIFT };
                return Err(Fault { address: at, access, size, protection: entry != 0 });
            }
            watched |= entry & WATCH != 0;
        }
        if watched && access == ACCESS_READ {
            if self.view {
                return Err(Fault { address, access, size, protection: true });
            }
            if let Some(hook) = self.read_hook {
                unsafe { hook(self.hook_user, address, size) };
            }
        }
        for (index, byte) in out.iter_mut().enumerate() {
            let at = address.wrapping_add(index as u32);
            let entry = self.entry((at >> PAGE_SHIFT) as usize);
            if entry & need == 0 {
                return Err(Fault { address: at, access, size, protection: entry != 0 });
            }
            *byte = unsafe { *(((entry & !FLAG_MASK) + (at & PAGE_MASK) as usize) as *const u8) };
        }
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn write_slow(&mut self, address: u32, data: &[u8]) -> Result<(), Fault> {
        let size = data.len() as u32;
        let last = address.wrapping_add(size - 1);
        for page in [address >> PAGE_SHIFT, last >> PAGE_SHIFT] {
            let entry = self.entry(page as usize);
            if entry & PROT_W == 0 {
                let at = if page == address >> PAGE_SHIFT { address } else { page << PAGE_SHIFT };
                return Err(Fault { address: at, access: ACCESS_WRITE, size, protection: entry != 0 });
            }
        }
        for (index, byte) in data.iter().enumerate() {
            let at = address.wrapping_add(index as u32);
            let page = (at >> PAGE_SHIFT) as usize;
            if self.entry(page) & CODE != 0 {
                self.invalidate_page(page);
            }
            let entry = self.entry(page);
            let pointer = ((entry & !FLAG_MASK) + (at & PAGE_MASK) as usize) as *mut u8;
            if let Some(log) = self.write_log.as_mut() {
                log.push((at, unsafe { *pointer }));
            }
            unsafe { *pointer = *byte };
        }
        Ok(())
    }

    /// The host address of a mapped guest page, and whether this memory allocated it itself
    /// (as opposed to having been given the pointer).
    pub fn host_page(&self, address: u32) -> Option<(usize, bool)> {
        let page = (address >> PAGE_SHIFT) as usize;
        let entry = self.entry(page);
        if entry == 0 {
            return None;
        }
        let owner = unsafe { *self.owner.add(page) };
        let owned = owner != 0 && self.blocks[(owner - 1) as usize].as_ref().is_some_and(|block| block.owned);
        Some((entry & !FLAG_MASK, owned))
    }

    /// One byte as it is, without protection checks or hooks; zero where nothing is mapped.
    pub fn peek(&self, address: u32) -> u8 {
        let mut byte = [0u8];
        self.read_raw(address, &mut byte);
        byte[0]
    }

    #[inline(always)]
    fn fast_pointer(&self, address: u32, size: u32, flag: usize) -> Option<*mut u8> {
        let entry = self.entry((address >> PAGE_SHIFT) as usize);
        let offset = address & PAGE_MASK;
        if entry & flag == flag && offset + size <= PAGE_SIZE {
            Some(((entry & !FLAG_MASK) + offset as usize) as *mut u8)
        } else {
            None
        }
    }

    #[inline(always)]
    pub fn read8(&mut self, address: u32) -> Result<u8, Fault> {
        if let Some(pointer) = self.fast_pointer(address, 1, FAST_R) {
            return Ok(unsafe { *pointer });
        }
        let mut bytes = [0u8; 1];
        self.read_slow(address, &mut bytes, ACCESS_READ)?;
        Ok(bytes[0])
    }

    #[inline(always)]
    pub fn read16(&mut self, address: u32) -> Result<u16, Fault> {
        if let Some(pointer) = self.fast_pointer(address, 2, FAST_R) {
            return Ok(u16::from_le(unsafe { (pointer as *const u16).read_unaligned() }));
        }
        let mut bytes = [0u8; 2];
        self.read_slow(address, &mut bytes, ACCESS_READ)?;
        Ok(u16::from_le_bytes(bytes))
    }

    #[inline(always)]
    pub fn read32(&mut self, address: u32) -> Result<u32, Fault> {
        if let Some(pointer) = self.fast_pointer(address, 4, FAST_R) {
            return Ok(u32::from_le(unsafe { (pointer as *const u32).read_unaligned() }));
        }
        let mut bytes = [0u8; 4];
        self.read_slow(address, &mut bytes, ACCESS_READ)?;
        Ok(u32::from_le_bytes(bytes))
    }

    #[inline(always)]
    pub fn read64(&mut self, address: u32) -> Result<u64, Fault> {
        if let Some(pointer) = self.fast_pointer(address, 8, FAST_R) {
            return Ok(u64::from_le(unsafe { (pointer as *const u64).read_unaligned() }));
        }
        let mut bytes = [0u8; 8];
        self.read_slow(address, &mut bytes, ACCESS_READ)?;
        Ok(u64::from_le_bytes(bytes))
    }

    #[inline(always)]
    pub fn write8(&mut self, address: u32, value: u8) -> Result<(), Fault> {
        if let Some(pointer) = self.fast_pointer(address, 1, FAST_W) {
            unsafe { *pointer = value };
            return Ok(());
        }
        self.write_slow(address, &[value])
    }

    #[inline(always)]
    pub fn write16(&mut self, address: u32, value: u16) -> Result<(), Fault> {
        if let Some(pointer) = self.fast_pointer(address, 2, FAST_W) {
            unsafe { (pointer as *mut u16).write_unaligned(value.to_le()) };
            return Ok(());
        }
        self.write_slow(address, &value.to_le_bytes())
    }

    #[inline(always)]
    pub fn write32(&mut self, address: u32, value: u32) -> Result<(), Fault> {
        if let Some(pointer) = self.fast_pointer(address, 4, FAST_W) {
            unsafe { (pointer as *mut u32).write_unaligned(value.to_le()) };
            return Ok(());
        }
        self.write_slow(address, &value.to_le_bytes())
    }

    #[inline(always)]
    pub fn write64(&mut self, address: u32, value: u64) -> Result<(), Fault> {
        if let Some(pointer) = self.fast_pointer(address, 8, FAST_W) {
            unsafe { (pointer as *mut u64).write_unaligned(value.to_le()) };
            return Ok(());
        }
        self.write_slow(address, &value.to_le_bytes())
    }

    /// Reads instruction bytes, honouring execute permission.
    #[inline(always)]
    pub fn fetch16(&mut self, address: u32) -> Result<u16, Fault> {
        let entry = self.entry((address >> PAGE_SHIFT) as usize);
        let offset = address & PAGE_MASK;
        if entry & PROT_X != 0 && offset + 2 <= PAGE_SIZE {
            let pointer = ((entry & !FLAG_MASK) + offset as usize) as *const u16;
            return Ok(u16::from_le(unsafe { pointer.read_unaligned() }));
        }
        let mut bytes = [0u8; 2];
        self.read_slow(address, &mut bytes, ACCESS_FETCH)?;
        Ok(u16::from_le_bytes(bytes))
    }

    #[inline(always)]
    pub fn fetch32(&mut self, address: u32) -> Result<u32, Fault> {
        let entry = self.entry((address >> PAGE_SHIFT) as usize);
        let offset = address & PAGE_MASK;
        if entry & PROT_X != 0 && offset + 4 <= PAGE_SIZE {
            let pointer = ((entry & !FLAG_MASK) + offset as usize) as *const u32;
            return Ok(u32::from_le(unsafe { pointer.read_unaligned() }));
        }
        let mut bytes = [0u8; 4];
        self.read_slow(address, &mut bytes, ACCESS_FETCH)?;
        Ok(u32::from_le_bytes(bytes))
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        if self.view {
            return;
        }
        unsafe {
            drop(Box::from_raw(self.epoch as *mut AtomicU64));
            for block in self.blocks.drain(..).flatten() {
                if block.owned {
                    munmap(block.pointer as *mut _, block.length);
                }
            }
            munmap(self.table as *mut _, PAGES * core::mem::size_of::<usize>());
            munmap(self.owner as *mut _, PAGES * 4);
        }
    }
}
