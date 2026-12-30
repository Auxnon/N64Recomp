//! Calls into the parts of N64ModernRuntime still in C++.
//!
//! Each C function gets one safe wrapper in `imports`, and nothing else in this crate calls C;
//! the C++ calls into Rust (`recomp_rs_*`) are here too. `runtime.patch` adds the C entry points
//! on the C++ side (docs/rust-port-plan.md, unsafe budget item 5).
//!
//! A game without any of that C++ (feature `host`) has [`crate::host`] in place of `imports`,
//! and nothing calls the `recomp_rs_*` functions.

#![allow(unsafe_code)]

use std::ffi::{CStr, c_char};
use std::path::PathBuf;

use recomp_abi::GuestMemory;

use crate::saving;

#[cfg(feature = "scheduler")]
pub mod events;
#[cfg(feature = "scheduler")]
pub mod lockstep;
#[cfg(feature = "scheduler")]
pub mod sched;
#[cfg(all(feature = "shell", feature = "fast3d"))]
pub mod shell;
#[cfg(feature = "scheduler")]
pub mod state;
#[cfg(feature = "scheduler")]
pub mod tasks;
#[cfg(feature = "scheduler")]
pub mod timer;

// What C++ provides, or without it (feature `host`) [`crate::host`].
#[cfg(not(feature = "host"))]
mod imports;
#[cfg(feature = "host")]
use crate::host::imports;

pub use imports::{
    cart_handle, drive_handle, eeprom_allowed, exited, fatal_error, flash_handle, flashram_allowed,
    input_device_info, input_get, input_poll, input_set_rumble, message_box, save_type,
    sram_allowed, with_rom,
};

// Without the Rust scheduler (recomp-runtime-ctest), a stand-in sends the SI message.
#[cfg(not(feature = "scheduler"))]
unsafe extern "C-unwind" {
    fn recomp_send_si_message(rdram: *mut u8);
}

// Without the Rust scheduler, the C++ (or a test's stand-in) defines it.
#[cfg(not(feature = "scheduler"))]
unsafe extern "C-unwind" {
    fn osSendMesg(rdram: *mut u8, mq: i32, msg: i32, flag: i32) -> i32;
}

/// librecomp's `recomp::SaveType`, in declaration order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveType {
    None,
    Eep4k,
    Eep16k,
    Sram,
    Flashram,
    /// Every save type works, and EEPROM reports 16 kbit.
    AllowAll,
}

/// libultra's `OS_MESG_NOBLOCK`.
pub const OS_MESG_NOBLOCK: i32 = 0;

/// `osSendMesg(mq, msg, flag)`.
#[cfg(feature = "scheduler")]
pub fn send_mesg(mem: &GuestMemory, mq: i32, msg: i32, flag: i32) -> i32 {
    sched::SCHEDULER.send_mesg(mem, mq, msg, flag)
}

/// `osSendMesg(mq, msg, flag)`.
#[cfg(not(feature = "scheduler"))]
pub fn send_mesg(mem: &GuestMemory, mq: i32, msg: i32, flag: i32) -> i32 {
    // SAFETY: the C message queue code takes the guest RDRAM and a guest pointer.
    unsafe { osSendMesg(mem.as_ptr(), mq, msg, flag) }
}

/// `ultramodern::input::Device`, in declaration order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    None,
    Controller,
}

/// `ultramodern::input::Pak`, in declaration order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pak {
    None,
    RumblePak,
}

/// `ultramodern::send_si_message`, from a game thread: may switch threads.
#[cfg(feature = "scheduler")]
pub fn send_si_message(mem: &GuestMemory) {
    events::EVENTS.send_si_message(mem);
}

/// `ultramodern::send_si_message`.
#[cfg(not(feature = "scheduler"))]
pub fn send_si_message(mem: &GuestMemory) {
    // SAFETY: the stand-in takes the guest RDRAM.
    unsafe { recomp_send_si_message(mem.as_ptr()) }
}

/// A C string from the C++ as UTF-8 (lossily, though librecomp's are UTF-8).
///
/// # Safety
///
/// `text` is a valid, NUL-terminated string for the call.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
unsafe fn text(text: *const c_char) -> String {
    // SAFETY: from the caller.
    unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .into_owned()
}

/// The save file `<folder>/<game_id>.bin`, `size` bytes, and the thread that writes it.
pub(crate) fn start_saving(folder: PathBuf, game_id: &str, size: usize) {
    let host = saving::Host {
        exited,
        report: message_box,
    };
    saving::init(folder, game_id, size, host);
}

/// `ultramodern::init_saving`: the save file `<folder>/<game_id>.bin`, `size` bytes.
///
/// # Safety
///
/// Both strings are valid and NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recomp_rs_init_saving(
    folder: *const c_char,
    game_id: *const c_char,
    size: usize,
) {
    // SAFETY: from the caller.
    let (folder, game_id) = unsafe { (text(folder), text(game_id)) };
    start_saving(PathBuf::from(folder), &game_id, size);
}

/// `ultramodern::change_save_file`.
///
/// # Safety
///
/// Both strings are valid and NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recomp_rs_change_save_file(subfolder: *const c_char, name: *const c_char) {
    // SAFETY: from the caller.
    let (subfolder, name) = unsafe { (text(subfolder), text(name)) };
    saving::saves().change_file(&subfolder, &name);
}

/// `ultramodern::get_save_file_path`: copies up to `capacity` bytes of the path to `out` and
/// returns its full length, so the C++ can size its buffer with a first call.
///
/// # Safety
///
/// `out` is valid for `capacity` bytes (it may be null when `capacity` is 0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recomp_rs_save_file_path(out: *mut u8, capacity: usize) -> usize {
    let path = saving::saves().path();
    let bytes = path.as_os_str().as_encoded_bytes();
    let n = bytes.len().min(capacity);
    if n > 0 {
        // SAFETY: `out` holds `capacity` >= `n` bytes.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, n) };
    }
    bytes.len()
}

/// `ultramodern::join_saving_thread`.
#[unsafe(no_mangle)]
pub extern "C" fn recomp_rs_join_saving_thread() {
    if let Some(saves) = saving::try_saves() {
        saves.join();
    }
}
