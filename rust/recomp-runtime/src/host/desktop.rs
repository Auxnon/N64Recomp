//! The player's machine: recomp-shell's window, sound and gamepads, and fast3d for the picture.
//! (`headless.rs` has the same functions without any of it.)

use recomp_render::vi::ViRegs;
use recomp_shell::{audio, message, pads, window};

use super::{Game, game};
use crate::cxx::lockstep::gfx_task;
use crate::cxx::tasks::TASKS;
use crate::sched::tasks::{OsTask, Renderer};

pub use recomp_shell::poll;

/// Opens the window and the sound. From the main thread, before there are others.
pub fn open(game: &Game) -> Result<(), String> {
    let (width, height) = game.window;
    window::open(game.title, game.app_id, width, height, window::System::Any)?;
    pads::start();
    audio::open();
    Ok(())
}

/// Prints the message and shows it in a box.
pub fn message_box(text: &str) {
    message::error(game().title, text);
}

pub fn set_audio_rate(rate: u32) {
    audio::set_rate(rate);
}

/// Plays 16-bit samples, left and right in turn.
pub fn queue_audio(samples: &[i16]) {
    audio::queue(samples);
}

pub fn queued_audio_frames() -> usize {
    audio::queued_frames()
}

/// fast3d, on the shell's window. recomp-render keeps the renderer itself on the graphics
/// thread, which created it.
pub struct GameRenderer {
    created: bool,
}

/// Prints why if it can't.
pub fn create_renderer() -> GameRenderer {
    let (width, height) = recomp_shell::window::size();
    let created = recomp_shell::window::window()
        .is_some_and(|window| recomp_render::create_on(window.clone(), width, height));
    GameRenderer { created }
}

impl Renderer for GameRenderer {
    fn valid(&mut self) -> bool {
        self.created
    }

    fn setup_result(&mut self) -> i32 {
        i32::from(!self.created)
    }

    fn chosen_api(&mut self) -> i32 {
        0
    }

    fn enable_instant_present(&mut self) {}

    fn send_dl(&mut self, task: &OsTask) {
        recomp_render::recomp_render_fast3d_send_dl(gfx_task(task));
    }

    fn update_screen(&mut self) {
        let r = TASKS.screen_regs();
        let vi = ViRegs {
            status: r.status,
            origin: r.origin,
            width: r.width,
            intr: r.intr,
            v_current_line: r.v_current_line,
            timing: r.timing,
            v_sync: r.v_sync,
            h_sync: r.h_sync,
            leap: r.leap,
            h_start: r.h_start,
            v_start: r.v_start,
            v_burst: r.v_burst,
            x_scale: r.x_scale,
            y_scale: r.y_scale,
        };
        let (width, height) = recomp_shell::window::size();
        recomp_render::recomp_render_fast3d_update_screen(vi, width, height);
    }

    fn update_config(&mut self) {}

    fn display_framerate(&mut self) -> u32 {
        60
    }

    fn resolution_scale(&mut self) -> f32 {
        1.0
    }

    fn shutdown(&mut self) {
        recomp_render::recomp_render_fast3d_shutdown();
    }
}
