//! A browser as the player's machine. What it does is in JavaScript, in `rust/wasm`: the functions
//! imported here are in `thread.mjs`. (`headless.rs` has the same functions without any of it.)

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};

use recomp_lockstep::hash::RDRAM_BYTES;
use recomp_shell::web;

use super::{Game, game};
use crate::cxx::lockstep::LOCKSTEP;
use crate::cxx::tasks::TASKS;
use crate::sched::events::ViRegs;
use crate::sched::tasks::{OsTask, Renderer};

mod js {
    #[link(wasm_import_module = "recomp")]
    unsafe extern "C" {
        /// Has the renderer copy the game's memory, and then draw the task or, with
        /// `only_other_images`, what later frames use of it. Returns once it has its copy.
        pub fn draw(task: *const u32, only_other_images: bool, memory: *const u8, bytes: usize);
        /// Has the renderer show what the 14 VI registers select. Returns once it is about to; it
        /// may copy the game's memory before.
        pub fn show(vi: *const u32, memory: *const u8, bytes: usize);
        /// Writes down what is pressed, as `recomp_shell::web` reads it.
        pub fn input(words: *mut i32, count: usize);
        /// Shows the player a message, in UTF-8.
        pub fn message(text: *const u8, bytes: usize);
    }
}

pub fn open(_game: &Game) -> Result<(), String> {
    if !LOCKSTEP.is_on() {
        return Err("in a browser this only runs with RECOMP_LOCKSTEP=1".to_owned());
    }
    Ok(())
}

/// Takes in what is pressed. Closing the page ends everything at once.
pub fn poll() -> bool {
    let mut words = [0; web::WORDS];
    // SAFETY: writes this many words.
    unsafe { js::input(words.as_mut_ptr(), words.len()) };
    web::update(&words);
    true
}

pub fn message_box(text: &str) {
    let text = format!("{}: {text}", game().title);
    // SAFETY: only reads the text.
    unsafe { js::message(text.as_ptr(), text.len()) };
}

pub fn set_audio_rate(_rate: u32) {}

pub fn queue_audio(_samples: &[i16]) {}

pub fn queued_audio_frames() -> usize {
    0
}

static ONLY_OTHER_IMAGES: AtomicBool = AtomicBool::new(false);

/// The next task given to the renderer isn't shown: it only draws what later frames use.
pub fn draw_only_other_images() {
    ONLY_OTHER_IMAGES.store(true, Ordering::Relaxed);
}

/// The renderer is a module of its own (`rust/recomp-web`), in its own worker.
pub struct GameRenderer;

/// It is there before the game starts.
pub fn create_renderer() -> GameRenderer {
    GameRenderer
}

impl GameRenderer {
    fn memory() -> *const u8 {
        recomp_abi::guest_memory().map_or(std::ptr::null(), |mem| mem.as_ptr())
    }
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

    fn send_dl(&mut self, task: &OsTask) {
        let only_other_images = ONLY_OTHER_IMAGES.swap(false, Ordering::Relaxed);
        // SAFETY: reads the task and RDRAM, which has this many bytes and more.
        unsafe {
            js::draw(
                task.words.as_ptr(),
                only_other_images,
                Self::memory(),
                RDRAM_BYTES,
            );
        }
    }

    fn update_screen(&mut self) {
        let vi: ViRegs = TASKS.screen_regs();
        // SAFETY: as above; the registers are 14 words.
        unsafe { js::show((&raw const vi).cast(), Self::memory(), RDRAM_BYTES) };
    }

    fn update_config(&mut self) {}

    fn display_framerate(&mut self) -> u32 {
        60
    }

    fn resolution_scale(&mut self) -> f32 {
        1.0
    }

    fn shutdown(&mut self) {}
}
