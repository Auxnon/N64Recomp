//! Joins the renderer to the window of recomp-shell.

/// Creates the fast3d renderer for the calling (graphics) thread, on the shell's window.
/// Returns `false` and prints why on failure.
#[unsafe(no_mangle)]
pub extern "C" fn recomp_render_fast3d_create_in_shell() -> bool {
    let Some(window) = recomp_shell::window::window() else {
        eprintln!("[fast3d] the window isn't open");
        return false;
    };
    let (width, height) = recomp_shell::window::size();
    recomp_render::create_on(window.clone(), width, height)
}
