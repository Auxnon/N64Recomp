//! A browser as the player's machine. What it does is in JavaScript, in `rust/wasm`: the functions
//! imported here are in `thread.mjs`. (`headless.rs` has the same functions without any of it.)

#![allow(unsafe_code)]

use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use recomp_lockstep::hash::RDRAM_BYTES;
use recomp_lockstep::net::link::{self, Received, Role, Socket};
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
        /// Sends a datagram to the player with this number, the host's being 0.
        pub fn net_send(to: u32, bytes: *const u8, count: usize);
        /// Waits up to `ms` for a datagram, and writes it (up to `room` bytes) and who it is
        /// from. Returns its length, [`NOTHING`], or [`GONE`] if that player has left.
        pub fn net_receive(bytes: *mut u8, room: usize, from: *mut u32, ms: u32) -> i32;
        /// Plays `frames` frames of 16-bit stereo at `rate` a second, if the page plays sound.
        pub fn audio(samples: *const i16, frames: usize, rate: u32);
        /// Shows the player a message, in UTF-8.
        pub fn message(text: *const u8, bytes: usize);
    }
}

const NOTHING: i32 = -1;
const GONE: i32 = -2;

pub fn open(_game: &Game) -> Result<(), String> {
    if !LOCKSTEP.is_on() {
        return Err("in a browser this only runs with RECOMP_LOCKSTEP=1".to_owned());
    }
    link::use_sockets(open_socket);
    Ok(())
}

/// The page's connection to the other players, who have numbers for addresses.
struct PageSocket;

/// The page has connected before it starts a game with others.
fn open_socket(role: &Role) -> io::Result<(Box<dyn Socket>, SocketAddr)> {
    match role {
        Role::Host(_) => eprintln!("[net] hosting; others can join at any time"),
        Role::Join(game) => eprintln!("[net] joining {game}"),
    }
    Ok((Box::new(PageSocket), address(0)))
}

fn address(player: u32) -> SocketAddr {
    let number = u16::try_from(player).expect("the relay's numbers fit");
    SocketAddr::from(([0, 0, 0, 0], number))
}

impl Socket for PageSocket {
    fn send(&self, to: SocketAddr, bytes: &[u8]) {
        // SAFETY: only reads the bytes.
        unsafe { js::net_send(to.port().into(), bytes.as_ptr(), bytes.len()) };
    }

    fn receive(&self, buffer: &mut [u8]) -> io::Result<Received> {
        let mut from = 0;
        // SAFETY: writes no more than fits, and a number.
        let length =
            unsafe { js::net_receive(buffer.as_mut_ptr(), buffer.len(), &raw mut from, 4) };
        Ok(match length {
            NOTHING => Received::Nothing,
            GONE => Received::Gone(address(from)),
            length => Received::Datagram(length as usize, address(from)),
        })
    }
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

/// The sound's frames per second.
static AUDIO_RATE: AtomicU32 = AtomicU32::new(48000);

pub fn set_audio_rate(rate: u32) {
    AUDIO_RATE.store(rate, Ordering::Relaxed);
}

/// Hands the page the samples, left and right in turn: `audio.mjs` plays them.
pub fn queue_audio(samples: &[i16]) {
    let rate = AUDIO_RATE.load(Ordering::Relaxed);
    // SAFETY: only reads the samples.
    unsafe { js::audio(samples.as_ptr(), samples.len() / 2, rate) };
}

/// Not known here (`osAiGetLength`, which Gauntlet doesn't use, isn't on lockstep mode's clock
/// anyway).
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
