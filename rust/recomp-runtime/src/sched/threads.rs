//! Game threads (`threads.cpp`): `osCreateThread` and friends, and the host threads behind
//! them.
//!
//! Each `OSThread` runs on its own host thread, but only one at a time: a thread hands over
//! by signalling the next one's semaphore and then waiting on its own. The `OSThread`'s
//! `context` field (8 bytes the C++ fills with a host pointer) holds the id of the thread's
//! [`Context`] here; 0 means destroyed.
//!
//! A destroyed thread notices when it next wakes and ends itself. The C++ throws
//! `ultramodern::thread_terminated` for that; here it's a panic carrying [`ThreadTerminated`],
//! raised with `resume_unwind` (so no panic message) and caught at the thread's entry. It
//! unwinds through recompiled code and the C++ still between, which is why every function on
//! that path is `extern "C-unwind"`.
//!
//! Where Rust can't unwind (`panic = "abort"`, as on WebAssembly), such a thread hands over to
//! the next one where it is, and then sleeps for good.

use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use recomp_abi::GuestMemory;

use super::{
    GameEvents, Host, Ptr, RUNNING_QUEUE, Scheduler, ThreadState, Wait, field, priority, set_state,
    thread,
};
use crate::sync::{Semaphore, lock};

/// Each game thread's stack. Recompiled code can nest deeply with large frames; the C++'s
/// `std::thread`s get the platform default, 8 MiB on Linux (glibc follows `ulimit -s`) and
/// 1 MiB on Windows, where Rust's default is 2 MiB. 8 MiB covers both.
pub const GAME_THREAD_STACK: usize = 8 * 1024 * 1024;

/// The panic payload that ends a game thread (`ultramodern::thread_terminated`).
#[derive(Debug)]
pub struct ThreadTerminated;

/// Ends the calling game thread: unwinds to its entry, or to [`run_entrypoint`] on the main
/// thread.
#[cfg(panic = "unwind")]
fn unwind_this_thread() -> ! {
    panic::resume_unwind(Box::new(ThreadTerminated))
}

/// Runs `f`, absorbing a [`ThreadTerminated`] unwind (`try { } catch (thread_terminated&) { }`).
/// Any other panic aborts: it left the scheduler in an unknown state, and the C++ would have
/// terminated on an exception it didn't expect.
pub fn catch_terminated(f: impl FnOnce()) {
    if let Err(payload) = panic::catch_unwind(AssertUnwindSafe(f))
        && !payload.is::<ThreadTerminated>()
    {
        eprintln!("recomp-runtime: a game thread panicked; aborting");
        std::process::abort();
    }
}

/// What game threads need from the rest of the runtime.
pub trait Platform: Send + Sync + 'static {
    /// Runs the recompiled function at guest address `entry` on a fresh context with `$sp` =
    /// `sp` and `$a0` = `arg` (librecomp's `run_thread_function`).
    fn run_thread_function(&self, mem: &GuestMemory, entry: Ptr, sp: Ptr, arg: Ptr);
    /// The host thread name for `t` (`ultramodern::threads::get_game_thread_name`).
    fn game_thread_name(&self, mem: &GuestMemory, t: Ptr) -> String;
    /// Whether the game is exiting (librecomp's `exited`).
    fn exited(&self) -> bool;
    /// See [`Host::events`].
    fn events(&self) -> Option<&dyn GameEvents> {
        None
    }
    /// See [`Host::waits`]; `id` is the calling thread's context.
    fn waits(&self, _id: u64, _wait: Wait) {}
}

/// A game thread's host side (`UltraThreadContext`).
#[derive(Default)]
struct Context {
    running: Semaphore,
    initialized: Semaphore,
    host_thread: Mutex<Option<JoinHandle<()>>>,
}

thread_local! {
    /// Whether this host thread runs game code (the main thread, or one from osCreateThread).
    static IS_GAME_THREAD: Cell<bool> = const { Cell::new(false) };
    /// This host thread's `OSThread`; null on the main thread.
    static THREAD_SELF: Cell<Ptr> = const { Cell::new(0) };
    /// Its context's id.
    static THREAD_ID: Cell<u64> = const { Cell::new(0) };
}

/// The host threads behind the scheduler: its [`Host`] in a game.
pub struct Threads<P> {
    platform: P,
    contexts: Mutex<BTreeMap<u64, Arc<Context>>>,
    next_id: AtomicU64,
    /// Contexts of threads that have finished, for the cleaner thread to join.
    finished: Mutex<VecDeque<u64>>,
    finished_ready: Condvar,
    cleaner: Mutex<Option<JoinHandle<()>>>,
}

impl<P: Platform> Threads<P> {
    pub const fn new(platform: P) -> Self {
        Self {
            platform,
            contexts: Mutex::new(BTreeMap::new()),
            next_id: AtomicU64::new(1),
            finished: Mutex::new(VecDeque::new()),
            finished_ready: Condvar::new(),
            cleaner: Mutex::new(None),
        }
    }

    /// How many threads were ever created.
    pub fn threads_created(&self) -> u64 {
        self.next_id.load(Ordering::Relaxed) - 1
    }

    /// The calling game thread's context id.
    pub fn current_context(&self, mem: &GuestMemory) -> u64 {
        context_id(mem, THREAD_SELF.get())
    }

    pub fn platform(&self) -> &P {
        &self.platform
    }

    fn context(&self, id: u64) -> Arc<Context> {
        match lock(&self.contexts).get(&id) {
            Some(context) => context.clone(),
            None => fatal(&format!("no game thread context {id}")),
        }
    }

    /// Wakes the host thread of `t`.
    fn resume_thread(&self, mem: &GuestMemory, t: Ptr) {
        self.context(context_id(mem, t)).running.signal();
    }

    /// Waits until this thread is resumed; ends it if it was destroyed (or its `OSThread`
    /// recreated) meanwhile.
    fn wait_for_resumed(&self, sched: &Scheduler<Self>, mem: &GuestMemory, id: u64) {
        self.context(id).running.wait();
        if context_id(mem, self.this_thread()) != id {
            sched.destroy_thread(mem, 0);
        }
    }

    fn run_next_thread(&self, sched: &Scheduler<Self>, mem: &GuestMemory) {
        if sched.thread_queue_empty(mem, RUNNING_QUEUE) {
            fatal("No threads left to run!");
        }
        let next = sched.thread_queue_pop(mem, RUNNING_QUEUE);
        self.resume_thread(mem, next);
    }

    /// Queues a finished thread's context for the cleaner thread.
    fn cleanup_thread(&self, id: u64) {
        lock(&self.finished).push_back(id);
        self.finished_ready.notify_one();
    }

    /// The cleaner thread: joins finished host threads until the game exits.
    fn clean(&self) {
        while !self.platform.exited() {
            let (mut finished, _) = self
                .finished_ready
                .wait_timeout_while(lock(&self.finished), Duration::from_millis(10), |f| {
                    f.is_empty()
                })
                .unwrap_or_else(|e| e.into_inner());
            let Some(id) = finished.pop_front() else {
                continue;
            };
            drop(finished);
            let context = lock(&self.contexts).remove(&id);
            if let Some(handle) = context.and_then(|c| lock(&c.host_thread).take()) {
                let _ = handle.join();
            }
        }
    }
}

impl<P: Platform> Host for Threads<P> {
    fn this_thread(&self) -> Ptr {
        THREAD_SELF.get()
    }

    fn is_game_thread(&self) -> bool {
        IS_GAME_THREAD.get()
    }

    fn events(&self) -> Option<&dyn GameEvents> {
        self.platform.events()
    }

    fn waits(&self, mem: &GuestMemory, wait: Wait) {
        self.platform.waits(self.current_context(mem), wait);
    }

    fn run_next_thread_and_wait(&self, sched: &Scheduler<Self>, mem: &GuestMemory) {
        let id = context_id(mem, self.this_thread());
        self.run_next_thread(sched, mem);
        self.wait_for_resumed(sched, mem, id);
    }

    fn resume_thread_and_wait(&self, sched: &Scheduler<Self>, mem: &GuestMemory, t: Ptr) {
        let id = context_id(mem, self.this_thread());
        self.resume_thread(mem, t);
        self.wait_for_resumed(sched, mem, id);
    }
}

/// The context id stored in `t`.
fn context_id(mem: &GuestMemory, t: Ptr) -> u64 {
    let low = mem.read_u32(field(t, thread::CONTEXT));
    let high = mem.read_u32(field(t, thread::CONTEXT + 4));
    u64::from(high) << 32 | u64::from(low)
}

fn set_context_id(mem: &GuestMemory, t: Ptr, id: u64) {
    mem.write_u32(field(t, thread::CONTEXT), id as u32);
    mem.write_u32(field(t, thread::CONTEXT + 4), (id >> 32) as u32);
}

fn state(mem: &GuestMemory, t: Ptr) -> u16 {
    mem.read_u16(field(t, thread::STATE))
}

/// Ends the process with a message, as the C++'s uncaught exceptions do.
fn fatal(message: &str) -> ! {
    eprintln!("recomp-runtime: {message}");
    std::process::abort()
}

impl<P: Platform> Scheduler<Threads<P>> {
    /// `ultramodern::set_main_thread`: marks the calling host thread as the game's main thread.
    pub fn set_main_thread(&self) {
        IS_GAME_THREAD.set(true);
    }

    /// Starts the thread that joins finished game threads (`ultramodern::init_thread_cleanup`).
    pub fn init_thread_cleanup(&'static self) {
        let handle = std::thread::Builder::new()
            .name("Thread Cleaner".into())
            .spawn(move || self.host.clean())
            .expect("spawn the thread cleaner");
        *lock(&self.host.cleaner) = Some(handle);
    }

    /// Waits for the cleaner thread, which ends once the game exits.
    pub fn join_thread_cleaner_thread(&self) {
        let handle = lock(&self.host.cleaner).take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }

    /// `osCreateThread(t, id, entry, arg, sp, pri)`: sets up `t` and its host thread, which
    /// waits to be started.
    #[allow(clippy::too_many_arguments)]
    pub fn create_thread(
        &'static self,
        mem: GuestMemory<'static>,
        t: Ptr,
        id: i32,
        entry: Ptr,
        arg: Ptr,
        sp: Ptr,
        pri: i32,
    ) {
        mem.write_u32(field(t, thread::NEXT), 0);
        mem.write_u32(field(t, thread::QUEUE), 0);
        mem.write_u32(field(t, thread::PRIORITY), pri as u32);
        mem.write_u32(field(t, thread::ID), id as u32);
        set_state(&mem, t, ThreadState::Stopped);
        // The first stack frame.
        mem.write_u32(field(t, thread::SP), sp.wrapping_sub(0x10) as u32);

        let context_id = self.host.next_id.fetch_add(1, Ordering::Relaxed);
        let context = Arc::new(Context::default());
        lock(&self.host.contexts).insert(context_id, context.clone());
        set_context_id(&mem, t, context_id);

        let name = self
            .host
            .platform
            .game_thread_name(&mem, t)
            .replace('\0', " ");
        let handle = std::thread::Builder::new()
            .name(name)
            .stack_size(GAME_THREAD_STACK)
            .spawn(move || self.thread_main(mem, t, entry, arg, context_id))
            .expect("spawn a game thread");
        *lock(&context.host_thread) = Some(handle);

        // Wait until the thread is ready to be started.
        context.initialized.wait();
    }

    fn thread_main(&self, mem: GuestMemory<'static>, t: Ptr, entry: Ptr, arg: Ptr, id: u64) {
        THREAD_SELF.set(t);
        THREAD_ID.set(id);
        IS_GAME_THREAD.set(true);
        self.host.context(id).initialized.signal();

        // Wait to be started.
        catch_terminated(|| self.host.wait_for_resumed(self, &mem, id));

        // Unless the thread was destroyed or recreated before it started, run it.
        if context_id(&mem, t) == id {
            let sp = mem.read_i32(field(t, thread::SP));
            catch_terminated(|| self.host.platform.run_thread_function(&mem, entry, sp, arg));
        }

        self.thread_ended(&mem, t, id);
        self.host.cleanup_thread(id);
    }

    /// If the thread returned or ended itself (rather than being destroyed or replaced by
    /// another), it's gone now: lets the next one run.
    fn thread_ended(&self, mem: &GuestMemory, t: Ptr, id: u64) {
        if context_id(mem, t) == id {
            set_context_id(mem, t, 0);
            self.host.run_next_thread(self, mem);
        }
    }

    /// Ends the calling game thread, or the game's entry point on the main thread.
    fn terminate_this_thread(&self, mem: &GuestMemory) -> ! {
        #[cfg(panic = "unwind")]
        {
            let _ = mem;
            unwind_this_thread()
        }
        #[cfg(not(panic = "unwind"))]
        {
            let t = self.host.this_thread();
            if t != 0 {
                self.thread_ended(mem, t, THREAD_ID.get());
            }
            loop {
                std::thread::park();
            }
        }
    }

    /// `osStartThread(t)`.
    pub fn start_thread(&self, mem: &GuestMemory, t: Ptr) {
        if self.host.this_thread() != 0 {
            // From a game thread: queue it, and run it now if it has a higher priority.
            self.schedule_running_thread(mem, t);
            self.check_running_queue(mem);
        } else {
            // From the main thread: start it right away; both keep running.
            set_state(mem, t, ThreadState::Queued);
            self.host.resume_thread(mem, t);
            // On an N64 this call never returns: the boot code isn't a thread, so nothing
            // comes back to it. In lockstep mode it must not run on beside the new thread.
            if self.host.events().is_some() {
                self.terminate_this_thread(mem);
            }
        }
    }

    /// `osStopThread(t)`: only a thread stopping itself (`t` null or itself) does anything.
    pub fn stop_thread(&self, mem: &GuestMemory, t: Ptr) {
        let this = self.host.this_thread();
        let t = if t == 0 { this } else { t };
        if t == this {
            self.waits(mem, Wait::Stopped);
            self.host.run_next_thread_and_wait(self, mem);
        }
    }

    /// `osDestroyThread(t)`: a thread destroying itself (`t` null or itself) ends here;
    /// another one is taken off its queue and ends when it next wakes.
    pub fn destroy_thread(&self, mem: &GuestMemory, t: Ptr) {
        let this = self.host.this_thread();
        let t = if t == 0 { this } else { t };
        if t == this {
            self.terminate_this_thread(mem);
        }
        if state(mem, t) != ThreadState::Stopped as u16 {
            let queue = mem.read_i32(field(t, thread::QUEUE));
            self.thread_queue_remove(mem, queue, t);
        }
        let id = context_id(mem, t);
        if id != 0 {
            set_context_id(mem, t, 0);
            self.host.context(id).running.signal();
        }
    }

    /// `osSetThreadPri(t, pri)` (`t` null for this thread).
    pub fn set_thread_pri(&self, mem: &GuestMemory, t: Ptr, pri: i32) {
        let t = if t == 0 { self.host.this_thread() } else { t };
        if priority(mem, t) == pri {
            return;
        }
        mem.write_u32(field(t, thread::PRIORITY), pri as u32);
        if t != self.host.this_thread() && state(mem, t) != ThreadState::Stopped as u16 {
            // Requeue it at its new priority.
            let queue = mem.read_i32(field(t, thread::QUEUE));
            self.thread_queue_remove(mem, queue, t);
            self.thread_queue_insert(mem, queue, t);
        }
        self.check_running_queue(mem);
    }

    /// `osGetThreadPri(t)` (`t` null for this thread).
    pub fn get_thread_pri(&self, mem: &GuestMemory, t: Ptr) -> i32 {
        let t = if t == 0 { self.host.this_thread() } else { t };
        priority(mem, t)
    }

    /// `osGetThreadId(t)` (`t` null for this thread).
    pub fn get_thread_id(&self, mem: &GuestMemory, t: Ptr) -> i32 {
        let t = if t == 0 { self.host.this_thread() } else { t };
        mem.read_i32(field(t, thread::ID))
    }
}

/// Runs the game's entry point on the main thread, which can end itself like any game thread
/// (the C++ catches `thread_terminated` around it).
pub fn run_entrypoint(f: impl FnOnce()) {
    catch_terminated(f);
}
