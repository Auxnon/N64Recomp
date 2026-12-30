//! fast3d-rs as the renderer for a recompiled game (docs/rust-port-plan.md, phase 2b).
//!
//! The C++ game keeps ultramodern's `RendererContext` interface. A small C++ class
//! (`rust/integration/fast3d_render_context.cpp`) implements it by calling the
//! `recomp_render_fast3d_*` functions here, declared in `include/recomp_render.h`.
//!
//! - [`rdram::RecompRdram`] reads recomp RDRAM (native-endian words, KSEG0 base) for fast3d.
//! - [`vi::ViRegs`] maps ultramodern's VI registers to fast3d's scanout.
//! - [`context::Fast3dContext`] owns the fast3d `Renderer` and identifies each task's
//!   microcode from its data segment.
//!
//! ultramodern creates the renderer on its graphics thread and makes every call from that
//! thread, so the context lives in a thread-local. A call from any other thread finds no
//! renderer and does nothing.

#![deny(unsafe_code)]

#[macro_use]
pub mod diag;
pub mod context;
pub mod dump;
pub mod rdram;
pub mod scan;
pub mod shadow;
pub mod shot;
pub mod surface;
pub mod vi;

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use context::{Fast3dContext, GfxTask};
use surface::{NativeWindow, WindowSystem};
use vi::ViRegs;

static MEMORY_IS_THE_GAMES: AtomicBool = AtomicBool::new(false);

/// From now on, never write RDRAM: keep drawn images that would be copied back to it in a
/// [`shadow::Shadow`] (lockstep mode).
pub fn leave_memory_alone() {
    MEMORY_IS_THE_GAMES.store(true, Ordering::Relaxed);
}

fn memory_is_the_games() -> bool {
    MEMORY_IS_THE_GAMES.load(Ordering::Relaxed)
}

thread_local! {
    static CONTEXT: RefCell<Option<Fast3dContext>> = const { RefCell::new(None) };
}

/// Creates the renderer for the calling (graphics) thread, on the surface `surface` makes.
/// Returns `false` and prints why on failure.
fn create(
    surface: impl FnOnce(&wgpu::Instance) -> Result<wgpu::Surface<'static>, String>,
    width: u32,
    height: u32,
) -> bool {
    match try_create(surface, width, height) {
        Ok(()) => true,
        Err(e) => {
            say!("[fast3d] renderer setup failed: {e}");
            false
        }
    }
}

/// As [`recomp_render_fast3d_create`], for a window that Rust owns.
pub fn create_on(window: impl Into<wgpu::SurfaceTarget<'static>>, width: u32, height: u32) -> bool {
    let surface =
        |instance: &wgpu::Instance| instance.create_surface(window).map_err(|e| e.to_string());
    create(surface, width, height)
}

fn try_create(
    surface: impl FnOnce(&wgpu::Instance) -> Result<wgpu::Surface<'static>, String>,
    width: u32,
    height: u32,
) -> Result<(), String> {
    diag::install_logger();
    let mem = recomp_abi::guest_memory()
        .ok_or("RDRAM isn't registered (recomp_abi_install_guest_memory)")?;
    let instance = wgpu::Instance::default();
    let surface = surface(&instance)?;
    let context = pollster::block_on(Fast3dContext::new(instance, surface, width, height, *mem))?;
    CONTEXT.with_borrow_mut(|slot| *slot = Some(context));
    Ok(())
}

/// Creates the renderer for the calling (graphics) thread. Returns `false` and prints why on
/// failure.
///
/// # Safety
///
/// `display` and `window` must be live handles of the kind `system` names
/// (`RECOMP_RENDER_WINDOW_*`), and stay valid until [`recomp_render_fast3d_shutdown`].
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn recomp_render_fast3d_create(
    system: u32,
    display: *mut c_void,
    window: u64,
    width: u32,
    height: u32,
) -> bool {
    let surface = |instance: &wgpu::Instance| {
        let system =
            WindowSystem::from_c(system).ok_or(format!("unknown window system {system}"))?;
        let window = NativeWindow {
            system,
            display,
            window,
        };
        // SAFETY: from the caller.
        unsafe { surface::create_surface(instance, window) }
    };
    create(surface, width, height)
}

/// Draws one graphics task's display list.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn recomp_render_fast3d_send_dl(task: GfxTask) {
    CONTEXT.with_borrow_mut(|slot| {
        if let Some(context) = slot {
            pollster::block_on(context.send_dl(&task));
        }
    });
}

/// Scans out the framebuffer the VI registers select, at the window's current pixel size.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn recomp_render_fast3d_update_screen(vi: ViRegs, width: u32, height: u32) {
    CONTEXT.with_borrow_mut(|slot| {
        if let Some(context) = slot {
            context.update_screen(vi, width, height);
        }
    });
}

/// Waits for the GPU and destroys the renderer.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn recomp_render_fast3d_shutdown() {
    if let Some(context) = CONTEXT.with_borrow_mut(Option::take) {
        context.shutdown();
    }
}
