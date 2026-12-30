//! The window, keyboard, gamepads and sound of a recompiled game, in place of SDL.
//!
//! The game's C++ `main` calls the functions in `include/recomp_shell.h` ([`ffi`]) from
//! ultramodern's callbacks:
//!
//! - [`window`]: the window and the keyboard (winit).
//! - [`pads`]: up to four gamepads, each on a port (gilrs).
//! - [`audio`]: sound output (cpal).
//! - [`message`]: error boxes.
//!
//! winit and gilrs are used from the main thread only, by [`window::open`] and [`poll`]. What
//! they report goes into plain shared state, which any thread can read.

#![deny(unsafe_code)]

pub mod audio;
pub mod ffi;
pub mod keys;
pub mod message;
pub mod pads;
pub mod window;

/// Takes in what happened since the last call. `false` once the player closed the window.
/// Must be called from the thread that opened it, and does nothing on any other.
pub fn poll() -> bool {
    pads::poll();
    window::poll()
}
