//! Which keys are held, by USB HID usage number (which is also what SDL's scancodes are).

use std::sync::atomic::{AtomicU64, Ordering};

use winit::keyboard::KeyCode;

/// The keys held right now, one bit each.
#[derive(Debug, Default)]
pub struct Keys([AtomicU64; 4]);

impl Keys {
    pub const fn new() -> Self {
        Self([const { AtomicU64::new(0) }; 4])
    }

    pub fn set(&self, usage: u8, held: bool) {
        let bit = 1 << (usage % 64);
        let word = &self.0[usize::from(usage / 64)];
        if held {
            word.fetch_or(bit, Ordering::Relaxed);
        } else {
            word.fetch_and(!bit, Ordering::Relaxed);
        }
    }

    pub fn held(&self, usage: u8) -> bool {
        self.0[usize::from(usage / 64)].load(Ordering::Relaxed) >> (usage % 64) & 1 != 0
    }

    pub fn release_all(&self) {
        for word in &self.0 {
            word.store(0, Ordering::Relaxed);
        }
    }
}

/// The usage number of a key, by where it is on the keyboard rather than what is printed on
/// it. `None` for keys no game has asked for yet.
pub fn usage(key: KeyCode) -> Option<u8> {
    use KeyCode as K;
    const LETTERS: [KeyCode; 26] = [
        K::KeyA,
        K::KeyB,
        K::KeyC,
        K::KeyD,
        K::KeyE,
        K::KeyF,
        K::KeyG,
        K::KeyH,
        K::KeyI,
        K::KeyJ,
        K::KeyK,
        K::KeyL,
        K::KeyM,
        K::KeyN,
        K::KeyO,
        K::KeyP,
        K::KeyQ,
        K::KeyR,
        K::KeyS,
        K::KeyT,
        K::KeyU,
        K::KeyV,
        K::KeyW,
        K::KeyX,
        K::KeyY,
        K::KeyZ,
    ];
    if let Some(n) = LETTERS.iter().position(|&letter| letter == key) {
        return Some(4 + n as u8);
    }
    Some(match key {
        K::Enter => 40,
        K::Escape => 41,
        K::Backspace => 42,
        K::Tab => 43,
        K::Space => 44,
        K::ArrowRight => 79,
        K::ArrowLeft => 80,
        K::ArrowDown => 81,
        K::ArrowUp => 82,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_held_until_released() {
        let keys = Keys::new();
        keys.set(4, true);
        keys.set(79, true);
        assert!(keys.held(4) && keys.held(79) && !keys.held(5) && !keys.held(15));
        keys.set(4, false);
        assert!(!keys.held(4) && keys.held(79));
        keys.release_all();
        assert!(!keys.held(79));
    }

    /// The numbers in `include/recomp_shell.h`.
    #[test]
    fn usages_are_the_headers() {
        let header = include_str!("../include/recomp_shell.h");
        for (name, key) in [
            ("A", KeyCode::KeyA),
            ("C", KeyCode::KeyC),
            ("I", KeyCode::KeyI),
            ("J", KeyCode::KeyJ),
            ("K", KeyCode::KeyK),
            ("L", KeyCode::KeyL),
            ("S", KeyCode::KeyS),
            ("X", KeyCode::KeyX),
            ("Z", KeyCode::KeyZ),
            ("ENTER", KeyCode::Enter),
            ("RIGHT", KeyCode::ArrowRight),
            ("LEFT", KeyCode::ArrowLeft),
            ("DOWN", KeyCode::ArrowDown),
            ("UP", KeyCode::ArrowUp),
        ] {
            let define = format!("#define RECOMP_SHELL_KEY_{name} {}\n", usage(key).unwrap());
            assert!(header.contains(&define), "{define}");
        }
    }
}
