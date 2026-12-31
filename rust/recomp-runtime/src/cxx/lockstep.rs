//! Lockstep mode's connection to the game (`recomp_lockstep`): the virtual clock's events run
//! here, on whichever game thread is waiting.
//!
//! With it on, the VI thread ends once the game starts, the timer and RSP threads get nothing
//! to do, and the graphics thread only draws: every message the game would have had from them
//! is an event on the virtual clock instead, posted to the scheduler's queue of external
//! messages in clock order. The controllers are read once per VI.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use recomp_abi::GuestMemory;
use recomp_lockstep::clock::{Event, TICKS_PER_VI, VirtualTime, micros};
use recomp_lockstep::config::Config;
use recomp_lockstep::hash::{RDRAM_BYTES, combine};
use recomp_lockstep::input::{Frame, Pad};
use recomp_lockstep::session::{Outcome, Session};
use recomp_lockstep::state::{Machine, State as Saved};

use super::Device;
use super::events::EVENTS;
use super::sched::SCHEDULER;
use super::state::{
    Words, push_list, restore_game, restore_memory, restore_threads, save_game, save_memory,
    save_threads,
};
use super::tasks::TASKS;
use super::timer::TIMERS;
use crate::sched::tasks::{M_GFXTASK, OsTask};
use crate::sched::timer::write_timer;
use crate::sched::{GameEvents, Ptr};
use crate::sync::{Semaphore, lock};

unsafe extern "C" {
    fn _exit(status: i32) -> !;
}

/// How long each call that could be in a polling loop takes. Only its being more than zero
/// matters much: it is what ends the loop.
const CALL_TICKS: u64 = micros(1);
/// How long a graphics task keeps the RSP and the RDP. Real tasks take most of a frame; short
/// ones let the game run at its full rate, as it does outside lockstep mode.
const SP_TICKS: u64 = micros(100);
const DP_TICKS: u64 = micros(4000);
/// How long an audio task keeps the RSP.
const AUDIO_TICKS: u64 = micros(500);

/// Whether the renderer has only a copy of the game's memory, taken when it is given a task (in
/// a browser). The game adds to a display list after submitting it, so such a renderer gets
/// tasks once they are done.
const COPIES_MEMORY: bool = cfg!(feature = "web");

/// A graphics task that hasn't been given to the renderer.
#[derive(Clone, Copy)]
struct Waiting {
    /// Its number.
    n: u64,
    task: OsTask,
    /// Whether to draw all of it, or only what later frames use.
    whole: bool,
}

struct State {
    time: VirtualTime,
    /// Graphics tasks submitted.
    tasks: u64,
    /// How many of those weren't drawn here, or not yet (not game state). It can be negative,
    /// once the game has gone back to before tasks that were.
    undrawn: i64,
    /// The last of those, until it is done.
    waiting: Option<Waiting>,
    /// Whether the frame begun last is drawn.
    draw: bool,
    /// The controllers for the current frame, once something has asked or frame 0 has begun.
    pads: Option<Frame>,
    session: Session,
}

pub struct Lockstep {
    /// What the environment asks for, if it turns this on.
    config: OnceLock<Option<Config>>,
    /// Made when the game first needs it, by when the ROM is loaded.
    state: OnceLock<Mutex<State>>,
    /// The game is idle: it waits for the event that runs.
    idle: AtomicBool,
    /// An event is running: what the runtime sends is posted rather than sent.
    in_event: AtomicBool,
    /// Signalled when the game has stopped for good, after the runtime began to exit.
    parked: Semaphore,
}

pub static LOCKSTEP: Lockstep = Lockstep {
    config: OnceLock::new(),
    state: OnceLock::new(),
    idle: AtomicBool::new(false),
    in_event: AtomicBool::new(false),
    parked: Semaphore::new(),
};

/// This machine's controllers.
fn local_pads() -> Frame {
    super::input_poll();
    std::array::from_fn(|port| {
        let port = port as i32;
        if super::input_device_info(port).0 == Device::None {
            return Pad::default();
        }
        let (buttons, x, y) = super::input_get(port).unwrap_or_default();
        Pad {
            connected: true,
            buttons,
            stick_x: (127.0 * x) as i8,
            stick_y: (127.0 * y) as i8,
        }
    })
}

/// Tells ROMs apart.
fn rom_hash() -> u64 {
    super::with_rom(|rom| {
        let (chunks, rest) = rom.as_chunks::<8>();
        let words = chunks.iter().map(|&chunk| u64::from_le_bytes(chunk));
        combine(words.chain(rest.iter().map(|&b| b.into())))
    })
}

/// What the renderer wants to know of a graphics task.
#[cfg(feature = "fast3d")]
pub(crate) fn gfx_task(task: &OsTask) -> recomp_render::context::GfxTask {
    recomp_render::context::GfxTask::from_os_task(&task.words)
}

/// Whether the graphics task draws images that later frames may use, as well as the screen. If
/// so, the renderer draws only those when it is next given a task, which must be this one.
fn draw_only_other_images(mem: &GuestMemory, task: &OsTask) -> bool {
    #[cfg(feature = "fast3d")]
    {
        use recomp_render::scan::{OtherImages, draw_instead, other_images};
        match other_images(*mem, &gfx_task(task)) {
            OtherImages::Nothing => return false,
            OtherImages::Drawn(commands) => draw_instead(commands),
            // All of it, then.
            OtherImages::Unknown => {}
        }
        true
    }
    #[cfg(feature = "web")]
    {
        // The renderer looks for them.
        let _ = (mem, task);
        super::imports::draw_only_other_images();
        true
    }
    #[cfg(not(any(feature = "fast3d", feature = "web")))]
    {
        let _ = (mem, task);
        false
    }
}

fn fail(e: &str) -> ! {
    eprintln!("[lockstep] {e}");
    // SAFETY: ends the process.
    unsafe { _exit(1) }
}

fn read_config() -> Option<Config> {
    let config = Config::from_env().unwrap_or_else(|e| fail(&e));
    config.enabled.then_some(config)
}

fn start(config: Config) -> Mutex<State> {
    #[cfg(feature = "fast3d")]
    recomp_render::leave_memory_alone();
    let speed = TIMERS.clock().speed_multiplier();
    let session = Session::new(config, speed, rom_hash).unwrap_or_else(|e| fail(&e.to_string()));
    let mut time = VirtualTime::new();
    time.schedule_at(TICKS_PER_VI, Event::Vi(0));
    eprintln!("[lockstep] on: the game runs on a virtual clock");
    Mutex::new(State {
        time,
        tasks: 0,
        undrawn: 0,
        waiting: None,
        draw: session.draws(0),
        pads: None,
        session,
    })
}

impl Lockstep {
    /// What to do, instead of what the environment says. Only before the game starts.
    #[cfg(feature = "host")]
    pub fn configure(&self, config: Config) {
        let _ = self.config.set(config.enabled.then_some(config));
    }

    fn state(&self) -> Option<&Mutex<State>> {
        let config = self.config.get_or_init(read_config).as_ref()?;
        Some(self.state.get_or_init(|| start(config.clone())))
    }

    pub fn is_on(&self) -> bool {
        self.config.get_or_init(read_config).is_some()
    }

    /// The state, for callers that only exist in lockstep mode.
    fn on(&self) -> &Mutex<State> {
        self.state().expect("lockstep mode is on")
    }

    /// Whether messages the runtime sends now come from an event, not from the game's calls.
    pub fn in_event(&self) -> bool {
        self.in_event.load(Ordering::Relaxed)
    }

    /// Runs `f` on the clock, after a little time passes.
    pub fn clock<R>(&self, f: impl FnOnce(&mut VirtualTime) -> R) -> Option<R> {
        self.state().map(|state| {
            let time = &mut lock(state).time;
            time.spend(CALL_TICKS);
            f(time)
        })
    }

    /// Whether the sound the game makes now is played: as its frames are drawn, so not while
    /// catching up. Always outside lockstep mode.
    pub fn plays_sound(&self) -> bool {
        self.state().is_none_or(|state| lock(state).draw)
    }

    /// This frame's controllers.
    pub fn pads(&self) -> Option<Frame> {
        self.state().map(|state| {
            let State { pads, session, .. } = &mut *lock(state);
            *pads.get_or_insert_with(|| session.first_pads(local_pads))
        })
    }

    /// `osSetTimer`; false when not in lockstep mode.
    #[allow(clippy::too_many_arguments)]
    pub fn set_timer(
        &self,
        mem: &GuestMemory,
        t: Ptr,
        countdown: u64,
        interval: u64,
        mq: Ptr,
        msg: i32,
    ) -> bool {
        self.clock(|time| {
            let delay = write_timer(mem, t, countdown, interval, mq, msg, time.now());
            time.cancel_timer(t);
            time.schedule(delay, Event::Timer(t));
        })
        .is_some()
    }

    /// `submit_rsp_task`; false when not in lockstep mode.
    pub fn submit_task(&self, mem: &GuestMemory, task: Ptr) -> bool {
        let Some(state) = self.state() else {
            return false;
        };
        let copy = OsTask::read(mem, task);
        if copy.task_type() == M_GFXTASK {
            let mut state = lock(state);
            state.tasks += 1;
            let n = state.tasks;
            state.time.schedule(SP_TICKS, Event::Sp);
            state.time.schedule(DP_TICKS, Event::Dp(n));
            let whole = state.draw;
            if whole && !COPIES_MEMORY {
                drop(state);
                TASKS.draw(copy);
                return true;
            }
            state.undrawn += 1;
            let task = copy;
            let before = state.waiting.replace(Waiting { n, task, whole });
            // Games wait until a task is done, but if this one didn't, it still counts.
            if let Some(Waiting { task, .. }) = before.filter(|before| before.whole) {
                state.undrawn -= 1;
                drop(state);
                TASKS.draw(task);
            }
        } else {
            // Its output is only seen once it's done, but its inputs are the game's to change
            // after that, so it runs now.
            TASKS.run_rsp_task(mem, task);
            lock(state).time.schedule(AUDIO_TICKS, Event::Sp);
        }
        true
    }

    /// If graphics task `n`, now done, hasn't been drawn, draws it or, if it was to be left out,
    /// the images in it that later frames use. (The game adds to a list after submitting it.)
    fn draw_waiting(&self, mem: &GuestMemory, n: u64) {
        let mut state = lock(self.on());
        let Some(Waiting { task, whole, .. }) = state.waiting.take_if(|task| task.n == n) else {
            return;
        };
        // Drawing it after a newer one would be out of order.
        let for_later = || state.tasks == n && state.session.draws_later();
        if whole || (for_later() && draw_only_other_images(mem, &task)) {
            state.undrawn -= 1;
            drop(state);
            TASKS.draw(task);
        }
    }

    fn run(&self, mem: &GuestMemory, event: Event) {
        self.in_event.store(true, Ordering::Relaxed);
        match event {
            Event::Vi(n) => self.vi(mem, n),
            Event::Sp => EVENTS.sp_complete(mem),
            Event::Dp(n) => {
                // The game may reuse the task's memory from here on.
                self.draw_waiting(mem, n);
                let undrawn = lock(self.on()).undrawn;
                TASKS.wait_drawn(n.saturating_add_signed(-undrawn));
                EVENTS.dp_complete(mem);
            }
            Event::Timer(t) => {
                let now = lock(self.on()).time.now();
                if let Some(interval) = TIMERS.fire(mem, t, now) {
                    lock(self.on()).time.schedule(interval, Event::Timer(t));
                }
            }
        }
        self.in_event.store(false, Ordering::Relaxed);
    }

    fn vi(&self, mem: &GuestMemory, n: u64) {
        let mut guard = lock(self.on());
        let state = &mut *guard;
        state
            .time
            .schedule_at((n + 2) * TICKS_PER_VI, Event::Vi(n + 1));
        let mut game = Game {
            mem,
            idle: self.idle.load(Ordering::Relaxed),
            time: &mut state.time,
            tasks: &mut state.tasks,
            undrawn: &mut state.undrawn,
            waiting: &mut state.waiting,
        };
        let outcome = state
            .session
            .frame(n, mem, &mut game, local_pads, super::exited);
        let n = match outcome {
            Outcome::Play { frame, pads } => {
                state.pads = Some(pads);
                frame
            }
            // SAFETY: as below.
            Outcome::Refused => unsafe { _exit(1) },
            Outcome::Stop => {
                eprintln!("[lockstep] stopped at frame {n}");
                // SAFETY: ends the process. Not `exit`: the graphics and window threads are
                // running, and would race its cleanup.
                unsafe { _exit(0) }
            }
        };
        state.draw = state.session.draws(n);
        drop(guard);
        EVENTS.game_vi(mem, n);
    }

    /// Once the runtime is exiting, RDRAM is about to go: stop the game here.
    fn park_if_exiting(&self) {
        if super::exited() {
            lock(self.on()).session.finish();
            self.parked.signal();
            loop {
                std::thread::sleep(Duration::from_secs(60));
            }
        }
    }

    /// Waits for the game to stop, before RDRAM is freed.
    pub fn wait_parked(&self) {
        if self.is_on() && !self.parked.wait_timeout(Duration::from_secs(2)) {
            eprintln!("[lockstep] the game didn't stop in time");
        }
    }
}

/// The running game at a frame boundary.
struct Game<'a> {
    mem: &'a GuestMemory<'a>,
    idle: bool,
    time: &'a mut VirtualTime,
    tasks: &'a mut u64,
    undrawn: &'a mut i64,
    waiting: &'a mut Option<Waiting>,
}

impl Machine for Game<'_> {
    fn clock(&self) -> u64 {
        combine(self.time.save().into_iter().chain(save_game()))
    }

    fn save(&mut self, frame: u64) -> Result<Saved, &'static str> {
        if !self.idle || SCHEDULER.has_external_messages() {
            return Err("the game is busy");
        }
        let mut words = Vec::new();
        save_threads(&mut words)?;
        push_list(&mut words, &save_game());
        words.push(*self.tasks);
        words.extend(self.time.save());
        Ok(Saved {
            frame,
            words,
            memory: save_memory(self.mem),
        })
    }

    fn restore(&mut self, saved: &Saved) -> Result<(), &'static str> {
        const BAD: &str = "the saved game is damaged";
        if !self.idle || SCHEDULER.has_external_messages() {
            return Err("the game is busy");
        }
        let (apply, rest) = restore_threads(&saved.words)?;
        let mut rest = Words(rest);
        let game = rest.list().ok_or(BAD)?;
        let tasks = rest.word().ok_or(BAD)?;
        let time = VirtualTime::load(rest.0).ok_or(BAD)?;
        if saved.memory.len() != self.mem.rdram().len().min(RDRAM_BYTES / 4) {
            return Err(BAD);
        }
        // The renderer reads this memory until it is done.
        let drawn = self.tasks.saturating_add_signed(-*self.undrawn);
        TASKS.wait_drawn(drawn);
        if !restore_game(game) {
            return Err(BAD);
        }
        apply();
        restore_memory(self.mem, &saved.memory);
        *self.time = time;
        *self.tasks = tasks;
        *self.undrawn = tasks as i64 - drawn as i64;
        *self.waiting = None;
        Ok(())
    }
}

impl GameEvents for Lockstep {
    fn run_due(&self, mem: &GuestMemory) {
        self.park_if_exiting();
        lock(self.on()).time.spend(CALL_TICKS);
        loop {
            let event = lock(self.on()).time.due();
            match event {
                Some(event) => self.run(mem, event),
                None => return,
            }
        }
    }

    fn run_next(&self, mem: &GuestMemory) {
        self.park_if_exiting();
        let event = lock(self.on()).time.next();
        self.idle.store(true, Ordering::Relaxed);
        self.run(mem, event.expect("the next VI is always scheduled"));
        self.idle.store(false, Ordering::Relaxed);
    }

    fn run_next_within(&self, mem: &GuestMemory, since: u64, millis: u32) -> bool {
        self.park_if_exiting();
        let deadline = since + micros(1000 * u64::from(millis));
        let event = {
            let time = &mut lock(self.on()).time;
            let event = time.due_by(deadline);
            if event.is_none() {
                time.advance_to(deadline);
            }
            event
        };
        event.map(|event| self.run(mem, event)).is_some()
    }

    fn now(&self) -> u64 {
        lock(self.on()).time.now()
    }
}
