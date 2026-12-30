//! A machine with no screen, sound or gamepads: the game runs all the same. For tests, and for
//! WebAssembly as long as it has none of them.

use std::io::Write;

use super::{Game, game};
use crate::sched::tasks::{OsTask, Renderer};

pub fn open(_game: &Game) -> Result<(), String> {
    Ok(())
}

/// Nobody closes the window.
pub fn poll() -> bool {
    true
}

pub fn message_box(text: &str) {
    let _ = writeln!(std::io::stderr(), "{}: {text}", game().title);
}

pub fn set_audio_rate(_rate: u32) {}

pub fn queue_audio(_samples: &[i16]) {}

pub fn queued_audio_frames() -> usize {
    0
}

pub struct GameRenderer;

pub fn create_renderer() -> GameRenderer {
    GameRenderer
}

impl Renderer for GameRenderer {
    fn valid(&mut self) -> bool {
        true
    }

    fn setup_result(&mut self) -> i32 {
        0
    }

    fn chosen_api(&mut self) -> i32 {
        0
    }

    fn enable_instant_present(&mut self) {}

    fn send_dl(&mut self, _task: &OsTask) {}

    fn update_screen(&mut self) {}

    fn update_config(&mut self) {}

    fn display_framerate(&mut self) -> u32 {
        60
    }

    fn resolution_scale(&mut self) -> f32 {
        1.0
    }

    fn shutdown(&mut self) {}
}
