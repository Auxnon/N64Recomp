//! The VI and event messages' C boundary (`crate::sched::events`): libultra's `osVi*` and
//! `osSetEventMesg` under their C names, `total_vis` (which librecomp's `wait_one_frame`
//! polls), and the `recomp_rs_*` functions `runtime.patch` forwards `events.cpp`'s VI thread,
//! `sp_complete`, `dp_complete` and `send_si_message` to. The VI thread queues screen updates
//! for the graphics thread (`super::tasks`).

use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::thread::JoinHandle;
use std::time::Duration;

use recomp_abi::GuestMemory;
use recomp_abi::export::{guest_memory, memory_at};

use super::lockstep::LOCKSTEP;
use super::sched::SCHEDULER;
use super::timer::TIMERS;
use crate::sched::events::{Events, EventsHost, ViRegs};
use crate::sched::{OS_MESG_NOBLOCK, Ptr};
use crate::sync::lock;

unsafe extern "C" {
    fn recomp_events_vi_callback();
    fn recomp_is_game_started() -> bool;
}

/// The VI count since the start: a plain `uint64_t total_vis` to librecomp's C++.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static total_vis: AtomicU64 = AtomicU64::new(0);

/// ultramodern, as the VI thread sees it.
pub struct CxxEventsHost;

impl EventsHost for CxxEventsHost {
    fn since_start(&self) -> Duration {
        TIMERS.clock().since_start()
    }

    fn sleep_until(&self, target: Duration) {
        let now = self.since_start();
        if target > now {
            std::thread::sleep(target - now);
        }
    }

    fn speed_multiplier(&self) -> u32 {
        TIMERS.clock().speed_multiplier()
    }

    fn exited(&self) -> bool {
        super::exited()
    }

    fn game_started(&self) -> bool {
        // SAFETY: reads librecomp's game status.
        unsafe { recomp_is_game_started() }
    }

    fn game_takes_over(&self) -> bool {
        LOCKSTEP.is_on() && self.game_started()
    }

    fn screen_update(&self, regs: &ViRegs) {
        // A dump of listed frames needs every frame shown, so that their numbers are the VIs'.
        if LOCKSTEP.is_on() && std::env::var_os("RECOMP_RENDER_DUMP").is_none() {
            super::tasks::TASKS.screen_update_or_skip(regs);
        } else {
            super::tasks::TASKS.screen_update(regs);
        }
    }

    fn vi_callback(&self) {
        // SAFETY: calls the game's VI callback, if it set one.
        unsafe { recomp_events_vi_callback() }
    }

    fn send_mesg(&self, mem: &GuestMemory, mq: Ptr, msg: i32) -> i32 {
        if LOCKSTEP.in_event() {
            SCHEDULER.post(mq, msg);
            return 0;
        }
        SCHEDULER.send_mesg(mem, mq, msg, OS_MESG_NOBLOCK)
    }
}

/// The game's VI and event state.
pub static EVENTS: Events<CxxEventsHost> = Events::new(CxxEventsHost, &total_vis);

static VI_THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

/// RDRAM, for the functions libultra gives no RDRAM argument.
pub(super) fn memory() -> &'static GuestMemory<'static> {
    guest_memory().expect("VI function called before install_guest_memory")
}

#[unsafe(no_mangle)]
pub extern "C" fn osSetEventMesg(_rdram: *mut u8, event: u32, mq: i32, msg: i32) {
    EVENTS.set_event_mesg(event, mq, msg);
}

#[unsafe(no_mangle)]
pub extern "C" fn osViSetEvent(_rdram: *mut u8, mq: i32, msg: i32, retrace_count: u32) {
    EVENTS.vi_set_event(mq, msg, retrace_count);
}

#[unsafe(no_mangle)]
pub extern "C" fn osViSwapBuffer(_rdram: *mut u8, framebuffer: i32) {
    EVENTS.vi_swap_buffer(framebuffer);
}

#[unsafe(no_mangle)]
pub extern "C" fn osViSetMode(rdram: *mut u8, mode: i32) {
    EVENTS.vi_set_mode(memory_at(rdram), mode);
}

#[unsafe(no_mangle)]
pub extern "C" fn osViSetSpecialFeatures(func: u32) {
    EVENTS.vi_set_special_features(memory(), func);
}

#[unsafe(no_mangle)]
pub extern "C" fn osViBlack(active: u8) {
    EVENTS.vi_black(active);
}

#[unsafe(no_mangle)]
pub extern "C" fn osViRepeatLine(active: u8) {
    EVENTS.vi_repeat_line(active);
}

/// Does nothing: the C++ only asserts the scale is 1 (compiled out in release builds).
#[unsafe(no_mangle)]
pub extern "C" fn osViSetXScale(_scale: f32) {}

/// As [`osViSetXScale`].
#[unsafe(no_mangle)]
pub extern "C" fn osViSetYScale(_scale: f32) {}

#[unsafe(no_mangle)]
pub extern "C" fn osViGetNextFramebuffer() -> i32 {
    EVENTS.vi_next_framebuffer()
}

#[unsafe(no_mangle)]
pub extern "C" fn osViGetCurrentFramebuffer() -> i32 {
    EVENTS.vi_current_framebuffer()
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_sp_complete() {
    EVENTS.sp_complete(memory());
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_dp_complete() {
    EVENTS.dp_complete(memory());
}

/// From a game thread, whose send can switch threads (and end this one): may unwind.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn recomp_rs_send_si_message(rdram: *mut u8) {
    EVENTS.send_si_message(memory_at(rdram));
}

/// Starts the VI thread, which runs until the game exits.
#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_start_vi_thread(rdram: *mut u8) {
    let mem = memory_at(rdram);
    let handle = std::thread::Builder::new()
        .name("VI Thread".into())
        .spawn(move || EVENTS.run_vi_thread(mem))
        .expect("couldn't start the VI thread");
    *lock(&VI_THREAD) = Some(handle);
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_join_vi_thread() {
    let handle = lock(&VI_THREAD).take();
    if let Some(handle) = handle {
        let _ = handle.join();
    }
}
