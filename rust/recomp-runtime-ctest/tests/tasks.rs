//! recomp-runtime's graphics and RSP task threads (`sched::tasks`) against the verbatim
//! `gfx_thread_func`, `task_thread_func` and `submit_rsp_task` of `c/events_reference.cpp`.
//!
//! Both sides start their threads against a stand-in renderer and RSP that log every call
//! (with the words they were handed: tasks, the VI registers the renderer reads), and answer
//! from the test's script. Each scenario sends bursts of graphics tasks, other RSP tasks,
//! screen updates and config actions, waits until both sides have finished them, and compares
//! the graphics thread's log, the RSP task thread's log, the display refresh rate and the
//! resolution scale. Between bursts the test changes whether the game has started, what the
//! renderer reports and the graphics config. Some scenarios start with a renderer that fails
//! to come up. Each ends with the exit, the shutdown signal and the joins.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use recomp_abi::GuestMemory;
use recomp_runtime::sched::Ptr;
use recomp_runtime::sched::events::ViRegs;
use recomp_runtime::sched::tasks::{OsTask, Renderer, Tasks, TasksHost};
use recomp_runtime_ctest::harness::Rng;

/// `CtestEventsHost`: only `send` and `game_started` are used here.
#[repr(C)]
struct CppEventsHost {
    user: *mut (),
    send: extern "C" fn(*mut (), i32, i32),
    vi_callback: extern "C" fn(*mut ()),
    now: extern "C" fn(*mut ()) -> u64,
    sleep_until: extern "C" fn(*mut (), u64),
    game_started: extern "C" fn(*mut ()) -> bool,
    speed: u32,
}

/// `CtestTasksHost`.
#[repr(C)]
struct CppTasksHost {
    user: *mut (),
    log: extern "C" fn(*mut (), u32, *const u32, u32, bool),
    query: extern "C" fn(*mut (), u32) -> u32,
}

unsafe extern "C" {
    fn ctest_events_set_event_mesg(rdram: *mut u8, event: u32, mq: i32, msg: i32);
    fn ctest_tasks_start(
        rdram: *mut u8,
        host: *const CppEventsHost,
        tasks_host: *const CppTasksHost,
        chosen_api: *mut i32,
    ) -> i32;
    fn ctest_tasks_submit(rdram: *mut u8, task: i32);
    fn ctest_tasks_screen_update(regs: *const ViRegs);
    fn ctest_tasks_trigger_config_action();
    fn ctest_tasks_set_config(manual_value: i32);
    fn ctest_tasks_display_refresh_rate() -> u32;
    fn ctest_tasks_resolution_scale() -> f32;
    fn ctest_tasks_exit();
    fn ctest_tasks_on_task_thread() -> bool;
    fn ctest_tasks_shutdown_ready();
    fn ctest_tasks_join();
}

// The C++ stand-ins' log kinds (`CtestLog`).
const LOG_CREATE: u32 = 0;
const LOG_VALID: u32 = 1;
const LOG_CHOSEN_API: u32 = 2;
const LOG_SETUP_RESULT: u32 = 3;
const LOG_GFX_INIT: u32 = 4;
const LOG_RSP_INIT: u32 = 5;
const LOG_INSTANT_PRESENT: u32 = 6;
const LOG_SEND_DL: u32 = 7;
const LOG_UPDATE_SCREEN: u32 = 8;
const LOG_FRAMERATE: u32 = 9;
const LOG_SCALE: u32 = 10;
const LOG_UPDATE_CONFIG: u32 = 11;
const LOG_SHUTDOWN: u32 = 12;
const LOG_MEASURE_LATENCY: u32 = 13;
const LOG_RUN_TASK: u32 = 14;
const LOG_SEND: u32 = 15;
const LOG_DESTROY: u32 = 16;

// Its questions (`CtestQuery`).
const QUERY_VALID: u32 = 0;
const QUERY_SETUP_RESULT: u32 = 1;
const QUERY_CHOSEN_API: u32 = 2;
const QUERY_FRAMERATE: u32 = 3;
const QUERY_SCALE: u32 = 4;
const QUERY_ACCEPT_CONFIG: u32 = 5;

const OS_EVENT_SP: u32 = 4;
const OS_EVENT_DP: u32 = 9;
/// The SP and DP events' queues and messages.
const SP: (i32, i32) = (0x8000_0040_u32 as i32, 0x5151);
const DP: (i32, i32) = (0x8000_0080_u32 as i32, 0xD1D1);

const MEMORY_WORDS: usize = 0x400;
/// Task slots, 0x40 bytes each.
const SLOTS: usize = 8;
const SLOT_BASE: u32 = 0x8000_0200;
const SCENARIOS: usize = 40;
const BURSTS: usize = 60;

type Entry = (u32, Vec<u32>);

/// One side's logs and script.
#[derive(Default)]
struct World {
    gfx: Mutex<Vec<Entry>>,
    task: Mutex<Vec<Entry>>,
    /// Actions each thread has finished (the last call of each logged).
    gfx_done: AtomicUsize,
    task_done: AtomicUsize,
    started: AtomicBool,
    exited: AtomicBool,
    valid: AtomicBool,
    setup_result: AtomicU32,
    chosen_api: AtomicU32,
    framerate: AtomicU32,
    scale: AtomicU32,
    accept_config: AtomicBool,
    config: AtomicU32,
    shutdown: Mutex<bool>,
    shutdown_ready: Condvar,
}

impl World {
    fn new() -> &'static World {
        Box::leak(Box::default())
    }

    fn log(&self, kind: u32, words: &[u32], task_thread: bool) {
        let entry = (kind, words.to_vec());
        if task_thread {
            self.task.lock().unwrap().push(entry);
            if kind == LOG_SEND {
                self.task_done.fetch_add(1, Ordering::SeqCst);
            }
        } else {
            self.gfx.lock().unwrap().push(entry);
            let dp = [DP.0 as u32, DP.1 as u32];
            if (kind == LOG_SEND && words == dp) || kind == LOG_SCALE || kind == LOG_UPDATE_CONFIG {
                self.gfx_done.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    fn query(&self, what: u32) -> u32 {
        match what {
            QUERY_VALID => self.valid.load(Ordering::SeqCst).into(),
            QUERY_SETUP_RESULT => self.setup_result.load(Ordering::SeqCst),
            QUERY_CHOSEN_API => self.chosen_api.load(Ordering::SeqCst),
            QUERY_FRAMERATE => self.framerate.load(Ordering::SeqCst),
            QUERY_SCALE => self.scale.load(Ordering::SeqCst),
            QUERY_ACCEPT_CONFIG => self.accept_config.load(Ordering::SeqCst).into(),
            _ => unreachable!(),
        }
    }

    fn wait_shutdown(&self) {
        let ready = self.shutdown.lock().unwrap();
        let mut ready = self.shutdown_ready.wait_while(ready, |r| !*r).unwrap();
        *ready = false;
    }

    fn signal_shutdown(&self) {
        *self.shutdown.lock().unwrap() = true;
        self.shutdown_ready.notify_all();
    }

    /// Waits until each thread has finished as many actions as were sent.
    fn quiesce(&self, gfx: usize, task: usize, what: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.gfx_done.load(Ordering::SeqCst) < gfx
            || self.task_done.load(Ordering::SeqCst) < task
        {
            assert!(
                Instant::now() < deadline,
                "{what}: timed out with {}/{gfx} graphics and {}/{task} RSP actions",
                self.gfx_done.load(Ordering::SeqCst),
                self.task_done.load(Ordering::SeqCst)
            );
            std::thread::sleep(Duration::from_micros(50));
        }
    }

    fn take(&self) -> (Vec<Entry>, Vec<Entry>) {
        (
            std::mem::take(&mut *self.gfx.lock().unwrap()),
            std::mem::take(&mut *self.task.lock().unwrap()),
        )
    }
}

fn on_task_thread() -> bool {
    std::thread::current().name() == Some("SP Task Thread")
}

/// The Rust side's stand-in renderer, which does what the game build's C++ shim does with
/// the config (`recomp_renderer_update_config`).
struct FakeRenderer {
    host: &'static RustHost,
    old_config: u32,
}

impl Drop for FakeRenderer {
    fn drop(&mut self) {
        self.host.world.log(LOG_DESTROY, &[], false);
    }
}

impl Renderer for FakeRenderer {
    fn valid(&mut self) -> bool {
        self.host.world.log(LOG_VALID, &[], false);
        self.host.world.query(QUERY_VALID) != 0
    }
    fn setup_result(&mut self) -> i32 {
        self.host.world.log(LOG_SETUP_RESULT, &[], false);
        self.host.world.query(QUERY_SETUP_RESULT) as i32
    }
    fn chosen_api(&mut self) -> i32 {
        self.host.world.log(LOG_CHOSEN_API, &[], false);
        self.host.world.query(QUERY_CHOSEN_API) as i32
    }
    fn enable_instant_present(&mut self) {
        self.host.world.log(LOG_INSTANT_PRESENT, &[], false);
    }
    fn send_dl(&mut self, task: &OsTask) {
        self.host.world.log(LOG_SEND_DL, &task.words, false);
    }
    fn update_screen(&mut self) {
        let regs = self.host.tasks.get().unwrap().screen_regs();
        // SAFETY: `ViRegs` is 14 `u32`s.
        let words: [u32; 14] = unsafe { std::mem::transmute(regs) };
        self.host.world.log(LOG_UPDATE_SCREEN, &words, false);
    }
    fn update_config(&mut self) {
        let new_config = self.host.world.config.load(Ordering::SeqCst);
        let accept = self.host.world.query(QUERY_ACCEPT_CONFIG) != 0;
        self.host.world.log(
            LOG_UPDATE_CONFIG,
            &[self.old_config, new_config, accept.into()],
            false,
        );
        if accept {
            self.old_config = new_config;
        }
    }
    fn display_framerate(&mut self) -> u32 {
        self.host.world.log(LOG_FRAMERATE, &[], false);
        self.host.world.query(QUERY_FRAMERATE)
    }
    fn resolution_scale(&mut self) -> f32 {
        self.host.world.log(LOG_SCALE, &[], false);
        f32::from_bits(self.host.world.query(QUERY_SCALE))
    }
    fn shutdown(&mut self) {
        self.host.world.log(LOG_SHUTDOWN, &[], false);
    }
}

struct RustHost {
    world: &'static World,
    /// The tasks this host serves, for the renderer's `get_vi_regs`.
    tasks: OnceLock<&'static Tasks<&'static RustHost>>,
}

impl TasksHost for &'static RustHost {
    type Renderer = FakeRenderer;

    fn create_renderer(&self) -> FakeRenderer {
        // As the C++: the config is read, then the renderer is created (not in developer mode).
        let old_config = self.world.config.load(Ordering::SeqCst);
        self.world.log(LOG_CREATE, &[0], false);
        FakeRenderer {
            host: self,
            old_config,
        }
    }
    fn gfx_init_callback(&self) {
        self.world.log(LOG_GFX_INIT, &[], false);
    }
    fn rsp_init(&self) {
        self.world.log(LOG_RSP_INIT, &[], false);
    }
    fn run_rsp_task(&self, mem: &GuestMemory, task: Ptr) -> bool {
        self.world.log(
            LOG_RUN_TASK,
            &OsTask::read(mem, task).words,
            on_task_thread(),
        );
        true
    }
    fn rsp_task_failed(&self, task_type: u32) -> ! {
        panic!("task type {task_type} failed");
    }
    fn sp_complete(&self, _mem: &GuestMemory) {
        self.world
            .log(LOG_SEND, &[SP.0 as u32, SP.1 as u32], on_task_thread());
    }
    fn dp_complete(&self, _mem: &GuestMemory) {
        self.world
            .log(LOG_SEND, &[DP.0 as u32, DP.1 as u32], on_task_thread());
    }
    fn measure_input_latency(&self) {
        self.world.log(LOG_MEASURE_LATENCY, &[], on_task_thread());
    }
    fn game_started(&self) -> bool {
        self.world.started.load(Ordering::SeqCst)
    }
    fn exited(&self) -> bool {
        self.world.exited.load(Ordering::SeqCst)
    }
    fn wait_graphics_shutdown(&self) {
        self.world.wait_shutdown();
    }
}

fn world(user: *mut ()) -> &'static World {
    // SAFETY: `user` is the C++ side's leaked World.
    unsafe { &*user.cast::<World>() }
}
extern "C" fn cpp_send(user: *mut (), mq: i32, msg: i32) {
    // SAFETY: reads a thread-local flag.
    let task_thread = unsafe { ctest_tasks_on_task_thread() };
    world(user).log(LOG_SEND, &[mq as u32, msg as u32], task_thread);
}
extern "C" fn cpp_unused(_: *mut ()) {}
extern "C" fn cpp_now(_: *mut ()) -> u64 {
    0
}
extern "C" fn cpp_sleep_until(_: *mut (), _: u64) {}
extern "C" fn cpp_game_started(user: *mut ()) -> bool {
    world(user).started.load(Ordering::SeqCst)
}
extern "C" fn cpp_log(user: *mut (), kind: u32, words: *const u32, count: u32, task_thread: bool) {
    let words = if count == 0 {
        &[][..]
    } else {
        // SAFETY: the C++ passes `count` words.
        unsafe { std::slice::from_raw_parts(words, count as usize) }
    };
    if kind == LOG_UPDATE_CONFIG || kind == LOG_SHUTDOWN || kind == LOG_DESTROY {
        // The renderer's calls are all on the graphics thread.
        debug_assert!(!task_thread);
    }
    world(user).log(kind, words, task_thread);
}
extern "C" fn cpp_query(user: *mut (), what: u32) -> u32 {
    world(user).query(what)
}

fn memory() -> &'static GuestMemory<'static> {
    let words: &'static [AtomicU32] =
        Box::leak((0..MEMORY_WORDS).map(|_| AtomicU32::new(0)).collect());
    Box::leak(Box::new(GuestMemory::new(words)))
}

fn slot(i: usize) -> Ptr {
    (SLOT_BASE + 0x40 * i as u32) as Ptr
}

fn random_regs(rng: &mut Rng) -> ViRegs {
    let words: [u32; 14] = std::array::from_fn(|_| rng.next_u64() as u32);
    // SAFETY: `ViRegs` is 14 `u32`s.
    unsafe { std::mem::transmute(words) }
}

fn compare(rw: &World, cw: &World, what: &str) {
    let (rust_gfx, rust_task) = rw.take();
    let (cpp_gfx, cpp_task) = cw.take();
    assert_eq!(rust_gfx, cpp_gfx, "{what}: graphics thread");
    assert_eq!(rust_task, cpp_task, "{what}: RSP task thread");
}

fn run_scenario(scenario: usize, rng: &mut Rng) {
    let (rw, cw) = (World::new(), World::new());
    let (rmem, cmem) = (memory(), memory());
    let cp = cmem.as_ptr();
    let valid = scenario % 8 != 7;
    for w in [rw, cw] {
        w.valid.store(valid, Ordering::SeqCst);
        w.setup_result.store(
            if valid { 0 } else { 1 + rng.below(4) as u32 },
            Ordering::SeqCst,
        );
        w.chosen_api.store(rng.below(5) as u32, Ordering::SeqCst);
        w.framerate.store(60, Ordering::SeqCst);
        w.scale.store(1.0f32.to_bits(), Ordering::SeqCst);
        // `GraphicsConfig`'s default `rr_manual_value`.
        w.config.store(60, Ordering::SeqCst);
    }
    // The script's answers must be the same on both sides.
    for (a, b) in [
        (&rw.setup_result, &cw.setup_result),
        (&rw.chosen_api, &cw.chosen_api),
    ] {
        b.store(a.load(Ordering::SeqCst), Ordering::SeqCst);
    }

    let host: &'static RustHost = Box::leak(Box::new(RustHost {
        world: rw,
        tasks: OnceLock::new(),
    }));
    let tasks: &'static Tasks<&'static RustHost> = Box::leak(Box::new(Tasks::new(host)));
    host.tasks.set(tasks).ok().unwrap();

    let cpp_events = CppEventsHost {
        user: std::ptr::from_ref(cw).cast_mut().cast(),
        send: cpp_send,
        vi_callback: cpp_unused,
        now: cpp_now,
        sleep_until: cpp_sleep_until,
        game_started: cpp_game_started,
        speed: 1,
    };
    let cpp_tasks = CppTasksHost {
        user: std::ptr::from_ref(cw).cast_mut().cast(),
        log: cpp_log,
        query: cpp_query,
    };
    let rust_setup = tasks.start(rmem);
    let mut cpp_api = 0;
    // SAFETY: the World and memory are leaked; the previous scenario's threads were joined.
    let cpp_result = unsafe {
        ctest_events_set_event_mesg(cp, OS_EVENT_SP, SP.0, SP.1);
        ctest_events_set_event_mesg(cp, OS_EVENT_DP, DP.0, DP.1);
        ctest_tasks_start(cp, &cpp_events, &cpp_tasks, &mut cpp_api)
    };
    let what = format!("scenario {scenario} start");
    assert_eq!(rust_setup.result, cpp_result, "{what}: setup result");
    assert_eq!(rust_setup.chosen_api, cpp_api, "{what}: chosen API");
    compare(rw, cw, &what);

    let (mut gfx_sent, mut task_sent) = (0, 0);
    for burst in 0..BURSTS {
        let what = format!("scenario {scenario} burst {burst}");
        // Changes only while both sides are idle.
        if rng.below(8) == 0 {
            let started = !rw.started.load(Ordering::SeqCst);
            rw.started.store(started, Ordering::SeqCst);
            cw.started.store(started, Ordering::SeqCst);
        }
        let framerate = [30, 60, 120, 144, rng.below(1000) as u32][rng.below(5) as usize];
        let scale = [1.0f32, 1.5, 2.0, 0.5, rng.below(100) as f32 / 7.0][rng.below(5) as usize];
        let accept = rng.below(2) == 0;
        let config = rng.below(4) as u32;
        for w in [rw, cw] {
            w.framerate.store(framerate, Ordering::SeqCst);
            w.scale.store(scale.to_bits(), Ordering::SeqCst);
            w.accept_config.store(accept, Ordering::SeqCst);
            w.config.store(config, Ordering::SeqCst);
        }
        // SAFETY: sets the C++ stand-in's config while its graphics thread is idle.
        unsafe { ctest_tasks_set_config(config as i32) };

        let mut free: Vec<usize> = (0..SLOTS).collect();
        for _ in 0..1 + rng.below(6) {
            let op = if valid {
                rng.below(9)
            } else {
                4 + rng.below(2)
            };
            // SAFETY (the ctest calls): plain queue operations on the C++ side.
            unsafe {
                match op {
                    0..=5 => {
                        let i = free.swap_remove(rng.below(free.len() as u64) as usize);
                        let gfx = op <= 3;
                        let task_type = if gfx {
                            1
                        } else {
                            [0, 2, 3, 2, rng.next_u64() as u32 | 2][rng.below(5) as usize]
                        };
                        for word in 0..16 {
                            let value = if word == 0 {
                                task_type
                            } else {
                                rng.next_u64() as u32
                            };
                            let addr = (slot(i) as i64 + 4 * word) as u64;
                            rmem.write_u32(addr, value);
                            cmem.write_u32(addr, value);
                        }
                        tasks.submit_rsp_task(rmem, slot(i));
                        ctest_tasks_submit(cp, slot(i));
                        if gfx {
                            gfx_sent += 1;
                        } else {
                            task_sent += 1;
                        }
                        if free.is_empty() {
                            break;
                        }
                    }
                    6 | 7 => {
                        let regs = random_regs(rng);
                        tasks.screen_update(&regs);
                        ctest_tasks_screen_update(&regs);
                        gfx_sent += 1;
                    }
                    _ => {
                        tasks.trigger_config_action();
                        ctest_tasks_trigger_config_action();
                        gfx_sent += 1;
                    }
                }
            }
        }
        rw.quiesce(gfx_sent, task_sent, &format!("{what} (Rust)"));
        cw.quiesce(gfx_sent, task_sent, &format!("{what} (C++)"));
        compare(rw, cw, &what);

        // The refresh rate and scale are stored after the renderer's last logged call.
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            // SAFETY: atomic loads.
            let cpp = unsafe {
                (
                    ctest_tasks_display_refresh_rate(),
                    ctest_tasks_resolution_scale(),
                )
            };
            let rust = (tasks.display_refresh_rate(), tasks.resolution_scale());
            if rust == cpp || Instant::now() > deadline {
                assert_eq!(rust, cpp, "{what}: refresh rate and resolution scale");
                break;
            }
            std::thread::yield_now();
        }
    }

    // The exit: the graphics thread finishes, waits for the shutdown signal and shuts the
    // renderer down; then the RSP task thread is ended.
    rw.exited.store(true, Ordering::SeqCst);
    // SAFETY: sets the C++ side's exit flag.
    unsafe { ctest_tasks_exit() };
    if valid {
        rw.signal_shutdown();
        // SAFETY: signals the C++ side's semaphore.
        unsafe { ctest_tasks_shutdown_ready() };
    }
    tasks.join(|| {});
    // SAFETY: joins the C++ side's threads.
    unsafe { ctest_tasks_join() };
    compare(rw, cw, &format!("scenario {scenario} exit"));
}

#[test]
fn task_threads_match_the_cpp() {
    let mut rng = Rng(0x7A5C);
    for scenario in 0..SCENARIOS {
        run_scenario(scenario, &mut rng);
    }
}
