//! The clock and timers' C boundary (`crate::sched::timer`): libultra's time and timer
//! functions under their C names, and the `recomp_rs_*` functions `runtime.patch` forwards
//! ultramodern's `init_timers`, `get_speed_multiplier` and `time_since_start` to.

use recomp_abi::GuestMemory;
use recomp_abi::export::memory_at;

use super::sched::SCHEDULER;
use crate::sched::timer::{TimerHost, Timers};
use crate::sched::{OS_MESG_NOBLOCK, Ptr};

/// Fired timers post to the scheduler's queue of messages from host threads.
pub struct CxxTimerHost;

impl TimerHost for CxxTimerHost {
    fn send_mesg(&self, mem: &GuestMemory, mq: Ptr, msg: i32) {
        SCHEDULER.send_mesg(mem, mq, msg, OS_MESG_NOBLOCK);
    }
}

/// The game's clock and timers.
pub static TIMERS: Timers<CxxTimerHost> = Timers::new(CxxTimerHost);

#[unsafe(no_mangle)]
pub extern "C" fn osGetCount() -> u32 {
    TIMERS.clock().get_count()
}

/// Does nothing: the C++ only asserts (compiled out in release builds).
#[unsafe(no_mangle)]
pub extern "C" fn osSetCount(_count: u32) {}

#[unsafe(no_mangle)]
pub extern "C" fn osGetTime() -> u64 {
    TIMERS.clock().get_time()
}

#[unsafe(no_mangle)]
pub extern "C" fn osSetTime(time: u64) {
    TIMERS.clock().set_time(time);
}

#[unsafe(no_mangle)]
pub extern "C" fn osSetTimer(
    rdram: *mut u8,
    t: i32,
    countdown: u64,
    interval: u64,
    mq: i32,
    msg: i32,
) -> i32 {
    TIMERS.set_timer(memory_at(rdram), t, countdown, interval, mq, msg)
}

#[unsafe(no_mangle)]
pub extern "C" fn osStopTimer(_rdram: *mut u8, t: i32) -> i32 {
    TIMERS.stop_timer(t)
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_init_timers(rdram: *mut u8) {
    TIMERS.init(memory_at(rdram));
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_get_speed_multiplier() -> u32 {
    TIMERS.clock().speed_multiplier()
}

/// `time_since_start`, in nanoseconds.
#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_nanos_since_start() -> u64 {
    TIMERS.clock().since_start().as_nanos() as u64
}
