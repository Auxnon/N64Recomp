//! Getting a machine that fell out of step back in: it takes over the host's game.
//!
//! Both save their game at the same frame. The machine that is out of step asks for the host's
//! copy in *parts*: first everything but the memory, with a hash of each page of it, and then
//! the pages that differ from its own. Meanwhile both play on. Once it is all there, the
//! machine puts the saved game in place and plays the frames since again, which takes no time
//! to speak of.
//!
//! A machine that joins late gets the host's game the same way, so as not to play every frame
//! since the start (a *join*). It hasn't got that far, so its own memory to compare with is
//! from whatever frame it is at, and it jumps ahead to the host's frame.

use crate::hash::{PAGE_BYTES, pages_of};
use crate::state::State;

/// The most bytes in one part.
pub const PART_BYTES: usize = 1024;
const PAGE_WORDS: usize = PAGE_BYTES / 4;
const PARTS_PER_PAGE: usize = PAGE_BYTES / PART_BYTES;
/// More than any real game's: refused, so a damaged length can't ask for much memory.
const MAX_HEAD_BYTES: usize = 1 << 20;

/// The host's saved game, ready to be sent.
pub struct Parts {
    pub frame: u32,
    /// The words and the page hashes: `[number of words, words..., hashes...]`, little-endian.
    head: Vec<u8>,
    memory: Vec<u32>,
}

impl Parts {
    pub fn new(frame: u32, state: State) -> Self {
        let words = [state.words.len() as u64].into_iter();
        let words = words.chain(state.words.iter().copied());
        let head = words
            .chain(pages_of(&state.memory))
            .flat_map(u64::to_le_bytes)
            .collect();
        Self {
            frame,
            head,
            memory: state.memory,
        }
    }

    /// The length of the first parts, before the memory's.
    pub fn head_bytes(&self) -> u32 {
        self.head.len() as u32
    }

    /// Part `i`, if there is one.
    pub fn part(&self, i: u16) -> Option<Vec<u8>> {
        let i = usize::from(i);
        let head_parts = self.head.len().div_ceil(PART_BYTES);
        if i < head_parts {
            return self.head.chunks(PART_BYTES).nth(i).map(<[u8]>::to_vec);
        }
        let at = (i - head_parts) * PART_BYTES / 4;
        let words = self.memory.get(at..at + PART_BYTES / 4)?;
        Some(words.iter().flat_map(|w| w.to_le_bytes()).collect())
    }
}

/// Frames to try putting the game in place at, before asking for a newer one.
const MAX_REFUSALS: u32 = 300;
/// How many ms apart parts are asked for, and how many at a time: at first, and at most.
/// More each time, and half as many when one is lost, so as to take what the line has without
/// crowding out the inputs for long (at most 6 MB/s).
const ASK_EVERY_MS: u64 = 10;
const FIRST_ASK: f64 = 8.0;
const MOST_ASK: f64 = 64.0;
const LEAST_ASK: f64 = 2.0;

/// A machine's side of getting back in step.
pub struct Mend {
    pub frame: u32,
    /// For a join: our memory is from any frame, and the game jumps ahead to this one.
    pub join: bool,
    /// Our memory at that frame, with the host's pages put in as they come.
    memory: Option<Vec<u32>>,
    /// `None` until the length is known.
    head: Option<Vec<u8>>,
    /// The head was complete, and compared with our memory.
    compared: bool,
    /// When each part was last asked for (0: not yet), or `None` for one that is here or isn't
    /// needed. The memory's are added once the head is complete.
    asked: Vec<Option<u64>>,
    words: Vec<u64>,
    last_ask: u64,
    state: Option<State>,
    refusals: u32,
    /// How many pages differed.
    pub pages: usize,
    /// Parts to ask for at a time.
    rate: f64,
}

impl Mend {
    pub fn new(frame: u32) -> Self {
        Self {
            frame,
            join: false,
            memory: None,
            head: None,
            compared: false,
            asked: vec![Some(0)],
            words: Vec::new(),
            last_ask: 0,
            state: None,
            refusals: 0,
            pages: 0,
            rate: FIRST_ASK,
        }
    }

    /// For a machine that joins: the host's game at `frame`, ahead of ours.
    pub fn join(frame: u32) -> Self {
        Self {
            join: true,
            ..Self::new(frame)
        }
    }

    /// How many bytes are asked for every second, at the moment.
    pub fn bytes_per_second(&self) -> f64 {
        self.rate.floor() * PART_BYTES as f64 * 1000.0 / ASK_EVERY_MS as f64
    }

    /// Our own game at the frame. `None` if the host's can't be right.
    pub fn save(&mut self, state: State) -> Option<()> {
        self.memory = Some(state.memory);
        self.go_on()
    }

    pub fn has_saved(&self) -> bool {
        self.memory.is_some() || self.state.is_some()
    }

    /// The parts to ask for now, if it's time to; `trip_ms` is the round trip.
    pub fn ask(&mut self, now: u64, trip_ms: f64) -> Option<Vec<u16>> {
        if self.state.is_some() || (now - self.last_ask < ASK_EVERY_MS && self.last_ask != 0) {
            return None;
        }
        self.last_ask = now;
        let again = 2 * trip_ms as u64 + 40;
        let due = |asked: &u64| *asked == 0 || now - *asked > again;
        let mut lost = false;
        let parts: Vec<u16> = (self.asked.iter_mut().enumerate())
            .filter(|(_, asked)| asked.as_ref().is_some_and(due))
            .take(self.rate as usize)
            .map(|(i, asked)| {
                lost |= *asked != Some(0);
                *asked = Some(now);
                i as u16
            })
            .collect();
        // Before the first part comes, the host may only be waiting to save the game.
        if self.head.is_some() {
            self.rate = if lost {
                (self.rate / 2.0).max(LEAST_ASK)
            } else {
                (self.rate + 1.0).min(MOST_ASK)
            };
        }
        (!parts.is_empty()).then_some(parts)
    }

    /// Part `i` came. `None` if it can't be right.
    pub fn receive(&mut self, head_bytes: u32, i: u16, bytes: &[u8]) -> Option<()> {
        let head_bytes = head_bytes as usize;
        if head_bytes == 0 || head_bytes > MAX_HEAD_BYTES || !head_bytes.is_multiple_of(8) {
            return None;
        }
        let i = usize::from(i);
        let head_parts = head_bytes.div_ceil(PART_BYTES);
        let head = self.head.get_or_insert_with(|| {
            self.asked.resize(head_parts, Some(0));
            vec![0; head_bytes]
        });
        if head.len() != head_bytes {
            return None;
        }
        if self.asked.get(i)?.is_none() {
            return Some(());
        }
        if i < head_parts {
            let at = i * PART_BYTES;
            let into = &mut head[at..(at + PART_BYTES).min(head_bytes)];
            if into.len() != bytes.len() {
                return None;
            }
            into.copy_from_slice(bytes);
            self.asked[i] = None;
        } else {
            let at = (i - head_parts) * PART_BYTES / 4;
            let into = self.memory.as_mut()?.get_mut(at..at + PART_BYTES / 4)?;
            let (words, []) = bytes.as_chunks::<4>() else {
                return None;
            };
            if words.len() != into.len() {
                return None;
            }
            for (word, bytes) in into.iter_mut().zip(words) {
                *word = u32::from_le_bytes(*bytes);
            }
            self.asked[i] = None;
        }
        self.go_on()
    }

    /// Takes the next step, if everything for it is here.
    fn go_on(&mut self) -> Option<()> {
        let complete = |mend: &Self| mend.asked.iter().all(Option::is_none);
        if self.head.is_none() || self.memory.is_none() {
            return Some(());
        }
        if !self.compared && complete(self) {
            self.compare()?;
            self.compared = true;
        }
        if self.compared && complete(self) {
            self.state = Some(State {
                frame: self.frame.into(),
                words: std::mem::take(&mut self.words),
                memory: self.memory.take()?,
            });
        }
        Some(())
    }

    /// The head is complete: ask for the pages that differ.
    fn compare(&mut self) -> Option<()> {
        let (head, []) = self.head.as_ref()?.as_chunks::<8>() else {
            return None;
        };
        let head: Vec<u64> = head.iter().map(|&b| u64::from_le_bytes(b)).collect();
        let (&length, rest) = head.split_first()?;
        let (words, theirs) = rest.split_at_checked(usize::try_from(length).ok()?)?;
        let ours = pages_of(self.memory.as_ref()?);
        if ours.len() != theirs.len() || ours.is_empty() {
            return None;
        }
        self.words = words.to_vec();
        for (ours, theirs) in ours.iter().zip(theirs) {
            let differs = ours != theirs;
            self.pages += usize::from(differs);
            self.asked.extend([differs.then_some(0); PARTS_PER_PAGE]);
        }
        Some(())
    }

    /// The host's game, once it is all here.
    pub fn state(&self) -> Option<&State> {
        self.state.as_ref()
    }

    /// It couldn't be put in place now. False if it isn't worth trying again.
    pub fn refused(&mut self) -> bool {
        self.refusals += 1;
        self.refusals < MAX_REFUSALS
    }
}

const _: () = assert!(PAGE_WORDS * 4 == PARTS_PER_PAGE * PART_BYTES);

#[cfg(test)]
mod tests {
    use super::*;

    fn state(pages: usize) -> State {
        State {
            frame: 60,
            words: (0..700).map(|i| i * 0x1_0000_0001).collect(),
            memory: (0..(pages * PAGE_WORDS) as u32).collect(),
        }
    }

    #[test]
    fn only_the_pages_that_differ_are_fetched_and_the_result_is_the_hosts() {
        let theirs = state(40);
        let mut ours = theirs.clone();
        ours.words.clear();
        for word in [3, 17 * PAGE_WORDS + 5, 40 * PAGE_WORDS - 1] {
            ours.memory[word] ^= 1;
        }
        let parts = Parts::new(60, theirs.clone());
        let mut mend = Mend::new(60);
        mend.save(ours).unwrap();
        let mut fetched = 0;
        let mut now = 1;
        while mend.state().is_none() {
            now += 5;
            for i in mend.ask(now, 0.0).unwrap_or_default() {
                fetched += 1;
                // Every third is lost, and asked for again.
                if fetched % 3 != 0 {
                    let bytes = parts.part(i).unwrap();
                    mend.receive(parts.head_bytes(), i, &bytes).unwrap();
                    mend.receive(parts.head_bytes(), i, &bytes).unwrap();
                }
            }
            assert!(now < 5000);
        }
        assert_eq!(mend.state(), Some(&theirs));
        assert_eq!(mend.pages, 3);
        assert!(fetched < 60, "{fetched}");
    }

    /// On a fast line the host's list of pages can be here before our game reaches the frame.
    #[test]
    fn the_hosts_side_can_come_first() {
        let theirs = state(2);
        let parts = Parts::new(60, theirs.clone());
        let mut mend = Mend::new(60);
        for i in 0..parts.head_bytes().div_ceil(PART_BYTES as u32) as u16 {
            let bytes = parts.part(i).unwrap();
            mend.receive(parts.head_bytes(), i, &bytes).unwrap();
        }
        assert_eq!(mend.state(), None);
        mend.save(theirs.clone()).unwrap();
        assert_eq!((mend.state(), mend.pages), (Some(&theirs), 0));
    }

    #[test]
    fn parts_that_make_no_sense_are_refused() {
        let theirs = state(2);
        let parts = Parts::new(60, theirs.clone());
        let good = parts.part(0).unwrap();
        let mut mend = Mend::new(60);
        mend.save(theirs).unwrap();
        for (head, i, bytes) in [
            (0, 0, &good[..]),
            (u32::MAX - 7, 0, &good),
            (MAX_HEAD_BYTES as u32 + 8, 0, &good),
            (12, 0, &good),
            (parts.head_bytes(), 0, &good[1..]),
            (parts.head_bytes(), 999, &good),
        ] {
            assert_eq!(mend.receive(head, i, bytes), None);
        }
        assert_eq!(parts.part(u16::MAX), None);
    }
}
