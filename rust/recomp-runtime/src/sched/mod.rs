//! The game-thread scheduler: ultramodern's thread queues (`threadqueue.cpp`), run-queue
//! decisions (`scheduling.cpp`) and message queues (`mesgqueue.cpp`).
//!
//! The scheduler's state lives in guest memory (`OSThread`, `OSMesgQueue`), except the head
//! of the running queue and the queue of messages sent from host threads. Only one game
//! thread runs at a time, so the guest-memory structures have a single writer; host threads
//! (VI, timers, the RSP) never touch them and post to the external queue instead.
//!
//! Starting, pausing and resuming host threads is the [`Host`]'s job: still `threads.cpp` in
//! the game build, a scripted stand-in in tests.
//!
//! The behavior is the C++'s, bugs included; see [`Scheduler::thread_queue_remove`].

pub mod events;
mod mesg;
pub mod tasks;
pub mod threads;
pub mod timer;

use std::sync::atomic::{AtomicI32, Ordering};

use recomp_abi::{Gpr, GuestMemory};

pub use mesg::{ExternalMessages, create_mesg_queue};

/// A guest pointer, as the C++'s `PTR(x)` (`int32_t`).
pub type Ptr = i32;

/// The running queue's stand-in address (`ultramodern::running_queue`, `(PTR)-1`). Its head
/// is kept outside guest memory.
pub const RUNNING_QUEUE: Ptr = -1;

/// libultra's `OS_MESG_NOBLOCK` and `OS_MESG_BLOCK`.
pub const OS_MESG_NOBLOCK: i32 = 0;
pub const OS_MESG_BLOCK: i32 = 1;

/// `OSThreadState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum ThreadState {
    Stopped = 0,
    Queued = 1,
    Running = 2,
    Blocked = 3,
}

/// Guest offsets of `OSThread` fields (ultramodern's `ultra64.h`). The C++ declares `flags`
/// before `state` because it reads them from byte-swapped memory; at guest addresses, `state`
/// comes first.
pub mod thread {
    pub const NEXT: i64 = 0x00;
    pub const PRIORITY: i64 = 0x04;
    pub const QUEUE: i64 = 0x08;
    pub const STATE: i64 = 0x10;
    pub const ID: i64 = 0x14;
    /// The host-side thread context: a native 8-byte pointer in the C++.
    pub const CONTEXT: i64 = 0x20;
    pub const SP: i64 = 0x28;
}

/// The address of `field` in the guest structure at `ptr`, as `TO_PTR(...)->field`.
pub fn field(ptr: Ptr, field: i64) -> Gpr {
    (ptr as i64).wrapping_add(field) as u64
}

/// What the scheduler needs from whoever owns the host threads.
pub trait Host: Sized {
    /// The running game thread's `OSThread` (`ultramodern::this_thread`); null on the main
    /// thread before any game thread starts.
    fn this_thread(&self) -> Ptr;
    /// Whether the calling host thread is a game thread.
    fn is_game_thread(&self) -> bool;
    /// Pops the running queue, starts that thread and pauses this one until it's resumed.
    fn run_next_thread_and_wait(&self, sched: &Scheduler<Self>, mem: &GuestMemory);
    /// Resumes `t` and pauses this thread until it's resumed.
    fn resume_thread_and_wait(&self, sched: &Scheduler<Self>, mem: &GuestMemory, t: Ptr);

    /// The events this host runs on the game threads in lockstep mode, if that is on
    /// (`crate::cxx::lockstep`). Then no host thread sends messages: the events post them.
    fn events(&self) -> Option<&dyn GameEvents> {
        None
    }
    /// This thread is about to wait there, in lockstep mode.
    fn waits(&self, _mem: &GuestMemory, _wait: Wait) {}
}

/// Where a game thread waits, with what it still needs once it goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    /// In `pause_self`, running the events.
    Events,
    /// For room in this message queue.
    Send(Ptr),
    /// For a message from the first, to store at the second.
    Receive(Ptr, Ptr),
    /// Stopped by itself.
    Stopped,
}

/// Events on a virtual clock, run by whichever game thread is running.
pub trait GameEvents {
    /// Runs every event due by now, after a little time passes for the call that asked.
    fn run_due(&self, mem: &GuestMemory);
    /// Moves the clock to the next event and runs it.
    fn run_next(&self, mem: &GuestMemory);
    /// As [`Self::run_next`] if the event is due within `millis` ms of `since`; otherwise moves
    /// the clock there and returns false.
    fn run_next_within(&self, mem: &GuestMemory, since: u64, millis: u32) -> bool;
    /// The virtual clock.
    fn now(&self) -> u64;
}

/// Where a thread queue keeps a link: the running queue's head, or a guest word (a queue's
/// head or a thread's `next`). The C++'s `PTR(OSThread)*`.
#[derive(Clone, Copy)]
enum Link {
    Running,
    Guest(Gpr),
}

/// The scheduler's state outside guest memory, with the host it drives.
pub struct Scheduler<H> {
    host: H,
    running_queue: AtomicI32,
    external: ExternalMessages,
}

impl<H: Host> Scheduler<H> {
    pub const fn new(host: H) -> Self {
        Self {
            host,
            running_queue: AtomicI32::new(0),
            external: ExternalMessages::new(),
        }
    }

    pub fn host(&self) -> &H {
        &self.host
    }

    /// The thread at the head of the running queue (for tests and diagnostics).
    pub fn running_queue_head(&self) -> Ptr {
        self.running_queue.load(Ordering::Relaxed)
    }

    // ---- threadqueue.cpp ----

    fn link(queue: Ptr) -> Link {
        if queue == RUNNING_QUEUE {
            Link::Running
        } else {
            Link::Guest(field(queue, 0))
        }
    }

    fn get(&self, mem: &GuestMemory, link: Link) -> Ptr {
        match link {
            Link::Running => self.running_queue.load(Ordering::Relaxed),
            Link::Guest(addr) => mem.read_i32(addr),
        }
    }

    fn set(&self, mem: &GuestMemory, link: Link, value: Ptr) {
        match link {
            Link::Running => self.running_queue.store(value, Ordering::Relaxed),
            Link::Guest(addr) => mem.write_u32(addr, value as u32),
        }
    }

    /// Inserts `t` into `queue` after every thread of higher priority, ahead of those with the
    /// same priority (so the last one queued among equals runs first).
    pub fn thread_queue_insert(&self, mem: &GuestMemory, queue: Ptr, t: Ptr) {
        let priority = priority(mem, t);
        let mut cur = Self::link(queue);
        loop {
            let at = self.get(mem, cur);
            if at == 0 || self::priority(mem, at) <= priority {
                break;
            }
            cur = Link::Guest(field(at, thread::NEXT));
        }
        mem.write_u32(field(t, thread::NEXT), self.get(mem, cur) as u32);
        mem.write_u32(field(t, thread::QUEUE), queue as u32);
        self.set(mem, cur, t);
    }

    /// Removes and returns the head of `queue`, which must not be empty.
    pub fn thread_queue_pop(&self, mem: &GuestMemory, queue: Ptr) -> Ptr {
        let link = Self::link(queue);
        let t = self.get(mem, link);
        self.set(mem, link, mem.read_i32(field(t, thread::NEXT)));
        mem.write_u32(field(t, thread::QUEUE), 0);
        t
    }

    /// The C++'s `thread_queue_remove`, which only ever looks at the head of `queue`: it
    /// removes `t` if `t` is the head (leaving `t`'s `queue` field set), returns false if the
    /// queue is null or the head is the last thread, and otherwise never returns. Kept as is
    /// for now; the port matches the C++ before anything changes.
    pub fn thread_queue_remove(&self, mem: &GuestMemory, queue: Ptr, t: Ptr) -> bool {
        let mut cur = queue;
        while cur != 0 {
            let link = Self::link(queue);
            let head = self.get(mem, link);
            if head == t {
                self.set(mem, link, mem.read_i32(field(head, thread::NEXT)));
                return true;
            }
            cur = mem.read_i32(field(head, thread::NEXT));
        }
        false
    }

    pub fn thread_queue_empty(&self, mem: &GuestMemory, queue: Ptr) -> bool {
        self.get(mem, Self::link(queue)) == 0
    }

    pub fn thread_queue_peek(&self, mem: &GuestMemory, queue: Ptr) -> Ptr {
        self.get(mem, Self::link(queue))
    }

    // ---- scheduling.cpp ----

    /// Queues `t` to run.
    pub fn schedule_running_thread(&self, mem: &GuestMemory, t: Ptr) {
        self.thread_queue_insert(mem, RUNNING_QUEUE, t);
        set_state(mem, t, ThreadState::Queued);
    }

    /// Tells the host where this thread waits, if it needs to know.
    fn waits(&self, mem: &GuestMemory, wait: Wait) {
        if self.host.events().is_some() {
            self.host.waits(mem, wait);
        }
    }

    fn swap_to_thread(&self, mem: &GuestMemory, to: Ptr) {
        let this = self.host.this_thread();
        self.thread_queue_insert(mem, RUNNING_QUEUE, this);
        set_state(mem, this, ThreadState::Queued);
        self.host.resume_thread_and_wait(self, mem, to);
    }

    /// Hands over to the first queued thread if it has a higher priority than this one.
    pub fn check_running_queue(&self, mem: &GuestMemory) {
        if self.thread_queue_empty(mem, RUNNING_QUEUE) {
            return;
        }
        let next = self.thread_queue_peek(mem, RUNNING_QUEUE);
        let this = self.host.this_thread();
        if priority(mem, next) > priority(mem, this) {
            self.thread_queue_pop(mem, RUNNING_QUEUE);
            self.swap_to_thread(mem, next);
        }
    }

    /// `pause_self`: forever waits for a message from a host thread, then lets a
    /// higher-priority thread run.
    pub fn pause_self(&self, mem: &GuestMemory) -> ! {
        self.waits(mem, Wait::Events);
        loop {
            self.yield_self(mem);
        }
    }

    /// `yield_self`: waits for one message from a host thread, then lets a higher-priority
    /// thread run.
    pub fn yield_self(&self, mem: &GuestMemory) {
        self.wait_for_external_message(mem);
        self.check_running_queue(mem);
    }

    /// `osYieldThread`: does nothing (as librecomp's), except in lockstep mode, where a loop
    /// that yields until something happens would otherwise stop the clock it waits on.
    pub fn yield_thread(&self, mem: &GuestMemory) {
        if self.host.events().is_some() {
            self.dequeue_external_messages(mem);
            self.check_running_queue(mem);
        }
    }

    /// `yield_self_1ms`: as [`Self::yield_self`], waiting at most 1 ms.
    pub fn yield_self_1ms(&self, mem: &GuestMemory) {
        self.wait_for_external_message_timed(mem, 1);
        self.check_running_queue(mem);
    }
}

/// A thread's priority.
pub fn priority(mem: &GuestMemory, t: Ptr) -> i32 {
    mem.read_i32(field(t, thread::PRIORITY))
}

pub fn set_state(mem: &GuestMemory, t: Ptr, state: ThreadState) {
    mem.write_u16(field(t, thread::STATE), state as u16);
}
