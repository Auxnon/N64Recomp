//! The renderer in a browser.
//!
//! WebGPU only comes with wasm-bindgen, and so not to the game's own module, which has threads
//! and is built for WASI. So the renderer is a module of its own, in a worker of its own
//! (`rust/wasm/renderer.mjs`), with a copy of the game's memory: the worker copies it for each
//! task, once the game has finished the task's display list. It also keeps the game from waiting
//! for the GPU: it goes on once its memory is copied.

#![cfg(all(target_family = "wasm", target_os = "unknown"))]
#![deny(unsafe_code)]

use std::sync::atomic::AtomicU32;

use recomp_abi::GuestMemory;
use recomp_render::context::{Fast3dContext, GfxTask};
use recomp_render::scan::{self, OtherImages};
use recomp_render::vi::ViRegs;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct Renderer {
    context: Fast3dContext,
    mem: GuestMemory<'static>,
}

fn vi_regs(words: &[u32]) -> Result<ViRegs, JsError> {
    let fields = words
        .try_into()
        .map_err(|_| JsError::new("14 VI registers"))?;
    Ok(ViRegs::from_fields(fields))
}

#[wasm_bindgen]
impl Renderer {
    /// For a game with this much memory, drawing to `canvas`.
    pub async fn create(canvas: web_sys::OffscreenCanvas, memory: u32) -> Result<Self, JsError> {
        console_error_panic_hook::set_once();
        recomp_render::diag::install_logger();
        // The next copy of the game's memory would replace what the renderer writes there.
        recomp_render::leave_memory_alone();
        let words: Vec<_> = (0..memory / 4).map(|_| AtomicU32::new(0)).collect();
        let mem = GuestMemory::new(words.leak());
        let (width, height) = (canvas.width(), canvas.height());
        let instance = wgpu::Instance::default();
        let surface = instance.create_surface(wgpu::SurfaceTarget::OffscreenCanvas(canvas))?;
        let context = Fast3dContext::new(instance, surface, width, height, mem)
            .await
            .map_err(|e| JsError::new(&e))?;
        Ok(Self { context, mem })
    }

    /// Where the game's memory is to be copied to, in this module's.
    pub fn memory(&self) -> *mut u8 {
        self.mem.as_ptr()
    }

    /// Draws the graphics task with these 16 words (`OSTask`), or only those of its images that
    /// later frames use, if it won't be shown. Memory must stay as it is until this is done.
    pub async fn draw(&mut self, task: Vec<u32>, only_other_images: bool) -> Result<(), JsError> {
        let words = task.as_slice().try_into();
        let task = GfxTask::from_os_task(words.map_err(|_| JsError::new("16 words"))?);
        if only_other_images {
            match scan::other_images(self.mem, &task) {
                OtherImages::Nothing => return Ok(()),
                OtherImages::Drawn(commands) => scan::draw_instead(commands),
                OtherImages::Unknown => {}
            }
        }
        self.context.send_dl(&task).await;
        Ok(())
    }

    /// Shows what the VI registers select, on a canvas of this size.
    pub fn show(&mut self, vi: &[u32], width: u32, height: u32) -> Result<(), JsError> {
        self.context.update_screen(vi_regs(vi)?, width, height);
        Ok(())
    }

    /// What [`Self::show`] would show, as RGBA.
    pub async fn picture(
        &mut self,
        vi: Vec<u32>,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, JsError> {
        Ok(self.context.picture(vi_regs(&vi)?, (width, height)).await)
    }
}
