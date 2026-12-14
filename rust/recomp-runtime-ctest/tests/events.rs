//! recomp-runtime's VI state, VI thread and event messages (`sched::events`) against a
//! verbatim copy of ultramodern's `events.cpp` (`c/events_reference.cpp`).
//!
//! Both VI threads run on a clock the test owns: each waits for the time of its next VI, and
//! the test moves both clocks on together (a little past that time, now and then several VIs
//! past it), then waits for both to park again. Between VIs the test makes the same random
//! `osVi*`, `osSetEventMesg` and completion calls on both sides, edits the game's VI modes in
//! guest memory, starts the game partway through, and changes the speed multiplier. After
//! every VI the messages sent, the registers handed to the screen, the VI count, the next wake
//! time and the framebuffer getters must match.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use recomp_abi::GuestMemory;
use recomp_runtime::sched::Ptr;
use recomp_runtime::sched::events::{Events, EventsHost, ViRegs, virtual_to_physical};
use recomp_runtime_ctest::harness::Rng;

#[repr(C)]
struct CppHost {
    user: *mut (),
    send: extern "C" fn(*mut (), i32, i32),
    vi_callback: extern "C" fn(*mut ()),
    now: extern "C" fn(*mut ()) -> u64,
    sleep_until: extern "C" fn(*mut (), u64),
    game_started: extern "C" fn(*mut ()) -> bool,
    speed: u32,
}

unsafe extern "C" {
    fn ctest_events_start(rdram: *mut u8, host: *const CppHost);
    fn ctest_events_stop();
    fn ctest_events_join();
    fn ctest_events_screen_update(out: *mut ViRegs) -> bool;
    fn ctest_events_total_vis() -> u64;
    fn ctest_events_set_event_mesg(rdram: *mut u8, event: u32, mq: i32, msg: i32);
    fn ctest_events_vi_set_event(rdram: *mut u8, mq: i32, msg: i32, count: u32);
    fn ctest_events_vi_swap_buffer(rdram: *mut u8, fb: i32);
    fn ctest_events_vi_set_mode(rdram: *mut u8, mode: i32);
    fn ctest_events_vi_set_special_features(func: u32);
    fn ctest_events_vi_black(active: u8);
    fn ctest_events_vi_repeat_line(active: u8);
    fn ctest_events_vi_next_framebuffer() -> i32;
    fn ctest_events_vi_current_framebuffer() -> i32;
    fn ctest_events_sp_complete();
    fn ctest_events_dp_complete();
    fn ctest_events_send_si(rdram: *mut u8);
    fn ctest_events_virtual_to_physical(addr: i32) -> u32;
}

const MEMORY_WORDS: usize = 0x400;
/// Three game VI modes (`OSViMode` is 0x50 bytes).
const MODES: [Ptr; 3] = [
    0x8000_0100_u32 as i32,
    0x8000_0200_u32 as i32,
    0x8000_0300_u32 as i32,
];
const STEPS: usize = 4000;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Entry {
    Send(i32, i32),
    ViCallback,
}

/// One side's clock, log and switches.
struct World {
    /// Nanoseconds since the start, and the time the VI thread is waiting for, if it is.
    clock: Mutex<(u64, Option<u64>)>,
    ticked: Condvar,
    log: Mutex<Vec<Entry>>,
    started: AtomicBool,
    speed: AtomicU32,
    exited: AtomicBool,
}

impl World {
    fn new() -> &'static World {
        Box::leak(Box::new(World {
            clock: Mutex::new((0, None)),
            ticked: Condvar::new(),
            log: Mutex::new(Vec::new()),
            started: AtomicBool::new(false),
            speed: AtomicU32::new(1),
            exited: AtomicBool::new(false),
        }))
    }

    fn now(&self) -> u64 {
        self.clock.lock().unwrap().0
    }

    fn sleep_until(&self, target: u64) {
        let mut clock = self.clock.lock().unwrap();
        clock.1 = Some(target);
        self.ticked.notify_all();
        clock = self.ticked.wait_while(clock, |c| c.0 < target).unwrap();
        clock.1 = None;
    }

    /// Waits until the VI thread is parked for a time still to come, and returns that time.
    fn parked(&self) -> u64 {
        let clock = self.clock.lock().unwrap();
        let clock = self
            .ticked
            .wait_while(clock, |c| !c.1.is_some_and(|w| w > c.0))
            .unwrap();
        clock.1.unwrap()
    }

    fn set_now(&self, now: u64) {
        self.clock.lock().unwrap().0 = now;
        self.ticked.notify_all();
    }

    fn push(&self, entry: Entry) {
        self.log.lock().unwrap().push(entry);
    }
}

struct RustHost(&'static World);

impl EventsHost for RustHost {
    fn since_start(&self) -> Duration {
        Duration::from_nanos(self.0.now())
    }
    fn sleep_until(&self, target: Duration) {
        self.0.sleep_until(target.as_nanos() as u64);
    }
    fn speed_multiplier(&self) -> u32 {
        self.0.speed.load(Ordering::SeqCst)
    }
    fn exited(&self) -> bool {
        self.0.exited.load(Ordering::SeqCst)
    }
    fn game_started(&self) -> bool {
        self.0.started.load(Ordering::SeqCst)
    }
    fn screen_update(&self, regs: &ViRegs) {
        SCREEN.lock().unwrap().push(*regs);
    }
    fn vi_callback(&self) {
        self.0.push(Entry::ViCallback);
    }
    fn send_mesg(&self, _mem: &GuestMemory, mq: Ptr, msg: i32) -> i32 {
        self.0.push(Entry::Send(mq, msg));
        0
    }
}

/// The Rust side's screen updates (the C++ keeps its own in its action queue).
static SCREEN: Mutex<Vec<ViRegs>> = Mutex::new(Vec::new());

fn world(user: *mut ()) -> &'static World {
    // SAFETY: `user` is the C++ side's leaked World.
    unsafe { &*user.cast::<World>() }
}
extern "C" fn cpp_send(user: *mut (), mq: i32, msg: i32) {
    world(user).push(Entry::Send(mq, msg));
}
extern "C" fn cpp_vi_callback(user: *mut ()) {
    world(user).push(Entry::ViCallback);
}
extern "C" fn cpp_now(user: *mut ()) -> u64 {
    world(user).now()
}
extern "C" fn cpp_sleep_until(user: *mut (), target: u64) {
    world(user).sleep_until(target);
}
extern "C" fn cpp_game_started(user: *mut ()) -> bool {
    world(user).started.load(Ordering::SeqCst)
}

fn memory() -> &'static GuestMemory<'static> {
    let words: &'static [AtomicU32] =
        Box::leak((0..MEMORY_WORDS).map(|_| AtomicU32::new(0)).collect());
    Box::leak(Box::new(GuestMemory::new(words)))
}

fn cpp_screen_updates() -> Vec<ViRegs> {
    let mut out = Vec::new();
    let mut regs = ViRegs::default();
    // SAFETY: writes one ViRegs (the same layout as the C++ struct).
    while unsafe { ctest_events_screen_update(&mut regs) } {
        out.push(regs);
    }
    out
}

/// A framebuffer address: KSEG0, KSEG1, or unmapped.
fn framebuffer(rng: &mut Rng) -> Ptr {
    let base = [0x8000_0000_u32, 0xA000_0000, 0x0000_0000, 0xC000_0000][rng.below(4) as usize];
    (base | (rng.next_u64() as u32 & 0x007F_FFC0)) as Ptr
}

#[test]
fn virtual_to_physical_matches_the_cpp() {
    let mut rng = Rng(0x5a17);
    for _ in 0..100_000 {
        let addr = rng.next_u64() as i32;
        // SAFETY: a plain function of its argument.
        assert_eq!(
            virtual_to_physical(addr),
            unsafe { ctest_events_virtual_to_physical(addr) },
            "{addr:#x}"
        );
    }
}

#[test]
fn vi_thread_matches_the_cpp() {
    static RUST_VIS: AtomicU64 = AtomicU64::new(0);
    let (rw, cw) = (World::new(), World::new());
    let (rmem, cmem) = (memory(), memory());
    let events: &'static Events<RustHost> =
        Box::leak(Box::new(Events::new(RustHost(rw), &RUST_VIS)));
    let mut rng = Rng(0xE7E7);

    // The game's VI modes, the same on both sides.
    let randomize_mode = |rng: &mut Rng, mode: Ptr| {
        for offset in (0..0x50).step_by(4) {
            let v = rng.next_u64() as u32;
            let addr = (mode as i64 + offset) as u64;
            rmem.write_u32(addr, v);
            cmem.write_u32(addr, v);
        }
    };
    for mode in MODES {
        randomize_mode(&mut rng, mode);
    }

    let rust_thread = std::thread::spawn(move || events.run_vi_thread(rmem));
    let cpp_host = CppHost {
        user: std::ptr::from_ref(cw).cast_mut().cast(),
        send: cpp_send,
        vi_callback: cpp_vi_callback,
        now: cpp_now,
        sleep_until: cpp_sleep_until,
        game_started: cpp_game_started,
        speed: 1,
    };
    // SAFETY: the World and memory are leaked; the C++ VI thread starts once, here.
    unsafe { ctest_events_start(cmem.as_ptr(), &cpp_host) };

    let cp = cmem.as_ptr();
    let mut vis_seen = 0;
    for step in 0..STEPS {
        let trace = std::env::var_os("EVENTS_TRACE").is_some();
        if trace {
            eprintln!("step {step}: now {} / {}", rw.now(), cw.now());
        }
        let rust_wait = rw.parked();
        if trace {
            eprintln!("  rust parked for {rust_wait}");
        }
        let cpp_wait = cw.parked();
        assert_eq!(rust_wait, cpp_wait, "step {step}: next VI time");
        assert_eq!(
            *rw.log.lock().unwrap(),
            *cw.log.lock().unwrap(),
            "step {step}: messages and VI callbacks"
        );
        let rust_screen = std::mem::take(&mut *SCREEN.lock().unwrap());
        assert_eq!(
            rust_screen,
            cpp_screen_updates(),
            "step {step}: screen updates"
        );
        // SAFETY: reads a counter.
        assert_eq!(
            events.total_vis(),
            unsafe { ctest_events_total_vis() },
            "step {step}: VI count"
        );
        vis_seen = events.total_vis();

        // The game's calls between VIs.
        if step == 40 {
            rw.started.store(true, Ordering::SeqCst);
            cw.started.store(true, Ordering::SeqCst);
        }
        for _ in 0..rng.below(4) {
            // SAFETY (all the ctest calls): the C++ VI thread is parked, as the game's calls
            // would be serialized by its mutex.
            unsafe {
                match rng.below(15) {
                    0 => {
                        let mode = MODES[rng.below(3) as usize];
                        events.vi_set_mode(rmem, mode);
                        ctest_events_vi_set_mode(cp, mode);
                    }
                    1 => {
                        let mode = MODES[rng.below(3) as usize];
                        randomize_mode(&mut rng, mode);
                    }
                    2 | 3 => {
                        let fb = framebuffer(&mut rng);
                        events.vi_swap_buffer(fb);
                        ctest_events_vi_swap_buffer(cp, fb);
                    }
                    4 => {
                        let mq = if rng.below(4) == 0 {
                            0
                        } else {
                            0x8000_1000_u32 as i32 + 0x20 * rng.below(4) as i32
                        };
                        let (msg, count) = (rng.next_u64() as i32, rng.below(4) as u32);
                        events.vi_set_event(mq, msg, count);
                        ctest_events_vi_set_event(cp, mq, msg, count);
                    }
                    5 => {
                        let event = rng.below(12) as u32;
                        let mq = if rng.below(5) == 0 {
                            0
                        } else {
                            0x8000_2000_u32 as i32 + 0x20 * rng.below(4) as i32
                        };
                        let msg = rng.next_u64() as i32;
                        events.set_event_mesg(event, mq, msg);
                        ctest_events_set_event_mesg(cp, event, mq, msg);
                    }
                    6 | 7 => {
                        let func = rng.below(0x100) as u32;
                        events.vi_set_special_features(rmem, func);
                        ctest_events_vi_set_special_features(func);
                    }
                    8 => {
                        let active = [0, 1, 2, 0x80][rng.below(4) as usize];
                        events.vi_black(active);
                        ctest_events_vi_black(active);
                    }
                    9 => {
                        let active = [0, 1, 0x40][rng.below(3) as usize];
                        events.vi_repeat_line(active);
                        ctest_events_vi_repeat_line(active);
                    }
                    10 => {
                        events.sp_complete(rmem);
                        ctest_events_sp_complete();
                    }
                    11 => {
                        events.dp_complete(rmem);
                        ctest_events_dp_complete();
                    }
                    12 => {
                        events.send_si_message(rmem);
                        ctest_events_send_si(cp);
                    }
                    13 => {
                        let speed = [1, 1, 1, 2, 4][rng.below(5) as usize];
                        rw.speed.store(speed, Ordering::SeqCst);
                        // The C++ reads the speed from the host struct it copied at start.
                        set_cpp_speed(speed);
                    }
                    _ => {}
                }
            }
            assert_eq!(
                events.vi_next_framebuffer(),
                unsafe { ctest_events_vi_next_framebuffer() },
                "step {step}: next framebuffer"
            );
            assert_eq!(
                events.vi_current_framebuffer(),
                unsafe { ctest_events_vi_current_framebuffer() },
                "step {step}: current framebuffer"
            );
        }

        // On to the next VI: a little past it, or now and then a few VIs past.
        let mut to = rust_wait + 50_000 + rng.below(3_000_000);
        if rng.below(10) == 0 {
            to += rng.below(4) * 16_666_667;
        }
        rw.set_now(to);
        cw.set_now(to);
    }

    // Both parked, then told to exit: each runs one more VI and ends.
    let end = rw.parked().max(cw.parked()) + 1;
    rw.exited.store(true, Ordering::SeqCst);
    // SAFETY: ends the C++ VI thread after its next VI.
    unsafe { ctest_events_stop() };
    rw.set_now(end);
    cw.set_now(end);
    rust_thread.join().unwrap();
    // SAFETY: the thread is ending.
    unsafe { ctest_events_join() };
    assert_eq!(
        *rw.log.lock().unwrap(),
        *cw.log.lock().unwrap(),
        "after the last VI"
    );

    let log = rw.log.lock().unwrap();
    let sends = log.iter().filter(|e| matches!(e, Entry::Send(..))).count();
    eprintln!("{STEPS} VIs (count {vis_seen}), {sends} messages matched");
    assert!(sends > 1000, "too few messages: {sends}");
}

unsafe extern "C" {
    fn ctest_events_set_speed(speed: u32);
}

fn set_cpp_speed(speed: u32) {
    // SAFETY: sets the C++ host's speed; its VI thread is parked.
    unsafe { ctest_events_set_speed(speed) }
}
