//! The renderer the graphics thread owns: what ultramodern's `RendererContext` forwards to.

use std::collections::HashMap;
use std::time::Duration;

use fast3d::{
    ClearPolicy, Hardware, Microcode, PresentError, PresentTarget, Rdram, Renderer, RendererConfig,
    ViRegisters, detect_microcode_from_data,
};
use recomp_abi::GuestMemory;

use crate::diag::DiagLog;
use crate::dump::FrameDump;
use crate::rdram::{COMMANDS, RecompRdram};
use crate::shadow::Shadow;
use crate::shot::{read_back, save_ppm};
use crate::vi::ViRegs;

/// How often (in presented frames) to print the diagnostic counts.
const SUMMARY_INTERVAL: u64 = 600;
/// The most of `ucode_data` read when looking for the version string.
pub(crate) const UCODE_DATA_LIMIT: u32 = 0x1000;

/// The graphics fields of an `OSTask`, as guest addresses.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GfxTask {
    pub ucode: u32,
    pub ucode_size: u32,
    pub ucode_data: u32,
    pub ucode_data_size: u32,
    pub data_ptr: u32,
    pub data_size: u32,
}

impl GfxTask {
    /// From the 16 words of an `OSTask`.
    pub fn from_os_task(words: &[u32; 16]) -> Self {
        Self {
            ucode: words[4],
            ucode_size: words[5],
            ucode_data: words[6],
            ucode_data_size: words[7],
            data_ptr: words[12],
            data_size: words[13],
        }
    }
}

/// A KSEG0/KSEG1 task pointer as an RDRAM offset.
pub(crate) fn task_address(address: u32) -> u64 {
    u64::from(address & 0x1FFF_FFFF)
}

/// How long a streamed display list's end (a branch to itself) is waited on before the walk
/// gives up: far longer than a game takes to write its next commands. In a browser the renderer
/// has a copy of memory, taken once the list is complete.
const STREAM_WAIT: Duration = if cfg!(target_family = "wasm") {
    Duration::ZERO
} else {
    Duration::from_secs(2)
};

/// Guest memory plus the VI registers for one call into fast3d.
pub struct RecompHardware<'m> {
    pub mem: GuestMemory<'m>,
    pub vi: Option<ViRegisters>,
    /// How long a display list that branches to itself is waited on (zero: not at all); see
    /// `RecompRdram::streaming`.
    pub stream_wait: Duration,
    /// Where drawn images go instead of memory, if anywhere.
    pub shadow: Option<&'m Shadow>,
    /// A display list that isn't in memory (see `RecompRdram::with_commands`).
    pub commands: &'m [(u32, u32)],
}

impl Hardware for RecompHardware<'_> {
    fn rdram(&self) -> impl Rdram + '_ {
        RecompRdram::new(self.mem)
            .streaming(self.stream_wait)
            .shadowed(self.shadow)
            .with_commands(self.commands)
    }

    fn vi(&self) -> Option<ViRegisters> {
        self.vi
    }
}

/// Identifies microcodes by their data segment, remembering each one by address.
#[derive(Default)]
pub struct MicrocodeCache {
    known: HashMap<(u32, u32), Option<Microcode>>,
}

impl MicrocodeCache {
    pub fn lookup(&mut self, mem: GuestMemory<'_>, task: &GfxTask) -> Option<Microcode> {
        *self.known.entry((task.ucode, task.ucode_data)).or_insert_with(|| {
            let length = task.ucode_data_size.min(UCODE_DATA_LIMIT) as usize;
            let rdram = RecompRdram::new(mem);
            let found = rdram
                .read_bytes(task_address(task.ucode_data), length)
                .ok()
                .and_then(|data| detect_microcode_from_data(&data));
            match found {
                Some(ucode) => say!(
                    "[fast3d] microcode at {:#010x} (data {:#010x}): {ucode:?}",
                    task.ucode, task.ucode_data
                ),
                None => say!(
                    "[fast3d] unsupported microcode at {:#010x} (data {:#010x}); its display lists won't be drawn",
                    task.ucode, task.ucode_data
                ),
            }
            found
        })
    }
}

/// Picks the swapchain format: 8-bit BGRA or RGBA, linear if offered, else sRGB viewed as
/// linear, so colors aren't gamma-encoded twice (fast3d's `pick_surface_format`). Other
/// formats are a last resort, and only ones the device can render to without extra
/// features: RADV offers `Rgba16Unorm` (which needs `TEXTURE_FORMAT_16BIT_NORM`) ahead of
/// the 8-bit ones.
fn surface_formats(
    available: &[wgpu::TextureFormat],
) -> (wgpu::TextureFormat, Vec<wgpu::TextureFormat>) {
    use wgpu::TextureFormat::*;
    let offered = |f: &wgpu::TextureFormat| available.contains(f);
    if let Some(&format) = [Bgra8Unorm, Rgba8Unorm].iter().find(|f| offered(f)) {
        return (format, Vec::new());
    }
    if let Some(&format) = [Bgra8UnormSrgb, Rgba8UnormSrgb].iter().find(|f| offered(f)) {
        return (format, vec![format.remove_srgb_suffix()]);
    }
    let plain = |f: &&wgpu::TextureFormat| f.required_features().is_empty();
    if let Some(&format) = available.iter().filter(plain).find(|f| !f.is_srgb()) {
        return (format, Vec::new());
    }
    let format = available.iter().find(plain).copied().unwrap_or(Bgra8Unorm);
    (format, vec![format.remove_srgb_suffix()])
}

/// The game paces itself on VI interrupts, so presenting shouldn't block on vsync.
fn present_mode(available: &[wgpu::PresentMode]) -> wgpu::PresentMode {
    [wgpu::PresentMode::Mailbox, wgpu::PresentMode::Immediate]
        .into_iter()
        .find(|mode| available.contains(mode))
        .unwrap_or(wgpu::PresentMode::Fifo)
}

/// The display has no alpha, so ask the compositor to ignore it. `Auto` can pick a
/// premultiplied mode on Wayland, where any alpha below one shows what's behind the window.
fn alpha_mode(available: &[wgpu::CompositeAlphaMode]) -> wgpu::CompositeAlphaMode {
    if available.contains(&wgpu::CompositeAlphaMode::Opaque) {
        wgpu::CompositeAlphaMode::Opaque
    } else {
        wgpu::CompositeAlphaMode::Auto
    }
}

/// For showing what the VI registers select.
fn screen<'m>(mem: GuestMemory<'m>, shadow: &'m Shadow, vi: ViRegs) -> RecompHardware<'m> {
    RecompHardware {
        mem,
        vi: Some(vi.to_fast3d()),
        stream_wait: Duration::ZERO,
        shadow: crate::memory_is_the_games().then_some(shadow),
        commands: &[],
    }
}

pub struct Fast3dContext {
    // Dropped in this order: the renderer (and its surface) before the instance.
    renderer: Renderer,
    _instance: wgpu::Instance,
    mem: GuestMemory<'static>,
    microcodes: MicrocodeCache,
    diags: DiagLog,
    size: (u32, u32),
    /// What the renderer draws to the window as.
    format: wgpu::TextureFormat,
    frames: u64,
    dump: Option<FrameDump>,
    shadow: Shadow,
}

impl Fast3dContext {
    /// (It only ever waits in a browser, as for the other functions here that are `async`.)
    pub async fn new(
        instance: wgpu::Instance,
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
        mem: GuestMemory<'static>,
    ) -> Result<Self, String> {
        let power_preference = wgpu::PowerPreference::HighPerformance;
        let options = wgpu::RequestAdapterOptions {
            power_preference,
            force_fallback_adapter: false,
            compatible_surface: Some(&surface),
        };
        let adapter = instance
            .request_adapter(&options)
            .await
            .map_err(|e| format!("no graphics adapter: {e}"))?;
        let info = adapter.get_info();
        say!("[fast3d] adapter: {} ({:?})", info.name, info.backend);

        let required_features = adapter.features() & fast3d::OPTIONAL_FEATURES;
        let description = wgpu::DeviceDescriptor {
            label: Some("recomp-render"),
            required_features,
            required_limits: wgpu::Limits::default(),
            memory_hints: wgpu::MemoryHints::default(),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            trace: wgpu::Trace::Off,
        };
        let (device, queue) = adapter
            .request_device(&description)
            .await
            .map_err(|e| format!("device request failed: {e}"))?;

        let caps = surface.get_capabilities(&adapter);
        // A browser lists the one that it needn't convert first.
        let formats = if cfg!(target_family = "wasm") {
            caps.formats.get(..1).unwrap_or_default()
        } else {
            &caps.formats
        };
        let (format, view_formats) = surface_formats(formats);
        let present_mode = present_mode(&caps.present_modes);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: width.max(1),
            height: height.max(1),
            present_mode,
            alpha_mode: alpha_mode(&caps.alpha_modes),
            view_formats,
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);
        let format = config.view_formats.first().copied().unwrap_or(format);

        let renderer = Renderer::with_device(
            device,
            queue,
            PresentTarget::Surface { surface, config },
            RendererConfig {
                resolution_multiplier: 1,
                sample_count: 1,
                present_mode,
                format: None,
                clear_policy: ClearPolicy::Persist,
                power_preference,
            },
        );
        let verbose = std::env::var_os("RECOMP_RENDER_DIAG").is_some_and(|v| v == "all");
        Ok(Self {
            renderer,
            _instance: instance,
            mem,
            microcodes: MicrocodeCache::default(),
            diags: DiagLog::new(verbose),
            size: (width, height),
            format,
            frames: 0,
            dump: FrameDump::from_env(),
            shadow: Shadow::new(mem.len_bytes()),
        })
    }

    /// Draws a task. Memory must stay as it is until this is done.
    pub async fn send_dl(&mut self, task: &GfxTask) {
        let instead = crate::scan::take_commands();
        let Some(ucode) = self.microcodes.lookup(self.mem, task) else {
            if let Some(dump) = &mut self.dump {
                dump.task(self.frames, self.mem, task);
            }
            return;
        };
        let shadow = crate::memory_is_the_games().then_some(&self.shadow);
        if let Some(shadow) = shadow {
            shadow.forget_overwritten(&self.mem);
        }
        let hardware = RecompHardware {
            mem: self.mem,
            vi: None,
            stream_wait: STREAM_WAIT,
            shadow,
            commands: instead.as_ref().map_or(&[], |instead| &instead.list),
        };
        let list = match &instead {
            Some(_) => COMMANDS,
            None => task_address(task.data_ptr),
        };
        let summary = self
            .renderer
            .process_dl_async(&hardware, list, ucode, &mut self.diags)
            .await;
        for &image in instead.iter().flat_map(|instead| &instead.images) {
            self.renderer.write_back_image_async(&hardware, image).await;
        }
        // Saved after drawing: a streamed display list is only complete once it has been
        // walked (see `RecompRdram::read_command`).
        if let Some(dump) = &mut self.dump {
            dump.task(self.frames, self.mem, task);
        }
        if summary.errors > 0
            && let Some(dump) = &mut self.dump
        {
            dump.task_failed(self.frames, self.mem, task);
        }
    }

    pub fn update_screen(&mut self, vi: ViRegs, width: u32, height: u32) {
        if (width, height) != self.size && width > 0 && height > 0 {
            self.renderer.resize(width, height);
            self.size = (width, height);
        }
        let hardware = screen(self.mem, &self.shadow, vi);
        if let Some(dump) = &mut self.dump {
            dump.present(self.frames, &vi);
        }
        match self.renderer.present(&hardware) {
            Ok(()) | Err(PresentError::SurfaceLost | PresentError::Timeout) => {}
            Err(e) => say!("[fast3d] present failed: {e:?}"),
        }
        if let Some(path) = self.dump.as_ref().and_then(|dump| dump.shot(self.frames)) {
            let size = (640, 480);
            let pixels = pollster::block_on(self.picture(vi, size));
            if let Err(e) = save_ppm(&path, size.0, &pixels) {
                say!("[fast3d] can't write {}: {e}", path.display());
            }
        }
        self.renderer.begin_frame();
        self.frames += 1;
        if self.frames.is_multiple_of(SUMMARY_INTERVAL) {
            self.diags.summarize();
        }
    }

    /// What the screen shows with these VI registers, as RGBA.
    pub async fn picture(&mut self, vi: ViRegs, size: (u32, u32)) -> Vec<u8> {
        let hardware = screen(self.mem, &self.shadow, vi);
        let draw = |renderer: &mut Renderer, view: &_| renderer.present_to(&hardware, view);
        read_back(&mut self.renderer, self.format, size, draw).await
    }

    pub fn shutdown(self) {
        let Self {
            renderer,
            mut diags,
            ..
        } = self;
        diags.summarize();
        renderer.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;

    use recomp_abi::RDRAM_BASE;

    use super::*;

    #[test]
    fn microcode_is_found_by_its_version_string_and_cached() {
        let words: Vec<AtomicU32> = (0..0x200).map(|_| AtomicU32::new(0)).collect();
        let mem = GuestMemory::new(&words);
        mem.write_bytes(
            RDRAM_BASE + 0x100,
            b"RSP Gfx ucode F3DZEX.NoN  fifo 2.08I Yoshitaka Yasumoto 1999 Nintendo.",
        );
        let task = GfxTask {
            ucode: 0x8000_1000,
            ucode_data: 0x8000_0000,
            ucode_data_size: 0x800,
            ..Default::default()
        };
        let mut cache = MicrocodeCache::default();
        assert_eq!(cache.lookup(mem, &task), Some(Microcode::F3dzex2));

        // A second lookup doesn't read memory again.
        mem.write_bytes(RDRAM_BASE + 0x100, &[0; 16]);
        assert_eq!(cache.lookup(mem, &task), Some(Microcode::F3dzex2));

        let unknown = GfxTask {
            ucode_data: 0x8000_0400,
            ..task
        };
        assert_eq!(cache.lookup(mem, &unknown), None);
    }

    #[test]
    fn surface_format_prefers_linear() {
        use wgpu::TextureFormat::*;
        assert_eq!(
            surface_formats(&[Bgra8UnormSrgb, Bgra8Unorm]),
            (Bgra8Unorm, vec![])
        );
        assert_eq!(
            surface_formats(&[Rgba8UnormSrgb]),
            (Rgba8UnormSrgb, vec![Rgba8Unorm])
        );
        // RADV on Renoir lists a 16-bit normalized format first; it needs a device feature.
        assert_eq!(
            surface_formats(&[Rgba16Unorm, Rgb10a2Unorm, Bgra8UnormSrgb, Bgra8Unorm]),
            (Bgra8Unorm, vec![])
        );
        assert_eq!(
            surface_formats(&[Rgba16Unorm, Bgra8UnormSrgb]),
            (Bgra8UnormSrgb, vec![Bgra8Unorm])
        );
        assert_eq!(
            surface_formats(&[Rgba16Unorm, Rgb10a2Unorm]),
            (Rgb10a2Unorm, vec![])
        );
    }

    #[test]
    fn alpha_mode_is_opaque_when_offered() {
        use wgpu::CompositeAlphaMode::*;
        assert_eq!(alpha_mode(&[PreMultiplied, Opaque]), Opaque);
        assert_eq!(alpha_mode(&[PreMultiplied, Inherit]), Auto);
    }

    #[test]
    fn present_mode_avoids_vsync_when_possible() {
        use wgpu::PresentMode::*;
        assert_eq!(present_mode(&[Fifo, Immediate, Mailbox]), Mailbox);
        assert_eq!(present_mode(&[Fifo, Immediate]), Immediate);
        assert_eq!(present_mode(&[Fifo]), Fifo);
    }
}
