//! Lockstep multiplayer over UDP: every machine runs the whole game, and only controller
//! inputs travel. See [`peer`] for how it works.

pub mod link;
pub mod mend;
pub mod peer;
pub mod wire;
