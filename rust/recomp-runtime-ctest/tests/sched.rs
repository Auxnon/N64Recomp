//! recomp-runtime's scheduler (`sched`) against ultramodern's C++ (`c/sched_reference.cpp`):
//! thread queues, run-queue decisions and message queues.
//!
//! Both run the same random operations on their own guest memory. Host threads are scripted:
//! when the scheduler pauses the calling thread (`run_next_thread_and_wait`,
//! `resume_thread_and_wait`), the script lets another thread do one thing (receive from the
//! queue a sender is blocked on, say), then resumes the caller, taking it off whatever queue
//! it's in as the real runtime would. The script keeps to states the runtime can reach (no
//! thread in two queues). After every operation the return value, guest memory, the running
//! queue and the log of host calls must match.

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU32, Ordering};

use recomp_abi::GuestMemory;
use recomp_runtime::sched::{
    Host, OS_MESG_BLOCK, Ptr, RUNNING_QUEUE, Scheduler, create_mesg_queue, field, thread,
};
use recomp_runtime_ctest::harness::Rng;

#[repr(C)]
struct CtestSchedHost {
    user: *mut c_void,
    this_thread: extern "C-unwind" fn(*mut c_void) -> i32,
    is_game_thread: extern "C-unwind" fn(*mut c_void) -> bool,
    run_next_thread_and_wait: extern "C-unwind" fn(*mut c_void),
    resume_thread_and_wait: extern "C-unwind" fn(*mut c_void, i32),
}

unsafe extern "C-unwind" {
    fn ctest_sched_set_host(host: *const CtestSchedHost);
    fn ctest_sched_reset();
    fn ctest_sched_running_head() -> i32;
    fn ctest_sched_create(rdram: *mut u8, mq: i32, msg: i32, count: i32);
    fn ctest_sched_send(rdram: *mut u8, mq: i32, msg: i32, flags: i32) -> i32;
    fn ctest_sched_jam(rdram: *mut u8, mq: i32, msg: i32, flags: i32) -> i32;
    fn ctest_sched_recv(rdram: *mut u8, mq: i32, msg: i32, flags: i32) -> i32;
    fn ctest_sched_insert(rdram: *mut u8, queue: i32, t: i32);
    fn ctest_sched_pop(rdram: *mut u8, queue: i32) -> i32;
    fn ctest_sched_remove(rdram: *mut u8, queue: i32, t: i32) -> bool;
    fn ctest_sched_empty(rdram: *mut u8, queue: i32) -> bool;
    fn ctest_sched_peek(rdram: *mut u8, queue: i32) -> i32;
    fn ctest_sched_schedule(rdram: *mut u8, t: i32);
    fn ctest_sched_check(rdram: *mut u8);
    fn ctest_sched_wait_external(rdram: *mut u8);
    fn ctest_sched_yield(rdram: *mut u8);
    fn ctest_sched_yield_1ms(rdram: *mut u8);
}

const MEMORY_BYTES: usize = 0x8000;
const THREADS: usize = 6;
const QUEUES: usize = 4;
/// Thread queues that don't belong to a message queue.
const LOOSE_QUEUES: usize = 2;
const MSG_OUT: Ptr = 0x8000_5000_u32 as i32;

fn thread_at(i: usize) -> Ptr {
    (0x8000_1000 + i as u32 * 0x40) as i32
}
fn mq_at(i: usize) -> Ptr {
    (0x8000_2000 + i as u32 * 0x20) as i32
}
fn buffer_at(i: usize) -> Ptr {
    (0x8000_3000 + i as u32 * 0x40) as i32
}
fn loose_queue_at(i: usize) -> Ptr {
    (0x8000_4000 + i as u32 * 4) as i32
}

#[derive(Clone, Copy, Debug)]
enum Op {
    Create {
        mq: Ptr,
        msg: Ptr,
        count: i32,
    },
    Send {
        mq: Ptr,
        msg: i32,
        flags: i32,
    },
    Jam {
        mq: Ptr,
        msg: i32,
        flags: i32,
    },
    Recv {
        mq: Ptr,
        msg: Ptr,
        flags: i32,
    },
    /// `osSendMesg`/`osJamMesg` from a host thread.
    External {
        mq: Ptr,
        msg: i32,
        jam: bool,
    },
    Insert {
        queue: Ptr,
        t: Ptr,
    },
    Pop {
        queue: Ptr,
    },
    Remove {
        queue: Ptr,
        t: Ptr,
    },
    Empty {
        queue: Ptr,
    },
    Peek {
        queue: Ptr,
    },
    Schedule {
        t: Ptr,
    },
    Check,
    WaitExternal,
    Yield,
    Yield1ms,
}

/// A call from the scheduler to its host: (`'n'` run next / `'r'` resume, argument, caller).
type Event = (char, Ptr, Ptr);

/// The scripted host threads, one per implementation.
#[derive(Default)]
struct Script {
    current: Cell<Ptr>,
    host_thread: Cell<bool>,
    log: RefCell<Vec<Event>>,
    /// What another thread does the next time the caller pauses: (that thread, operation).
    on_pause: RefCell<VecDeque<(Ptr, Op)>>,
}

/// One implementation under test.
trait Impl {
    fn script(&self) -> &Script;
    fn words(&self) -> &'static [AtomicU32];
    fn running_head(&self) -> Ptr;
    /// Runs `op` (not `External`), returning its result widened to i64 (0 for none).
    fn call(&self, op: Op) -> i64;

    fn mem(&self) -> GuestMemory<'static> {
        GuestMemory::new(self.words())
    }

    fn run(&self, op: Op) -> i64 {
        match op {
            Op::External { mq, msg, jam } => {
                let script = self.script();
                script.host_thread.set(true);
                let r = self.call(if jam {
                    Op::Jam { mq, msg, flags: 0 }
                } else {
                    Op::Send { mq, msg, flags: 0 }
                });
                script.host_thread.set(false);
                r
            }
            op => self.call(op),
        }
    }
}

/// Takes `t` off whatever queue it's in: a paused thread resumes only once it has been
/// scheduled and popped, so it's in no queue by then.
fn unlink(imp: &(impl Impl + ?Sized), t: Ptr) {
    let mem = imp.mem();
    for queue in queues() {
        let head = if queue == RUNNING_QUEUE {
            imp.running_head()
        } else {
            mem.read_i32(field(queue, 0))
        };
        if head == t {
            if queue == RUNNING_QUEUE {
                imp.call(Op::Pop { queue });
            } else {
                mem.write_u32(field(queue, 0), mem.read_u32(field(t, thread::NEXT)));
                mem.write_u32(field(t, thread::QUEUE), 0);
            }
            return;
        }
        let mut prev = head;
        while prev != 0 {
            let next = mem.read_i32(field(prev, thread::NEXT));
            if next == t {
                mem.write_u32(
                    field(prev, thread::NEXT),
                    mem.read_u32(field(t, thread::NEXT)),
                );
                mem.write_u32(field(t, thread::QUEUE), 0);
                return;
            }
            prev = next;
        }
    }
}

/// The caller pauses: log it, let the scripted thread act, then resume the caller.
fn pause(imp: &(impl Impl + ?Sized), kind: char, arg: Ptr) {
    let script = imp.script();
    let caller = script.current.get();
    script.log.borrow_mut().push((kind, arg, caller));
    let action = script.on_pause.borrow_mut().pop_front();
    match action {
        Some((other, op)) => {
            script.current.set(other);
            imp.run(op);
            script.current.set(caller);
        }
        None if kind == 'n' => panic!("thread {caller:#x} would wait forever"),
        None => {}
    }
    unlink(imp, caller);
}

// ---- the Rust scheduler ----

struct TestHost {
    script: Rc<Script>,
    words: &'static [AtomicU32],
    scheduler: Weak<Scheduler<TestHost>>,
}

struct RustImpl {
    scheduler: Rc<Scheduler<TestHost>>,
}

impl RustImpl {
    fn new(words: &'static [AtomicU32], script: Rc<Script>) -> Self {
        let scheduler = Rc::new_cyclic(|weak| {
            Scheduler::new(TestHost {
                script,
                words,
                scheduler: weak.clone(),
            })
        });
        Self { scheduler }
    }
}

impl TestHost {
    fn imp(&self) -> RustImpl {
        RustImpl {
            scheduler: self.scheduler.upgrade().expect("scheduler alive"),
        }
    }
}

impl Host for TestHost {
    fn this_thread(&self) -> Ptr {
        self.script.current.get()
    }
    fn is_game_thread(&self) -> bool {
        !self.script.host_thread.get()
    }
    fn run_next_thread_and_wait(&self, _mem: &GuestMemory) {
        pause(&self.imp(), 'n', 0);
    }
    fn resume_thread_and_wait(&self, _mem: &GuestMemory, t: Ptr) {
        pause(&self.imp(), 'r', t);
    }
}

impl Impl for RustImpl {
    fn script(&self) -> &Script {
        &self.scheduler.host().script
    }
    fn words(&self) -> &'static [AtomicU32] {
        self.scheduler.host().words
    }
    fn running_head(&self) -> Ptr {
        self.scheduler.running_queue_head()
    }
    fn call(&self, op: Op) -> i64 {
        let s = &*self.scheduler;
        let mem = &self.mem();
        match op {
            Op::Create { mq, msg, count } => {
                create_mesg_queue(mem, mq, msg, count);
                0
            }
            Op::Send { mq, msg, flags } => s.send_mesg(mem, mq, msg, flags).into(),
            Op::Jam { mq, msg, flags } => s.jam_mesg(mem, mq, msg, flags).into(),
            Op::Recv { mq, msg, flags } => s.recv_mesg(mem, mq, msg, flags).into(),
            Op::Insert { queue, t } => {
                s.thread_queue_insert(mem, queue, t);
                0
            }
            Op::Pop { queue } => s.thread_queue_pop(mem, queue).into(),
            Op::Remove { queue, t } => s.thread_queue_remove(mem, queue, t).into(),
            Op::Empty { queue } => s.thread_queue_empty(mem, queue).into(),
            Op::Peek { queue } => s.thread_queue_peek(mem, queue).into(),
            Op::Schedule { t } => {
                s.schedule_running_thread(mem, t);
                0
            }
            Op::Check => {
                s.check_running_queue(mem);
                0
            }
            Op::WaitExternal => {
                s.wait_for_external_message(mem);
                0
            }
            Op::Yield => {
                s.yield_self(mem);
                0
            }
            Op::Yield1ms => {
                s.yield_self_1ms(mem);
                0
            }
            Op::External { .. } => unreachable!("handled by run"),
        }
    }
}

// ---- the C++ reference ----

struct CppImpl {
    script: Rc<Script>,
    words: &'static [AtomicU32],
}

impl CppImpl {
    fn rdram(&self) -> *mut u8 {
        self.words.as_ptr().cast_mut().cast()
    }

    fn install(self: &Rc<Self>) {
        extern "C-unwind" fn this_thread(user: *mut c_void) -> i32 {
            // SAFETY: `user` is the CppImpl installed below, alive for the test.
            unsafe { &*user.cast::<CppImpl>() }.script.current.get()
        }
        extern "C-unwind" fn is_game_thread(user: *mut c_void) -> bool {
            // SAFETY: as above.
            !unsafe { &*user.cast::<CppImpl>() }.script.host_thread.get()
        }
        extern "C-unwind" fn run_next(user: *mut c_void) {
            // SAFETY: as above.
            pause(unsafe { &*user.cast::<CppImpl>() }, 'n', 0);
        }
        extern "C-unwind" fn resume(user: *mut c_void, t: i32) {
            // SAFETY: as above.
            pause(unsafe { &*user.cast::<CppImpl>() }, 'r', t);
        }
        let host = CtestSchedHost {
            user: Rc::as_ptr(self).cast_mut().cast(),
            this_thread,
            is_game_thread,
            run_next_thread_and_wait: run_next,
            resume_thread_and_wait: resume,
        };
        // SAFETY: the C++ copies the struct; `self` outlives its use (one test thread).
        unsafe {
            ctest_sched_reset();
            ctest_sched_set_host(&host);
        }
    }
}

impl Impl for CppImpl {
    fn script(&self) -> &Script {
        &self.script
    }
    fn words(&self) -> &'static [AtomicU32] {
        self.words
    }
    fn running_head(&self) -> Ptr {
        // SAFETY: reads a static.
        unsafe { ctest_sched_running_head() }
    }
    fn call(&self, op: Op) -> i64 {
        let r = self.rdram();
        // SAFETY: the reference runs on this test's guest memory, which holds every address
        // the operations use.
        unsafe {
            match op {
                Op::Create { mq, msg, count } => {
                    ctest_sched_create(r, mq, msg, count);
                    0
                }
                Op::Send { mq, msg, flags } => ctest_sched_send(r, mq, msg, flags).into(),
                Op::Jam { mq, msg, flags } => ctest_sched_jam(r, mq, msg, flags).into(),
                Op::Recv { mq, msg, flags } => ctest_sched_recv(r, mq, msg, flags).into(),
                Op::Insert { queue, t } => {
                    ctest_sched_insert(r, queue, t);
                    0
                }
                Op::Pop { queue } => ctest_sched_pop(r, queue).into(),
                Op::Remove { queue, t } => ctest_sched_remove(r, queue, t).into(),
                Op::Empty { queue } => ctest_sched_empty(r, queue).into(),
                Op::Peek { queue } => ctest_sched_peek(r, queue).into(),
                Op::Schedule { t } => {
                    ctest_sched_schedule(r, t);
                    0
                }
                Op::Check => {
                    ctest_sched_check(r);
                    0
                }
                Op::WaitExternal => {
                    ctest_sched_wait_external(r);
                    0
                }
                Op::Yield => {
                    ctest_sched_yield(r);
                    0
                }
                Op::Yield1ms => {
                    ctest_sched_yield_1ms(r);
                    0
                }
                Op::External { .. } => unreachable!("handled by run"),
            }
        }
    }
}

// ---- the random script ----

fn words() -> &'static [AtomicU32] {
    Box::leak((0..MEMORY_BYTES / 4).map(|_| AtomicU32::new(0)).collect())
}

/// Every thread queue the script uses, the running queue first.
fn queues() -> Vec<Ptr> {
    let mut queues = vec![RUNNING_QUEUE];
    for i in 0..QUEUES {
        queues.push(mq_at(i));
        queues.push(mq_at(i) + 4);
    }
    queues.extend((0..LOOSE_QUEUES).map(loose_queue_at));
    queues
}

/// The threads in `queue`, in order.
fn members(imp: &impl Impl, queue: Ptr) -> Vec<Ptr> {
    let mem = imp.mem();
    let mut t = if queue == RUNNING_QUEUE {
        imp.running_head()
    } else {
        mem.read_i32(field(queue, 0))
    };
    let mut out = Vec::new();
    while t != 0 {
        assert!(
            out.len() < THREADS,
            "queue {queue:#x} has a cycle: {out:x?}"
        );
        out.push(t);
        t = mem.read_i32(field(t, thread::NEXT));
    }
    out
}

/// Threads in no queue.
fn free_threads(imp: &impl Impl) -> Vec<Ptr> {
    let queued: Vec<Ptr> = queues().into_iter().flat_map(|q| members(imp, q)).collect();
    (0..THREADS)
        .map(thread_at)
        .filter(|t| !queued.contains(t))
        .collect()
}

fn pick<T: Copy>(rng: &mut Rng, items: &[T]) -> Option<T> {
    (!items.is_empty()).then(|| items[rng.below(items.len() as u64) as usize])
}

/// One step: the caller (a thread in no queue), the operation, and what another thread does
/// if the caller pauses.
fn next_step(
    rng: &mut Rng,
    imp: &impl Impl,
    pending_external: usize,
) -> (Ptr, Op, Option<(Ptr, Op)>) {
    let free = free_threads(imp);
    let queues = queues();
    let nonempty: Vec<Ptr> = queues
        .iter()
        .copied()
        .filter(|&q| !members(imp, q).is_empty())
        .collect();
    let Some(current) = pick(rng, &free) else {
        // Every thread is queued: free one.
        return (
            0,
            Op::Pop {
                queue: pick(rng, &nonempty).unwrap(),
            },
            None,
        );
    };
    let others: Vec<Ptr> = free.iter().copied().filter(|&t| t != current).collect();
    let mq = mq_at(rng.below(QUEUES as u64) as usize);
    let msg = rng.next_u64() as i32;
    let block = if rng.below(2) == 0 {
        OS_MESG_BLOCK
    } else {
        rng.below(3) as i32 - 1
    };
    match rng.below(20) {
        0 => {
            let i = rng.below(QUEUES as u64) as usize;
            let count = 1 + rng.below(4) as i32;
            (
                current,
                Op::Create {
                    mq: mq_at(i),
                    msg: buffer_at(i),
                    count,
                },
                None,
            )
        }
        1..=4 => {
            let jam = rng.below(3) == 0;
            let op = if jam {
                Op::Jam {
                    mq,
                    msg,
                    flags: block,
                }
            } else {
                Op::Send {
                    mq,
                    msg,
                    flags: block,
                }
            };
            // A blocked sender needs a receiver. (Plan one for every blocking send: messages
            // from host threads are delivered first and may fill the queue.)
            let rescue = (block == OS_MESG_BLOCK).then(|| {
                pick(rng, &others).map(|o| {
                    (
                        o,
                        Op::Recv {
                            mq,
                            msg: 0,
                            flags: 0,
                        },
                    )
                })
            });
            match rescue {
                Some(None) => (current, Op::Send { mq, msg, flags: 0 }, None),
                Some(rescue) => (current, op, rescue),
                None => (current, op, None),
            }
        }
        5..=7 => {
            let out = if rng.below(4) == 0 { 0 } else { MSG_OUT };
            let rescue = (block == OS_MESG_BLOCK).then(|| {
                pick(rng, &others).map(|o| {
                    (
                        o,
                        Op::Send {
                            mq,
                            msg: rng.next_u64() as i32,
                            flags: 0,
                        },
                    )
                })
            });
            match rescue {
                Some(None) => (
                    current,
                    Op::Recv {
                        mq,
                        msg: out,
                        flags: 0,
                    },
                    None,
                ),
                Some(rescue) => (
                    current,
                    Op::Recv {
                        mq,
                        msg: out,
                        flags: block,
                    },
                    rescue,
                ),
                None => (
                    current,
                    Op::Recv {
                        mq,
                        msg: out,
                        flags: block,
                    },
                    None,
                ),
            }
        }
        8 => (
            current,
            Op::External {
                mq,
                msg,
                jam: rng.below(3) == 0,
            },
            None,
        ),
        9 | 10 => {
            let t = pick(rng, &others).unwrap_or(current);
            (
                current,
                Op::Insert {
                    queue: pick(rng, &queues).unwrap(),
                    t,
                },
                None,
            )
        }
        11 => match pick(rng, &nonempty) {
            Some(queue) => (current, Op::Pop { queue }, None),
            None => (current, Op::Check, None),
        },
        12 => {
            // Only removals that return: the head, or a one-thread queue, or a null queue.
            let queue = pick(rng, &queues).unwrap();
            let threads = members(imp, queue);
            // (On an empty queue the C++ reads through a null thread, so pass a null queue.)
            let t = match threads.as_slice() {
                [] => thread_at(0),
                [head, ..] if rng.below(2) == 0 || threads.len() > 1 => *head,
                _ => pick(rng, &others).unwrap_or(current),
            };
            let queue = if threads.is_empty() || rng.below(8) == 0 {
                0
            } else {
                queue
            };
            (current, Op::Remove { queue, t }, None)
        }
        13 => (
            current,
            Op::Empty {
                queue: pick(rng, &queues).unwrap(),
            },
            None,
        ),
        14 => (
            current,
            Op::Peek {
                queue: pick(rng, &queues).unwrap(),
            },
            None,
        ),
        15 => {
            let t = pick(rng, &others).unwrap_or(current);
            (current, Op::Schedule { t }, None)
        }
        16 | 17 => {
            let rescue = pick(rng, &others).map(|o| (o, Op::Send { mq, msg, flags: 0 }));
            (current, Op::Check, rescue)
        }
        _ if pending_external > 0 => {
            let op = match rng.below(3) {
                0 => Op::WaitExternal,
                1 => Op::Yield,
                _ => Op::Yield1ms,
            };
            (current, op, None)
        }
        _ if rng.below(16) == 0 => (current, Op::Yield1ms, None),
        _ => (current, Op::Check, None),
    }
}

fn snapshot(words: &[AtomicU32]) -> Vec<u32> {
    words.iter().map(|w| w.load(Ordering::Relaxed)).collect()
}

fn compare(step: usize, op: Op, rust: &RustImpl, cpp: &CppImpl, results: (i64, i64)) {
    let context = || format!("step {step}: {op:?}");
    assert_eq!(results.0, results.1, "{}: result", context());
    assert_eq!(
        *Impl::script(rust).log.borrow(),
        *cpp.script.log.borrow(),
        "{}: host calls",
        context()
    );
    assert_eq!(
        rust.running_head(),
        cpp.running_head(),
        "{}: running queue",
        context()
    );
    let (r, c) = (snapshot(rust.words()), snapshot(cpp.words()));
    if let Some(i) = (0..r.len()).find(|&i| r[i] != c[i]) {
        panic!(
            "{}: guest word {:#x} is {:#x} in Rust, {:#x} in C++",
            context(),
            0x8000_0000_u32 + i as u32 * 4,
            r[i],
            c[i]
        );
    }
}

fn setup(imp: &impl Impl, rng: &mut Rng) {
    let mem = imp.mem();
    for i in 0..THREADS {
        let t = thread_at(i);
        // Priorities from a small range, so equal priorities are common.
        mem.write_u32(field(t, thread::PRIORITY), rng.below(5) as u32 * 10);
        mem.write_u32(field(t, thread::ID), i as u32 + 1);
    }
    for i in 0..QUEUES {
        imp.run(Op::Create {
            mq: mq_at(i),
            msg: buffer_at(i),
            count: 1 + rng.below(4) as i32,
        });
    }
}

/// Runs one script; returns how often threads paused to run another (`'n'`) and to resume one
/// (`'r'`).
fn run_seed(seed: u64, steps: usize) -> (usize, usize) {
    let rust = RustImpl::new(words(), Rc::default());
    let cpp = Rc::new(CppImpl {
        script: Rc::default(),
        words: words(),
    });
    cpp.install();

    // Same seed for both setups, so both start identical.
    setup(&rust, &mut Rng(seed));
    setup(&*cpp, &mut Rng(seed));

    let mut rng = Rng(seed ^ 0x5DEE_CE66);
    let mut pending_external = 0;
    let mut pauses = (0, 0);
    for step in 0..steps {
        let (current, op, rescue) = next_step(&mut rng, &rust, pending_external);
        for script in [Impl::script(&rust), &cpp.script] {
            script.current.set(current);
            script.log.borrow_mut().clear();
            script.on_pause.borrow_mut().clear();
            script.on_pause.borrow_mut().extend(rescue);
        }
        if std::env::var_os("SCHED_TRACE").is_some() {
            let lists: Vec<String> = queues()
                .into_iter()
                .map(|q| format!("{q:x}:{:x?}", members(&rust, q)))
                .collect();
            eprintln!("  queues {}", lists.join(" "));
            eprintln!(
                "seed {seed:#x} step {step}: thread {current:#x} {op:x?} rescue {rescue:x?} pending {pending_external}"
            );
        }
        let results = (rust.run(op), cpp.run(op));
        compare(step, op, &rust, &cpp, results);
        for &(kind, ..) in Impl::script(&rust).log.borrow().iter() {
            *if kind == 'n' {
                &mut pauses.0
            } else {
                &mut pauses.1
            } += 1;
        }
        // The script only makes moves the runtime could: no thread in two queues.
        let mut queued: Vec<Ptr> = queues()
            .into_iter()
            .flat_map(|q| members(&rust, q))
            .collect();
        let total = queued.len();
        queued.sort_unstable();
        queued.dedup();
        assert_eq!(
            queued.len(),
            total,
            "seed {seed:#x} step {step}: {op:x?} left a thread in two queues"
        );

        // Game-thread sends and receives deliver every pending host message first; the
        // waits take one.
        let delivers_all =
            |op: Op| matches!(op, Op::Send { .. } | Op::Jam { .. } | Op::Recv { .. });
        if delivers_all(op) || rescue.is_some_and(|(_, op)| delivers_all(op)) {
            pending_external = 0;
        }
        match op {
            Op::External { .. } => pending_external += 1,
            Op::WaitExternal | Op::Yield => pending_external -= 1,
            Op::Yield1ms => pending_external = pending_external.saturating_sub(1),
            _ => {}
        }
    }
    pauses
}

#[test]
fn scheduler_matches_the_cpp() {
    // One test, so one thread drives the C++ reference's statics.
    // SCHED_SEED=<n> runs one script; SCHED_TRACE=1 prints each step.
    let only: Option<u64> = std::env::var("SCHED_SEED").ok().map(|s| s.parse().unwrap());
    let mut pauses = (0, 0);
    for seed in 1..=200_u64 {
        if only.is_some_and(|only| only != seed) {
            continue;
        }
        let (n, r) = run_seed(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15), 400);
        pauses = (pauses.0 + n, pauses.1 + r);
    }
    eprintln!(
        "threads paused {} times to run the next thread, {} to resume one",
        pauses.0, pauses.1
    );
    if only.is_none() {
        assert!(
            pauses.0 > 1000 && pauses.1 > 1000,
            "too few pauses: {pauses:?}"
        );
    }
}
