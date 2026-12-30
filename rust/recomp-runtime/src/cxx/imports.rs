//! The C++ functions this crate calls, each behind one safe wrapper.

use std::ffi::{CStr, CString, c_char};

use super::{Device, Pak, SaveType};

unsafe extern "C" {
    fn recomp_save_type() -> u32;
    fn recomp_eeprom_allowed() -> bool;
    fn recomp_flashram_allowed() -> bool;
    fn recomp_flash_handle() -> i32;
    fn recomp_cart_handle() -> i32;
    fn recomp_drive_handle() -> i32;
    fn recomp_sram_allowed() -> bool;
    fn recomp_rom(len: *mut usize) -> *const u8;
    fn recomp_fatal_error(message: *const c_char) -> !;
    fn recomp_message_box(message: *const c_char);
    fn recomp_exited() -> bool;
    fn recomp_input_poll();
    fn recomp_input_get(controller: i32, buttons: *mut u16, x: *mut f32, y: *mut f32) -> bool;
    fn recomp_input_set_rumble(controller: i32, on: bool);
    fn recomp_input_device_info(controller: i32, device: *mut i32, pak: *mut i32);
}

pub fn save_type() -> SaveType {
    // SAFETY: reads the registered game's save type.
    match unsafe { recomp_save_type() } {
        1 => SaveType::Eep4k,
        2 => SaveType::Eep16k,
        3 => SaveType::Sram,
        4 => SaveType::Flashram,
        5 => SaveType::AllowAll,
        _ => SaveType::None,
    }
}

pub fn eeprom_allowed() -> bool {
    // SAFETY: reads the registered game's save type.
    unsafe { recomp_eeprom_allowed() }
}

pub fn flashram_allowed() -> bool {
    // SAFETY: reads the registered game's save type.
    unsafe { recomp_flashram_allowed() }
}

pub fn sram_allowed() -> bool {
    // SAFETY: reads the registered game's save type.
    unsafe { recomp_sram_allowed() }
}

/// The guest address of the cartridge `OSPiHandle` librecomp reserves in extended RDRAM.
pub fn cart_handle() -> i32 {
    // SAFETY: returns a constant.
    unsafe { recomp_cart_handle() }
}

/// The guest address of the 64DD drive `OSPiHandle`.
pub fn drive_handle() -> i32 {
    // SAFETY: returns a constant.
    unsafe { recomp_drive_handle() }
}

/// Runs `f` on the loaded ROM (empty if none). The C++ owns the bytes and only replaces them
/// when a ROM is selected, before the game starts, so they're stable for the call.
pub fn with_rom<R>(f: impl FnOnce(&[u8]) -> R) -> R {
    let mut len = 0;
    // SAFETY: returns the ROM vector's data pointer and length.
    let data = unsafe { recomp_rom(&mut len) };
    let rom = if data.is_null() {
        &[][..]
    } else {
        // SAFETY: `len` bytes from `data` are the ROM, alive and unchanged during the call.
        unsafe { std::slice::from_raw_parts(data, len) }
    };
    f(rom)
}

/// The guest address of the flash `OSPiHandle` librecomp reserves in extended RDRAM.
pub fn flash_handle() -> i32 {
    // SAFETY: returns a constant.
    unsafe { recomp_flash_handle() }
}

/// The game's `poll_input` callback, if any.
pub fn input_poll() {
    // SAFETY: calls the game's callback.
    unsafe { recomp_input_poll() }
}

/// The game's `get_input` callback for `controller`: buttons and the stick (-1 to 1), or
/// `None` if it has no callback or the pad didn't answer.
pub fn input_get(controller: i32) -> Option<(u16, f32, f32)> {
    let (mut buttons, mut x, mut y) = (0, 0.0, 0.0);
    // SAFETY: the three out-pointers are valid for the call.
    unsafe { recomp_input_get(controller, &mut buttons, &mut x, &mut y) }.then_some((buttons, x, y))
}

/// The game's `set_rumble` callback, if any.
pub fn input_set_rumble(controller: i32, on: bool) {
    // SAFETY: calls the game's callback.
    unsafe { recomp_input_set_rumble(controller, on) }
}

/// The game's `get_connected_device_info` callback (nothing connected without one).
pub fn input_device_info(controller: i32) -> (Device, Pak) {
    let (mut device, mut pak) = (0, 0);
    // SAFETY: the out-pointers are valid for the call.
    unsafe { recomp_input_device_info(controller, &mut device, &mut pak) };
    (
        if device == 1 {
            Device::Controller
        } else {
            Device::None
        },
        if pak == 1 { Pak::RumblePak } else { Pak::None },
    )
}

/// Shows `message` and exits, as `ULTRAMODERN_QUICK_EXIT` does.
pub fn fatal_error(message: &CStr) -> ! {
    // SAFETY: `message` is a valid C string; the C++ doesn't return.
    unsafe { recomp_fatal_error(message.as_ptr()) }
}

/// Shows `message` and carries on.
pub fn message_box(message: &str) {
    let message = CString::new(message.replace('\0', " ")).expect("NULs replaced");
    // SAFETY: a valid C string.
    unsafe { recomp_message_box(message.as_ptr()) }
}

/// Whether the game is exiting (librecomp's `exited`).
pub fn exited() -> bool {
    // SAFETY: reads an atomic flag.
    unsafe { recomp_exited() }
}

#[cfg(feature = "scheduler")]
pub use scheduler::*;

/// What only the scheduler and its threads need (recomp-runtime-ctest has neither).
#[cfg(feature = "scheduler")]
mod scheduler {
    use std::ffi::{c_char, c_void};

    use recomp_abi::GuestMemory;

    use crate::sched::Ptr;
    use crate::sched::tasks::{OsTask, Renderer};

    unsafe extern "C-unwind" {
        fn recomp_run_thread_function(rdram: *mut u8, entry: i32, sp: i32, arg: i32);
    }

    unsafe extern "C" {
        fn recomp_game_thread_name(
            rdram: *mut u8,
            t: i32,
            out: *mut c_char,
            capacity: usize,
        ) -> usize;
        fn recomp_events_vi_callback();
        fn recomp_is_game_started() -> bool;
        fn recomp_events_gfx_init_callback();
        fn recomp_rsp_init();
        fn recomp_rsp_run_task(rdram: *mut u8, task: Ptr) -> bool;
        fn recomp_quick_exit() -> !;
        fn recomp_measure_input_latency();
        fn recomp_wait_graphics_shutdown();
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
    }

    /// Runs the recompiled function at `entry` on a fresh context, which it first passes to
    /// `recomp_rs_thread_registers`. It may unwind (the thread ending itself).
    pub fn run_thread_function(mem: &GuestMemory, entry: Ptr, sp: Ptr, arg: Ptr) {
        // SAFETY: librecomp looks up the function and runs it on the guest RDRAM.
        unsafe { recomp_run_thread_function(mem.as_ptr(), entry, sp, arg) }
    }

    pub fn game_thread_name(mem: &GuestMemory, t: Ptr) -> String {
        let mut name = vec![0u8; 64];
        // SAFETY: copies at most `name.len()` bytes and returns the full length.
        let len = unsafe {
            recomp_game_thread_name(mem.as_ptr(), t, name.as_mut_ptr().cast(), name.len())
        };
        name.truncate(len.min(64));
        String::from_utf8_lossy(&name).into_owned()
    }

    /// The game's VI callback, if it set one.
    pub fn vi_callback() {
        // SAFETY: calls the game's callback.
        unsafe { recomp_events_vi_callback() }
    }

    pub fn game_started() -> bool {
        // SAFETY: reads librecomp's game status.
        unsafe { recomp_is_game_started() }
    }

    /// The game's graphics init callback, if it set one.
    pub fn gfx_init_callback() {
        // SAFETY: calls the game's callback.
        unsafe { recomp_events_gfx_init_callback() }
    }

    /// The game's RSP init callback, if it set one.
    pub fn rsp_init() {
        // SAFETY: calls the game's callback.
        unsafe { recomp_rsp_init() }
    }

    /// Runs the RSP task at `task`: false if it has no microcode.
    pub fn run_rsp_task(mem: &GuestMemory, task: Ptr) -> bool {
        // SAFETY: `task` is the guest OSTask the game submitted, in this RDRAM.
        unsafe { recomp_rsp_run_task(mem.as_ptr(), task) }
    }

    pub fn quick_exit() -> ! {
        // SAFETY: exits the process.
        unsafe { recomp_quick_exit() }
    }

    pub fn measure_input_latency() {
        // SAFETY: records the time for the input latency measurement.
        unsafe { recomp_measure_input_latency() }
    }

    /// Waits until the graphics thread may shut the renderer down.
    pub fn wait_graphics_shutdown() {
        // SAFETY: waits on librecomp's semaphore.
        unsafe { recomp_wait_graphics_shutdown() }
    }

    /// The C++ `RendererContext` (with the config it last accepted), owned by the graphics thread.
    pub struct GameRenderer(*mut c_void);

    impl Drop for GameRenderer {
        fn drop(&mut self) {
            // SAFETY: the handle came from recomp_renderer_create and is destroyed once.
            unsafe { recomp_renderer_destroy(self.0) }
        }
    }

    // SAFETY (for each method): `self.0` is a live handle from recomp_renderer_create, used on the
    // graphics thread that created it.
    #[allow(clippy::undocumented_unsafe_blocks)]
    impl Renderer for GameRenderer {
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

    pub fn create_renderer() -> GameRenderer {
        // SAFETY: creates the renderer for the window init_events was given.
        GameRenderer(unsafe { recomp_renderer_create() })
    }
}
