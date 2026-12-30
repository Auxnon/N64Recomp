//! Gamepads: up to four, each on the first free port when it is connected.
//!
//! Their state is kept current whether or not the window has the focus, so a stick held while
//! it gets the focus reads right; ignoring them without it is up to the game.

use std::sync::{Mutex, MutexGuard, PoisonError};

#[cfg(not(target_family = "wasm"))]
#[path = "pads_gilrs.rs"]
mod native;
#[cfg(not(target_family = "wasm"))]
pub use native::{poll, start};

pub const PORTS: usize = 4;

// Bits of [`Pad::buttons`].
pub const SOUTH: u32 = 1 << 0;
pub const EAST: u32 = 1 << 1;
pub const WEST: u32 = 1 << 2;
pub const NORTH: u32 = 1 << 3;
pub const START: u32 = 1 << 4;
pub const SELECT: u32 = 1 << 5;
pub const L1: u32 = 1 << 6;
pub const R1: u32 = 1 << 7;
pub const UP: u32 = 1 << 8;
pub const DOWN: u32 = 1 << 9;
pub const LEFT: u32 = 1 << 10;
pub const RIGHT: u32 = 1 << 11;
pub const L2: u32 = 1 << 12;
pub const R2: u32 = 1 << 13;

/// What is pressed on a gamepad. Sticks go from -1 to 1, right and up being positive.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pad {
    pub buttons: u32,
    pub left_x: f32,
    pub left_y: f32,
    pub right_x: f32,
    pub right_y: f32,
}

/// Who is on which port.
#[derive(Debug)]
pub(crate) struct Ports<Id>(pub(crate) [Option<Id>; PORTS]);

impl<Id: Copy + PartialEq> Ports<Id> {
    /// Makes the ports those of the `connected` gamepads: ones that stay keep theirs, and new
    /// ones get the first free port. Returns the ports that changed.
    pub(crate) fn update(&mut self, connected: &[Id]) -> Vec<usize> {
        let before = self.0;
        for port in &mut self.0 {
            *port = port.filter(|id| connected.contains(id));
        }
        for &id in connected {
            if !self.0.contains(&Some(id))
                && let Some(free) = self.0.iter_mut().find(|port| port.is_none())
            {
                *free = Some(id);
            }
        }
        (0..PORTS).filter(|&n| self.0[n] != before[n]).collect()
    }
}

static PADS: Mutex<[Option<Pad>; PORTS]> = Mutex::new([None; PORTS]);

pub(crate) fn pads() -> MutexGuard<'static, [Option<Pad>; PORTS]> {
    PADS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The gamepad on a port (from 0), if there is one.
pub fn pad(port: usize) -> Option<Pad> {
    pads().get(port).copied().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pads_keep_their_port() {
        let mut ports = Ports([None; PORTS]);
        assert_eq!(ports.update(&[7, 8]), [0, 1]);
        assert_eq!(ports.update(&[7, 8]), [0; 0]);
        // The first goes: the second stays where it is, and a new one takes the free port.
        assert_eq!(ports.update(&[8]), [0]);
        assert_eq!(ports.0, [None, Some(8), None, None]);
        assert_eq!(ports.update(&[8, 9]), [0]);
        assert_eq!(ports.0, [Some(9), Some(8), None, None]);
    }

    #[test]
    fn a_fifth_pad_waits_for_a_port() {
        let mut ports = Ports([None; PORTS]);
        ports.update(&[1, 2, 3, 4, 5]);
        assert_eq!(ports.0, [Some(1), Some(2), Some(3), Some(4)]);
        assert_eq!(ports.update(&[1, 2, 4, 5]), [2]);
        assert_eq!(ports.0, [Some(1), Some(2), Some(5), Some(4)]);
    }
}
