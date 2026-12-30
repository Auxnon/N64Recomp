//! Where each page of guest addresses is, on WebAssembly: it can't show the same memory at two
//! addresses, as games with a TLB need, so recompiled code looks each address up
//! (`recomp_host_address` in `recomp.h`).

use std::sync::atomic::{AtomicU32, Ordering};

pub const PAGE_BYTES: u32 = 0x1000;

/// For each page, what to add to a guest address to get the host's.
#[allow(unsafe_code, non_upper_case_globals)]
#[unsafe(no_mangle)]
static recomp_pages: [AtomicU32; 1 << 20] = [const { AtomicU32::new(0) }; 1 << 20];

/// Where pages that aren't mapped are said to be: past any memory, so accesses trap.
const NOWHERE: u32 = 0xFFFF_0000;

/// Says that the guest page at `guest` is at `host`, or nowhere.
pub(crate) fn set(guest: u32, host: Option<u32>) {
    let start = guest & !(PAGE_BYTES - 1);
    let offset = host.unwrap_or(NOWHERE).wrapping_sub(start);
    recomp_pages[(guest / PAGE_BYTES) as usize].store(offset, Ordering::Relaxed);
}

/// The host address of `guest`, if it is mapped.
pub(crate) fn host(guest: u32) -> Option<u32> {
    let offset = recomp_pages[(guest / PAGE_BYTES) as usize].load(Ordering::Relaxed);
    Some(guest.wrapping_add(offset)).filter(|&host| host < NOWHERE)
}
