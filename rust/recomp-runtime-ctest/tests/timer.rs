//! recomp-runtime's clock and timers (`sched::timer`) against a verbatim copy of
//! ultramodern's `timer.cpp` (`c/timer_reference.cpp`).
//!
//! The tick conversions are compared exactly over random inputs. The timer threads run on
//! the real clock, so the scenario compares which messages arrive in which order, with every
//! deadline at least 10 ms from any other, run on the Rust and the C++ side by side. Guest
//! memory must match afterwards, apart from the timestamps, which depend on when each step ran.

use std::sync::atomic::AtomicU32;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use recomp_abi::GuestMemory;
use recomp_runtime::sched::Ptr;
use recomp_runtime::sched::timer::{Clock, TimerHost, Timers};
use recomp_runtime_ctest::harness::Rng;

unsafe extern "C" {
    fn ctest_timer_set_host(user: *mut (), send: extern "C" fn(*mut (), i32, i32, i32));
    fn ctest_timer_init(rdram: *mut u8);
    fn ctest_timer_set(
        rdram: *mut u8,
        t: i32,
        countdown: u64,
        interval: u64,
        mq: i32,
        msg: i32,
    ) -> i32;
    fn ctest_timer_stop(rdram: *mut u8, t: i32) -> i32;
    fn ctest_timer_get_time() -> u64;
    fn ctest_timer_set_time(t: u64);
    fn ctest_timer_duration_to_ticks(nanos: u64) -> u64;
    fn ctest_timer_ticks_to_micros(ticks: u64) -> u64;
    fn ctest_timer_speed() -> u32;
}

/// Ticks per millisecond.
const MS: u64 = 46_875;
const MEMORY_WORDS: usize = 0x1000;
const TIMERS: usize = 6;

/// Timer `k`'s guest address (`OSTimer` is 0x20 bytes).
fn timer_at(k: usize) -> Ptr {
    (0x8000_0100_u32 + 0x40 * k as u32) as Ptr
}

fn memory() -> &'static [AtomicU32] {
    Box::leak((0..MEMORY_WORDS).map(|_| AtomicU32::new(0)).collect())
}

/// Messages each side's timer thread sent: (mq, msg, flags).
type Log = Mutex<Vec<(i32, i32, i32)>>;

struct RustHost(&'static Log);

impl TimerHost for RustHost {
    fn send_mesg(&self, _mem: &GuestMemory, mq: Ptr, msg: i32) {
        self.0.lock().unwrap().push((mq, msg, 0));
    }
}

extern "C" fn cpp_send(user: *mut (), mq: i32, msg: i32, flags: i32) {
    // SAFETY: `user` is the leaked C++ log.
    let log = unsafe { &*user.cast::<Log>() };
    log.lock().unwrap().push((mq, msg, flags));
}

#[test]
fn tick_conversions_match_the_cpp() {
    let clock = Clock::new();
    assert_eq!(
        clock.speed_multiplier(),
        1,
        "run the tests without RECOMP_SPEED"
    );
    // SAFETY: plain functions of their arguments.
    assert_eq!(unsafe { ctest_timer_speed() }, 1);
    let mut rng = Rng(0x7131);
    for i in 0..200_000 {
        // Small values (where truncation shows) and large ones (hours of play, and beyond).
        let bits = 1 + rng.below(if i % 2 == 0 { 24 } else { 54 });
        let n = rng.next_u64() >> (64 - bits);
        // SAFETY: as above.
        let (ticks, micros) = unsafe {
            (
                ctest_timer_duration_to_ticks(n),
                ctest_timer_ticks_to_micros(n),
            )
        };
        assert_eq!(
            clock.duration_to_ticks(Duration::from_nanos(n)),
            ticks,
            "{n} ns"
        );
        assert_eq!(
            clock.ticks_to_duration(n).as_micros() as u64,
            micros,
            "{n} ticks"
        );
    }
}

/// One step of the scenario, `at` milliseconds in.
#[derive(Clone, Copy, Debug)]
enum Step {
    Set {
        k: usize,
        countdown_ms: u64,
        interval_ms: u64,
        mq: i32,
        msg: i32,
    },
    Stop {
        k: usize,
    },
}

/// Deadlines (from the start) in milliseconds, all at least 10 ms apart: timer 0 repeats at
/// 40, 80 and 120 and is stopped before 160; 1 fires at 50 and, set again, at 190; 2 at 65;
/// 3 at 130; 4 is stopped before its 100; 5 has no countdown, so its interval is its first
/// delay too: 90, 180, stopped before 270.
const EXPECTED: [i32; 9] = [10, 11, 12, 10, 15, 10, 13, 15, 21];

fn scenario() -> Vec<(u64, Step)> {
    use Step::*;
    let mq = |k: usize| 0x8000_0800_u32 as i32 + 0x20 * k as i32;
    vec![
        (
            0,
            Set {
                k: 0,
                countdown_ms: 40,
                interval_ms: 40,
                mq: mq(0),
                msg: 10,
            },
        ),
        (
            0,
            Set {
                k: 1,
                countdown_ms: 50,
                interval_ms: 0,
                mq: mq(1),
                msg: 11,
            },
        ),
        (
            0,
            Set {
                k: 4,
                countdown_ms: 100,
                interval_ms: 0,
                mq: mq(1),
                msg: 14,
            },
        ),
        (
            0,
            Set {
                k: 5,
                countdown_ms: 0,
                interval_ms: 90,
                mq: mq(2),
                msg: 15,
            },
        ),
        (
            20,
            Set {
                k: 2,
                countdown_ms: 45,
                interval_ms: 0,
                mq: mq(0),
                msg: 12,
            },
        ),
        (
            25,
            Set {
                k: 3,
                countdown_ms: 105,
                interval_ms: 0,
                mq: mq(2),
                msg: 13,
            },
        ),
        (90, Stop { k: 4 }),
        (140, Stop { k: 0 }),
        (
            170,
            Set {
                k: 1,
                countdown_ms: 20,
                interval_ms: 0,
                mq: mq(1),
                msg: 21,
            },
        ),
        (200, Stop { k: 5 }),
    ]
}

const END_MS: u64 = 260;

trait Side: Sync {
    fn set(&self, t: Ptr, countdown: u64, interval: u64, mq: i32, msg: i32) -> i32;
    fn stop(&self, t: Ptr) -> i32;
}

struct RustSide {
    timers: &'static Timers<RustHost>,
    mem: &'static GuestMemory<'static>,
}

impl Side for RustSide {
    fn set(&self, t: Ptr, countdown: u64, interval: u64, mq: i32, msg: i32) -> i32 {
        self.timers
            .set_timer(self.mem, t, countdown, interval, mq, msg)
    }
    fn stop(&self, t: Ptr) -> i32 {
        self.timers.stop_timer(t)
    }
}

struct CppSide {
    mem: &'static GuestMemory<'static>,
}

impl Side for CppSide {
    fn set(&self, t: Ptr, countdown: u64, interval: u64, mq: i32, msg: i32) -> i32 {
        // SAFETY: the timer is in the side's guest memory.
        unsafe { ctest_timer_set(self.mem.as_ptr(), t, countdown, interval, mq, msg) }
    }
    fn stop(&self, t: Ptr) -> i32 {
        // SAFETY: as above.
        unsafe { ctest_timer_stop(self.mem.as_ptr(), t) }
    }
}

/// Runs the scenario on both sides at once, from the same start.
fn run_both(rust: &RustSide, cpp: &CppSide) -> (Vec<i32>, Vec<i32>) {
    let start = Instant::now();
    let mut results = (Vec::new(), Vec::new());
    for (at, step) in scenario() {
        let when = start + Duration::from_millis(at);
        std::thread::sleep(when.saturating_duration_since(Instant::now()));
        for (side, out) in [
            (rust as &dyn Side, &mut results.0),
            (cpp as &dyn Side, &mut results.1),
        ] {
            out.push(match step {
                Step::Set {
                    k,
                    countdown_ms,
                    interval_ms,
                    mq,
                    msg,
                } => side.set(timer_at(k), countdown_ms * MS, interval_ms * MS, mq, msg),
                Step::Stop { k } => side.stop(timer_at(k)),
            });
        }
    }
    std::thread::sleep(
        (start + Duration::from_millis(END_MS)).saturating_duration_since(Instant::now()),
    );
    results
}

#[test]
fn timers_fire_like_the_cpp() {
    static RUST_LOG: Log = Mutex::new(Vec::new());
    static CPP_LOG: Log = Mutex::new(Vec::new());
    static RUST_TIMERS: OnceLock<Timers<RustHost>> = OnceLock::new();

    let rust_mem: &'static GuestMemory<'static> = Box::leak(Box::new(GuestMemory::new(memory())));
    let cpp_mem: &'static GuestMemory<'static> = Box::leak(Box::new(GuestMemory::new(memory())));
    let timers = RUST_TIMERS.get_or_init(|| Timers::new(RustHost(&RUST_LOG)));
    timers.init(rust_mem);
    // SAFETY: the log is static; the C++ timer thread starts once, in this test.
    unsafe {
        ctest_timer_set_host((&raw const CPP_LOG).cast_mut().cast(), cpp_send);
        ctest_timer_init(cpp_mem.as_ptr());
    }

    let (rust_returns, cpp_returns) = run_both(
        &RustSide {
            timers,
            mem: rust_mem,
        },
        &CppSide { mem: cpp_mem },
    );
    assert_eq!(rust_returns, cpp_returns, "return values");

    let rust_log = RUST_LOG.lock().unwrap().clone();
    let cpp_log = CPP_LOG.lock().unwrap().clone();
    let msgs = |log: &[(i32, i32, i32)]| log.iter().map(|m| m.1).collect::<Vec<_>>();
    eprintln!("fired: {:?}", msgs(&cpp_log));
    assert_eq!(
        msgs(&cpp_log),
        EXPECTED,
        "the C++ (is the machine too busy for 10 ms?)"
    );
    assert_eq!(rust_log, cpp_log, "messages sent, in order");

    // Guest memory: everything but the two words of each timestamp.
    for k in 0..TIMERS {
        for offset in (0..0x20).step_by(4) {
            let addr = (timer_at(k) as i64 + offset) as u64;
            let (r, c) = (rust_mem.read_u32(addr), cpp_mem.read_u32(addr));
            if offset == 0x10 || offset == 0x14 {
                assert_eq!(
                    r == 0,
                    c == 0,
                    "timer {k} timestamp word {offset:#x} set on one side only"
                );
            } else {
                assert_eq!(r, c, "timer {k} at {offset:#x}");
            }
        }
    }

    // The timer thread ends on request, with timers still active (the game's shutdown), so
    // none fires after librecomp frees RDRAM.
    timers.stop();
}

#[test]
fn set_time_offsets_get_time_like_the_cpp() {
    let clock = Clock::new();
    for target in [0, 1_000, 5 * MS, u64::MAX - 1] {
        clock.set_time(target);
        // SAFETY: the C++ clock is a plain static.
        unsafe { ctest_timer_set_time(target) };
        let rust = clock.get_time().wrapping_sub(target);
        // SAFETY: as above.
        let cpp = unsafe { ctest_timer_get_time() }.wrapping_sub(target);
        // Both have counted up from `target` by about the time between the two calls.
        assert!(rust < MS && cpp < MS, "{target}: rust +{rust}, C++ +{cpp}");
    }
}
