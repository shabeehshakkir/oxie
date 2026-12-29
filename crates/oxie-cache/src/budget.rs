use std::collections::{HashMap, HashSet, VecDeque};

use oxie_core::{DocumentId, PageIndex, PixelSize, TileKey};

pub const DEFAULT_OVERVIEW_BUDGET_BYTES: usize = 32 * 1024 * 1024; // 32 MiB
pub const DEFAULT_TILE_BUDGET_BYTES: usize = 96 * 1024 * 1024; // 96 MiB

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverviewEntry {
    pub slice: u32,
    pub size: PixelSize,
    pub byte_len: usize,
    pub last_used_tick: u64,
    /// Shows the page before its latest edit. Drawn until the new render replaces it.
    pub stale: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileEntry {
    pub slice: u32,
    pub size: PixelSize,
    pub byte_len: usize,
    pub last_used_tick: u64,
    /// Shows the page before its latest edit. Drawn until the new render replaces it.
    pub stale: bool,
}

#[derive(Debug, Default)]
pub struct EvictedSlices {
    pub overview_slices: Vec<u32>,
    pub tile_slices: Vec<u32>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CacheStats {
    pub overview_bytes: usize,
    pub overview_budget: usize,
    pub overview_count: usize,
    pub tile_bytes: usize,
    pub tile_budget: usize,
    pub tile_count: usize,
}

/// Byte-budgeted dual-tier LRU cache tracking GPU texture array slices for
/// low-resolution page overviews and 512x512 HiDPI tiles.
///
/// Evictions return freed GPU slice indices so the renderer can reuse them with zero leak.
pub struct DualTierCache {
    tick: u64,
    overview_budget: usize,
    overview_bytes: usize,
    overviews: HashMap<(DocumentId, PageIndex), OverviewEntry>,
    overview_lru: VecDeque<((DocumentId, PageIndex), u64)>,

    tile_budget: usize,
    tile_bytes: usize,
    tiles: HashMap<TileKey, TileEntry>,
    tile_lru: VecDeque<(TileKey, u64)>,
}

impl Default for DualTierCache {
    fn default() -> Self {
        Self::new(DEFAULT_OVERVIEW_BUDGET_BYTES, DEFAULT_TILE_BUDGET_BYTES)
    }
}

impl DualTierCache {
    pub fn new(overview_budget: usize, tile_budget: usize) -> Self {
        Self {
            tick: 0,
            overview_budget,
            overview_bytes: 0,
            overviews: HashMap::new(),
            overview_lru: VecDeque::new(),
            tile_budget,
            tile_bytes: 0,
            tiles: HashMap::new(),
            tile_lru: VecDeque::new(),
        }
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            overview_bytes: self.overview_bytes,
            overview_budget: self.overview_budget,
            overview_count: self.overviews.len(),
            tile_bytes: self.tile_bytes,
            tile_budget: self.tile_budget,
            tile_count: self.tiles.len(),
        }
    }

    /// Whether an up-to-date overview is cached.
    pub fn contains_overview(&self, doc_id: DocumentId, page: PageIndex) -> bool {
        self.overviews.get(&(doc_id, page)).is_some_and(|e| !e.stale)
    }

    pub fn contains_tile(&self, key: &TileKey) -> bool {
        self.tiles.get(key).is_some_and(|e| !e.stale)
    }

    pub fn get_overview(&mut self, doc_id: DocumentId, page: PageIndex) -> Option<OverviewEntry> {
        let key = (doc_id, page);
        if self.overviews.contains_key(&key) {
            self.tick = self.tick.wrapping_add(1);
            let tick = self.tick;
            let entry = self.overviews.get_mut(&key).unwrap();
            entry.last_used_tick = tick;
            let copied = *entry;
            self.overview_lru.push_back((key, tick));
            self.compact_overview_lru();
            Some(copied)
        } else {
            None
        }
    }

    pub fn get_tile(&mut self, key: &TileKey) -> Option<TileEntry> {
        if self.tiles.contains_key(key) {
            self.tick = self.tick.wrapping_add(1);
            let tick = self.tick;
            let entry = self.tiles.get_mut(key).unwrap();
            entry.last_used_tick = tick;
            let copied = *entry;
            self.tile_lru.push_back((*key, tick));
            self.compact_tile_lru();
            Some(copied)
        } else {
            None
        }
    }

    /// Return any cached tiles for `(doc_id, page)` regardless of zoom bucket,
    /// useful as a temporary sharp-enough fallback during smooth pinch-zoom.
    pub fn tiles_for_page(&self, doc_id: DocumentId, page: PageIndex) -> Vec<(TileKey, TileEntry)> {
        self.tiles
            .iter()
            .filter(|(k, _)| k.doc_id == doc_id && k.page == page)
            .map(|(k, v)| (*k, *v))
            .collect()
    }

    pub fn insert_overview(
        &mut self,
        doc_id: DocumentId,
        page: PageIndex,
        slice: u32,
        size: PixelSize,
        protected_pages: &HashSet<(DocumentId, PageIndex)>,
    ) -> EvictedSlices {
        let mut evicted = EvictedSlices::default();
        let key = (doc_id, page);
        let byte_len = size.byte_len_rgba8();
        if let Some(old) = self.overviews.remove(&key) {
            self.overview_bytes = self.overview_bytes.saturating_sub(old.byte_len);
            evicted.overview_slices.push(old.slice);
        }
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        self.overviews.insert(
            key,
            OverviewEntry {
                slice,
                size,
                byte_len,
                last_used_tick: tick,
                stale: false,
            },
        );
        self.overview_bytes += byte_len;
        self.overview_lru.push_back((key, tick));
        self.evict_overviews_to(self.overview_budget, protected_pages, &mut evicted.overview_slices);
        evicted
    }

    pub fn insert_tile(
        &mut self,
        key: TileKey,
        slice: u32,
        size: PixelSize,
        protected_keys: &HashSet<TileKey>,
    ) -> EvictedSlices {
        let mut evicted = EvictedSlices::default();
        let byte_len = size.byte_len_rgba8();
        if let Some(old) = self.tiles.remove(&key) {
            self.tile_bytes = self.tile_bytes.saturating_sub(old.byte_len);
            evicted.tile_slices.push(old.slice);
        }
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        self.tiles.insert(
            key,
            TileEntry {
                slice,
                size,
                byte_len,
                last_used_tick: tick,
                stale: false,
            },
        );
        self.tile_bytes += byte_len;
        self.tile_lru.push_back((key, tick));
        self.evict_tiles_to(self.tile_budget, protected_keys, &mut evicted.tile_slices);
        evicted
    }

    /// Evict oldest unprotected entries until both tiers are under `ratio` of their budget.
    pub fn trim_to_fraction(
        &mut self,
        ratio: f32,
        protected_pages: &HashSet<(DocumentId, PageIndex)>,
        protected_tiles: &HashSet<TileKey>,
    ) -> EvictedSlices {
        let r = ratio.clamp(0.0, 1.0);
        let target_ov = (self.overview_budget as f32 * r) as usize;
        let target_tile = (self.tile_budget as f32 * r) as usize;
        let mut evicted = EvictedSlices::default();
        self.evict_overviews_to(target_ov, protected_pages, &mut evicted.overview_slices);
        self.evict_tiles_to(target_tile, protected_tiles, &mut evicted.tile_slices);
        evicted
    }

    /// Remove all cached overviews belonging to `doc_id` (e.g. after rotating pages).
    pub fn clear_overviews_for_document(&mut self, doc_id: DocumentId) -> Vec<u32> {
        let mut freed = Vec::new();
        self.overviews.retain(|(d, _), entry| {
            if *d == doc_id {
                self.overview_bytes = self.overview_bytes.saturating_sub(entry.byte_len);
                freed.push(entry.slice);
                false
            } else {
                true
            }
        });
        freed
    }

    /// Remove all cached entries belonging to `doc_id` when a tab closes or structure changes.
    pub fn remove_document(&mut self, doc_id: DocumentId) -> EvictedSlices {
        let mut evicted = EvictedSlices::default();
        self.overviews.retain(|(d, _), entry| {
            if *d == doc_id {
                self.overview_bytes = self.overview_bytes.saturating_sub(entry.byte_len);
                evicted.overview_slices.push(entry.slice);
                false
            } else {
                true
            }
        });
        self.tiles.retain(|k, entry| {
            if k.doc_id == doc_id {
                self.tile_bytes = self.tile_bytes.saturating_sub(entry.byte_len);
                evicted.tile_slices.push(entry.slice);
                false
            } else {
                true
            }
        });
        evicted
    }

    /// Mark an edited page (or the whole document) for re-rendering while keeping its
    /// current images on screen, so edits do not flash blank paper.
    pub fn mark_stale(&mut self, doc_id: DocumentId, page: Option<PageIndex>) {
        let hit = |d: DocumentId, p: PageIndex| d == doc_id && page.is_none_or(|want| want == p);
        for ((d, p), entry) in &mut self.overviews {
            entry.stale |= hit(*d, *p);
        }
        for (key, entry) in &mut self.tiles {
            entry.stale |= hit(key.doc_id, key.page);
        }
    }

    /// Remove the overview and all tiles belonging to a single edited page.
    pub fn invalidate_page(&mut self, doc_id: DocumentId, page: PageIndex) -> EvictedSlices {
        let mut evicted = EvictedSlices::default();
        if let Some(entry) = self.overviews.remove(&(doc_id, page)) {
            self.overview_bytes = self.overview_bytes.saturating_sub(entry.byte_len);
            evicted.overview_slices.push(entry.slice);
        }
        self.tiles.retain(|k, entry| {
            if k.doc_id == doc_id && k.page == page {
                self.tile_bytes = self.tile_bytes.saturating_sub(entry.byte_len);
                evicted.tile_slices.push(entry.slice);
                false
            } else {
                true
            }
        });
        evicted
    }

    fn evict_overviews_to(
        &mut self,
        target_bytes: usize,
        protected: &HashSet<(DocumentId, PageIndex)>,
        out: &mut Vec<u32>,
    ) {
        let mut skipped = Vec::new();
        while self.overview_bytes > target_bytes {
            let Some((key, tick)) = self.overview_lru.pop_front() else {
                break;
            };
            let Some(entry) = self.overviews.get(&key) else {
                continue;
            };
            if entry.last_used_tick != tick {
                continue; // Stale LRU record.
            }
            if protected.contains(&key) {
                skipped.push((key, tick));
                continue;
            }
            let removed = self.overviews.remove(&key).unwrap();
            self.overview_bytes = self.overview_bytes.saturating_sub(removed.byte_len);
            out.push(removed.slice);
        }
        for item in skipped.into_iter().rev() {
            self.overview_lru.push_front(item);
        }
    }

    fn evict_tiles_to(
        &mut self,
        target_bytes: usize,
        protected: &HashSet<TileKey>,
        out: &mut Vec<u32>,
    ) {
        let mut skipped = Vec::new();
        while self.tile_bytes > target_bytes {
            let Some((key, tick)) = self.tile_lru.pop_front() else {
                break;
            };
            let Some(entry) = self.tiles.get(&key) else {
                continue;
            };
            if entry.last_used_tick != tick {
                continue; // Stale LRU record.
            }
            if protected.contains(&key) {
                skipped.push((key, tick));
                continue;
            }
            let removed = self.tiles.remove(&key).unwrap();
            self.tile_bytes = self.tile_bytes.saturating_sub(removed.byte_len);
            out.push(removed.slice);
        }
        for item in skipped.into_iter().rev() {
            self.tile_lru.push_front(item);
        }
    }

    fn compact_overview_lru(&mut self) {
        if self.overview_lru.len() > self.overviews.len().saturating_mul(4).max(64) {
            self.overview_lru
                .retain(|(k, t)| self.overviews.get(k).is_some_and(|e| e.last_used_tick == *t));
        }
    }

    fn compact_tile_lru(&mut self) {
        if self.tile_lru.len() > self.tiles.len().saturating_mul(4).max(256) {
            self.tile_lru
                .retain(|(k, t)| self.tiles.get(k).is_some_and(|e| e.last_used_tick == *t));
        }
    }
}
