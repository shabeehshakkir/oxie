use parking_lot::Mutex;

/// Edge size in pixels for pooled tile buffers (matches `TILE_SIZE_PX`).
pub const POOLED_TILE_BYTES: usize = 512 * 512 * 4; // 1 MiB per full BGRA8 tile

/// Bounded free-list recycling BGRA8 tile buffers to avoid allocator churn during scrolling.
pub struct TileBufferPool {
    max_retained: usize,
    free: Mutex<Vec<Vec<u8>>>,
}

impl TileBufferPool {
    pub fn new(max_retained: usize) -> Self {
        Self {
            max_retained,
            free: Mutex::new(Vec::with_capacity(max_retained.min(32))),
        }
    }

    pub fn acquire(&self, min_bytes: usize) -> Vec<u8> {
        let mut buf = self
            .free
            .lock()
            .pop()
            .unwrap_or_else(|| Vec::with_capacity(min_bytes.max(POOLED_TILE_BYTES)));
        buf.resize(min_bytes, 255);
        buf
    }

    pub fn release(&self, mut buf: Vec<u8>) {
        if buf.capacity() < POOLED_TILE_BYTES {
            return;
        }
        let mut free = self.free.lock();
        if free.len() < self.max_retained {
            buf.clear();
            free.push(buf);
        }
    }

    /// Give back every buffer waiting to be reused.
    pub fn clear(&self) {
        self.free.lock().clear();
    }

    pub fn retained_count(&self) -> usize {
        self.free.lock().len()
    }
}
