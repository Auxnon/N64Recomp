//! The scheduler's C boundary (`crate::sched`): libultra's message-queue functions and
//! `pause_self`/`yield_self`, exported under their C names, and the `recomp_rs_*` thread-queue
//! and scheduling functions `runtime.patch` forwards ultramodern's C++ to. The host threads
//! are still `threads.cpp`'s, reached through `recomp_*` functions it exports.
//!
//! Pausing a game thread can end it: `threads.cpp` throws `ultramodern::thread_terminated`
//! from inside the wait when the thread was destroyed meanwhile, and catches it at the
//! thread's entry. The exception passes through these functions, so every one that can
//! reach a wait is `extern "C-unwind"`, and none holds a lock across one.

use recomp_abi::GuestMemory;
use recomp_abi::export::memory_at;

use crate::sched::{Host, Ptr, Scheduler, create_mesg_queue};

unsafe extern "C-unwind" {
    fn recomp_this_thread() -> i32;
    fn recomp_is_game_thread() -> bool;
    fn recomp_run_next_thread_and_wait(rdram: *mut u8);
    fn recomp_resume_thread_and_wait(rdram: *mut u8, t: i32);
}

/// `threads.cpp`'s host threads.
pub struct CxxHost;

impl Host for CxxHost {
    fn this_thread(&self) -> Ptr {
        // SAFETY: reads a thread-local.
        unsafe { recomp_this_thread() }
    }

    fn is_game_thread(&self) -> bool {
        // SAFETY: reads a thread-local.
        unsafe { recomp_is_game_thread() }
    }

    fn run_next_thread_and_wait(&self, mem: &GuestMemory) {
        // SAFETY: the C++ takes the guest RDRAM; it may unwind (thread_terminated).
        unsafe { recomp_run_next_thread_and_wait(mem.as_ptr()) }
    }

    fn resume_thread_and_wait(&self, mem: &GuestMemory, t: Ptr) {
        // SAFETY: as above, with a guest OSThread pointer.
        unsafe { recomp_resume_thread_and_wait(mem.as_ptr(), t) }
    }
}

/// The game's scheduler.
pub static SCHEDULER: Scheduler<CxxHost> = Scheduler::new(CxxHost);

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
