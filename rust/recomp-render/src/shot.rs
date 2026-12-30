//! Pictures of what the renderer shows, read back from the GPU.

use std::path::Path;

use fast3d::Renderer;

/// Renders into a fresh texture of `format` (8-bit RGBA or BGRA, the renderer's own) with
/// `draw` and reads it back as tightly packed RGBA.
pub fn read_back(
    renderer: &mut Renderer,
    format: wgpu::TextureFormat,
    (width, height): (u32, u32),
    draw: impl FnOnce(&mut Renderer, &wgpu::TextureView),
) -> Vec<u8> {
    let device = renderer.device().clone();
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("shot"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    draw(renderer, &texture.create_view(&Default::default()));

    let row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("shot readback"),
        size: u64::from(row * height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    renderer.queue().submit(Some(encoder.finish()));
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let mapped = buffer.slice(..).get_mapped_range();
    let mut out = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        let start = (y * row) as usize;
        out.extend_from_slice(&mapped[start..start + (width * 4) as usize]);
    }
    let bgra = matches!(format.remove_srgb_suffix(), wgpu::TextureFormat::Bgra8Unorm);
    // The VI shows color only (the game window asks for an opaque surface), so drop alpha.
    for pixel in out.as_chunks_mut::<4>().0 {
        if bgra {
            pixel.swap(0, 2);
        }
        pixel[3] = 0xFF;
    }
    out
}

/// Writes RGBA `pixels` to `path` as a binary PPM.
pub fn save_ppm(path: &Path, width: u32, pixels: &[u8]) -> std::io::Result<()> {
    let height = pixels.len() / 4 / width as usize;
    let mut out = format!("P6 {width} {height} 255\n").into_bytes();
    for pixel in pixels.as_chunks::<4>().0 {
        out.extend_from_slice(&pixel[..3]);
    }
    std::fs::write(path, out)
}
