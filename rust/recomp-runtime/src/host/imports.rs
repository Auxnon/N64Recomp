//! What `crate::cxx` gets from C++ in a game that has any: the same functions, answered here.

use std::ffi::CStr;
use std::sync::atomic::Ordering;

use recomp_abi::GuestMemory;

#[cfg(feature = "web")]
pub use super::machine::draw_only_other_images;
pub use super::machine::{GameRenderer, create_renderer};
use super::{EXITED, GRAPHICS_SHUTDOWN, ROM, STARTED, functions, game};
use crate::cxx::sched::SCHEDULER;
use crate::cxx::state;
use crate::cxx::{Device, Pak, SaveType};
use crate::sched::tasks::OsTask;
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
    super::machine::message_box(message);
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
