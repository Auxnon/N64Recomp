//! Saving and restoring the running game (lockstep mode).
//!
//! A game thread's place in the program is on its host stack, which can't be copied to another
//! machine. But at a frame boundary with the game idle, every thread waits in the runtime: one
//! runs the events from `pause_self`, the others wait for a message. When each waits in the
//! same call, reached the same way, as in the saved game, its stack is already right, and only
//! its registers and RDRAM have to change.

use std::collections::BTreeMap;
#[cfg(unix)]
use std::ffi::{c_char, c_void};
use std::sync::atomic::Ordering;
use std::sync::{Mutex, OnceLock};

use recomp_abi::{Fpr, GuestMemory, RecompContext};
use recomp_lockstep::hash::{RDRAM_BYTES, combine};

use super::events::EVENTS;
use super::sched::SCHEDULER;
use crate::sched::Wait;
use crate::sync::lock;

/// Where a game thread waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Place {
    wait: Wait,
    /// The return addresses on its host stack, hashed (0 where they can't be read).
    stack: u64,
}

/// A running game thread.
struct Thread {
    /// Its `recomp_context`, on its host stack.
    registers: *mut RecompContext,
    place: Option<Place>,
}

// SAFETY: the pointer is only used while the thread waits in the runtime.
unsafe impl Send for Thread {}

/// The running game threads by context id.
static THREADS: Mutex<BTreeMap<u64, Thread>> = Mutex::new(BTreeMap::new());

/// A game thread starts, with its registers at `registers`.
pub fn thread_starts(id: u64, registers: *mut RecompContext) {
    let thread = Thread {
        registers,
        place: None,
    };
    lock(&THREADS).insert(id, thread);
}

pub fn thread_ends(id: u64) {
    lock(&THREADS).remove(&id);
}

/// The calling thread `id` is about to wait.
pub fn thread_waits(id: u64, wait: Wait) {
    let stack = stack_hash();
    if let Some(thread) = lock(&THREADS).get_mut(&id) {
        thread.place = Some(Place { wait, stack });
    }
}

#[cfg(unix)]
#[repr(C)]
struct DlInfo {
    file: *const c_char,
    base: *mut c_void,
    symbol: *const c_char,
    address: *mut c_void,
}

#[cfg(unix)]
unsafe extern "C" {
    fn backtrace(buffer: *mut *mut c_void, size: i32) -> i32;
    fn dladdr(address: *const c_void, info: *mut DlInfo) -> i32;
}

/// Where the game is loaded, which differs from run to run.
#[cfg(unix)]
fn base() -> usize {
    static BASE: OnceLock<usize> = OnceLock::new();
    *BASE.get_or_init(|| {
        let mut info = DlInfo {
            file: std::ptr::null(),
            base: std::ptr::null_mut(),
            symbol: std::ptr::null(),
            address: std::ptr::null_mut(),
        };
        // SAFETY: fills in `info` for an address in this program.
        unsafe { dladdr(base as *const c_void, &mut info) };
        info.base as usize
    })
}

/// Hashes the calling thread's return addresses inside the game (not the system libraries,
/// which are loaded elsewhere each run).
#[cfg(unix)]
fn stack_hash() -> u64 {
    let mut addresses = [std::ptr::null_mut(); 128];
    // SAFETY: writes at most that many addresses, and returns how many.
    let n = unsafe { backtrace(addresses.as_mut_ptr(), addresses.len() as i32) };
    let offsets = addresses[..n as usize]
        .iter()
        .map(|&a| (a as usize).wrapping_sub(base()) as u64);
    combine(offsets.filter(|&offset| offset < 1 << 32))
}

#[cfg(not(unix))]
fn stack_hash() -> u64 {
    0
}

/// Tells builds of the game apart: return addresses only compare within one.
fn build() -> u64 {
    static BUILD: OnceLock<u64> = OnceLock::new();
    *BUILD.get_or_init(|| {
        let program = std::env::current_exe().and_then(std::fs::read);
        let (chunks, rest) = program.as_deref().unwrap_or_default().as_chunks::<8>();
        let words = chunks.iter().map(|&chunk| u64::from_le_bytes(chunk));
        combine(words.chain(rest.iter().map(|&b| b.into())))
    })
}

#[cfg(feature = "host")]
pub use crate::host::tlb::{restore as restore_game, save as save_game};
#[cfg(not(feature = "host"))]
pub use game_state::{restore_game, save_game};

/// State the game's own native code keeps outside RDRAM (such as its TLB), if it has any.
#[cfg(not(feature = "host"))]
mod game_state {
    use std::sync::OnceLock;

    #[derive(Clone, Copy)]
    struct GameState {
        /// Writes at most `capacity` words and returns how many there are.
        save: extern "C" fn(out: *mut u64, capacity: usize) -> usize,
        /// Puts saved words back. False (having changed nothing) if they can't be right.
        restore: extern "C" fn(words: *const u64, length: usize) -> bool,
    }

    static GAME_STATE: OnceLock<GameState> = OnceLock::new();

    /// For the game to call before it starts: what to save besides RDRAM and the runtime's state.
    /// Both are called at a frame boundary, with no game code running.
    #[unsafe(no_mangle)]
    pub extern "C" fn recomp_lockstep_game_state(
        save: extern "C" fn(*mut u64, usize) -> usize,
        restore: extern "C" fn(*const u64, usize) -> bool,
    ) {
        let _ = GAME_STATE.set(GameState { save, restore });
    }

    /// The game's own words; part of what is compared between machines, too.
    pub fn save_game() -> Vec<u64> {
        let Some(game) = GAME_STATE.get() else {
            return Vec::new();
        };
        let mut out = vec![0; 4096];
        let length = (game.save)(out.as_mut_ptr(), out.len());
        assert!(length <= out.len(), "the game's state is too large");
        out.truncate(length);
        out
    }

    pub fn restore_game(words: &[u64]) -> bool {
        match GAME_STATE.get() {
            Some(game) => (game.restore)(words.as_ptr(), words.len()),
            None => words.is_empty(),
        }
    }
}

pub struct Words<'a>(pub &'a [u64]);

impl<'a> Words<'a> {
    pub fn word(&mut self) -> Option<u64> {
        let (first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*first)
    }

    /// A length, then that many words.
    pub fn list(&mut self) -> Option<&'a [u64]> {
        let length = usize::try_from(self.word()?).ok()?;
        let (list, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        Some(list)
    }
}

pub fn push_list(out: &mut Vec<u64>, list: &[u64]) {
    out.push(list.len() as u64);
    out.extend(list);
}

const REGISTERS: usize = 32 + 32 + 3;

fn read_registers(c: &RecompContext) -> impl Iterator<Item = u64> {
    let special = [c.hi, c.lo, c.status_reg.into()];
    c.r.into_iter().chain(c.f.map(|f| f.0)).chain(special)
}

/// `f_odd` stays: it points into the context itself.
fn write_registers(c: &mut RecompContext, from: &[u64; REGISTERS]) {
    c.r.copy_from_slice(&from[..32]);
    for (f, &bits) in c.f.iter_mut().zip(&from[32..]) {
        *f = Fpr(bits);
    }
    (c.hi, c.lo, c.status_reg) = (from[64], from[65], from[66] as u32);
}

/// What identifies the threads and their places, and must be the same in the saved game.
fn places(threads: &BTreeMap<u64, Thread>, build: u64, same_build: bool) -> Option<Vec<u64>> {
    let mut out = vec![
        build,
        SCHEDULER.host().threads_created(),
        SCHEDULER.host().current_context(super::events::memory()),
    ];
    for (id, thread) in threads {
        let place = thread.place?;
        let (kind, mq, msg) = match place.wait {
            Wait::Events => (0, 0, 0),
            Wait::Send(mq) => (1, mq, 0),
            Wait::Receive(mq, msg) => (2, mq, msg),
            Wait::Stopped => (3, 0, 0),
        };
        let stack = if same_build { place.stack } else { 0 };
        let word = |p: i32| u64::from(p as u32);
        out.extend([*id, kind, word(mq), word(msg), stack]);
    }
    Some(out)
}

const PLACE_WORDS: usize = 5;
const PLACES_HEAD: usize = 3;

/// The threads' part of a saved game. The game must be idle.
pub fn save_threads(out: &mut Vec<u64>) -> Result<(), &'static str> {
    if SCHEDULER.running_queue_head() != 0 {
        return Err("a thread is about to run");
    }
    let threads = lock(&THREADS);
    let places = places(&threads, build(), true).ok_or("a thread hasn't waited yet")?;
    push_list(out, &places);
    let mut registers = Vec::new();
    for thread in threads.values() {
        // SAFETY: the thread waits in the runtime (it isn't the one running, or that one is in
        // `pause_self`), so its context is alive and nobody else uses it.
        registers.extend(read_registers(unsafe { &*thread.registers }));
    }
    push_list(out, &registers);
    push_list(out, &EVENTS.save());
    let controllers = crate::cont::MAX_CONTROLLERS_SET.load(Ordering::Relaxed);
    out.push(controllers.into());
    Ok(())
}

/// Checks the threads' part of a saved game against the running one, and returns what puts it
/// in place, and the words after it.
pub fn restore_threads(words: &[u64]) -> Result<(impl FnOnce() + '_, &[u64]), &'static str> {
    const BAD: &str = "the saved game is damaged";
    let mut words = Words(words);
    let saved = words.list().ok_or(BAD)?;
    let registers = words.list().ok_or(BAD)?;
    let events = words.list().ok_or(BAD)?;
    let controllers = words.word().ok_or(BAD)?;

    if SCHEDULER.running_queue_head() != 0 {
        return Err("a thread is about to run");
    }
    let threads = lock(&THREADS);
    let same_build = saved.first() == Some(&build());
    let mut saved = saved.to_vec();
    if !same_build {
        let places = saved.get_mut(PLACES_HEAD..).ok_or(BAD)?;
        for place in places.as_chunks_mut::<PLACE_WORDS>().0 {
            place[PLACE_WORDS - 1] = 0;
        }
    }
    let ours = places(&threads, saved[0], same_build).ok_or("a thread hasn't waited yet")?;
    if ours != saved {
        return Err("a thread waits somewhere else");
    }
    let (registers, []) = registers.as_chunks::<REGISTERS>() else {
        return Err(BAD);
    };
    if registers.len() != threads.len() {
        return Err(BAD);
    }
    let apply_events = EVENTS.restore(events).ok_or(BAD)?;
    let apply = move || {
        for (thread, registers) in threads.values().zip(registers) {
            // SAFETY: as in `save_threads`.
            write_registers(unsafe { &mut *thread.registers }, registers);
        }
        apply_events();
        crate::cont::MAX_CONTROLLERS_SET.store(controllers as u8, Ordering::Relaxed);
    };
    Ok((apply, words.0))
}

/// The game's RDRAM.
pub fn save_memory(mem: &GuestMemory) -> Vec<u32> {
    let words = mem.rdram();
    let words = &words[..words.len().min(RDRAM_BYTES / 4)];
    words.iter().map(|w| w.load(Ordering::Relaxed)).collect()
}

pub fn restore_memory(mem: &GuestMemory, memory: &[u32]) {
    for (word, value) in mem.rdram().iter().zip(memory) {
        word.store(*value, Ordering::Relaxed);
    }
}
