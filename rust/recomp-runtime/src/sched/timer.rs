//! The game clock and timers (`timer.cpp`): `osGetCount`, `osGetTime`, `osSetTime`,
//! `osSetTimer`, `osStopTimer`, and the host thread that fires timers.
//!
//! Time is counted in N64 CPU counter ticks (46,875 per millisecond) since the runtime
//! started, times the speed multiplier. `RECOMP_SPEED=<n>` (1 to 64) runs the clock and the VI
//! interrupts `n` times faster for testing; unset, it's 1, as in upstream N64ModernRuntime.
//!
//! The timer thread keeps the active timers ordered by timestamp, then address, and fires the
//! first when its time comes, sending its message without blocking; a timer with an interval
//! is reloaded from the time it fired. `osSetTimer` and `osStopTimer` reach the thread through
//! a queue, which wakes it to re-sort.
//!
//! One difference from the C++: its `std::set` compares timers by the timestamps in guest
//! memory as they are at each comparison, so setting a timer again while it is active corrupts
//! the set's order. Here each entry keeps the timestamp it was inserted with. Where the C++ set
//! stays consistent the two behave the same.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use recomp_abi::{Gpr, GuestMemory};

use super::{Ptr, field};
use crate::sync::{BlockingQueue, lock};

/// Guest offsets of `OSTimer` fields. The two `OSTime`s are host-endian `uint64_t`s in the
/// C++ struct, so in byte-swapped RDRAM their low word comes first (see [`read_host_u64`]).
pub mod os_timer {
    pub const INTERVAL: i64 = 0x08;
    pub const TIMESTAMP: i64 = 0x10;
    pub const MQ: i64 = 0x18;
    pub const MSG: i64 = 0x1C;
}

/// CPU counter ticks per millisecond at normal speed.
const COUNTER_PER_MS: u64 = 46_875;

/// A `uint64_t` the C++ keeps in guest memory: on a little-endian host its low word is at the
/// lower address.
pub fn read_host_u64(mem: &GuestMemory, addr: Gpr) -> u64 {
    u64::from(mem.read_u32(addr)) | u64::from(mem.read_u32(addr.wrapping_add(4))) << 32
}

pub fn write_host_u64(mem: &GuestMemory, addr: Gpr, value: u64) {
    mem.write_u32(addr, value as u32);
    mem.write_u32(addr.wrapping_add(4), (value >> 32) as u32);
}

/// `RECOMP_SPEED`, clamped to 1..=64; 1 when unset or not a number.
fn speed_from_env() -> u32 {
    std::env::var("RECOMP_SPEED")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map_or(1, |speed| speed.clamp(1, 64) as u32)
}

/// The runtime's clock: the start time, the speed multiplier and `osSetTime`'s offset.
pub struct Clock {
    start: OnceLock<Instant>,
    speed: OnceLock<u32>,
    /// Subtracted from the tick count for `osGetTime` (an `int64_t` in the C++, used as
    /// unsigned).
    ostime_offset: AtomicU64,
}

impl Clock {
    pub const fn new() -> Self {
        Self {
            start: OnceLock::new(),
            speed: OnceLock::new(),
            ostime_offset: AtomicU64::new(0),
        }
    }

    /// When the clock started: its first use (the C++ takes it at static initialization;
    /// `init_timers` touches it early).
    pub fn start(&self) -> Instant {
        *self.start.get_or_init(Instant::now)
    }

    pub fn speed_multiplier(&self) -> u32 {
        *self.speed.get_or_init(speed_from_env)
    }

    fn counter_per_ms(&self) -> u64 {
        COUNTER_PER_MS * u64::from(self.speed_multiplier())
    }

    pub fn since_start(&self) -> Duration {
        Instant::now().saturating_duration_since(self.start())
    }

    /// `duration_to_ticks`: whole microseconds, then ticks.
    pub fn duration_to_ticks(&self, duration: Duration) -> u64 {
        (duration.as_micros() as u64).wrapping_mul(self.counter_per_ms()) / 1000
    }

    /// `ticks_to_duration`: whole microseconds.
    pub fn ticks_to_duration(&self, ticks: u64) -> Duration {
        Duration::from_micros(ticks.wrapping_mul(1000) / self.counter_per_ms())
    }

    /// `time_now`: ticks since the start.
    pub fn ticks(&self) -> u64 {
        self.duration_to_ticks(self.since_start())
    }

    /// `osGetCount`: the tick count's low 32 bits.
    pub fn get_count(&self) -> u32 {
        self.ticks() as u32
    }

    /// `osGetTime`.
    pub fn get_time(&self) -> u64 {
        self.ticks()
            .wrapping_sub(self.ostime_offset.load(Ordering::Relaxed))
    }

    /// `osSetTime`.
    pub fn set_time(&self, time: u64) {
        self.ostime_offset
            .store(self.ticks().wrapping_sub(time), Ordering::Relaxed);
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self::new()
    }
}

/// Where fired timers' messages go: `osSendMesg(mq, msg, OS_MESG_NOBLOCK)` from a host thread.
pub trait TimerHost: Sync {
    fn send_mesg(&self, mem: &GuestMemory, mq: Ptr, msg: i32);
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Add(Ptr),
    Remove(Ptr),
    /// Ends the thread, before librecomp frees RDRAM (the C++ never stops its timer thread,
    /// so a timer firing during shutdown reads freed memory).
    Stop,
}

/// The clock, and the queue to the timer thread.
pub struct Timers<H> {
    host: H,
    clock: Clock,
    actions: BlockingQueue<Action>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

/// A timer in the active set: (timestamp, address). Timers with the same timestamp fire in
/// address order, as the C++ compares their host pointers.
type Entry = (u64, u32);

fn entry(mem: &GuestMemory, t: Ptr) -> Entry {
    (read_host_u64(mem, field(t, os_timer::TIMESTAMP)), t as u32)
}

/// Fills in the `OSTimer` at `t`, set at `now`; returns the ticks until it first fires.
pub fn write_timer(
    mem: &GuestMemory,
    t: Ptr,
    countdown: u64,
    interval: u64,
    mq: Ptr,
    msg: i32,
    now: u64,
) -> u64 {
    let delay = if countdown == 0 { interval } else { countdown };
    write_host_u64(mem, field(t, os_timer::TIMESTAMP), delay.wrapping_add(now));
    write_host_u64(mem, field(t, os_timer::INTERVAL), interval);
    mem.write_u32(field(t, os_timer::MQ), mq as u32);
    mem.write_u32(field(t, os_timer::MSG), msg as u32);
    delay
}

impl<H: TimerHost> Timers<H> {
    pub const fn new(host: H) -> Self {
        Self {
            host,
            clock: Clock::new(),
            actions: BlockingQueue::new(),
            thread: Mutex::new(None),
        }
    }

    pub fn clock(&self) -> &Clock {
        &self.clock
    }

    /// `osSetTimer(t, countdown, interval, mq, msg)`: fires after `countdown` ticks (after
    /// `interval` if `countdown` is 0), then every `interval` ticks unless that is 0. Returns 0.
    pub fn set_timer(
        &self,
        mem: &GuestMemory,
        t: Ptr,
        countdown: u64,
        interval: u64,
        mq: Ptr,
        msg: i32,
    ) -> i32 {
        write_timer(mem, t, countdown, interval, mq, msg, self.clock.ticks());
        self.actions.push(Action::Add(t));
        0
    }

    /// Sends timer `t`'s message, which is due, and sets its next time if it repeats; returns
    /// the interval then (lockstep mode).
    pub fn fire(&self, mem: &GuestMemory, t: Ptr, now: u64) -> Option<u64> {
        let mq = mem.read_i32(field(t, os_timer::MQ));
        let msg = mem.read_i32(field(t, os_timer::MSG));
        self.host.send_mesg(mem, mq, msg);
        let interval = read_host_u64(mem, field(t, os_timer::INTERVAL));
        if interval == 0 {
            return None;
        }
        let next = interval.wrapping_add(now);
        write_host_u64(mem, field(t, os_timer::TIMESTAMP), next);
        Some(interval)
    }

    /// `osStopTimer(t)`: always 0, as in the C++ (which doesn't wait to learn whether the timer
    /// was active).
    pub fn stop_timer(&self, t: Ptr) -> i32 {
        self.actions.push(Action::Remove(t));
        0
    }

    /// `init_timers`: starts the clock and the timer thread, which runs until the process ends.
    pub fn init(&'static self, mem: &'static GuestMemory<'static>) {
        self.clock.start();
        self.clock.speed_multiplier();
        let handle = std::thread::Builder::new()
            .name("Timer Thread".into())
            .spawn(move || self.run(mem))
            .expect("couldn't start the timer thread");
        *lock(&self.thread) = Some(handle);
    }

    /// Ends the timer thread and waits for it; no timer fires after this returns.
    pub fn stop(&self) {
        let handle = lock(&self.thread).take();
        if let Some(handle) = handle {
            self.actions.push(Action::Stop);
            let _ = handle.join();
        }
    }

    /// Applies `action`; false if it is [`Action::Stop`].
    fn process(mem: &GuestMemory, active: &mut BTreeSet<Entry>, action: Action) -> bool {
        match action {
            Action::Add(t) => {
                active.insert(entry(mem, t));
            }
            Action::Remove(t) => {
                active.remove(&entry(mem, t));
            }
            Action::Stop => return false,
        }
        true
    }

    /// The timer thread (`timer_thread`), until [`Timers::stop`].
    fn run(&self, mem: &GuestMemory) {
        let mut active = BTreeSet::new();
        loop {
            while let Some(action) = self.actions.try_pop() {
                if !Self::process(mem, &mut active, action) {
                    return;
                }
            }
            while active.is_empty() {
                let action = self.actions.pop();
                if !Self::process(mem, &mut active, action) {
                    return;
                }
            }

            let (_, addr) = active.pop_first().expect("not empty");
            let t = addr as Ptr;
            let timestamp = read_host_u64(mem, field(t, os_timer::TIMESTAMP));
            let due = self.clock.start() + self.clock.ticks_to_duration(timestamp);

            // Wait for the timer, unless an action comes first; then put the timer back
            // (first, in case the action removes it) and go round again.
            let now = Instant::now();
            if due >= now
                && let Some(action) = self.actions.pop_timeout(due - now)
            {
                active.insert(entry(mem, t));
                if !Self::process(mem, &mut active, action) {
                    return;
                }
                continue;
            }

            let mq = mem.read_i32(field(t, os_timer::MQ));
            let msg = mem.read_i32(field(t, os_timer::MSG));
            self.host.send_mesg(mem, mq, msg);
            let interval = read_host_u64(mem, field(t, os_timer::INTERVAL));
            if interval != 0 {
                write_host_u64(
                    mem,
                    field(t, os_timer::TIMESTAMP),
                    interval.wrapping_add(self.clock.ticks()),
                );
                active.insert(entry(mem, t));
            }
        }
    }
}
