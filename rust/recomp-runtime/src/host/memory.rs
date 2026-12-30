//! The game's memory (unsafe budget item 6, docs/rust-port-plan.md).
//!
//! Recompiled code turns a guest address A into `rdram + (A - 0x80000000)` with no checks, so
//! 4 GB of address space is reserved and every 32-bit guest address has a place in it. RDRAM is
//! at the start; the rest faults, until [`map`] makes pages there show parts of RDRAM, as the
//! TLB does on an N64. For that RDRAM is a memory file, which can be mapped more than once.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr;
use std::sync::OnceLock;

use recomp_abi::GuestMemory;

/// RDRAM and what the runtime keeps behind it: all of KSEG0. Only what is touched takes memory.
pub const MEMORY_BYTES: usize = 512 << 20;
const RESERVED_BYTES: usize = 1 << 32;
/// The N64's page size, and the smallest this maps.
pub const PAGE_BYTES: u32 = 0x1000;

/// The file RDRAM is in, once it is reserved.
static FILE: OnceLock<OwnedFd> = OnceLock::new();

/// Maps `size` bytes at `address`: those of the file at `offset`, or without a file, nothing
/// (an access faults).
///
/// # Safety
///
/// `address` is null (the system chooses), or the range is inside this module's reservation.
unsafe fn mmap(
    address: *mut c_void,
    size: usize,
    file: Option<(&OwnedFd, u32)>,
) -> io::Result<*mut c_void> {
    let fixed = if address.is_null() {
        0
    } else {
        libc::MAP_FIXED
    };
    let (protection, flags, fd, offset) = match file {
        Some((fd, offset)) => (
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd.as_raw_fd(),
            offset,
        ),
        None => (
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
            -1,
            0,
        ),
    };
    // SAFETY: only replaces mappings where the caller vouches for them.
    let result = unsafe { libc::mmap(address, size, protection, flags | fixed, fd, offset.into()) };
    if result == libc::MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    Ok(result)
}

/// Reserves the game's memory, all zero. Once per program; it is never given back.
pub fn reserve() -> io::Result<GuestMemory<'static>> {
    // SAFETY: a valid name. Returns a new file, or -1.
    let fd = unsafe { libc::memfd_create(c"rdram".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a new file that nothing else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: an open file.
    if unsafe { libc::ftruncate(fd.as_raw_fd(), MEMORY_BYTES as libc::off_t) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if FILE.set(fd).is_err() {
        return Err(io::Error::other("already reserved"));
    }
    let file = FILE.get().expect("just set");
    // SAFETY: the system chooses where.
    let base = unsafe { mmap(ptr::null_mut(), RESERVED_BYTES, None) }?;
    // SAFETY: the start of the reservation.
    unsafe { mmap(base, MEMORY_BYTES, Some((file, 0))) }?;
    // SAFETY: page-aligned, and mapped like this for good: `check` keeps `map` and `unmap` off
    // the first MEMORY_BYTES.
    Ok(unsafe { GuestMemory::from_reservation(base.cast(), MEMORY_BYTES, RESERVED_BYTES) })
}

/// The host address of a range of guest addresses, if the TLB may map it: whole pages, outside
/// KSEG0 and KSEG1 (which are RDRAM directly), and not past the end of the address space.
fn check(mem: &GuestMemory, address: u32, size: u32) -> Option<*mut c_void> {
    let end = u64::from(address) + u64::from(size);
    let mapped_segment = end <= 0x8000_0000 || (address >= 0xC000_0000 && end <= 1 << 32);
    let whole_pages = size > 0 && (address | size).is_multiple_of(PAGE_BYTES);
    if FILE.get().is_none() || !mapped_segment || !whole_pages {
        return None;
    }
    let offset = address.wrapping_sub(0x8000_0000);
    Some(mem.as_ptr().wrapping_add(offset as usize).cast())
}

fn refused(address: u32, size: u32) -> io::Error {
    let what = format!("can't map {size:#x} bytes at {address:#010x}");
    io::Error::new(io::ErrorKind::InvalidInput, what)
}

/// Makes `size` bytes at guest address `address` the RDRAM at `physical`.
pub fn map(mem: &GuestMemory, address: u32, size: u32, physical: u32) -> io::Result<()> {
    let inside = u64::from(physical) + u64::from(size) <= MEMORY_BYTES as u64;
    let (Some(host), Some(file)) = (check(mem, address, size), FILE.get()) else {
        return Err(refused(address, size));
    };
    if !inside || !physical.is_multiple_of(PAGE_BYTES) {
        return Err(refused(address, size));
    }
    // SAFETY: `check`ed to be inside the reservation, past RDRAM proper.
    unsafe { mmap(host, size as usize, Some((file, physical))) }.map(drop)
}

/// Undoes [`map`]: accesses there fault again.
pub fn unmap(mem: &GuestMemory, address: u32, size: u32) -> io::Result<()> {
    let host = check(mem, address, size).ok_or_else(|| refused(address, size))?;
    // SAFETY: as in `map`.
    unsafe { mmap(host, size as usize, None) }.map(drop)
}

/// Ends the process at once, without the cleanup other threads could trip over.
pub fn exit_now(status: i32) -> ! {
    // SAFETY: doesn't return.
    unsafe { libc::_exit(status) }
}
