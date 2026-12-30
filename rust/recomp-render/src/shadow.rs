//! What the renderer wrote to RDRAM, kept to itself.
//!
//! fast3d copies a drawn image back into RDRAM when the game goes on to draw with it as a
//! texture. Those pixels come from the GPU, and two GPUs may round them differently, so two
//! players' memory would differ from then on. In lockstep mode the copies go here instead:
//! the renderer reads them back wherever memory is as it was when they were written, and the
//! game never sees them. (A game that reads its own framebuffer would need more; Gauntlet
//! Legends doesn't.)

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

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
}

impl Shadow {
    /// For `bytes` of RDRAM. Pages are only allocated once written.
    pub fn new(bytes: usize) -> Self {
        Self {
            pages: (0..bytes.div_ceil(PAGE_WORDS * 4))
                .map(|_| OnceLock::new())
                .collect(),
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

    /// Writes `bytes` (guest order) at RDRAM offset `address`, over `mem` without changing it.
    pub fn write(&self, mem: &GuestMemory, address: u64, bytes: &[u8]) {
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
