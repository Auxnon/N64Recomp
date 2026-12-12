//! recomp-runtime's game threads (`sched::threads`) against ultramodern's C++
//! (`c/threads_reference.cpp`), with real host threads.
//!
//! Each scenario is a set of scripted game threads: an idle thread at the lowest priority, which
//! starts the others and finishes the scenario once nothing else can run, and threads that
//! send, jam and receive messages, create, start, stop and destroy threads (themselves
//! included) and change priorities. Only one game thread runs at a time, so the log of what
//! each thread did and got back is deterministic. Both implementations run every scenario on
//! their own guest memory; the logs and the final memory must match.
//!
//! The scripts skip calls the C++ can't survive: removing a thread from a queue it isn't first
//! in (`thread_queue_remove` never returns), requeueing a thread that's in no queue (an insert
//! through a null queue), and starting a thread that's already running or queued.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use recomp_abi::GuestMemory;
use recomp_runtime::sched::threads::{Platform, Threads};
use recomp_runtime::sched::{
    Host, OS_MESG_BLOCK, Ptr, RUNNING_QUEUE, Scheduler, create_mesg_queue, field, thread,
};
use recomp_runtime_ctest::harness::Rng;

#[repr(C)]
struct CtestThreadsHost {
    user: *mut c_void,
    run_thread_function: extern "C-unwind" fn(*mut c_void, *mut u8, i32, i32, i32),
}

unsafe extern "C-unwind" {
    fn ctest_threads_set_host(host: *const CtestThreadsHost);
    fn ctest_threads_reset();
    fn ctest_threads_running_head() -> i32;
    fn ctest_threads_set_main_thread();
    fn ctest_threads_this_thread() -> i32;
    fn ctest_threads_check(rdram: *mut u8);
    fn ctest_threads_create(
        rdram: *mut u8,
        t: i32,
        id: i32,
        entry: i32,
        arg: i32,
        sp: i32,
        pri: i32,
    );
    fn ctest_threads_start(rdram: *mut u8, t: i32);
    fn ctest_threads_stop(rdram: *mut u8, t: i32);
    fn ctest_threads_destroy(rdram: *mut u8, t: i32);
    fn ctest_threads_set_pri(rdram: *mut u8, t: i32, pri: i32);
    fn ctest_threads_get_pri(rdram: *mut u8, t: i32) -> i32;
    fn ctest_threads_get_id(rdram: *mut u8, t: i32) -> i32;
    fn ctest_threads_create_mq(rdram: *mut u8, mq: i32, msg: i32, count: i32);
    fn ctest_threads_send(rdram: *mut u8, mq: i32, msg: i32, flags: i32) -> i32;
    fn ctest_threads_jam(rdram: *mut u8, mq: i32, msg: i32, flags: i32) -> i32;
    fn ctest_threads_recv(rdram: *mut u8, mq: i32, msg: i32, flags: i32) -> i32;
}

const MEMORY_BYTES: usize = 0x8000;
const THREADS: usize = 8;
const QUEUES: usize = 3;
/// The idle thread's priority; every other thread's is higher.
const IDLE_PRIORITY: i32 = 1;
const STACK_TOP: i32 = 0x8000_7000_u32 as i32;

fn thread_at(i: usize) -> Ptr {
    (0x8000_1000 + i as u32 * 0x40) as i32
}
fn mq_at(i: usize) -> Ptr {
    (0x8000_2000 + i as u32 * 0x20) as i32
}
fn buffer_at(i: usize) -> Ptr {
    (0x8000_3000 + i as u32 * 0x40) as i32
}
/// Where thread `i` receives messages.
fn out_at(i: usize) -> Ptr {
    (0x8000_5000 + i as u32 * 4) as i32
}
/// The (fake) guest address of thread `i`'s function.
fn entry_at(i: usize) -> Ptr {
    (0x8010_0000 + i as u32 * 4) as i32
}
fn index_of_entry(entry: Ptr) -> usize {
    (entry as u32 - 0x8010_0000) as usize / 4
}

// ---- the operating system under test ----

trait Os: Send + Sync {
    fn mem(&self) -> GuestMemory<'static>;
    fn running_head(&self) -> Ptr;
    fn this_thread(&self) -> Ptr;
    fn check(&self);
    #[allow(clippy::too_many_arguments)]
    fn create(&self, t: Ptr, id: i32, entry: Ptr, arg: Ptr, sp: Ptr, pri: i32);
    fn start(&self, t: Ptr);
    fn stop(&self, t: Ptr);
    fn destroy(&self, t: Ptr);
    fn set_pri(&self, t: Ptr, pri: i32);
    fn get_pri(&self, t: Ptr) -> i32;
    fn get_id(&self, t: Ptr) -> i32;
    fn create_mq(&self, mq: Ptr, msg: Ptr, count: i32);
    fn send(&self, mq: Ptr, msg: i32, flags: i32) -> i32;
    fn jam(&self, mq: Ptr, msg: i32, flags: i32) -> i32;
    fn recv(&self, mq: Ptr, msg: Ptr, flags: i32) -> i32;
}

type RustScheduler = Scheduler<Threads<TestPlatform>>;

struct RustOs {
    sched: &'static RustScheduler,
    mem: GuestMemory<'static>,
}

impl Os for RustOs {
    fn mem(&self) -> GuestMemory<'static> {
        self.mem
    }
    fn running_head(&self) -> Ptr {
        self.sched.running_queue_head()
    }
    fn this_thread(&self) -> Ptr {
        self.sched.host().this_thread()
    }
    fn check(&self) {
        self.sched.check_running_queue(&self.mem);
    }
    fn create(&self, t: Ptr, id: i32, entry: Ptr, arg: Ptr, sp: Ptr, pri: i32) {
        self.sched
            .create_thread(self.mem, t, id, entry, arg, sp, pri);
    }
    fn start(&self, t: Ptr) {
        self.sched.start_thread(&self.mem, t);
    }
    fn stop(&self, t: Ptr) {
        self.sched.stop_thread(&self.mem, t);
    }
    fn destroy(&self, t: Ptr) {
        self.sched.destroy_thread(&self.mem, t);
    }
    fn set_pri(&self, t: Ptr, pri: i32) {
        self.sched.set_thread_pri(&self.mem, t, pri);
    }
    fn get_pri(&self, t: Ptr) -> i32 {
        self.sched.get_thread_pri(&self.mem, t)
    }
    fn get_id(&self, t: Ptr) -> i32 {
        self.sched.get_thread_id(&self.mem, t)
    }
    fn create_mq(&self, mq: Ptr, msg: Ptr, count: i32) {
        create_mesg_queue(&self.mem, mq, msg, count);
    }
    fn send(&self, mq: Ptr, msg: i32, flags: i32) -> i32 {
        self.sched.send_mesg(&self.mem, mq, msg, flags)
    }
    fn jam(&self, mq: Ptr, msg: i32, flags: i32) -> i32 {
        self.sched.jam_mesg(&self.mem, mq, msg, flags)
    }
    fn recv(&self, mq: Ptr, msg: Ptr, flags: i32) -> i32 {
        self.sched.recv_mesg(&self.mem, mq, msg, flags)
    }
}

struct CppOs {
    words: &'static [AtomicU32],
}

impl CppOs {
    fn rdram(&self) -> *mut u8 {
        self.words.as_ptr().cast_mut().cast()
    }
}

// SAFETY (for every call below): the reference runs on this scenario's guest memory, which
// holds every address the scripts use.
impl Os for CppOs {
    fn mem(&self) -> GuestMemory<'static> {
        GuestMemory::new(self.words)
    }
    fn running_head(&self) -> Ptr {
        unsafe { ctest_threads_running_head() }
    }
    fn this_thread(&self) -> Ptr {
        unsafe { ctest_threads_this_thread() }
    }
    fn check(&self) {
        unsafe { ctest_threads_check(self.rdram()) }
    }
    fn create(&self, t: Ptr, id: i32, entry: Ptr, arg: Ptr, sp: Ptr, pri: i32) {
        unsafe { ctest_threads_create(self.rdram(), t, id, entry, arg, sp, pri) }
    }
    fn start(&self, t: Ptr) {
        unsafe { ctest_threads_start(self.rdram(), t) }
    }
    fn stop(&self, t: Ptr) {
        unsafe { ctest_threads_stop(self.rdram(), t) }
    }
    fn destroy(&self, t: Ptr) {
        unsafe { ctest_threads_destroy(self.rdram(), t) }
    }
    fn set_pri(&self, t: Ptr, pri: i32) {
        unsafe { ctest_threads_set_pri(self.rdram(), t, pri) }
    }
    fn get_pri(&self, t: Ptr) -> i32 {
        unsafe { ctest_threads_get_pri(self.rdram(), t) }
    }
    fn get_id(&self, t: Ptr) -> i32 {
        unsafe { ctest_threads_get_id(self.rdram(), t) }
    }
    fn create_mq(&self, mq: Ptr, msg: Ptr, count: i32) {
        unsafe { ctest_threads_create_mq(self.rdram(), mq, msg, count) }
    }
    fn send(&self, mq: Ptr, msg: i32, flags: i32) -> i32 {
        unsafe { ctest_threads_send(self.rdram(), mq, msg, flags) }
    }
    fn jam(&self, mq: Ptr, msg: i32, flags: i32) -> i32 {
        unsafe { ctest_threads_jam(self.rdram(), mq, msg, flags) }
    }
    fn recv(&self, mq: Ptr, msg: Ptr, flags: i32) -> i32 {
        unsafe { ctest_threads_recv(self.rdram(), mq, msg, flags) }
    }
}

// ---- scenarios ----

#[derive(Clone, Copy, Debug)]
enum Step {
    Send {
        mq: usize,
        msg: i32,
        flags: i32,
    },
    Jam {
        mq: usize,
        msg: i32,
        flags: i32,
    },
    Recv {
        mq: usize,
        out: bool,
        flags: i32,
    },
    Create {
        k: usize,
        pri: i32,
    },
    Start {
        k: usize,
    },
    Stop,
    /// `None` destroys the caller.
    Destroy {
        k: Option<usize>,
    },
    SetPri {
        k: Option<usize>,
        pri: i32,
    },
    GetPri {
        k: Option<usize>,
    },
    GetId {
        k: Option<usize>,
    },
}

struct Scenario {
    /// Threads the main thread creates (1..=initial), started by the idle thread.
    initial: usize,
    priorities: Vec<i32>,
    queue_sizes: Vec<i32>,
    scripts: Vec<Vec<Step>>,
}

fn scenario(rng: &mut Rng) -> Scenario {
    let initial = 1 + rng.below(3) as usize;
    let priorities = (0..THREADS)
        .map(|i| {
            if i == 0 {
                IDLE_PRIORITY
            } else {
                2 + rng.below(5) as i32 * 2
            }
        })
        .collect();
    let queue_sizes = (0..QUEUES).map(|_| 1 + rng.below(3) as i32).collect();
    let mut uncreated: Vec<usize> = (initial + 1..THREADS).collect();
    let mut scripts = vec![Vec::new()];
    for _ in 1..THREADS {
        let len = 2 + rng.below(7);
        let mut script = Vec::new();
        for _ in 0..len {
            let other = 1 + rng.below(THREADS as u64 - 1) as usize;
            let target = if rng.below(4) == 0 { None } else { Some(other) };
            let mq = rng.below(QUEUES as u64) as usize;
            let flags = if rng.below(2) == 0 { OS_MESG_BLOCK } else { 0 };
            let msg = rng.next_u64() as i32;
            let pri = 2 + rng.below(5) as i32 * 2;
            script.push(match rng.below(16) {
                0..=2 => Step::Send { mq, msg, flags },
                3 => Step::Jam { mq, msg, flags },
                4..=6 => Step::Recv {
                    mq,
                    out: rng.below(4) != 0,
                    flags,
                },
                7 if !uncreated.is_empty() => {
                    let k = uncreated.remove(rng.below(uncreated.len() as u64) as usize);
                    Step::Create { k, pri }
                }
                7 | 8 => Step::Start { k: other },
                9 => Step::Stop,
                10 => Step::Destroy { k: target },
                11 | 12 => Step::SetPri { k: target, pri },
                13 => Step::GetPri { k: target },
                14 => Step::GetId { k: target },
                _ => Step::Send { mq, msg, flags: 0 },
            });
        }
        scripts.push(script);
    }
    // A thread that stops itself only runs again if another starts it: plant some starts.
    for k in 1..THREADS {
        if scripts[k].iter().any(|step| matches!(step, Step::Stop)) {
            for _ in 0..2 {
                let j = 1 + rng.below(THREADS as u64 - 1) as usize;
                let at = rng.below(scripts[j].len() as u64 + 1) as usize;
                scripts[j].insert(at, Step::Start { k });
            }
        }
    }
    Scenario {
        initial,
        priorities,
        queue_sizes,
        scripts,
    }
}

#[derive(Default)]
struct Flags {
    created: [bool; THREADS],
    started: [bool; THREADS],
    /// Stopped itself, so it can be started again.
    stopped: [bool; THREADS],
}

/// One implementation running one scenario.
struct World {
    scenario: Arc<Scenario>,
    os: OnceLock<Box<dyn Os>>,
    log: Mutex<String>,
    flags: Mutex<Flags>,
    done: Mutex<Option<Sender<()>>>,
}

impl World {
    fn os(&self) -> &dyn Os {
        self.os.get().expect("os installed").as_ref()
    }

    fn log(&self, line: std::fmt::Arguments<'_>) {
        let mut log = self.log.lock().unwrap();
        if std::env::var_os("THREADS_TRACE").is_some() {
            eprintln!("  {line}");
        }
        log.write_fmt(line).unwrap();
        log.push('\n');
    }

    fn flags(&self) -> std::sync::MutexGuard<'_, Flags> {
        self.flags.lock().unwrap()
    }

    /// Whether `t` is out of every queue, or first in its own: only then can the C++ take it
    /// out of its queue (`thread_queue_remove` only finds a queue's first thread, and never
    /// returns otherwise).
    fn removable(&self, t: Ptr) -> bool {
        let os = self.os();
        let mem = os.mem();
        let queue = mem.read_i32(field(t, thread::QUEUE));
        let state = mem.read_u16(field(t, thread::STATE));
        if state == 0 || queue == 0 {
            return true;
        }
        let head = if queue == RUNNING_QUEUE {
            os.running_head()
        } else {
            mem.read_i32(field(queue, 0))
        };
        head == t
    }

    /// Whether `osSetThreadPri` can requeue `t`: it takes `t` out of its queue and puts it
    /// back, so `t` must be first in a queue (or stopped, which skips that).
    fn requeueable(&self, t: Ptr) -> bool {
        let mem = self.os().mem();
        let queue = mem.read_i32(field(t, thread::QUEUE));
        let state = mem.read_u16(field(t, thread::STATE));
        state == 0 || (queue != 0 && self.removable(t))
    }

    /// Whether thread `k` exists and hasn't ended.
    fn alive(&self, k: usize) -> bool {
        self.flags().created[k] && context(&self.os().mem(), thread_at(k)) != 0
    }

    fn idle(&self) {
        let os = self.os();
        self.log(format_args!("idle starts {}", self.scenario.initial));
        for k in 1..=self.scenario.initial {
            // (One that started earlier may have destroyed it already.)
            if !self.alive(k) || self.flags().started[k] {
                self.log(format_args!("idle skips {k}"));
                continue;
            }
            self.flags().started[k] = true;
            os.start(thread_at(k));
        }
        while os.running_head() != 0 {
            os.check();
        }
        self.log(format_args!("idle done"));
        let done = self.done.lock().unwrap().take();
        if let Some(done) = done {
            let _ = done.send(());
        }
        // Nothing can run any more; keep this host thread out of the way.
        loop {
            std::thread::park();
        }
    }

    /// Runs thread `i`'s script (its "recompiled function").
    fn run_thread(&self, i: usize) {
        if i == 0 {
            return self.idle();
        }
        let os = self.os();
        let mem = os.mem();
        let me = os.this_thread();
        assert_eq!(me, thread_at(i), "thread {i} runs on its own host thread");
        for (n, &step) in self.scenario.scripts[i].iter().enumerate() {
            let resolve = |k: Option<usize>| k.map_or(0, thread_at);
            let target_index = |k: Option<usize>| k.unwrap_or(i);
            let result: String = match step {
                Step::Send { mq, msg, flags } => os.send(mq_at(mq), msg, flags).to_string(),
                Step::Jam { mq, msg, flags } => os.jam(mq_at(mq), msg, flags).to_string(),
                Step::Recv { mq, out, flags } => {
                    let out = if out { out_at(i) } else { 0 };
                    let r = os.recv(mq_at(mq), out, flags);
                    let got = if out != 0 {
                        mem.read_i32(field(out, 0))
                    } else {
                        0
                    };
                    format!("{r} {got:#x}")
                }
                Step::Create { k, pri } => {
                    self.flags().created[k] = true;
                    os.create(
                        thread_at(k),
                        k as i32 + 100,
                        entry_at(k),
                        k as i32,
                        STACK_TOP - k as i32 * 0x100,
                        pri,
                    );
                    "created".into()
                }
                Step::Start { k } => {
                    let startable = {
                        let f = self.flags();
                        f.created[k] && (!f.started[k] || f.stopped[k])
                    };
                    if startable && self.alive(k) && k != i {
                        {
                            let mut f = self.flags();
                            f.started[k] = true;
                            f.stopped[k] = false;
                        }
                        os.start(thread_at(k));
                        "started".into()
                    } else {
                        "skip".into()
                    }
                }
                Step::Stop => {
                    self.log(format_args!("{i}.{n} stopping"));
                    self.flags().stopped[i] = true;
                    os.stop(0);
                    "resumed".into()
                }
                Step::Destroy { k } => {
                    let k = target_index(k);
                    if k == i {
                        self.log(format_args!("{i}.{n} destroying itself"));
                        os.destroy(resolve(None));
                        unreachable!("a destroyed thread doesn't return");
                    }
                    if self.alive(k) && self.removable(thread_at(k)) {
                        os.destroy(thread_at(k));
                        "destroyed".into()
                    } else {
                        "skip".into()
                    }
                }
                Step::SetPri { k, pri } => {
                    let index = target_index(k);
                    if index == i || (self.alive(index) && self.requeueable(thread_at(index))) {
                        os.set_pri(resolve(k.filter(|&k| k != i)), pri);
                        "set".into()
                    } else {
                        "skip".into()
                    }
                }
                Step::GetPri { k } => {
                    if self.flags().created[target_index(k)] {
                        os.get_pri(resolve(k)).to_string()
                    } else {
                        "skip".into()
                    }
                }
                Step::GetId { k } => {
                    if self.flags().created[target_index(k)] {
                        os.get_id(resolve(k)).to_string()
                    } else {
                        "skip".into()
                    }
                }
            };
            self.log(format_args!("{i}.{n} {step:?} -> {result}"));
        }
        self.log(format_args!("{i} returns"));
    }
}

fn context(mem: &GuestMemory, t: Ptr) -> u64 {
    u64::from(mem.read_u32(field(t, thread::CONTEXT + 4))) << 32
        | u64::from(mem.read_u32(field(t, thread::CONTEXT)))
}

// ---- the Rust implementation's platform ----

struct TestPlatform {
    world: Arc<World>,
    exited: AtomicBool,
}

impl Platform for TestPlatform {
    fn run_thread_function(&self, _mem: &GuestMemory, entry: Ptr, _sp: Ptr, _arg: Ptr) {
        self.world.run_thread(index_of_entry(entry));
    }
    fn game_thread_name(&self, mem: &GuestMemory, t: Ptr) -> String {
        format!("game {}", mem.read_i32(field(t, thread::ID)))
    }
    fn exited(&self) -> bool {
        self.exited.load(Ordering::Relaxed)
    }
}

// ---- the C++ implementation's callback ----

extern "C-unwind" fn cpp_run_thread_function(
    user: *mut c_void,
    _rdram: *mut u8,
    entry: i32,
    _sp: i32,
    _arg: i32,
) {
    // SAFETY: `user` is the scenario's World, kept alive (leaked) for the process.
    let world = unsafe { &*user.cast::<World>() };
    world.run_thread(index_of_entry(entry));
}

// ---- running scenarios ----

fn words() -> &'static [AtomicU32] {
    Box::leak((0..MEMORY_BYTES / 4).map(|_| AtomicU32::new(0)).collect())
}

/// Runs `scenario` on `world` from the main thread and returns the log and final memory.
fn run(world: &World) -> (String, Vec<u32>) {
    let os = world.os();
    let scenario = &world.scenario;
    let (done_tx, done_rx) = channel();
    *world.done.lock().unwrap() = Some(done_tx);
    for (i, &count) in scenario.queue_sizes.iter().enumerate() {
        os.create_mq(mq_at(i), buffer_at(i), count);
    }
    for k in 0..=scenario.initial {
        world.flags().created[k] = true;
        os.create(
            thread_at(k),
            k as i32 + 100,
            entry_at(k),
            k as i32,
            STACK_TOP - k as i32 * 0x100,
            scenario.priorities[k],
        );
    }
    // From the main thread: the idle thread starts at once, and the main thread just waits.
    os.start(thread_at(0));
    if done_rx.recv_timeout(Duration::from_secs(20)).is_err() {
        panic!("scenario didn't finish:\n{}", world.log.lock().unwrap());
    }
    let mem = os.mem();
    let mut words: Vec<u32> = (0..MEMORY_BYTES as u64 / 4)
        .map(|i| mem.read_u32(0xFFFF_FFFF_8000_0000 + i * 4))
        .collect();
    // Context fields hold a host pointer in the C++ and an id in Rust: compare whether they're set.
    for i in 0..THREADS {
        let index = ((thread_at(i) as u32 - 0x8000_0000) as usize + thread::CONTEXT as usize) / 4;
        let set = words[index] != 0 || words[index + 1] != 0;
        words[index] = u32::from(set);
        words[index + 1] = 0;
    }
    (world.log.lock().unwrap().clone(), words)
}

fn world(scenario: &Arc<Scenario>) -> Arc<World> {
    Arc::new(World {
        scenario: scenario.clone(),
        os: OnceLock::new(),
        log: Mutex::new(String::new()),
        flags: Mutex::new(Flags::default()),
        done: Mutex::new(None),
    })
}

fn run_rust(scenario: &Arc<Scenario>) -> (String, Vec<u32>) {
    let world = world(scenario);
    let platform = TestPlatform {
        world: world.clone(),
        exited: AtomicBool::new(false),
    };
    let sched: &'static RustScheduler = Box::leak(Box::new(Scheduler::new(Threads::new(platform))));
    let _ = world.os.set(Box::new(RustOs {
        sched,
        mem: GuestMemory::new(words()),
    }));
    sched.set_main_thread();
    sched.init_thread_cleanup();
    let result = run(&world);
    sched
        .host()
        .platform()
        .exited
        .store(true, Ordering::Relaxed);
    sched.join_thread_cleaner_thread();
    result
}

fn run_cpp(scenario: &Arc<Scenario>) -> (String, Vec<u32>) {
    let world = world(scenario);
    let _ = world.os.set(Box::new(CppOs { words: words() }));
    // Leaked: blocked game threads of the scenario keep pointing at it.
    let world: &'static World = Box::leak(Box::new(Arc::into_inner(world).expect("one owner")));
    let host = CtestThreadsHost {
        user: (world as *const World).cast_mut().cast(),
        run_thread_function: cpp_run_thread_function,
    };
    // SAFETY: the C++ copies the struct; `world` lives for the process.
    unsafe {
        ctest_threads_reset();
        ctest_threads_set_host(&host);
        ctest_threads_set_main_thread();
    }
    run(world)
}

#[test]
fn game_threads_match_the_cpp() {
    // THREADS_SEED=<n> runs one scenario and prints its log.
    let only: Option<u64> = std::env::var("THREADS_SEED")
        .ok()
        .map(|s| s.parse().unwrap());
    // How often the scenarios reached the paths that matter most: destroying another thread
    // (which then ends inside a wait), a thread destroying itself, and a stopped thread
    // started again.
    let mut reached = [0usize; 3];
    let mut lines = 0;
    for seed in 1..=600_u64 {
        if only.is_some_and(|only| only != seed) {
            continue;
        }
        if std::env::var_os("THREADS_TRACE").is_some() {
            eprintln!("seed {seed}");
        }
        let scenario = Arc::new(scenario(&mut Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15))));
        let (rust_log, rust_mem) = run_rust(&scenario);
        let (cpp_log, cpp_mem) = run_cpp(&scenario);
        if only.is_some() {
            eprintln!("{rust_log}");
        }
        assert_eq!(rust_log, cpp_log, "seed {seed}: logs differ");
        if let Some(i) = (0..rust_mem.len()).find(|&i| rust_mem[i] != cpp_mem[i]) {
            panic!(
                "seed {seed}: guest word {:#x} is {:#x} in Rust, {:#x} in C++\n{rust_log}",
                0x8000_0000_u32 + i as u32 * 4,
                rust_mem[i],
                cpp_mem[i]
            );
        }
        lines += rust_log.lines().count();
        for (count, pattern) in
            reached
                .iter_mut()
                .zip(["-> destroyed", "destroying itself", "-> resumed"])
        {
            *count += rust_log.matches(pattern).count();
        }
    }
    eprintln!("{lines} log lines matched; destroyed/self-destroyed/restarted: {reached:?}");
    if only.is_none() {
        assert!(
            reached.iter().all(|&n| n >= 20),
            "scenarios too tame: {reached:?}"
        );
    }
}
