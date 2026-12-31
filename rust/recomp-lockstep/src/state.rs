//! The whole game at one frame boundary, to go back to or to send to another machine.

use std::io::{self, Read, Write};

/// A saved game: its RDRAM (native-endian words), and everything else as words only the
/// runtime reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    /// The boundary it was saved at.
    pub frame: u64,
    pub words: Vec<u64>,
    pub memory: Vec<u32>,
}

const MAGIC: [u8; 8] = *b"RECOMPS1";
/// More than any game's, so a damaged file can't ask for much memory.
const MOST_WORDS: u64 = 1 << 20;
const MOST_MEMORY: u64 = 1 << 24;

impl State {
    /// As a file (`RECOMP_SAVE_STATE`), little-endian.
    pub fn write(&self, mut to: impl Write) -> io::Result<()> {
        let head = [
            self.frame,
            self.words.len() as u64,
            self.memory.len() as u64,
        ];
        let words = head.iter().chain(&self.words).flat_map(|w| w.to_le_bytes());
        let memory = self.memory.iter().flat_map(|w| w.to_le_bytes());
        to.write_all(&MAGIC)?;
        to.write_all(&words.chain(memory).collect::<Vec<_>>())
    }

    pub fn read(mut from: impl Read) -> io::Result<Self> {
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "not a saved game");
        let mut bytes = Vec::new();
        from.read_to_end(&mut bytes)?;
        let rest = bytes.strip_prefix(&MAGIC).ok_or_else(bad)?;
        let (head, rest) = rest.split_at_checked(24).ok_or_else(bad)?;
        let head: Vec<u64> = (head.as_chunks::<8>().0.iter())
            .map(|b| u64::from_le_bytes(*b))
            .collect();
        let [frame, words, memory_words] = head[..] else {
            return Err(bad());
        };
        if words > MOST_WORDS || memory_words > MOST_MEMORY {
            return Err(bad());
        }
        let (words, memory) = rest.split_at_checked(words as usize * 8).ok_or_else(bad)?;
        let (memory, []) = memory.as_chunks::<4>() else {
            return Err(bad());
        };
        if memory.len() as u64 != memory_words {
            return Err(bad());
        }
        Ok(Self {
            frame,
            words: words
                .as_chunks::<8>()
                .0
                .iter()
                .map(|b| u64::from_le_bytes(*b))
                .collect(),
            memory: memory.iter().map(|b| u32::from_le_bytes(*b)).collect(),
        })
    }
}

/// The running game, at a frame boundary.
pub trait Machine {
    /// A hash of what isn't in its memory.
    fn clock(&self) -> u64;
    /// Saves it, or says why it can't be right now.
    fn save(&mut self, frame: u64) -> Result<State, &'static str>;
    /// Makes it the saved one. It can only be when the game's threads wait at the same places
    /// as when it was saved; otherwise nothing changes, and another frame may do.
    fn restore(&mut self, state: &State) -> Result<(), &'static str>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_game_survives_a_file_and_a_damaged_one_is_refused() {
        let state = State {
            frame: 72_000,
            words: vec![1, u64::MAX, 3],
            memory: (0..1000).collect(),
        };
        let mut file = Vec::new();
        state.write(&mut file).unwrap();
        assert_eq!(State::read(&file[..]).unwrap(), state);
        for cut in [0, 7, 8, 30, file.len() - 1] {
            assert!(State::read(&file[..cut]).is_err(), "{cut}");
        }
        file[16] ^= 1;
        assert!(State::read(&file[..]).is_err());
    }
}
