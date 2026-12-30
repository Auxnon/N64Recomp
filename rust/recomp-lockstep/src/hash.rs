//! Hashing guest memory, to tell whether two runs are still the same.
//!
//! Each 4 KiB page is hashed, then the page hashes are combined, so two runs that differ can
//! compare pages to find out where. Fast rather than cryptographic: 8 MB takes about a
//! millisecond, and nobody is trying to fool it.

use std::sync::atomic::{AtomicU32, Ordering};

use recomp_abi::GuestMemory;

pub const PAGE_BYTES: usize = 4096;
/// The N64's RDRAM with an Expansion Pak: what the game can reach.
pub const RDRAM_BYTES: usize = 8 * 1024 * 1024;

const K: [u64; 4] = [
    0x9E37_79B9_7F4A_7C15,
    0xC2B2_AE3D_27D4_EB4F,
    0x1656_67B1_9E37_79F9,
    0x27D4_EB2F_1656_67C5,
];

fn mix(hash: u64, value: u64, k: u64) -> u64 {
    (hash ^ value).wrapping_mul(k).rotate_left(29)
}

fn finish(lanes: [u64; 4]) -> u64 {
    let mut h = 0x51ED_270B_7649_4A1D;
    for (lane, k) in lanes.into_iter().zip(K) {
        h = mix(h, lane, k);
    }
    h ^= h >> 32;
    h = h.wrapping_mul(K[0]);
    h ^ (h >> 29)
}

/// Combines hashes (or any words) into one, in order.
pub fn combine(values: impl IntoIterator<Item = u64>) -> u64 {
    let mut lanes = K;
    for (i, value) in values.into_iter().enumerate() {
        lanes[i % 4] = mix(lanes[i % 4], value, K[i % 4]);
    }
    finish(lanes)
}

trait Word {
    fn get(&self) -> u32;
}

impl Word for u32 {
    fn get(&self) -> u32 {
        *self
    }
}

impl Word for AtomicU32 {
    fn get(&self) -> u32 {
        self.load(Ordering::Relaxed)
    }
}

const PAGE_WORDS: usize = PAGE_BYTES / 4;

fn page<W: Word>(page: &[W; PAGE_WORDS]) -> u64 {
    let mut lanes = K;
    for chunk in page.as_chunks::<8>().0 {
        for (i, (lane, k)) in lanes.iter_mut().zip(K).enumerate() {
            let (low, high) = (chunk[2 * i].get(), chunk[2 * i + 1].get());
            *lane = mix(*lane, u64::from(high) << 32 | u64::from(low), k);
        }
    }
    finish(lanes)
}

/// The hash of each page of the first `bytes` of guest memory.
pub fn pages(mem: &GuestMemory, bytes: usize) -> Vec<u64> {
    let words = mem.rdram();
    let (pages, _) = words[..words.len().min(bytes / 4)].as_chunks();
    pages.iter().map(page).collect()
}

/// As [`pages`], for a copy of guest memory.
pub fn pages_of(memory: &[u32]) -> Vec<u64> {
    memory.as_chunks().0.iter().map(page).collect()
}

#[cfg(test)]
mod tests {
    use recomp_abi::RDRAM_BASE;

    use super::*;

    #[test]
    fn every_word_and_its_place_count() {
        let words: Vec<AtomicU32> = (0..PAGE_BYTES / 2).map(|_| AtomicU32::new(0)).collect();
        let mem = GuestMemory::new(&words);
        let clean = pages(&mem, usize::MAX);
        assert_eq!(clean.len(), 2);
        assert_eq!(clean[0], clean[1]);
        let mut seen = std::collections::HashSet::from([clean[0]]);
        for i in 0..PAGE_BYTES as u64 / 4 {
            mem.write_u32(RDRAM_BASE + 4 * i, 1);
            let now = pages(&mem, usize::MAX);
            assert!(seen.insert(now[0]), "word {i}");
            assert_eq!(now[1], clean[1]);
            mem.write_u32(RDRAM_BASE + 4 * i, 0);
        }
        assert_eq!(pages(&mem, usize::MAX), clean);
    }

    #[test]
    fn a_copy_hashes_as_the_memory_does() {
        let words: Vec<AtomicU32> = (0..3 * PAGE_WORDS as u32).map(AtomicU32::new).collect();
        let copy: Vec<u32> = (0..3 * PAGE_WORDS as u32).collect();
        assert_eq!(
            pages(&GuestMemory::new(&words), usize::MAX),
            pages_of(&copy)
        );
    }

    #[test]
    fn combining_depends_on_order_and_length() {
        assert_ne!(combine([1, 2]), combine([2, 1]));
        assert_ne!(combine([1, 2, 3, 4, 5]), combine([5, 2, 3, 4, 1]));
        assert_ne!(combine([0]), combine([0, 0]));
        assert_ne!(combine([]), combine([0]));
    }
}
