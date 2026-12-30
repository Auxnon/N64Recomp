//! Gamepads as gilrs finds them.

use std::cell::RefCell;

use gilrs::ev::filter::axis_dpad_to_button;
use gilrs::{Axis, Button, Filter, GamepadId, Gilrs, GilrsBuilder, MappingSource};

use super::*;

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
