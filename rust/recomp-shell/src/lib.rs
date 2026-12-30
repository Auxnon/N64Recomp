//! The window, keyboard, gamepads and sound of a recompiled game, in place of SDL.
//!
//! - [`window`]: the window and the keyboard (winit).
//! - [`pads`]: up to four gamepads, each on a port (gilrs).
//! - [`audio`]: sound output (cpal).
//! - [`message`]: error boxes.
//!
//! In a browser, `web` takes the place of the window and gilrs: JavaScript (`rust/wasm`) tells it
//! what is pressed. The rest isn't there yet.
//!
//! winit and gilrs are used from the main thread only, by [`window::open`] and [`poll`]. What
//! they report goes into plain shared state, which any thread can read.

#![deny(unsafe_code)]

#[cfg(not(target_family = "wasm"))]
pub mod audio;
pub mod keys;
#[cfg(not(target_family = "wasm"))]
pub mod message;
pub mod pads;
pub mod web;
#[cfg(not(target_family = "wasm"))]
pub mod window;
#[cfg(target_family = "wasm")]
pub use web as window;

/// Takes in what happened since the last call. `false` once the player closed the window.
/// Must be called from the thread that opened it, and does nothing on any other.
#[cfg(not(target_family = "wasm"))]
pub fn poll() -> bool {
    pads::poll();
    window::poll()
}
