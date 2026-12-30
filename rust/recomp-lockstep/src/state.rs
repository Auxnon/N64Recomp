//! The whole game at one frame boundary, to go back to or to send to another machine.

/// A saved game: its RDRAM (native-endian words), and everything else as words only the
/// runtime reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    /// The boundary it was saved at.
    pub frame: u64,
    pub words: Vec<u64>,
    pub memory: Vec<u32>,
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
