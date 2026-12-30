//! What the renderer wrote to RDRAM, kept to itself.
//!
//! fast3d copies a drawn image back into RDRAM when the game goes on to draw with it as a
//! texture. Those pixels come from the GPU, and two GPUs may round them differently, so two
//! players' memory would differ from then on. In lockstep mode the copies go here instead:
//! the renderer reads them back wherever memory is as it was when they were written, and the
//! game never sees them. (A game that reads its own framebuffer would need more; Gauntlet
//! Legends doesn't.)
//!
//! Once the game changes memory under an image, all of the image goes: the words that read the
//! same may be new as well. Gauntlet Legends loads its compass where an image was, and the
//! image showed through wherever both had zeros.

use std::ops::Range;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use recomp_abi::{GuestMemory, RDRAM_BASE};

const PAGE_WORDS: usize = 1024;

struct Page {
    /// One bit per word that is shadowed.
    set: [AtomicU32; PAGE_WORDS / 32],
    /// What memory held when the word was written, and what was written.
    under: [AtomicU32; PAGE_WORDS],
    over: [AtomicU32; PAGE_WORDS],
}

pub struct Shadow {
    pages: Vec<OnceLock<Box<Page>>>,
    /// The words (by index) of each image written, while memory under it is unchanged.
    images: Mutex<Vec<Range<usize>>>,
}

impl Shadow {
    /// For `bytes` of RDRAM. Pages are only allocated once written.
    pub fn new(bytes: usize) -> Self {
        Self {
            pages: (0..bytes.div_ceil(PAGE_WORDS * 4))
                .map(|_| OnceLock::new())
                .collect(),
            images: Mutex::default(),
        }
    }

    /// The word at RDRAM offset `offset` (a multiple of 4) as the renderer should see it, given
    /// what memory holds there.
    pub fn read(&self, offset: u64, memory: u32) -> u32 {
        let index = (offset / 4) as usize;
        let Some(page) = self.pages.get(index / PAGE_WORDS).and_then(OnceLock::get) else {
            return memory;
        };
        let i = index % PAGE_WORDS;
        let set = page.set[i / 32].load(Ordering::Relaxed) >> (i % 32) & 1 != 0;
        if set && page.under[i].load(Ordering::Relaxed) == memory {
            page.over[i].load(Ordering::Relaxed)
        } else {
            memory
        }
    }

    /// Whether [`Self::read`] may differ from memory between these RDRAM offsets.
    pub fn may_have(&self, start: u64, end: u64) -> bool {
        let page = |offset: u64| (offset / 4) as usize / PAGE_WORDS;
        let last = (page(end) + 1).min(self.pages.len());
        self.pages
            .get(page(start)..last)
            .is_some_and(|pages| pages.iter().any(|page| page.get().is_some()))
    }

    /// Forgets the images that the game has written over, wholly or partly. To be called before
    /// each task.
    pub fn forget_overwritten(&self, mem: &GuestMemory) {
        let mut images = self.images.lock().unwrap_or_else(PoisonError::into_inner);
        let (kept, gone): (Vec<_>, Vec<_>) = images.drain(..).partition(|image| {
            image.clone().all(|index| {
                let page = self.pages[index / PAGE_WORDS].get();
                page.is_some_and(|page| {
                    page.under[index % PAGE_WORDS].load(Ordering::Relaxed)
                        == mem.read_u32(RDRAM_BASE + 4 * index as u64)
                })
            })
        });
        for index in gone.into_iter().flatten() {
            if !kept.iter().any(|image| image.contains(&index))
                && let Some(page) = self.pages[index / PAGE_WORDS].get()
            {
                let i = index % PAGE_WORDS;
                page.set[i / 32].fetch_and(!(1 << (i % 32)), Ordering::Relaxed);
            }
        }
        *images = kept;
    }

    /// Writes `bytes` (guest order) at RDRAM offset `address`, over `mem` without changing it.
    pub fn write(&self, mem: &GuestMemory, address: u64, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        // Its new words would hide that the game wrote there.
        self.forget_overwritten(mem);
        let end = address + bytes.len() as u64;
        let words = (address / 4) as usize..end.div_ceil(4) as usize;
        {
            let mut images = self.images.lock().unwrap_or_else(PoisonError::into_inner);
            images.retain(|image| image.start < words.start || image.end > words.end);
            images.push(words);
        }

        let mut address = address;
        let mut bytes = bytes;
        while !bytes.is_empty() {
            let offset = address & !3;
            let start = (address & 3) as usize;
            let take = (4 - start).min(bytes.len());
            let memory = mem.read_u32(RDRAM_BASE + offset);
            let mut word = self.read(offset, memory).to_be_bytes();
            word[start..start + take].copy_from_slice(&bytes[..take]);

            let index = (offset / 4) as usize;
            let page = self.pages[index / PAGE_WORDS].get_or_init(|| {
                Box::new(Page {
                    set: [const { AtomicU32::new(0) }; _],
                    under: [const { AtomicU32::new(0) }; _],
                    over: [const { AtomicU32::new(0) }; _],
                })
            });
            let i = index % PAGE_WORDS;
            page.under[i].store(memory, Ordering::Relaxed);
            page.over[i].store(u32::from_be_bytes(word), Ordering::Relaxed);
            page.set[i / 32].fetch_or(1 << (i % 32), Ordering::Relaxed);

            address += take as u64;
            bytes = &bytes[take..];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(shadow: &Shadow, mem: &GuestMemory, offset: u64) -> u32 {
        shadow.read(offset, mem.read_u32(RDRAM_BASE + offset))
    }

    #[test]
    fn an_image_goes_as_a_whole_once_the_game_writes_there() {
        let words: Vec<AtomicU32> = (0..2 * PAGE_WORDS).map(|_| AtomicU32::new(0)).collect();
        let mem = GuestMemory::new(&words);
        let shadow = Shadow::new(4 * words.len());
        // Across two pages.
        shadow.write(&mem, 0xFF0, &[0x11; 32]);
        shadow.write(&mem, 0x100, &[0x22; 8]);
        shadow.forget_overwritten(&mem);
        assert_eq!(read(&shadow, &mem, 0x100C), 0x1111_1111);

        // A texture, with zeros where memory had zeros.
        mem.write_u32(RDRAM_BASE + 0xFF4, 0xABCD_EF01);
        shadow.forget_overwritten(&mem);
        assert_eq!(read(&shadow, &mem, 0xFF0), 0);
        assert_eq!(read(&shadow, &mem, 0xFF4), 0xABCD_EF01);
        assert_eq!(read(&shadow, &mem, 0x100C), 0);
        assert_eq!(read(&shadow, &mem, 0x100), 0x2222_2222);
    }

    #[test]
    fn a_new_image_over_part_of_an_old_one_stays_when_the_old_one_goes() {
        let words: Vec<AtomicU32> = (0..PAGE_WORDS).map(|_| AtomicU32::new(0)).collect();
        let mem = GuestMemory::new(&words);
        let shadow = Shadow::new(4 * words.len());
        shadow.write(&mem, 0x100, &[0x11; 16]);
        shadow.write(&mem, 0x108, &[0x22; 16]);
        assert_eq!(read(&shadow, &mem, 0x104), 0x1111_1111);
        mem.write_u32(RDRAM_BASE + 0x100, 1);
        shadow.forget_overwritten(&mem);
        assert_eq!(read(&shadow, &mem, 0x104), 0);
        assert_eq!(read(&shadow, &mem, 0x108), 0x2222_2222);
        // Overwritten before the next image lands on the same words.
        mem.write_u32(RDRAM_BASE + 0x114, 1);
        shadow.write(&mem, 0x114, &[0x33; 4]);
        assert_eq!(read(&shadow, &mem, 0x108), 0);
        assert_eq!(read(&shadow, &mem, 0x114), 0x3333_3333);
    }
}
