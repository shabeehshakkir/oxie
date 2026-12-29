use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::{
    MTLDevice, MTLOrigin, MTLPixelFormat, MTLRegion, MTLSize, MTLStorageMode, MTLTexture,
    MTLTextureDescriptor, MTLTextureType, MTLTextureUsage,
};

pub const DEFAULT_TILE_SLICES: u32 = 160; // 160 * 512 * 512 * 4 = at most 160 MiB
pub const DEFAULT_OVERVIEW_SLICES: u32 = 64; // 64 * 512 * 512 * 4 = at most 64 MiB

/// Slices per texture: memory is taken and given back in steps of this many (8 MiB).
const CHUNK_SLICES: u32 = 8;

struct Chunk {
    /// Allocated while any slice is in use.
    texture: Option<Retained<ProtocolObject<dyn MTLTexture>>>,
    /// Bit `i` is set while slice `i` is in use.
    used: u32,
}

/// Pool of equally sized texture slices for page images, uploaded without per-tile allocation.
/// It grows and shrinks with use, up to a fixed capacity.
pub struct TextureArrayPool {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    slice_edge: u32,
    capacity: u32,
    chunks: Vec<Chunk>,
}

impl TextureArrayPool {
    pub fn new(
        device: Retained<ProtocolObject<dyn MTLDevice>>,
        slice_edge: u32,
        capacity: u32,
    ) -> Self {
        let chunks = (0..capacity.div_ceil(CHUNK_SLICES))
            .map(|_| Chunk { texture: None, used: 0 })
            .collect();
        Self { device, slice_edge, capacity, chunks }
    }

    /// The texture holding `slice`, and the slice's index within it.
    pub fn locate(&self, slice: u32) -> Option<(usize, u32)> {
        let chunk = (slice / CHUNK_SLICES) as usize;
        self.chunks.get(chunk)?.texture.as_ref()?;
        Some((chunk, slice % CHUNK_SLICES))
    }

    pub fn texture(&self, chunk: usize) -> Option<&ProtocolObject<dyn MTLTexture>> {
        self.chunks.get(chunk)?.texture.as_deref()
    }

    pub fn slice_edge(&self) -> u32 {
        self.slice_edge
    }

    pub fn capacity(&self) -> u32 {
        self.capacity
    }

    /// Slices that memory is currently held for.
    pub fn resident_slices(&self) -> u32 {
        self.chunks.iter().filter(|c| c.texture.is_some()).count() as u32 * CHUNK_SLICES
    }

    /// Take a free slice, filling the chunks in use before starting another.
    pub fn alloc_slice(&mut self) -> Option<u32> {
        let slices_in = |i: usize| CHUNK_SLICES.min(self.capacity - i as u32 * CHUNK_SLICES);
        let free = |i: usize| self.chunks[i].used.count_ones() < slices_in(i);
        let open = |i: &usize| self.chunks[*i].texture.is_some() && free(*i);
        let idx = (0..self.chunks.len())
            .find(open)
            .or_else(|| (0..self.chunks.len()).find(|&i| self.chunks[i].texture.is_none()))?;
        if self.chunks[idx].texture.is_none() {
            self.chunks[idx].texture = Some(self.make_texture()?);
        }
        let chunk = &mut self.chunks[idx];
        let bit = chunk.used.trailing_ones();
        chunk.used |= 1 << bit;
        Some(idx as u32 * CHUNK_SLICES + bit)
    }

    /// Give a slice back. A chunk with nothing left in it is freed; frames still being drawn
    /// keep it alive until they finish.
    pub fn release_slice(&mut self, slice: u32) {
        if let Some(chunk) = self.chunks.get_mut((slice / CHUNK_SLICES) as usize) {
            chunk.used &= !(1 << (slice % CHUNK_SLICES));
            if chunk.used == 0 {
                chunk.texture = None;
            }
        }
    }

    fn make_texture(&self) -> Option<Retained<ProtocolObject<dyn MTLTexture>>> {
        let desc = MTLTextureDescriptor::new();
        desc.setTextureType(MTLTextureType::Type2DArray);
        desc.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        // SAFETY: slice_edge and CHUNK_SLICES are at least 1.
        unsafe {
            desc.setWidth(self.slice_edge as usize);
            desc.setHeight(self.slice_edge as usize);
            desc.setArrayLength(CHUNK_SLICES as usize);
        }
        desc.setStorageMode(MTLStorageMode::Shared);
        desc.setUsage(MTLTextureUsage::ShaderRead);
        self.device.newTextureWithDescriptor(&desc)
    }

    /// Upload a top-down BGRA8 bitmap into `(0, 0)..(width, height)` of `slice`.
    pub fn upload(&self, slice: u32, width: u32, height: u32, bgra_bytes: &[u8]) {
        let w = width.min(self.slice_edge);
        let h = height.min(self.slice_edge);
        if w == 0 || h == 0 {
            return;
        }
        let Some((chunk, layer)) = self.locate(slice) else {
            return;
        };
        let Some(texture) = self.texture(chunk) else {
            return;
        };
        let bytes_per_row = width as usize * 4;
        let needed = bytes_per_row * h as usize;
        if bgra_bytes.len() < needed {
            return;
        }
        let region = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize {
                width: w as usize,
                height: h as usize,
                depth: 1,
            },
        };
        let ptr = NonNull::new(bgra_bytes.as_ptr() as *mut std::ffi::c_void).expect("non-null slice");
        // SAFETY: `ptr` points to at least `bytes_per_row * h` valid bytes and region fits in slice.
        unsafe {
            texture
                .replaceRegion_mipmapLevel_slice_withBytes_bytesPerRow_bytesPerImage(
                    region,
                    0,
                    layer as usize,
                    ptr,
                    bytes_per_row,
                    bytes_per_row * h as usize,
                );
        }
    }
}
