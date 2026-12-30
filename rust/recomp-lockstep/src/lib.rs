//! What it takes to run the same game twice and get the same result, on one machine or two.
//!
//! A game run by N64ModernRuntime differs from run to run because its clock is the host's and
//! its VI, timer and task-completion messages arrive whenever host threads send them. Only one
//! game thread runs at a time, so once those are ordered by a clock of our own
//! ([`clock::VirtualTime`]), the controllers are read once per video frame ([`input`]), and
//! nothing outside the game writes its memory, every run with the same inputs is the same.
//! [`hash`] checks that it is.
//!
//! No C++ here: `recomp-runtime`'s `cxx::lockstep` connects this to a game.

#![forbid(unsafe_code)]

pub mod clock;
pub mod config;
pub mod hash;
pub mod input;
pub mod net;
pub mod session;
pub mod state;
