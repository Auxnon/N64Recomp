//! The scheduler's C boundary (`crate::sched`): libultra's thread and message-queue functions
//! and `pause_self`/`yield_self`, exported under their C names, and the `recomp_rs_*`
//! functions `runtime.patch` forwards ultramodern's C++ to. The scheduler calls back into
//! librecomp to run a thread's function and to name its host thread.
//!
//! Pausing a game thread can end it (see `sched::threads`): the unwind passes through these
//! functions, so every one that can reach a wait is `extern "C-unwind"`.

use std::ffi::c_char;

use recomp_abi::export::memory_at;
use recomp_abi::{GameFn, GuestMemory, RecompContext, RecompFunc};

use super::lockstep::LOCKSTEP;
use super::state;
use crate::sched::threads::{Platform, Threads, run_entrypoint};
use crate::sched::{GameEvents, Host, Ptr, Scheduler, Wait, create_mesg_queue};

unsafe extern "C-unwind" {
    fn recomp_run_thread_function(rdram: *mut u8, entry: i32, sp: i32, arg: i32);
}

unsafe extern "C" {
    fn recomp_game_thread_name(rdram: *mut u8, t: i32, out: *mut c_char, capacity: usize) -> usize;
}

/// librecomp, as the game threads see it.
pub struct CxxPlatform;

impl Platform for CxxPlatform {
    fn run_thread_function(&self, mem: &GuestMemory, entry: Ptr, sp: Ptr, arg: Ptr) {
        // SAFETY: librecomp looks up and runs the recompiled function at `entry` on the guest
        // RDRAM. It may unwind (the thread ending itself).
        // (`recomp_rs_thread_registers` is called first.)
        struct Ends(u64);
        impl Drop for Ends {
            fn drop(&mut self) {
                state::thread_ends(self.0);
            }
        }
        let _ends = Ends(SCHEDULER.host().current_context(mem));
        // SAFETY: as above.
        unsafe { recomp_run_thread_function(mem.as_ptr(), entry, sp, arg) }
    }

    fn game_thread_name(&self, mem: &GuestMemory, t: Ptr) -> String {
        let mut name = vec![0u8; 64];
        // SAFETY: copies at most `name.len()` bytes and returns the full length.
        let len = unsafe {
            recomp_game_thread_name(mem.as_ptr(), t, name.as_mut_ptr().cast(), name.len())
        };
        name.truncate(len.min(64));
        String::from_utf8_lossy(&name).into_owned()
    }

    fn exited(&self) -> bool {
        super::exited()
    }

    fn events(&self) -> Option<&dyn GameEvents> {
        LOCKSTEP.is_on().then_some(&LOCKSTEP)
    }

    fn waits(&self, id: u64, wait: Wait) {
        state::thread_waits(id, wait);
    }
}

/// The game's scheduler.
pub static SCHEDULER: Scheduler<Threads<CxxPlatform>> = Scheduler::new(Threads::new(CxxPlatform));

#[unsafe(no_mangle)]
pub extern "C" fn osCreateMesgQueue(rdram: *mut u8, mq: i32, msg: i32, count: i32) {
    create_mesg_queue(memory_at(rdram), mq, msg, count);
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn osSendMesg(rdram: *mut u8, mq: i32, msg: i32, flags: i32) -> i32 {
    SCHEDULER.send_mesg(memory_at(rdram), mq, msg, flags)
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn osJamMesg(rdram: *mut u8, mq: i32, msg: i32, flags: i32) -> i32 {
    SCHEDULER.jam_mesg(memory_at(rdram), mq, msg, flags)
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn osRecvMesg(rdram: *mut u8, mq: i32, msg: i32, flags: i32) -> i32 {
    SCHEDULER.recv_mesg(memory_at(rdram), mq, msg, flags)
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn pause_self(rdram: *mut u8) {
    SCHEDULER.pause_self(memory_at(rdram))
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn yield_self(rdram: *mut u8) {
    SCHEDULER.yield_self(memory_at(rdram));
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn yield_self_1ms(rdram: *mut u8) {
    SCHEDULER.yield_self_1ms(memory_at(rdram));
}

/// The calling game thread starts, with its registers at `registers` until it ends.
#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_thread_registers(rdram: *mut u8, registers: *mut RecompContext) {
    let id = SCHEDULER.host().current_context(memory_at(rdram));
    state::thread_starts(id, registers);
}

/// `osYieldThread`, from librecomp's `ultra_translation.cpp`.
#[unsafe(no_mangle)]
pub extern "C-unwind" fn recomp_rs_yield_thread(rdram: *mut u8) {
    SCHEDULER.yield_thread(memory_at(rdram));
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn recomp_rs_wait_for_external_message(rdram: *mut u8) {
    SCHEDULER.wait_for_external_message(memory_at(rdram));
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn recomp_rs_wait_for_external_message_timed(rdram: *mut u8, millis: u32) {
    SCHEDULER.wait_for_external_message_timed(memory_at(rdram), millis);
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_thread_queue_insert(rdram: *mut u8, queue: i32, t: i32) {
    SCHEDULER.thread_queue_insert(memory_at(rdram), queue, t);
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_thread_queue_pop(rdram: *mut u8, queue: i32) -> i32 {
    SCHEDULER.thread_queue_pop(memory_at(rdram), queue)
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_thread_queue_remove(rdram: *mut u8, queue: i32, t: i32) -> bool {
    SCHEDULER.thread_queue_remove(memory_at(rdram), queue, t)
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_thread_queue_empty(rdram: *mut u8, queue: i32) -> bool {
    SCHEDULER.thread_queue_empty(memory_at(rdram), queue)
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_thread_queue_peek(rdram: *mut u8, queue: i32) -> i32 {
    SCHEDULER.thread_queue_peek(memory_at(rdram), queue)
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_schedule_running_thread(rdram: *mut u8, t: i32) {
    SCHEDULER.schedule_running_thread(memory_at(rdram), t);
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn recomp_rs_check_running_queue(rdram: *mut u8) {
    SCHEDULER.check_running_queue(memory_at(rdram));
}

#[unsafe(no_mangle)]
pub extern "C" fn osCreateThread(
    rdram: *mut u8,
    t: i32,
    id: i32,
    entry: i32,
    arg: i32,
    sp: i32,
    pri: i32,
) {
    SCHEDULER.create_thread(*memory_at(rdram), t, id, entry, arg, sp, pri);
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn osStartThread(rdram: *mut u8, t: i32) {
    SCHEDULER.start_thread(memory_at(rdram), t);
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn osStopThread(rdram: *mut u8, t: i32) {
    SCHEDULER.stop_thread(memory_at(rdram), t);
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn osDestroyThread(rdram: *mut u8, t: i32) {
    SCHEDULER.destroy_thread(memory_at(rdram), t);
}

#[unsafe(no_mangle)]
pub extern "C-unwind" fn osSetThreadPri(rdram: *mut u8, t: i32, pri: i32) {
    SCHEDULER.set_thread_pri(memory_at(rdram), t, pri);
}

#[unsafe(no_mangle)]
pub extern "C" fn osGetThreadPri(rdram: *mut u8, t: i32) -> i32 {
    SCHEDULER.get_thread_pri(memory_at(rdram), t)
}

#[unsafe(no_mangle)]
pub extern "C" fn osGetThreadId(rdram: *mut u8, t: i32) -> i32 {
    SCHEDULER.get_thread_id(memory_at(rdram), t)
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_set_main_thread() {
    SCHEDULER.set_main_thread();
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_is_game_thread() -> bool {
    SCHEDULER.host().is_game_thread()
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_this_thread() -> i32 {
    SCHEDULER.host().this_thread()
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_init_thread_cleanup() {
    SCHEDULER.init_thread_cleanup();
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_join_thread_cleaner_thread() {
    SCHEDULER.join_thread_cleaner_thread();
}

/// Runs the game's entry point on the main thread (librecomp's `wait_for_game_started`),
/// where the game may end the thread.
///
/// # Safety
///
/// `ctx` is the main thread's context and `entrypoint` a recompiled function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recomp_rs_run_entrypoint(
    rdram: *mut u8,
    ctx: *mut RecompContext,
    entrypoint: RecompFunc,
) {
    // SAFETY: from the caller.
    let (mem, ctx) = unsafe { recomp_abi::export::enter(rdram, ctx) };
    // SAFETY: from the caller.
    let entrypoint = unsafe { GameFn::new(entrypoint) };
    run_entrypoint(|| entrypoint.call(mem, ctx));
}
