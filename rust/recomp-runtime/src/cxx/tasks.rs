//! The graphics and RSP task threads' C boundary (`crate::sched::tasks`): the `recomp_rs_*`
//! functions `runtime.patch` forwards `events.cpp`'s `submit_rsp_task`, `init_events`,
//! `join_event_threads`, `trigger_config_action`, `get_vi_regs`, `get_display_refresh_rate`
//! and `get_resolution_scale` to, and the C calls (`recomp_renderer_*`, `recomp_rsp_*`) the
//! threads make into the renderer and the RSP microcode, which stay C++.

use recomp_abi::GuestMemory;
use recomp_abi::export::memory_at;

use super::events::EVENTS;
use super::imports;
use super::lockstep::LOCKSTEP;
use crate::sched::Ptr;
use crate::sched::events::ViRegs;
use crate::sched::tasks::{Tasks, TasksHost};

/// ultramodern, as the task threads see it.
pub struct CxxTasksHost;

impl TasksHost for CxxTasksHost {
    type Renderer = imports::GameRenderer;

    fn create_renderer(&self) -> imports::GameRenderer {
        imports::create_renderer()
    }

    fn gfx_init_callback(&self) {
        imports::gfx_init_callback();
    }

    fn rsp_init(&self) {
        imports::rsp_init();
    }

    fn run_rsp_task(&self, mem: &GuestMemory, task: Ptr) -> bool {
        imports::run_rsp_task(mem, task)
    }

    fn rsp_task_failed(&self, task_type: u32) -> ! {
        eprintln!("Failed to execute task type: {task_type}");
        imports::quick_exit()
    }

    fn sp_complete(&self, mem: &GuestMemory) {
        EVENTS.sp_complete(mem);
    }

    fn dp_complete(&self, mem: &GuestMemory) {
        EVENTS.dp_complete(mem);
    }

    fn measure_input_latency(&self) {
        imports::measure_input_latency();
    }

    fn game_started(&self) -> bool {
        imports::game_started()
    }

    fn exited(&self) -> bool {
        super::exited()
    }

    fn wait_graphics_shutdown(&self) {
        imports::wait_graphics_shutdown();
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
    TASKS.join(super::events::recomp_rs_join_vi_thread);
    super::timer::TIMERS.stop();
}
