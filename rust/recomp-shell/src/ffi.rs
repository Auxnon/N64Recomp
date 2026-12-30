//! The C entry points, declared and described in `include/recomp_shell.h`.
//!
//! Part of item 5 of the unsafe budget in `docs/rust-port-plan.md`: they only turn C strings,
//! buffers and out-pointers into Rust values.

#![allow(unsafe_code)]

use std::borrow::Cow;
use std::ffi::{CStr, c_char, c_void};
use std::sync::Arc;

use winit::raw_window_handle::{
    HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};

use crate::pads::Pad;
use crate::window::{self, System};
use crate::{audio, message, pads};

/// C's `bool`, as the byte 0 or 1. Returned instead of Rust's, because rustc 1.99.0 leaves the
/// byte's other bits undefined for that (1.99.1 doesn't): C then took a key as held when a
/// higher one was.
type CBool = u8;

/// # Safety
///
/// `text` must be null or a C string that lives as long as the result is used.
unsafe fn text<'a>(text: *const c_char) -> Cow<'a, str> {
    if text.is_null() {
        return Cow::Borrowed("");
    }
    // SAFETY: from the caller.
    unsafe { CStr::from_ptr(text) }.to_string_lossy()
}

/// # Safety
///
/// `title` and `app_id` must be null or C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recomp_shell_open(
    title: *const c_char,
    app_id: *const c_char,
    width: u32,
    height: u32,
    window_system: u32,
) -> *const c_void {
    // SAFETY: from the caller.
    let (title, app_id) = unsafe { (text(title), text(app_id)) };
    let system = match window_system {
        1 => System::Wayland,
        2 => System::X11,
        _ => System::Any,
    };
    if let Err(e) = window::open(&title, &app_id, width, height, system) {
        eprintln!("[window] {e}");
        return std::ptr::null();
    }
    pads::start();
    window::window().map_or(std::ptr::null(), |window| Arc::as_ptr(window).cast())
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_shell_poll() -> CBool {
    crate::poll().into()
}

/// # Safety
///
/// `width` and `height` must be valid to write to.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recomp_shell_size(width: *mut u32, height: *mut u32) {
    let size = window::size();
    // SAFETY: from the caller.
    unsafe {
        *width = size.0;
        *height = size.1;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_shell_focused() -> CBool {
    window::focused().into()
}

/// # Safety
///
/// `display` and `window` must be valid to write to.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recomp_shell_x11_window(
    display: *mut *mut c_void,
    window: *mut u64,
) -> CBool {
    let Some(ours) = window::window() else {
        return 0;
    };
    let (Ok(display_handle), Ok(window_handle)) = (ours.display_handle(), ours.window_handle())
    else {
        return 0;
    };
    let (RawDisplayHandle::Xlib(x_display), RawWindowHandle::Xlib(x_window)) =
        (display_handle.as_raw(), window_handle.as_raw())
    else {
        return 0;
    };
    let Some(x_display) = x_display.display else {
        return 0;
    };
    // SAFETY: from the caller.
    unsafe {
        *display = x_display.as_ptr();
        *window = x_window.window;
    }
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_shell_key(key: u8) -> CBool {
    window::key_held(key).into()
}

/// # Safety
///
/// `pad` must be null or valid to write to.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recomp_shell_pad(port: u32, pad: *mut Pad) -> CBool {
    let Some(state) = pads::pad(port as usize) else {
        return 0;
    };
    // SAFETY: from the caller.
    if let Some(pad) = unsafe { pad.as_mut() } {
        *pad = state;
    }
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_shell_audio_open() {
    audio::open();
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_shell_audio_set_rate(rate: u32) {
    audio::set_rate(rate);
}

/// # Safety
///
/// `samples` must be valid for reading `count` samples.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recomp_shell_audio_queue(samples: *const i16, count: usize) {
    if samples.is_null() {
        return;
    }
    // SAFETY: from the caller.
    audio::queue(unsafe { std::slice::from_raw_parts(samples, count) });
}

#[unsafe(no_mangle)]
pub extern "C" fn recomp_shell_audio_queued_frames() -> usize {
    audio::queued_frames()
}

/// # Safety
///
/// `title` and `message` must be null or C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recomp_shell_error(title: *const c_char, message: *const c_char) {
    // SAFETY: from the caller.
    let (title, message) = unsafe { (text(title), text(message)) };
    message::error(&title, &message);
}
