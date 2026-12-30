//! The rest of the runtime, for a game with no C++: what N64ModernRuntime's librecomp and
//! ultramodern do besides the functions ported elsewhere in this crate.
//!
//! The game's `main` fills in a [`Game`] and calls [`run`]. The only C left is the game's
//! recompiled code, and `c/sections.c`, which is compiled with it.
//!
//! - [`rom`]: reads and checks the player's ROM.
//! - [`memory`]: RDRAM, and the address space around it.
//! - [`tlb`]: the N64's address translation, as mappings of that memory.
//! - [`functions`]: finds recompiled functions by address.
//! - [`libultra`]: the thread, message, video, audio and RSP calls as games make them.
//! - `machine`: the window, picture, sound and gamepads (feature `desktop`, or `web`
//!   in a browser), or none of them.
//! - `imports`: what `crate::cxx` otherwise gets from C++.

pub(crate) mod imports;
#[cfg(feature = "desktop")]
#[path = "desktop.rs"]
mod machine;
#[cfg(all(feature = "web", not(feature = "desktop")))]
#[path = "web.rs"]
mod machine;
#[cfg(not(any(feature = "desktop", feature = "web")))]
#[path = "headless.rs"]
mod machine;

pub mod functions;
pub mod libultra;
#[cfg_attr(target_family = "wasm", path = "memory_wasm.rs")]
pub mod memory;
pub mod rom;
pub mod tlb;

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use recomp_abi::{Gpr, GuestMemory, sign_extend};
use recomp_lockstep::config::Config;

use crate::cxx::events::recomp_rs_start_vi_thread;
use crate::cxx::lockstep::LOCKSTEP;
use crate::cxx::sched::SCHEDULER;
use crate::cxx::tasks::{TASKS, recomp_rs_join_event_threads};
use crate::cxx::timer::TIMERS;
use crate::cxx::{SaveType, start_saving};
use crate::sched::tasks::OsTask;
use crate::sched::threads::run_entrypoint;
use crate::sync::Semaphore;
use crate::{pi, saving, ultra};

/// A controller's buttons (libultra's `CONT_*` bits) and stick (-1 to 1, right and up being
/// positive).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Controller {
    pub buttons: u16,
    pub stick_x: f32,
    pub stick_y: f32,
}

/// What the runtime has to know of a game.
pub struct Game {
    /// The window's title.
    pub title: &'static str,
    /// The name the desktop knows the program by.
    pub app_id: &'static str,
    /// The window's size at first.
    pub window: (u32, u32),
    /// Names the save file.
    pub id: &'static str,
    pub save_type: SaveType,
    /// Where the game's code starts.
    pub entrypoint: u32,
    /// Runs once the first megabyte of the game is in memory, before any of its code.
    pub prepare: fn(&GuestMemory),
    /// The controller on a port (0 to 3), if one is connected.
    pub controller: fn(usize) -> Option<Controller>,
    /// Runs an RSP task other than graphics: false if there is no microcode for it.
    pub rsp_task: fn(&GuestMemory, &OsTask) -> bool,
}

static GAME: OnceLock<Game> = OnceLock::new();
static ROM: OnceLock<Vec<u8>> = OnceLock::new();
static STARTED: AtomicBool = AtomicBool::new(false);
static EXITED: AtomicBool = AtomicBool::new(false);
/// Signalled when the game has been started, or will not be.
static DECIDED: Semaphore = Semaphore::new();
/// Signalled when the graphics thread may shut the renderer down.
static GRAPHICS_SHUTDOWN: Semaphore = Semaphore::new();

fn game() -> &'static Game {
    GAME.get().expect("host::run sets the game first")
}

/// The game starts at this VI. By then the VI thread has shown its placeholder video mode; if
/// the game started before, it would have no mode until the game set one.
const START_VI: u32 = 2;

/// Called on the VI thread after each VI.
fn on_vi() {
    static VIS: AtomicU32 = AtomicU32::new(0);
    if VIS.fetch_add(1, Ordering::Relaxed) + 1 == START_VI {
        STARTED.store(true, Ordering::SeqCst);
        DECIDED.signal();
    }
}

/// Ends the game and then [`run`].
fn quit() {
    EXITED.store(true, Ordering::SeqCst);
    DECIDED.signal();
}

/// Runs the game until the player closes the window. `lockstep` is what its deterministic and
/// online modes are to do ([`Config::from_env`]); saves go into `data_folder`.
///
/// Call it once, from the main thread, before starting any others. An error means the game
/// couldn't start.
pub fn run(game: Game, rom: Vec<u8>, data_folder: PathBuf, lockstep: Config) -> Result<(), String> {
    LOCKSTEP.configure(lockstep);
    machine::open(&game)?;

    if GAME.set(game).is_err() || ROM.set(rom).is_err() {
        return Err("a game is already running".to_owned());
    }
    let mem = memory::reserve().map_err(|e| format!("can't reserve the game's memory: {e}"))?;
    if !recomp_abi::install_guest_memory(mem) {
        return Err("the game's memory is already set up".to_owned());
    }
    let mem = recomp_abi::guest_memory().expect("just installed");

    let game_thread = std::thread::Builder::new()
        .name("Game Start Thread".into())
        // As the game's other threads have.
        .stack_size(crate::sched::threads::GAME_THREAD_STACK)
        .spawn(move || start(mem, data_folder))
        .map_err(|e| format!("can't start the game's thread: {e}"))?;

    while !EXITED.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(1));
        if !machine::poll() {
            quit();
        }
    }

    GRAPHICS_SHUTDOWN.signal();
    let _ = game_thread.join();
    recomp_rs_join_event_threads();
    SCHEDULER.join_thread_cleaner_thread();
    if let Some(saves) = saving::try_saves() {
        saves.join();
    }
    // The memory stays: a thread stopped inside the game may still be there.
    Ok(())
}

/// The game's main thread.
fn start(mem: &'static GuestMemory<'static>, data_folder: PathBuf) {
    SCHEDULER.set_main_thread();
    if TASKS.start(mem).result != 0 {
        imports::fatal_error(
            c"The graphics couldn't be started. Please make sure your graphics drivers are up to date.",
        );
    }
    recomp_rs_start_vi_thread(mem.as_ptr());
    TIMERS.init(mem);
    libultra::set_audio_rate(48000);
    SCHEDULER.init_thread_cleanup();

    DECIDED.wait();
    if !STARTED.load(Ordering::SeqCst) {
        return;
    }
    let entrypoint = game().entrypoint;
    load(mem, entrypoint);
    (game().prepare)(mem);
    start_saving(
        data_folder.join("saves"),
        game().id,
        saving::save_size(game().save_type as u32),
    );
    run_entrypoint(|| functions::run(mem, entrypoint as i32, 0, 0, |_| {}));
}

/// Does what the N64's boot chip does: copies the first megabyte of the game to its entry point
/// and leaves a few variables for libultra.
fn load(mem: &GuestMemory, entrypoint: u32) {
    /// The ROM's header and boot code come before the game.
    const START: u32 = 0x1000;
    const SIZE: u32 = 1024 * 1024;
    const TV_TYPE: Gpr = sign_extend(0x8000_0300);
    const ROM_BASE: Gpr = sign_extend(0x8000_0308);
    const RESET_TYPE: Gpr = sign_extend(0x8000_030C);
    const MEM_SIZE: Gpr = sign_extend(0x8000_0318);

    functions::init();
    functions::load_overlays(START, entrypoint as i32, SIZE);
    pi::rom_read(mem, sign_extend(entrypoint), pi::ROM_BASE + START, SIZE);
    mem.write_u32(TV_TYPE, 1); // NTSC
    mem.write_u32(ROM_BASE, 0xB000_0000);
    mem.write_u32(RESET_TYPE, 0); // cold
    mem.write_u32(MEM_SIZE, ultra::REPORTED_MEM_SIZE);
}
