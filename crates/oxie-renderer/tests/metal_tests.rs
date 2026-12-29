use std::ptr::NonNull;

use objc2_metal::{
    MTLDevice, MTLOrigin, MTLPixelFormat, MTLRegion, MTLSize, MTLStorageMode, MTLTexture,
    MTLTextureDescriptor, MTLTextureUsage,
};
use oxie_core::ReadingTheme;
use oxie_renderer::{FrameScene, MetalRenderer, PageCard, TileDraw};

#[test]
fn metal_runtime_compile_and_theme_rendering() {
    let mut renderer = MetalRenderer::with_pool_sizes(4, 2).expect("init metal renderer");

    // Upload a bright white 64x64 BGRA8 tile into slice 0.
    let slice = renderer.tile_pool.alloc_slice().expect("alloc slice");
    let tile_bytes = vec![255u8; 64 * 64 * 4];
    renderer.tile_pool.upload(slice, 64, 64, &tile_bytes);

    let desc = MTLTextureDescriptor::new();
    desc.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    unsafe {
        desc.setWidth(128);
        desc.setHeight(128);
    }
    desc.setStorageMode(MTLStorageMode::Shared);
    desc.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
    let target = renderer
        .device()
        .newTextureWithDescriptor(&desc)
        .expect("offscreen target");

    let render_center = |theme: ReadingTheme| -> (u8, u8, u8, u8) {
        let scene = FrameScene {
            viewport_width: 128.0,
            viewport_height: 128.0,
            theme,
            cards: vec![PageCard::for_theme([16.0, 16.0, 96.0, 96.0], theme)],
            overviews: vec![],
            tiles: vec![TileDraw {
                rect: [16.0, 16.0, 96.0, 96.0],
                uv_rect: [0.0, 0.0, 64.0 / 512.0, 64.0 / 512.0],
                slice_index: slice,
                theme_mode: theme as u32,
                opacity: 1.0,
                _pad0: 0.0,
            }],
            overlays: vec![],
        };
        renderer.render_to_texture(&target, &scene).expect("render");

        let mut out = vec![0u8; 128 * 128 * 4];
        let region = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize {
                width: 128,
                height: 128,
                depth: 1,
            },
        };
        unsafe {
            target.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new(out.as_mut_ptr().cast()).unwrap(),
                128 * 4,
                region,
                0,
            );
        }
        let i = (64 * 128 + 64) * 4;
        (out[i + 2], out[i + 1], out[i], out[i + 3])
    };

    let (nr, ng, nb, na) = render_center(ReadingTheme::Normal);
    assert_eq!(na, 255);
    assert!(nr > 240 && ng > 240 && nb > 240, "normal white got ({nr},{ng},{nb})");

    let (dr, dg, db, da) = render_center(ReadingTheme::SmartDark);
    assert_eq!(da, 255);
    assert!(dr < 60 && dg < 60 && db < 60, "smart dark inverted got ({dr},{dg},{db})");
}

#[test]
fn the_texture_pool_holds_memory_only_for_slices_in_use() {
    let mut renderer = MetalRenderer::with_pool_sizes(20, 8).expect("init metal renderer");
    let pool = &mut renderer.tile_pool;
    assert_eq!(pool.resident_slices(), 0);
    let slices: Vec<u32> = std::iter::from_fn(|| pool.alloc_slice()).collect();
    assert_eq!(slices, (0..20).collect::<Vec<_>>(), "each slice once, up to the capacity");
    for s in &slices[1..] {
        pool.release_slice(*s);
    }
    assert_eq!(pool.resident_slices(), 8);
    assert_eq!(pool.alloc_slice(), Some(1));
    pool.release_slice(0);
    pool.release_slice(1);
    assert_eq!(pool.resident_slices(), 0);
}
