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

/// What a page pixel of this color looks like in a theme.
fn themed(renderer: &mut MetalRenderer, [r, g, b]: [u8; 3], theme: ReadingTheme) -> [u8; 3] {
    let slice = renderer.tile_pool.alloc_slice().expect("alloc slice");
    renderer.tile_pool.upload(slice, 64, 64, &[b, g, r, 255].repeat(64 * 64));
    let desc = MTLTextureDescriptor::new();
    desc.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    unsafe {
        desc.setWidth(32);
        desc.setHeight(32);
    }
    desc.setStorageMode(MTLStorageMode::Shared);
    desc.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
    let target = renderer.device().newTextureWithDescriptor(&desc).expect("offscreen target");
    let scene = FrameScene {
        viewport_width: 32.0,
        viewport_height: 32.0,
        theme,
        tiles: vec![TileDraw {
            rect: [0.0, 0.0, 32.0, 32.0],
            uv_rect: [0.0, 0.0, 64.0 / 512.0, 64.0 / 512.0],
            slice_index: slice,
            theme_mode: theme as u32,
            opacity: 1.0,
            _pad0: 0.0,
        }],
        ..Default::default()
    };
    renderer.render_to_texture(&target, &scene).expect("render");
    let mut out = [0u8; 4];
    let region = MTLRegion {
        origin: MTLOrigin { x: 16, y: 16, z: 0 },
        size: MTLSize { width: 1, height: 1, depth: 1 },
    };
    unsafe {
        target.getBytes_bytesPerRow_fromRegion_mipmapLevel(
            NonNull::new(out.as_mut_ptr().cast()).unwrap(),
            4,
            region,
            0,
        );
    }
    renderer.tile_pool.release_slice(slice);
    [out[2], out[1], out[0]]
}

fn contrast(a: [u8; 3], b: [u8; 3]) -> f32 {
    let light = |c: [u8; 3]| {
        let [r, g, b] = c.map(|v| (f32::from(v) / 255.0).powf(2.2));
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[test]
fn highlights_show_in_every_theme_and_text_on_them_can_be_read() {
    let mut renderer = MetalRenderer::with_pool_sizes(4, 2).expect("init metal renderer");
    let colorful = |c: [u8; 3]| c.iter().max().unwrap() - c.iter().min().unwrap();
    let marks = [[250, 204, 26], [51, 199, 97], [36, 133, 255], [245, 87, 143], [235, 56, 56]];
    for theme in [ReadingTheme::Normal, ReadingTheme::SmartDark, ReadingTheme::Sepia, ReadingTheme::HighContrast] {
        let paper = themed(&mut renderer, [255; 3], theme);
        let ink = themed(&mut renderer, [0; 3], theme);
        // The bright inks, and the colors of older versions at half strength.
        let inks = marks.map(oxie_core::highlight_ink);
        for on_paper in marks.map(|m| m.map(|v: u8| 127 + v / 2)).into_iter().chain(inks) {
            let seen = themed(&mut renderer, on_paper, theme);
            assert!(colorful(seen) >= 60, "{theme:?} {on_paper:?} is dull: {seen:?}");
            assert!(contrast(seen, ink) >= 4.5, "{theme:?} {on_paper:?} hides its text: {seen:?} {ink:?}");
        }
        // Links and red text are not highlights.
        for text in [[0, 0, 238], [6, 69, 173], [200, 30, 30]] {
            let seen = themed(&mut renderer, text, theme);
            assert!(contrast(seen, paper) >= 3.0, "{theme:?} {text:?} is hard to read: {seen:?}");
        }
        // Paper that is only a little cream stays paper.
        let cream = themed(&mut renderer, [250, 246, 234], theme);
        assert!(contrast(cream, paper) < 1.2, "{theme:?} cream paper: {cream:?}");
    }
}
