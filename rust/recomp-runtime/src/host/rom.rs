//! The player's ROM: reading it in any of the usual byte orders, and checking it is the game
//! that was recompiled.

use std::path::Path;

use twox_hash::XxHash3_64;

/// The ROM a game was recompiled from.
#[derive(Clone, Copy, Debug)]
pub struct Expected {
    /// XXH3 (64 bits) of the ROM in the N64's own byte order (`.z64`).
    pub hash: u64,
    /// The name in the ROM's header.
    pub name: &'static str,
}

/// Why a file isn't the right ROM.
#[derive(Debug, PartialEq, Eq)]
pub enum RomError {
    CantOpen(String),
    NotARom,
    /// The game, but another version of it.
    OtherVersion,
    /// The name in the header.
    OtherGame(String),
}

impl std::fmt::Display for RomError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::CantOpen(e) => write!(f, "can't read the ROM: {e}"),
            Self::NotARom => write!(f, "this isn't an N64 ROM"),
            Self::OtherVersion => write!(
                f,
                "this ROM is another version of the game, or has been changed"
            ),
            Self::OtherGame(name) => write!(f, "this ROM is another game: {name}"),
        }
    }
}

/// For [`Expected::hash`].
pub fn hash(rom: &[u8]) -> u64 {
    XxHash3_64::oneshot(rom)
}

/// Reads a ROM file and checks it.
pub fn read(path: &Path, expected: &Expected) -> Result<Vec<u8>, RomError> {
    let rom = std::fs::read(path).map_err(|e| RomError::CantOpen(e.to_string()))?;
    check(rom, expected)
}

/// Puts a ROM into the N64's byte order and checks it.
pub fn check(mut rom: Vec<u8>, expected: &Expected) -> Result<Vec<u8>, RomError> {
    rom.resize(rom.len().next_multiple_of(4), 0);
    // Every ROM starts with the same word, which shows how the file's bytes are swapped.
    let swapped = match rom.first_chunk() {
        Some([0x80, 0x37, 0x12, 0x40]) => 1,
        Some([0x37, 0x80, 0x40, 0x12]) => 2,
        Some([0x40, 0x12, 0x37, 0x80]) => 4,
        _ => return Err(RomError::NotARom),
    };
    rom.chunks_exact_mut(swapped).for_each(<[u8]>::reverse);
    if hash(&rom) == expected.hash {
        return Ok(rom);
    }
    let name = rom.get(0x20..0x34).unwrap_or_default();
    let name = String::from_utf8_lossy(name);
    if name.starts_with(expected.name) {
        Err(RomError::OtherVersion)
    } else {
        Err(RomError::OtherGame(name.trim_end().to_owned()))
    }
}
