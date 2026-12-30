//! What `crate::cxx` gets from C++ in a game that has any: the same functions, answered here.

use std::ffi::CStr;
use std::sync::atomic::Ordering;

use recomp_abi::GuestMemory;
use recomp_render::vi::ViRegs;

use super::{EXITED, GRAPHICS_SHUTDOWN, ROM, STARTED, functions, game};
use crate::cxx::lockstep::gfx_task;
use crate::cxx::sched::SCHEDULER;
use crate::cxx::state;
use crate::cxx::tasks::TASKS;
use crate::cxx::{Device, Pak, SaveType};
use crate::sched::tasks::{OsTask, Renderer};
use crate::sched::{Ptr, field, thread};

/// Where the PI handles are, just past the 8 MB the game knows of. 0x18 bytes each.
const CART_HANDLE: i32 = 0x8080_0000_u32 as i32;
const DRIVE_HANDLE: i32 = CART_HANDLE + 0x18;
const FLASH_HANDLE: i32 = DRIVE_HANDLE + 0x18;

pub fn save_type() -> SaveType {
    game().save_type
}

pub fn eeprom_allowed() -> bool {
    use SaveType::{AllowAll, Eep4k, Eep16k};
    matches!(save_type(), Eep4k | Eep16k | AllowAll)
}

pub fn flashram_allowed() -> bool {
    matches!(save_type(), SaveType::Flashram | SaveType::AllowAll)
}

pub fn sram_allowed() -> bool {
    matches!(save_type(), SaveType::Sram | SaveType::AllowAll)
}

pub fn cart_handle() -> i32 {
    CART_HANDLE
}

pub fn drive_handle() -> i32 {
    DRIVE_HANDLE
}

pub fn flash_handle() -> i32 {
    FLASH_HANDLE
}

pub fn with_rom<R>(f: impl FnOnce(&[u8]) -> R) -> R {
    f(ROM.get().map_or(&[], Vec::as_slice))
}

/// The controllers are kept current by the main thread.
pub fn input_poll() {}

fn controller(port: i32) -> Option<super::Controller> {
    let port = usize::try_from(port).ok().filter(|&port| port < 4)?;
    (game().controller)(port)
}

pub fn input_get(port: i32) -> Option<(u16, f32, f32)> {
    controller(port).map(|c| (c.buttons, c.stick_x, c.stick_y))
}

/// recomp-shell has no rumble yet.
pub fn input_set_rumble(_port: i32, _on: bool) {}

pub fn input_device_info(port: i32) -> (Device, Pak) {
    let device = match controller(port) {
        Some(_) => Device::Controller,
        None => Device::None,
    };
    (device, Pak::None)
}

/// Prints the message and shows it in a box.
pub fn message_box(message: &str) {
    recomp_shell::message::error(game().title, message);
}

pub fn fatal_error(message: &CStr) -> ! {
    message_box(&message.to_string_lossy());
    quick_exit()
}

pub fn exited() -> bool {
    EXITED.load(Ordering::SeqCst)
}

pub fn quick_exit() -> ! {
    super::memory::exit_now(1)
}

pub fn run_thread_function(mem: &GuestMemory, entry: Ptr, sp: Ptr, arg: Ptr) {
    functions::run(mem, entry, sp, arg, |registers| {
        state::thread_starts(SCHEDULER.host().current_context(mem), registers);
    });
}

pub fn game_thread_name(mem: &GuestMemory, t: Ptr) -> String {
    format!("Game Thread {}", mem.read_i32(field(t, thread::ID)))
}

pub fn vi_callback() {
    super::on_vi();
}

pub fn game_started() -> bool {
    STARTED.load(Ordering::SeqCst)
}

pub fn gfx_init_callback() {}

pub fn rsp_init() {}

pub fn run_rsp_task(mem: &GuestMemory, task: Ptr) -> bool {
    (game().rsp_task)(mem, &OsTask::read(mem, task))
}

pub fn measure_input_latency() {}

pub fn wait_graphics_shutdown() {
    GRAPHICS_SHUTDOWN.wait();
}

/// fast3d, on the shell's window. recomp-render keeps the renderer itself on the graphics
/// thread, which created it.
pub struct GameRenderer {
    created: bool,
}

/// Prints why if it can't.
pub fn create_renderer() -> GameRenderer {
    let (width, height) = recomp_shell::window::size();
    let created = recomp_shell::window::window()
        .is_some_and(|window| recomp_render::create_on(window.clone(), width, height));
    GameRenderer { created }
}

impl Renderer for GameRenderer {
    fn valid(&mut self) -> bool {
        self.created
    }

    fn setup_result(&mut self) -> i32 {
        i32::from(!self.created)
    }

    fn chosen_api(&mut self) -> i32 {
        0
    }

    fn enable_instant_present(&mut self) {}

    fn send_dl(&mut self, task: &OsTask) {
        recomp_render::recomp_render_fast3d_send_dl(gfx_task(task));
    }

    fn update_screen(&mut self) {
        let r = TASKS.screen_regs();
        let vi = ViRegs {
            status: r.status,
            origin: r.origin,
            width: r.width,
            intr: r.intr,
            v_current_line: r.v_current_line,
            timing: r.timing,
            v_sync: r.v_sync,
            h_sync: r.h_sync,
            leap: r.leap,
            h_start: r.h_start,
            v_start: r.v_start,
            v_burst: r.v_burst,
            x_scale: r.x_scale,
            y_scale: r.y_scale,
        };
        let (width, height) = recomp_shell::window::size();
        recomp_render::recomp_render_fast3d_update_screen(vi, width, height);
    }

    fn update_config(&mut self) {}

    fn display_framerate(&mut self) -> u32 {
        60
    }

    fn resolution_scale(&mut self) -> f32 {
        1.0
    }

    fn shutdown(&mut self) {
        recomp_render::recomp_render_fast3d_shutdown();
    }
}
