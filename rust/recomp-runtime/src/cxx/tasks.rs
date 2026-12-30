//! The graphics and RSP task threads' C boundary (`crate::sched::tasks`): the `recomp_rs_*`
//! functions `runtime.patch` forwards `events.cpp`'s `submit_rsp_task`, `init_events`,
//! `join_event_threads`, `trigger_config_action`, `get_vi_regs`, `get_display_refresh_rate`
//! and `get_resolution_scale` to, and the C calls (`recomp_renderer_*`, `recomp_rsp_*`) the
//! threads make into the renderer and the RSP microcode, which stay C++.

use std::ffi::c_void;

use recomp_abi::GuestMemory;
use recomp_abi::export::memory_at;

use super::events::EVENTS;
use super::lockstep::LOCKSTEP;
use crate::sched::Ptr;
use crate::sched::events::ViRegs;
use crate::sched::tasks::{OsTask, Renderer, Tasks, TasksHost};

unsafe extern "C" {
    fn recomp_renderer_create() -> *mut c_void;
    fn recomp_renderer_destroy(renderer: *mut c_void);
    fn recomp_renderer_valid(renderer: *mut c_void) -> bool;
    fn recomp_renderer_setup_result(renderer: *mut c_void) -> i32;
    fn recomp_renderer_chosen_api(renderer: *mut c_void) -> i32;
    fn recomp_renderer_enable_instant_present(renderer: *mut c_void);
    fn recomp_renderer_send_dl(renderer: *mut c_void, task: *const OsTask);
    fn recomp_renderer_update_screen(renderer: *mut c_void);
    fn recomp_renderer_update_config(renderer: *mut c_void);
    fn recomp_renderer_display_framerate(renderer: *mut c_void) -> u32;
    fn recomp_renderer_resolution_scale(renderer: *mut c_void) -> f32;
    fn recomp_renderer_shutdown(renderer: *mut c_void);
    fn recomp_events_gfx_init_callback();
    fn recomp_rsp_init();
    fn recomp_rsp_run_task(rdram: *mut u8, task: Ptr) -> bool;
    fn recomp_quick_exit() -> !;
    fn recomp_measure_input_latency();
    fn recomp_wait_graphics_shutdown();
    fn recomp_is_game_started() -> bool;
}

/// The C++ `RendererContext` (with the config it last accepted), owned by the graphics thread.
pub struct CxxRenderer(*mut c_void);

impl Drop for CxxRenderer {
    fn drop(&mut self) {
        // SAFETY: the handle came from recomp_renderer_create and is destroyed once.
        unsafe { recomp_renderer_destroy(self.0) }
    }
}

// SAFETY (for each method): `self.0` is a live handle from recomp_renderer_create, used on the
// graphics thread that created it.
#[allow(clippy::undocumented_unsafe_blocks)]
impl Renderer for CxxRenderer {
    fn valid(&mut self) -> bool {
        unsafe { recomp_renderer_valid(self.0) }
    }
    fn setup_result(&mut self) -> i32 {
        unsafe { recomp_renderer_setup_result(self.0) }
    }
    fn chosen_api(&mut self) -> i32 {
        unsafe { recomp_renderer_chosen_api(self.0) }
    }
    fn enable_instant_present(&mut self) {
        unsafe { recomp_renderer_enable_instant_present(self.0) }
    }
    fn send_dl(&mut self, task: &OsTask) {
        // The task has `OSTask`'s layout and outlives the call.
        unsafe { recomp_renderer_send_dl(self.0, task) }
    }
    fn update_screen(&mut self) {
        unsafe { recomp_renderer_update_screen(self.0) }
    }
    fn update_config(&mut self) {
        unsafe { recomp_renderer_update_config(self.0) }
    }
    fn display_framerate(&mut self) -> u32 {
        unsafe { recomp_renderer_display_framerate(self.0) }
    }
    fn resolution_scale(&mut self) -> f32 {
        unsafe { recomp_renderer_resolution_scale(self.0) }
    }
    fn shutdown(&mut self) {
        unsafe { recomp_renderer_shutdown(self.0) }
    }
}

/// ultramodern, as the task threads see it.
pub struct CxxTasksHost;

impl TasksHost for CxxTasksHost {
    type Renderer = CxxRenderer;

    fn create_renderer(&self) -> CxxRenderer {
        // SAFETY: creates the renderer for the window init_events was given.
        CxxRenderer(unsafe { recomp_renderer_create() })
    }

    fn gfx_init_callback(&self) {
        // SAFETY: calls the game's graphics init callback, if it set one.
        unsafe { recomp_events_gfx_init_callback() }
    }

    fn rsp_init(&self) {
        // SAFETY: calls the game's RSP init callback, if it set one.
        unsafe { recomp_rsp_init() }
    }

    fn run_rsp_task(&self, mem: &GuestMemory, task: Ptr) -> bool {
        // SAFETY: `task` is the guest OSTask the game submitted, in this RDRAM.
        unsafe { recomp_rsp_run_task(mem.as_ptr(), task) }
    }

    fn rsp_task_failed(&self, task_type: u32) -> ! {
        eprintln!("Failed to execute task type: {task_type}");
        // SAFETY: exits the process.
        unsafe { recomp_quick_exit() }
    }

    fn sp_complete(&self, mem: &GuestMemory) {
        EVENTS.sp_complete(mem);
    }

    fn dp_complete(&self, mem: &GuestMemory) {
        EVENTS.dp_complete(mem);
    }

    fn measure_input_latency(&self) {
        // SAFETY: records the time for the input latency measurement.
        unsafe { recomp_measure_input_latency() }
    }

    fn game_started(&self) -> bool {
        // SAFETY: reads librecomp's game status.
        unsafe { recomp_is_game_started() }
    }

    fn exited(&self) -> bool {
        super::exited()
    }

    fn wait_graphics_shutdown(&self) {
        // SAFETY: waits on librecomp's semaphore.
        unsafe { recomp_wait_graphics_shutdown() }
    }
}

/// The game's graphics and RSP task threads.
pub static TASKS: Tasks<CxxTasksHost> = Tasks::new(CxxTasksHost);

/// `ultramodern::submit_rsp_task`, from `osSpTaskStartGo`.
#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_submit_rsp_task(rdram: *mut u8, task: Ptr) {
    let mem = memory_at(rdram);
    if !LOCKSTEP.submit_task(mem, task) {
        TASKS.submit_rsp_task(mem, task);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_trigger_config_action() {
    TASKS.trigger_config_action();
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_display_refresh_rate() -> u32 {
    TASKS.display_refresh_rate()
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_resolution_scale() -> f32 {
    TASKS.resolution_scale()
}

/// `renderer::get_vi_regs`: the registers of the screen update being drawn.
#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_vi_regs() -> *mut ViRegs {
    TASKS.screen_regs_ptr().cast_mut()
}

/// Starts the graphics and RSP task threads and waits for both. Returns the renderer's
/// `SetupResult` and stores the API it chose in `chosen_api`; init_events reports a failure.
///
/// # Safety
///
/// `chosen_api` is valid for a write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recomp_rs_start_task_threads(rdram: *mut u8, chosen_api: *mut i32) -> i32 {
    let setup = TASKS.start(memory_at(rdram));
    // SAFETY: from the caller.
    unsafe { chosen_api.write(setup.chosen_api) };
    setup.result
}

/// `join_event_threads`: the graphics thread, the VI thread, then the RSP task thread. The
/// timer thread is stopped here too, since librecomp frees RDRAM soon after (the C++ leaves
/// it running).
#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_join_event_threads() {
    LOCKSTEP.wait_parked();
    TASKS.join(|| super::events::recomp_rs_join_vi_thread());
    super::timer::TIMERS.stop();
}
