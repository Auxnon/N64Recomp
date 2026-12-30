//! The graphics and RSP task threads (the rest of `events.cpp`): `submit_rsp_task`, the
//! graphics thread's queue of actions (display lists, screen updates, config changes), the RSP
//! task thread, and the display refresh rate and resolution scale the renderer reports.
//!
//! Graphics tasks are copied into the action queue and handed to the renderer one at a time;
//! the RSP is reported done before the display list is drawn and the RDP after, as the C++
//! does. Every other task (audio, say) goes to the RSP task thread by pointer, so it reads
//! the task as it is when it runs.
//!
//! The renderer itself stays C++ (`RendererContext`, RT64 or the fast3d adapter): it is reached
//! through [`Renderer`], which the game build implements with one C call per method.

use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use recomp_abi::GuestMemory;

use super::events::ViRegs;
use super::{Ptr, field};
use crate::sync::{BlockingQueue, lock};

/// libultra's `M_GFXTASK`.
pub const M_GFXTASK: u32 = 1;

/// `OSTask` (16 words, 8-byte aligned), copied out of guest memory for a graphics task.
#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OsTask {
    pub words: [u32; 16],
}

impl OsTask {
    pub fn read(mem: &GuestMemory, task: Ptr) -> Self {
        let mut words = [0; 16];
        for (i, word) in words.iter_mut().enumerate() {
            *word = mem.read_u32(field(task, 4 * i as i64));
        }
        Self { words }
    }

    /// `t.type`.
    pub fn task_type(&self) -> u32 {
        self.words[0]
    }
}

/// One of the graphics thread's jobs (`Action`).
#[derive(Clone, Copy, Debug)]
enum Action {
    SpTask(OsTask),
    /// Lockstep mode's graphics task: only drawn, with no messages, then counted in `drawn`.
    Draw(OsTask),
    ScreenUpdate(ViRegs),
    UpdateConfig,
}

/// `RendererContext`, as the graphics thread uses it. Created, used and dropped on that
/// thread only.
pub trait Renderer {
    fn valid(&mut self) -> bool;
    /// `renderer::SetupResult`, as an integer (0 is success).
    fn setup_result(&mut self) -> i32;
    /// `renderer::GraphicsApi`, as an integer.
    fn chosen_api(&mut self) -> i32;
    fn enable_instant_present(&mut self);
    fn send_dl(&mut self, task: &OsTask);
    /// Reads the VI registers through `renderer::get_vi_regs` ([`Tasks::screen_regs`]).
    fn update_screen(&mut self);
    /// Hands the renderer the current graphics config and the one it last accepted, and
    /// remembers the new one if it accepts it (the C++ thread's `old_config`, which starts as
    /// the config just before the renderer was created).
    fn update_config(&mut self);
    fn display_framerate(&mut self) -> u32;
    fn resolution_scale(&mut self) -> f32;
    fn shutdown(&mut self);
}

/// What the task threads need from the rest of the runtime.
pub trait TasksHost: Sync {
    type Renderer: Renderer;
    /// `renderer::create_render_context` with the window and the config's developer mode.
    fn create_renderer(&self) -> Self::Renderer;
    /// The game's `events::callbacks_t::gfx_init_callback`, if any.
    fn gfx_init_callback(&self);
    /// `rsp::init`.
    fn rsp_init(&self);
    /// `rsp::run_task` on the task at `task`: false if it has no microcode.
    fn run_rsp_task(&self, mem: &GuestMemory, task: Ptr) -> bool;
    /// An RSP task couldn't run: report it and exit (`ULTRAMODERN_QUICK_EXIT`).
    fn rsp_task_failed(&self, task_type: u32) -> !;
    /// The SP and DP completion messages (`sp_complete`, `dp_complete`).
    fn sp_complete(&self, mem: &GuestMemory);
    fn dp_complete(&self, mem: &GuestMemory);
    fn measure_input_latency(&self);
    fn game_started(&self) -> bool;
    fn exited(&self) -> bool;
    /// Waits for librecomp to signal `graphics_shutdown_ready`.
    fn wait_graphics_shutdown(&self);
}

/// How long the graphics thread waits for an action before checking for exit again.
const ACTION_WAIT: Duration = Duration::from_millis(1);

/// The registers' count in [`ViRegs`].
const VI_REG_COUNT: usize = 14;
const _: () = assert!(size_of::<ViRegs>() == 4 * VI_REG_COUNT);

fn regs_to_words(regs: &ViRegs) -> [u32; VI_REG_COUNT] {
    [
        regs.status,
        regs.origin,
        regs.width,
        regs.intr,
        regs.v_current_line,
        regs.timing,
        regs.v_sync,
        regs.h_sync,
        regs.leap,
        regs.h_start,
        regs.v_start,
        regs.v_burst,
        regs.x_scale,
        regs.y_scale,
    ]
}

fn words_to_regs(w: [u32; VI_REG_COUNT]) -> ViRegs {
    ViRegs {
        status: w[0],
        origin: w[1],
        width: w[2],
        intr: w[3],
        v_current_line: w[4],
        timing: w[5],
        v_sync: w[6],
        h_sync: w[7],
        leap: w[8],
        h_start: w[9],
        v_start: w[10],
        v_burst: w[11],
        x_scale: w[12],
        y_scale: w[13],
    }
}

/// How the renderer came up: `renderer::SetupResult` (0 is success) and the API it chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setup {
    pub result: i32,
    pub chosen_api: i32,
}

/// The two task threads and what they share.
pub struct Tasks<H> {
    host: H,
    actions: BlockingQueue<Action>,
    /// Non-graphics tasks by guest pointer; `None` ends the thread.
    rsp_tasks: BlockingQueue<Option<Ptr>>,
    /// The VI registers of the screen update being drawn (`update_screen_regs`). Laid out as
    /// [`ViRegs`]: the renderer reads them through the pointer [`Tasks::screen_regs_ptr`]
    /// gives, on the graphics thread, which is the only writer.
    screen_regs: [AtomicU32; VI_REG_COUNT],
    display_refresh_rate: AtomicU32,
    /// An `f32`'s bits.
    resolution_scale: AtomicU32,
    setup_result: AtomicI32,
    chosen_api: AtomicI32,
    threads: std::sync::Mutex<Option<(JoinHandle<()>, JoinHandle<()>)>>,
    /// Lockstep mode: how many [`Action::Draw`] tasks are done, and how many screen updates
    /// are waiting.
    drawn: std::sync::Mutex<u64>,
    drawn_changed: std::sync::Condvar,
    screens_waiting: AtomicU32,
}

/// Screen updates allowed to wait in lockstep mode, where a game that isn't held to 60 frames
/// a second would queue them faster than they are shown.
const MAX_SCREENS_WAITING: u32 = 2;

impl<H: TasksHost + 'static> Tasks<H> {
    pub const fn new(host: H) -> Self {
        Self {
            host,
            actions: BlockingQueue::new(),
            rsp_tasks: BlockingQueue::new(),
            screen_regs: [const { AtomicU32::new(0) }; VI_REG_COUNT],
            display_refresh_rate: AtomicU32::new(60),
            resolution_scale: AtomicU32::new(0x3F80_0000), // 1.0
            setup_result: AtomicI32::new(0),
            chosen_api: AtomicI32::new(0),
            threads: std::sync::Mutex::new(None),
            drawn: std::sync::Mutex::new(0),
            drawn_changed: std::sync::Condvar::new(),
            screens_waiting: AtomicU32::new(0),
        }
    }

    pub fn host(&self) -> &H {
        &self.host
    }

    /// `submit_rsp_task`: graphics tasks are copied to the graphics thread; others go to the
    /// RSP task thread by pointer.
    pub fn submit_rsp_task(&self, mem: &GuestMemory, task: Ptr) {
        let copy = OsTask::read(mem, task);
        if copy.task_type() == M_GFXTASK {
            self.actions.push(Action::SpTask(copy));
        } else {
            self.rsp_tasks.push(Some(task));
        }
    }

    /// Queues a screen update with the VI registers (from the VI thread).
    pub fn screen_update(&self, regs: &ViRegs) {
        self.screens_waiting.fetch_add(1, Ordering::SeqCst);
        self.actions.push(Action::ScreenUpdate(*regs));
    }

    /// As [`Tasks::screen_update`], unless enough are waiting already.
    pub fn screen_update_or_skip(&self, regs: &ViRegs) {
        if self.screens_waiting.load(Ordering::SeqCst) < MAX_SCREENS_WAITING {
            self.screen_update(regs);
        }
    }

    /// Lockstep mode: hands a graphics task over to be drawn, with no messages sent.
    pub fn draw(&self, task: OsTask) {
        self.actions.push(Action::Draw(task));
    }

    /// Waits until `count` [`Tasks::draw`] tasks are done, or the game exits.
    pub fn wait_drawn(&self, count: u64) {
        let mut drawn = lock(&self.drawn);
        while *drawn < count && !self.host.exited() {
            drawn = self
                .drawn_changed
                .wait_timeout(drawn, Duration::from_millis(100))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Lockstep mode: runs an RSP task (audio, say) here and now.
    pub fn run_rsp_task(&self, mem: &GuestMemory, task: Ptr) {
        if !self.host.run_rsp_task(mem, task) {
            self.host
                .rsp_task_failed(OsTask::read(mem, task).task_type());
        }
    }

    /// `trigger_config_action`: the renderer picks up the graphics config.
    pub fn trigger_config_action(&self) {
        self.actions.push(Action::UpdateConfig);
    }

    /// `get_display_refresh_rate`: as the renderer last reported it (60 until then).
    pub fn display_refresh_rate(&self) -> u32 {
        self.display_refresh_rate.load(Ordering::SeqCst)
    }

    /// `get_resolution_scale`: as the renderer last reported it (1 until then).
    pub fn resolution_scale(&self) -> f32 {
        f32::from_bits(self.resolution_scale.load(Ordering::SeqCst))
    }

    /// The VI registers of the screen update being drawn.
    pub fn screen_regs(&self) -> ViRegs {
        words_to_regs(std::array::from_fn(|i| {
            self.screen_regs[i].load(Ordering::Relaxed)
        }))
    }

    /// `renderer::get_vi_regs`: where the renderer reads [`Tasks::screen_regs`].
    pub fn screen_regs_ptr(&self) -> *const ViRegs {
        self.screen_regs.as_ptr().cast()
    }

    /// Starts the graphics and RSP task threads and waits until both are ready (the renderer
    /// is up, or failed to come up), so no task arrives before they can take it.
    pub fn start(&'static self, mem: &'static GuestMemory<'static>) -> Setup {
        let (ready, wait) = mpsc::sync_channel(2);
        let gfx_ready = ready.clone();
        let gfx = std::thread::Builder::new()
            .name("Gfx Thread".into())
            .spawn(move || self.run_gfx_thread(mem, || gfx_ready.send(()).unwrap_or(())))
            .expect("couldn't start the graphics thread");
        let task = std::thread::Builder::new()
            .name("SP Task Thread".into())
            .spawn(move || self.run_task_thread(mem, || ready.send(()).unwrap_or(())))
            .expect("couldn't start the RSP task thread");
        for _ in 0..2 {
            // A thread that ended without signalling (a panic) ends the wait too.
            let _ = wait.recv();
        }
        *lock(&self.threads) = Some((gfx, task));
        Setup {
            result: self.setup_result.load(Ordering::SeqCst),
            chosen_api: self.chosen_api.load(Ordering::SeqCst),
        }
    }

    /// `join_event_threads`: waits for the graphics thread (which ends once the game exits and
    /// `graphics_shutdown_ready` is signalled), then `join_vi`, then ends the RSP task thread.
    pub fn join(&self, join_vi: impl FnOnce()) {
        let threads = lock(&self.threads).take();
        let Some((gfx, task)) = threads else {
            join_vi();
            return;
        };
        let _ = gfx.join();
        join_vi();
        self.rsp_tasks.push(None);
        let _ = task.join();
    }

    /// `task_thread_func`: runs each non-graphics task, then sends the SP message.
    pub fn run_task_thread(&self, mem: &GuestMemory, ready: impl FnOnce()) {
        ready();
        while let Some(task) = self.rsp_tasks.pop() {
            if !self.host.run_rsp_task(mem, task) {
                self.host
                    .rsp_task_failed(OsTask::read(mem, task).task_type());
            }
            self.host.sp_complete(mem);
        }
    }

    /// `gfx_thread_func`: creates the renderer, then works through the action queue until
    /// the game exits.
    pub fn run_gfx_thread(&self, mem: &GuestMemory, ready: impl FnOnce()) {
        let mut renderer = self.host.create_renderer();
        self.chosen_api
            .store(renderer.chosen_api(), Ordering::SeqCst);
        if !renderer.valid() {
            self.setup_result
                .store(renderer.setup_result(), Ordering::SeqCst);
            ready();
            return;
        }
        self.host.gfx_init_callback();
        self.host.rsp_init();
        ready();

        let mut instant_present = false;
        while !self.host.exited() {
            let Some(action) = self.actions.pop_timeout(ACTION_WAIT) else {
                continue;
            };
            match action {
                Action::SpTask(task) => {
                    if self.host.game_started() && !instant_present {
                        renderer.enable_instant_present();
                        instant_present = true;
                    }
                    // The RSP is reported done at once: the game can queue other task types,
                    // but waits for the RDP before the next graphics task, and keeps the RSP's
                    // inputs until then.
                    self.host.sp_complete(mem);
                    self.host.measure_input_latency();
                    renderer.send_dl(&task);
                    self.host.dp_complete(mem);
                }
                Action::Draw(task) => {
                    self.host.measure_input_latency();
                    renderer.send_dl(&task);
                    *lock(&self.drawn) += 1;
                    self.drawn_changed.notify_all();
                }
                Action::ScreenUpdate(regs) => {
                    self.screens_waiting.fetch_sub(1, Ordering::SeqCst);
                    for (slot, word) in self.screen_regs.iter().zip(regs_to_words(&regs)) {
                        slot.store(word, Ordering::Relaxed);
                    }
                    renderer.update_screen();
                    self.display_refresh_rate
                        .store(renderer.display_framerate(), Ordering::SeqCst);
                    self.resolution_scale
                        .store(renderer.resolution_scale().to_bits(), Ordering::SeqCst);
                }
                Action::UpdateConfig => renderer.update_config(),
            }
        }

        self.host.wait_graphics_shutdown();
        renderer.shutdown();
    }
}
