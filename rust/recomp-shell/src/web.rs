//! The keyboard and gamepads in a browser. The page writes down what is pressed (`rust/wasm`'s
//! `input.mjs`, which has the same layout), and the game's main thread passes it to [`update`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

pub use crate::keys::KeyCode;
use crate::keys::Keys;
use crate::pads::{self, PORTS, Pad, Ports};

/// How many gamepads the page tells of. A browser may count some that aren't on a port.
const PADS: usize = 8;
/// Whether it is connected, its buttons, and both sticks' axes.
const PAD_WORDS: usize = 6;
/// The focus, and a bit for each key.
const KEY_WORDS: usize = 1 + 8;
/// What the page writes.
pub const WORDS: usize = KEY_WORDS + PADS * PAD_WORDS;

/// What an axis is multiplied by.
const AXIS: f32 = 32767.0;

/// Bits of [`Pad::buttons`] in the order of the web's "standard gamepad". 0 for those that no
/// game has asked for: pressing the sticks.
const BUTTONS: [u32; 16] = [
    pads::SOUTH,
    pads::EAST,
    pads::WEST,
    pads::NORTH,
    pads::L1,
    pads::R1,
    pads::L2,
    pads::R2,
    pads::SELECT,
    pads::START,
    0,
    0,
    pads::UP,
    pads::DOWN,
    pads::LEFT,
    pads::RIGHT,
];

static FOCUSED: AtomicBool = AtomicBool::new(false);
static KEYS: Keys = Keys::new();
static ON_PORTS: Mutex<Ports<usize>> = Mutex::new(Ports([None; PORTS]));

/// Whether the player is at this page.
pub fn focused() -> bool {
    FOCUSED.load(Ordering::Relaxed)
}

/// Whether a key is held (see [`crate::keys::usage`]). Without the focus, none are.
pub fn key_held(usage: u8) -> bool {
    KEYS.held(usage)
}

/// Takes in what the page wrote.
pub fn update(words: &[i32; WORDS]) {
    let (keys, gamepads) = words.split_at(KEY_WORDS);
    FOCUSED.store(keys[0] != 0, Ordering::Relaxed);
    let half = |n: usize| u64::from(keys[1 + n].cast_unsigned());
    KEYS.set_all(std::array::from_fn(|n| half(2 * n) | half(2 * n + 1) << 32));

    let read = |n: usize| read_pad(&gamepads[n * PAD_WORDS..][..PAD_WORDS]);
    let connected: Vec<usize> = (0..PADS).filter(|&n| read(n).is_some()).collect();
    let mut ports = ON_PORTS.lock().unwrap_or_else(PoisonError::into_inner);
    for port in ports.update(&connected) {
        let what = ports.0[port].map_or("disconnected", |_| "has a gamepad");
        eprintln!("[input] port {} {what}", port + 1);
    }
    *pads::pads() = ports.0.map(|n| n.and_then(read));
}

/// The gamepad in these words, if there is one. The web has down positive.
fn read_pad(words: &[i32]) -> Option<Pad> {
    let &[connected, buttons, left_x, left_y, right_x, right_y] = words else {
        return None;
    };
    let axis = |value: i32| (value as f32 / AXIS).clamp(-1.0, 1.0);
    (connected != 0).then(|| Pad {
        buttons: BUTTONS
            .iter()
            .enumerate()
            .filter(|(n, _)| buttons >> n & 1 != 0)
            .fold(0, |all, (_, bit)| all | bit),
        left_x: axis(left_x),
        left_y: axis(-left_y),
        right_x: axis(right_x),
        right_y: axis(-right_y),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::usage;

    #[test]
    fn the_page_tells_what_is_pressed() {
        let mut words = [0; WORDS];
        words[0] = 1;
        words[1] = 1 << 29; // Z
        words[1 + 2] = 1 << (79 - 64); // the right arrow
        // The browser's third gamepad, with "start" and down on the d-pad, and the stick up left.
        let third = KEY_WORDS + 2 * PAD_WORDS;
        words[third..third + 4].copy_from_slice(&[1, 1 << 9 | 1 << 13, -32767, -16384]);
        update(&words);

        assert!(focused());
        let held = |key| key_held(usage(key).unwrap());
        assert!(held(KeyCode::KeyZ) && held(KeyCode::ArrowRight));
        assert!(!held(KeyCode::KeyA) && !held(KeyCode::ArrowLeft));
        let pad = pads::pad(0).unwrap();
        assert_eq!(pad.buttons, pads::START | pads::DOWN);
        assert_eq!(pad.left_x, -1.0);
        assert!((pad.left_y - 0.5).abs() < 0.001);
        assert_eq!(pads::pad(1), None);

        update(&[0; WORDS]);
        assert!(!focused() && !held(KeyCode::KeyZ) && pads::pad(0).is_none());
    }
}
