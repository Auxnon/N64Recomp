//! Opens a window and prints what the keyboard and gamepads do in it, playing a quiet tone.
//! For trying out a gamepad: `cargo run -p recomp-shell --example shell [<seconds>]`.

use std::time::{Duration, Instant};

use recomp_shell::{audio, pads, window};

const RATE: u32 = 22050;

fn main() {
    let seconds = std::env::args().nth(1).and_then(|n| n.parse().ok());
    if let Err(e) = window::open(
        "recomp-shell",
        "recomp-shell",
        640,
        480,
        window::System::Any,
    ) {
        eprintln!("{e}");
        std::process::exit(1);
    }
    pads::start();
    audio::open();
    audio::set_rate(RATE);

    let start = Instant::now();
    let mut played = 0u32;
    let mut last = String::new();
    while recomp_shell::poll() && seconds.is_none_or(|n| start.elapsed() < Duration::from_secs(n)) {
        while audio::queued_frames() < RATE as usize / 20 {
            let samples: Vec<i16> = (played..played + 100)
                .flat_map(|n| {
                    let turns = f64::from(n) * 440.0 / f64::from(RATE);
                    [((turns * std::f64::consts::TAU).sin() * 500.0) as i16; 2]
                })
                .collect();
            audio::queue(&samples);
            played += 100;
            if audio::queued_frames() == 0 {
                break; // No sound card.
            }
        }
        let keys: Vec<u8> = (0..=255).filter(|&key| window::key_held(key)).collect();
        let pads: Vec<_> = (0..pads::PORTS).filter_map(pads::pad).collect();
        let now = format!(
            "{:?} focused {} keys {keys:?} pads {pads:?}",
            window::size(),
            window::focused()
        );
        if now != last {
            println!("{:.2} {now}", start.elapsed().as_secs_f64());
            last = now;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let seconds = start.elapsed().as_secs_f64();
    println!("{played} frames of sound in {seconds:.2} s");
}
