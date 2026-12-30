//! The N64's TLB: 32 entries that each map two pages of virtual addresses onto RDRAM. Here the
//! pages are mapped as they are on the N64 ([`super::memory`]), so accesses cost nothing extra.

use std::sync::{Mutex, OnceLock};

use recomp_abi::{GuestMemory, guest_memory, recomp_export, reg, sign_extend};

use super::memory;
use crate::sync::lock;

const ENTRIES: usize = 32;
/// A page of an entry that maps nothing.
const NO_PAGE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    /// Where the even page starts; the odd one follows it.
    address: u32,
    /// Each page's size.
    page: u32,
    /// Where the even and the odd page are in RDRAM.
    physical: [u32; 2],
}

impl Entry {
    /// What `osMapTLB` describes, if it maps anything. Games also use it to clear entries, with
    /// an address in KSEG0, which the TLB has no part in, or with no pages.
    fn new(mask: u32, address: u32, even: u32, odd: u32) -> Option<Self> {
        if (0x8000_0000..0xC000_0000).contains(&address) || (even == NO_PAGE && odd == NO_PAGE) {
            return None;
        }
        let page = mask.wrapping_add(0x2000) >> 1;
        Some(Self {
            address: address & !(page * 2).wrapping_sub(1),
            page,
            physical: [even, odd].map(|p| if p == NO_PAGE { p } else { p & !0xFFF }),
        })
    }

    /// The mapped pages' addresses, here and in RDRAM.
    fn pages(&self) -> impl Iterator<Item = (u32, u32)> {
        let odd = self.address.wrapping_add(self.page);
        [self.address, odd]
            .into_iter()
            .zip(self.physical)
            .filter(|&(_, physical)| physical != NO_PAGE)
    }

    fn map(&self, mem: &GuestMemory) {
        for (address, physical) in self.pages() {
            memory::map(mem, address, self.page, physical).unwrap_or_else(|e| fail(&e));
        }
    }

    fn unmap(&self, mem: &GuestMemory) {
        for (address, _) in self.pages() {
            memory::unmap(mem, address, self.page).unwrap_or_else(|e| fail(&e));
        }
    }

    fn physical(&self, address: u32) -> Option<u32> {
        let offset = address.checked_sub(self.address)?;
        let physical = *self.physical.get((offset / self.page) as usize)?;
        (physical != NO_PAGE).then(|| physical + offset % self.page)
    }
}

fn fail(e: &std::io::Error) -> ! {
    eprintln!("[tlb] {e}");
    memory::exit_now(1)
}

static TLB: Mutex<[Option<Entry>; ENTRIES]> = Mutex::new([None; ENTRIES]);

/// The words each entry is saved as: whether it is there, and its fields.
const ENTRY_WORDS: usize = 5;

/// The TLB as part of a saved game, and of what online players compare.
pub fn save() -> Vec<u64> {
    let entry = |entry: &Option<Entry>| match entry {
        None => [0; ENTRY_WORDS],
        Some(e) => [1, e.address, e.page, e.physical[0], e.physical[1]].map(u64::from),
    };
    lock(&TLB).iter().flat_map(entry).collect()
}

/// Puts back what [`save`] returned. False, with nothing changed, if it can't be that.
pub fn restore(words: &[u64]) -> bool {
    let (words, []) = words.as_chunks::<ENTRY_WORDS>() else {
        return false;
    };
    let (Ok(words), Some(mem)) = (<&[_; ENTRIES]>::try_from(words), guest_memory()) else {
        return false;
    };
    let saved = words.map(|[there, rest @ ..]| {
        let [address, page, even, odd] = rest.map(|word| word as u32);
        (there != 0).then_some(Entry {
            address,
            page,
            physical: [even, odd],
        })
    });
    if saved.iter().flatten().any(|entry| entry.page == 0) {
        return false;
    }
    let mut tlb = lock(&TLB);
    tlb.iter().flatten().for_each(|entry| entry.unmap(mem));
    saved.iter().flatten().for_each(|entry| entry.map(mem));
    *tlb = saved;
    true
}

/// `RECOMP_LOG_TLB=1` prints what the game maps.
fn log_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RECOMP_LOG_TLB").is_some())
}

recomp_export! {
    /// `void osMapTLB(s32 index, OSPageMask, void* vaddr, u32 evenpaddr, u32 oddpaddr, s32 asid)`
    fn osMapTLB_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        let [index, mask, address, even] = [0, 1, 2, 3].map(|n| ctx.arg_u32(n));
        let odd = mem.read_u32(ctx.r[reg::SP].wrapping_add(0x10));
        if log_on() {
            eprintln!(
                "[tlb] {index}: mask {mask:#x} address {address:#010x} even {even:#010x} odd {odd:#010x}"
            );
        }
        let mut tlb = lock(&TLB);
        let entry = &mut tlb[index as usize];
        if let Some(old) = entry.take() {
            old.unmap(mem);
        }
        *entry = Entry::new(mask, address, even, odd);
        if let Some(new) = entry {
            new.map(mem);
        }
    }

    /// `void osUnmapTLB(s32 index)`
    fn osUnmapTLB_recomp(mem: &GuestMemory, ctx: &mut RecompContext) {
        let mut tlb = lock(&TLB);
        if let Some(old) = tlb.get_mut(ctx.arg_u32(0) as usize).and_then(Option::take) {
            old.unmap(mem);
        }
    }

    /// `void osUnmapTLBAll(void)`
    fn osUnmapTLBAll_recomp(mem: &GuestMemory, _ctx: &mut RecompContext) {
        for old in lock(&TLB).iter_mut().filter_map(Option::take) {
            old.unmap(mem);
        }
    }

    /// `u32 __osProbeTLB(void* vaddr)`: where the address is in RDRAM, or -1.
    fn __osProbeTLB_recomp(_mem: &GuestMemory, ctx: &mut RecompContext) {
        let address = ctx.arg_u32(0);
        let physical = lock(&TLB).iter().flatten().find_map(|entry| entry.physical(address));
        ctx.r[reg::V0] = sign_extend(physical.unwrap_or(u32::MAX));
    }
}
