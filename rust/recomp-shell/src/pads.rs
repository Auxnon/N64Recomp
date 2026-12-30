//! Gamepads: up to four, each on the first free port when it is connected.
//!
//! Their state is kept current whether or not the window has the focus, so a stick held while
//! it gets the focus reads right; ignoring them without it is up to the game.

use std::cell::RefCell;
use std::sync::{Mutex, MutexGuard, PoisonError};

use gilrs::ev::filter::axis_dpad_to_button;
use gilrs::{Axis, Button, Filter, GamepadId, Gilrs, GilrsBuilder, MappingSource};

pub const PORTS: usize = 4;

// Bits of [`Pad::buttons`]. The numbers are also in `include/recomp_shell.h`.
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

const BUTTONS: [(Button, u32); 14] = [
    (Button::South, SOUTH),
    (Button::East, EAST),
    (Button::West, WEST),
    (Button::North, NORTH),
    (Button::Start, START),
    (Button::Select, SELECT),
    (Button::LeftTrigger, L1),
    (Button::RightTrigger, R1),
    (Button::DPadUp, UP),
    (Button::DPadDown, DOWN),
    (Button::DPadLeft, LEFT),
    (Button::DPadRight, RIGHT),
    (Button::LeftTrigger2, L2),
    (Button::RightTrigger2, R2),
];

/// What is pressed on a gamepad. Sticks go from -1 to 1, right and up being positive.
#[repr(C)]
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
struct Ports<Id>([Option<Id>; PORTS]);

impl<Id: Copy + PartialEq> Ports<Id> {
    /// Makes the ports those of the `connected` gamepads: ones that stay keep theirs, and new
    /// ones get the first free port. Returns the ports that changed.
    fn update(&mut self, connected: &[Id]) -> Vec<usize> {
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

fn pads() -> MutexGuard<'static, [Option<Pad>; PORTS]> {
    PADS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The gamepad on a port (from 0), if there is one.
pub fn pad(port: usize) -> Option<Pad> {
    pads().get(port).copied().flatten()
}

struct Main {
    gilrs: Gilrs,
    ports: Ports<GamepadId>,
}

impl Main {
    fn poll(&mut self) {
        // The default filters also cut out a dead zone, which the game does itself.
        while let Some(event) = self
            .gilrs
            .next_event()
            .filter_ev(&axis_dpad_to_button, &mut self.gilrs)
        {
            self.gilrs.update(&event);
        }

        // Things with buttons that aren't gamepads have no mapping.
        let connected: Vec<GamepadId> = self
            .gilrs
            .gamepads()
            .filter(|(_, pad)| pad.mapping_source() != MappingSource::None)
            .map(|(id, _)| id)
            .collect();
        for port in self.ports.update(&connected) {
            match self.ports.0[port] {
                Some(id) => eprintln!(
                    "[input] {} on port {}",
                    self.gilrs.gamepad(id).name(),
                    port + 1
                ),
                None => eprintln!("[input] port {} disconnected", port + 1),
            }
        }
        *pads() = self.ports.0.map(|id| id.map(|id| self.read(id)));
    }

    fn read(&self, id: GamepadId) -> Pad {
        let pad = self.gilrs.gamepad(id);
        Pad {
            buttons: BUTTONS
                .iter()
                .filter(|(button, _)| pad.is_pressed(*button))
                .fold(0, |all, (_, bit)| all | bit),
            left_x: pad.value(Axis::LeftStickX),
            left_y: pad.value(Axis::LeftStickY),
            right_x: pad.value(Axis::RightStickX),
            right_y: pad.value(Axis::RightStickY),
        }
    }
}

thread_local! {
    static MAIN: RefCell<Option<Main>> = const { RefCell::new(None) };
}

/// Starts looking for gamepads, on the thread that will call [`poll`].
pub fn start() {
    match GilrsBuilder::new().with_default_filters(false).build() {
        Ok(gilrs) => MAIN.set(Some(Main {
            gilrs,
            ports: Ports([None; PORTS]),
        })),
        Err(e) => eprintln!("[input] no gamepads: {e}"),
    }
}

/// Takes in what happened on the gamepads.
pub fn poll() {
    MAIN.with_borrow_mut(|main| {
        if let Some(main) = main {
            main.poll();
        }
    });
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

    /// The numbers in `include/recomp_shell.h`.
    #[test]
    fn buttons_are_the_headers() {
        let header = include_str!("../include/recomp_shell.h");
        let names = [
            "SOUTH", "EAST", "WEST", "NORTH", "START", "SELECT", "L1", "R1", "UP", "DOWN", "LEFT",
            "RIGHT", "L2", "R2",
        ];
        for (name, (_, bit)) in names.iter().zip(BUTTONS) {
            let define = format!("#define RECOMP_SHELL_PAD_{name} {bit:#06x}\n");
            assert!(header.contains(&define), "{define}");
        }
    }
}
