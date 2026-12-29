use std::ffi::c_void;
use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::{
    MTLBlendFactor, MTLBlendOperation, MTLBuffer, MTLClearColor, MTLCommandBuffer,
    MTLCommandEncoder, MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLLibrary,
    MTLLoadAction, MTLPixelFormat, MTLPrimitiveType, MTLRenderCommandEncoder,
    MTLRenderPassDescriptor, MTLRenderPipelineDescriptor, MTLRenderPipelineState,
    MTLResourceOptions, MTLSamplerDescriptor, MTLSamplerMinMagFilter, MTLSamplerState,
    MTLStoreAction, MTLTexture,
};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};
use oxie_core::{ReadingTheme, TILE_SIZE_PX};
use thiserror::Error;

use crate::atlas::{DEFAULT_OVERVIEW_SLICES, DEFAULT_TILE_SLICES, TextureArrayPool};

const SHADER_SOURCE: &str = include_str!("shaders/oxie.metal");

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("no Metal device available on this system")]
    NoDevice,
    #[error("Metal error: {0}")]
    Metal(String),
    #[error("shader compilation error: {0}")]
    Shader(String),
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct ViewportUniforms {
    viewport_size: [f32; 2],
    pad: [f32; 2],
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PageCard {
    pub rect: [f32; 4], // x, y, w, h in logical viewport points
    pub fill_color: [f32; 4],
    pub shadow_color: [f32; 4],
    pub shadow_radius: f32,
    pub corner_radius: f32,
    pub _pad0: f32,
    pub _pad1: f32,
}

impl PageCard {
    pub fn for_theme(rect: [f32; 4], theme: ReadingTheme) -> Self {
        let (fill_color, shadow_color, shadow_radius) = match theme {
            ReadingTheme::Normal => ([1.0, 1.0, 1.0, 1.0], [0.05, 0.08, 0.14, 0.14], 18.0),
            ReadingTheme::SmartDark => ([0.11, 0.114, 0.125, 1.0], [0.0, 0.0, 0.0, 0.55], 16.0),
            ReadingTheme::Sepia => ([0.96, 0.93, 0.86, 1.0], [0.22, 0.16, 0.08, 0.22], 16.0),
            ReadingTheme::HighContrast => ([0.05, 0.05, 0.05, 1.0], [0.0, 0.0, 0.0, 0.65], 16.0),
        };
        Self {
            rect,
            fill_color,
            shadow_color,
            shadow_radius,
            corner_radius: 3.0,
            _pad0: 0.0,
            _pad1: 0.0,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct TileDraw {
    pub rect: [f32; 4],    // x, y, w, h in logical viewport points
    pub uv_rect: [f32; 4], // u0, v0, u_scale, v_scale
    pub slice_index: u32,
    pub theme_mode: u32,
    pub opacity: f32,
    pub _pad0: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct OverlayQuad {
    pub rect: [f32; 4],
    pub color: [f32; 4],
    pub corner_radius: f32,
    pub _pad0: f32,
    pub _pad1: f32,
    pub _pad2: f32,
}

impl OverlayQuad {
    pub fn new(rect: [f32; 4], color: [f32; 4], corner_radius: f32) -> Self {
        Self {
            rect,
            color,
            corner_radius,
            _pad0: 0.0,
            _pad1: 0.0,
            _pad2: 0.0,
        }
    }
}

#[derive(Default)]
pub struct FrameScene {
    pub viewport_width: f32,
    pub viewport_height: f32,
    pub theme: ReadingTheme,
    pub cards: Vec<PageCard>,
    pub overviews: Vec<TileDraw>,
    pub tiles: Vec<TileDraw>,
    pub overlays: Vec<OverlayQuad>,
}

/// Pure-Rust Metal renderer compiling MSL shaders at runtime (no `xcrun metal` dependency).
pub struct MetalRenderer {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    card_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    tile_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    overlay_pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    sampler: Retained<ProtocolObject<dyn MTLSamplerState>>,
    pub tile_pool: TextureArrayPool,
    pub overview_pool: TextureArrayPool,
}

impl MetalRenderer {
    pub fn new() -> Result<Self, RenderError> {
        Self::with_pool_sizes(DEFAULT_TILE_SLICES, DEFAULT_OVERVIEW_SLICES)
    }

    pub fn with_pool_sizes(tile_slices: u32, overview_slices: u32) -> Result<Self, RenderError> {
        let device = MTLCreateSystemDefaultDevice().ok_or(RenderError::NoDevice)?;
        let queue = device
            .newCommandQueue()
            .ok_or_else(|| RenderError::Metal("failed to create command queue".into()))?;

        let source = NSString::from_str(SHADER_SOURCE);
        let library = device
            .newLibraryWithSource_options_error(&source, None)
            .map_err(|e| RenderError::Shader(e.localizedDescription().to_string()))?;

        let card_pipeline = make_pipeline(&device, &library, "vs_page_card", "fs_page_card", true)?;
        let tile_pipeline = make_pipeline(&device, &library, "vs_tile", "fs_tile", true)?;
        let overlay_pipeline = make_pipeline(&device, &library, "vs_overlay", "fs_overlay", true)?;

        let samp_desc = MTLSamplerDescriptor::new();
        samp_desc.setMinFilter(MTLSamplerMinMagFilter::Linear);
        samp_desc.setMagFilter(MTLSamplerMinMagFilter::Linear);
        let sampler = device
            .newSamplerStateWithDescriptor(&samp_desc)
            .ok_or_else(|| RenderError::Metal("failed to create sampler state".into()))?;

        let tile_pool = TextureArrayPool::new(device.clone(), TILE_SIZE_PX, tile_slices);
        let overview_pool = TextureArrayPool::new(device.clone(), TILE_SIZE_PX, overview_slices);

        Ok(Self {
            device,
            queue,
            card_pipeline,
            tile_pipeline,
            overlay_pipeline,
            sampler,
            tile_pool,
            overview_pool,
        })
    }

    pub fn device(&self) -> &ProtocolObject<dyn MTLDevice> {
        &self.device
    }

    /// Render a complete frame into the next drawable of `layer`.
    pub fn render_to_layer(
        &self,
        layer: &CAMetalLayer,
        scene: &FrameScene,
    ) -> Result<(), RenderError> {
        let Some(drawable) = layer.nextDrawable() else {
            return Ok(());
        };
        let texture = drawable.texture();
        let drawable_proto: &ProtocolObject<dyn objc2_metal::MTLDrawable> =
            objc2::runtime::ProtocolObject::from_ref(&*drawable);
        self.encode_frame(&texture, scene, Some(drawable_proto))
    }

    /// Render a complete frame into an offscreen BGRA8 texture (used for tests and snapshots).
    pub fn render_to_texture(
        &self,
        target: &ProtocolObject<dyn MTLTexture>,
        scene: &FrameScene,
    ) -> Result<(), RenderError> {
        self.encode_frame(target, scene, None)
    }

    /// Draw page images, one call for each texture they are spread over.
    fn draw_slices(
        &self,
        encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
        uniforms: ViewportUniforms,
        pool: &TextureArrayPool,
        draws: &[TileDraw],
    ) {
        let mut placed: Vec<(usize, TileDraw)> = draws
            .iter()
            .filter_map(|d| {
                let (chunk, layer) = pool.locate(d.slice_index)?;
                Some((chunk, TileDraw { slice_index: layer, ..*d }))
            })
            .collect();
        if placed.is_empty() {
            return;
        }
        placed.sort_by_key(|(chunk, _)| *chunk);
        encoder.setRenderPipelineState(&self.tile_pipeline);
        set_bytes(encoder, 0, &[uniforms]);
        unsafe { encoder.setFragmentSamplerState_atIndex(Some(&self.sampler), 0) };
        for group in placed.chunk_by(|a, b| a.0 == b.0) {
            let draws: Vec<TileDraw> = group.iter().map(|(_, d)| *d).collect();
            if let Some(buf) = make_buffer(&self.device, &draws) {
                unsafe {
                    encoder.setFragmentTexture_atIndex(pool.texture(group[0].0), 0);
                    encoder.setVertexBuffer_offset_atIndex(Some(&buf), 0, 1);
                    encoder.drawPrimitives_vertexStart_vertexCount_instanceCount(
                        MTLPrimitiveType::Triangle,
                        0,
                        6,
                        draws.len(),
                    );
                }
            }
        }
    }

    fn encode_frame(
        &self,
        target: &ProtocolObject<dyn MTLTexture>,
        scene: &FrameScene,
        present: Option<&ProtocolObject<dyn objc2_metal::MTLDrawable>>,
    ) -> Result<(), RenderError> {
        let cmd_buf = self
            .queue
            .commandBuffer()
            .ok_or_else(|| RenderError::Metal("failed to create command buffer".into()))?;

        let pass = MTLRenderPassDescriptor::new();
        let color_att = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        color_att.setTexture(Some(target));
        color_att.setLoadAction(MTLLoadAction::Clear);
        color_att.setStoreAction(MTLStoreAction::Store);
        color_att.setClearColor(canvas_clear_color(scene.theme));

        let encoder = cmd_buf
            .renderCommandEncoderWithDescriptor(&pass)
            .ok_or_else(|| RenderError::Metal("failed to create render encoder".into()))?;

        let uniforms = ViewportUniforms {
            viewport_size: [
                scene.viewport_width.max(1.0),
                scene.viewport_height.max(1.0),
            ],
            pad: [0.0, 0.0],
        };

        // Pass 1: Page cards & shadows.
        if !scene.cards.is_empty() {
            encoder.setRenderPipelineState(&self.card_pipeline);
            set_bytes(&encoder, 0, &[uniforms]);
            if let Some(buf) = make_buffer(&self.device, &scene.cards) {
                unsafe {
                    encoder.setVertexBuffer_offset_atIndex(Some(&buf), 0, 1);
                    encoder.drawPrimitives_vertexStart_vertexCount_instanceCount(
                        MTLPrimitiveType::Triangle,
                        0,
                        6,
                        scene.cards.len(),
                    );
                }
            }
        }

        // Pass 2: Low-res overviews (prevents blank flashes), then crisp 512x512 tiles over them.
        for (pool, draws) in
            [(&self.overview_pool, &scene.overviews), (&self.tile_pool, &scene.tiles)]
        {
            self.draw_slices(&encoder, uniforms, pool, draws);
        }

        // Pass 3: Selection and search highlight quads.
        if !scene.overlays.is_empty() {
            encoder.setRenderPipelineState(&self.overlay_pipeline);
            set_bytes(&encoder, 0, &[uniforms]);
            if let Some(buf) = make_buffer(&self.device, &scene.overlays) {
                unsafe {
                    encoder.setVertexBuffer_offset_atIndex(Some(&buf), 0, 1);
                    encoder.drawPrimitives_vertexStart_vertexCount_instanceCount(
                        MTLPrimitiveType::Triangle,
                        0,
                        6,
                        scene.overlays.len(),
                    );
                }
            }
        }

        encoder.endEncoding();
        if let Some(drawable) = present {
            cmd_buf.presentDrawable(drawable);
        }
        cmd_buf.commit();
        if present.is_none() {
            cmd_buf.waitUntilCompleted();
        }
        Ok(())
    }
}

fn canvas_clear_color(theme: ReadingTheme) -> MTLClearColor {
    match theme {
        // Airy cool light workspace background inspired by Dropbox Preview.
        ReadingTheme::Normal => MTLClearColor {
            red: 0.961,
            green: 0.965,
            blue: 0.973,
            alpha: 1.0,
        },
        ReadingTheme::SmartDark => MTLClearColor {
            red: 0.08,
            green: 0.085,
            blue: 0.095,
            alpha: 1.0,
        },
        ReadingTheme::Sepia => MTLClearColor {
            red: 0.87,
            green: 0.83,
            blue: 0.75,
            alpha: 1.0,
        },
        ReadingTheme::HighContrast => MTLClearColor {
            red: 0.02,
            green: 0.02,
            blue: 0.02,
            alpha: 1.0,
        },
    }
}

fn make_pipeline(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
    vertex_fn: &str,
    fragment_fn: &str,
    alpha_blend: bool,
) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, RenderError> {
    let vs = library
        .newFunctionWithName(&NSString::from_str(vertex_fn))
        .ok_or_else(|| RenderError::Shader(format!("missing vertex fn {vertex_fn}")))?;
    let fs = library
        .newFunctionWithName(&NSString::from_str(fragment_fn))
        .ok_or_else(|| RenderError::Shader(format!("missing fragment fn {fragment_fn}")))?;

    let desc = MTLRenderPipelineDescriptor::new();
    desc.setVertexFunction(Some(&vs));
    desc.setFragmentFunction(Some(&fs));

    let att = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
    att.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    if alpha_blend {
        att.setBlendingEnabled(true);
        att.setRgbBlendOperation(MTLBlendOperation::Add);
        att.setAlphaBlendOperation(MTLBlendOperation::Add);
        att.setSourceRGBBlendFactor(MTLBlendFactor::SourceAlpha);
        att.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
        att.setSourceAlphaBlendFactor(MTLBlendFactor::One);
        att.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
    }

    device
        .newRenderPipelineStateWithDescriptor_error(&desc)
        .map_err(|e| RenderError::Metal(e.localizedDescription().to_string()))
}

fn set_bytes<T: Copy>(
    encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
    index: usize,
    data: &[T],
) {
    let byte_len = std::mem::size_of_val(data);
    let ptr = NonNull::new(data.as_ptr() as *mut c_void).expect("non-null");
    // SAFETY: `data` stays valid for the duration of `setVertexBytes`.
    unsafe {
        encoder.setVertexBytes_length_atIndex(ptr, byte_len, index);
    }
}

fn make_buffer<T: Copy>(
    device: &ProtocolObject<dyn MTLDevice>,
    data: &[T],
) -> Option<Retained<ProtocolObject<dyn MTLBuffer>>> {
    let byte_len = std::mem::size_of_val(data);
    if byte_len == 0 {
        return None;
    }
    let ptr = NonNull::new(data.as_ptr() as *mut c_void)?;
    // SAFETY: `data` is valid and copied immediately into a Shared Metal buffer.
    unsafe {
        device.newBufferWithBytes_length_options(ptr, byte_len, MTLResourceOptions::StorageModeShared)
    }
}
