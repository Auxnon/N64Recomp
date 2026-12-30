//! The game's memory on WebAssembly, where the same memory can't be at two addresses: recompiled
//! code looks up where each page is (`recomp_abi::pages`). `memory.rs` has the same functions
//! for other systems.

#![allow(unsafe_code)]

use std::io;
use std::sync::atomic::AtomicU32;

use recomp_abi::GuestMemory;

/// RDRAM and what the runtime keeps behind it. Games also map what is just past RDRAM, to catch
/// null pointers.
pub const MEMORY_BYTES: usize = 16 << 20;
/// The N64's page size, and the smallest this maps.
pub const PAGE_BYTES: u32 = 0x1000;

/// Reserves the game's memory, all zero. Once per program; it is never given back.
pub fn reserve() -> io::Result<GuestMemory<'static>> {
    let words = || (0..MEMORY_BYTES / 4).map(|_| AtomicU32::new(0));
    let mem = GuestMemory::new(words().collect::<Vec<_>>().leak());
    for address in (0..=u32::MAX).step_by(PAGE_BYTES as usize) {
        let physical = address.wrapping_sub(0x8000_0000);
        mem.map_page(address, Some(physical).filter(|&p| p < MEMORY_BYTES as u32));
    }
    Ok(mem)
}

/// Whether the TLB may map a range of guest addresses, as in `memory.rs`.
fn allowed(address: u32, size: u32) -> bool {
    let end = u64::from(address) + u64::from(size);
    let mapped_segment = end <= 0x8000_0000 || (address >= 0xC000_0000 && end <= 1 << 32);
    mapped_segment && size > 0 && (address | size).is_multiple_of(PAGE_BYTES)
}

fn set(mem: &GuestMemory, address: u32, size: u32, physical: Option<u32>) -> io::Result<()> {
    let inside = |p: u32| {
        p.is_multiple_of(PAGE_BYTES) && u64::from(p) + u64::from(size) <= MEMORY_BYTES as u64
    };
    if !allowed(address, size) || !physical.is_none_or(inside) {
        let what = format!("can't map {size:#x} bytes at {address:#010x}");
        return Err(io::Error::new(io::ErrorKind::InvalidInput, what));
    }
    for offset in (0..size).step_by(PAGE_BYTES as usize) {
        mem.map_page(address + offset, physical.map(|p| p + offset));
    }
    Ok(())
}

/// Makes `size` bytes at guest address `address` the RDRAM at `physical`.
pub fn map(mem: &GuestMemory, address: u32, size: u32, physical: u32) -> io::Result<()> {
    set(mem, address, size, Some(physical))
}

/// Undoes [`map`]: accesses there fault again.
pub fn unmap(mem: &GuestMemory, address: u32, size: u32) -> io::Result<()> {
    set(mem, address, size, None)
}

unsafe extern "C" {
    fn _exit(status: i32) -> !;
}

/// Ends the process at once, without the cleanup other threads could trip over.
pub fn exit_now(status: i32) -> ! {
    // SAFETY: doesn't return.
    unsafe { _exit(status) }
}
