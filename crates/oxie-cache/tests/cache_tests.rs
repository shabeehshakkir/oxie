use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use oxie_cache::{
    DualTierCache, JobPriority, RenderScheduler, SchedulerEvent, SchedulerRequest, TileBufferPool,
};
use oxie_core::{
    DocumentCommand, DocumentId, DocumentMetadata, EngineError, InvalidationScope, MutationSummary,
    OcrMode, OutlineItem, PageIndex, PageLink, PageReading, PageRect, PageRotation, PageSize, PageText, PdfDocumentSession, PixelSize, RenderOutcome, TileCoord,
    TileKey, TileRenderRequest, ZoomBucket,
};

const BROKEN_PAGE: PageIndex = PageIndex(4);
/// Recognizing this one takes until the test allows it.
const SCANNED_PAGE: PageIndex = PageIndex(3);

struct FakeSession {
    meta: DocumentMetadata,
    sizes: Vec<PageSize>,
    render_delay: Duration,
    recognize: crossbeam_channel::Receiver<()>,
}

impl FakeSession {
    fn new(pages: u32, render_delay: Duration) -> Self {
        Self {
            meta: DocumentMetadata {
                page_count: pages,
                ..Default::default()
            },
            sizes: vec![PageSize::new(612.0, 792.0); pages as usize],
            render_delay,
            recognize: crossbeam_channel::never(),
        }
    }
}

impl PdfDocumentSession for FakeSession {
    fn metadata(&self) -> &DocumentMetadata {
        &self.meta
    }
    fn page_count(&self) -> u32 {
        self.meta.page_count
    }
    fn page_sizes(&self) -> &[PageSize] {
        &self.sizes
    }
    fn outline(&self) -> &[OutlineItem] {
        &[]
    }
    fn render_tile(
        &self,
        req: &TileRenderRequest,
        buf: &mut [u8],
        cancel: &dyn Fn() -> bool,
    ) -> Result<RenderOutcome, EngineError> {
        if cancel() {
            return Ok(RenderOutcome::Cancelled);
        }
        if !self.render_delay.is_zero() {
            std::thread::sleep(self.render_delay);
        }
        if cancel() {
            return Ok(RenderOutcome::Cancelled);
        }
        buf[0] = req.page.0 as u8;
        Ok(RenderOutcome::Completed)
    }
    fn render_overview(
        &self,
        _page: PageIndex,
        target_width_px: u32,
        _rotation: PageRotation,
        buf: &mut Vec<u8>,
    ) -> Result<PixelSize, EngineError> {
        let size = PixelSize::new(target_width_px, target_width_px);
        buf.resize(size.byte_len_rgba8(), 128);
        Ok(size)
    }
    fn extract_page_text(&self, _page: PageIndex) -> Result<PageText, EngineError> {
        Ok(PageText::default())
    }
    fn begin_page_text(&self, page: PageIndex, _mode: OcrMode) -> Result<PageReading, EngineError> {
        if page != SCANNED_PAGE {
            return Ok(PageReading::Text(PageText::default()));
        }
        let allowed = self.recognize.clone();
        Ok(PageReading::Picture(Box::new(move || {
            allowed.recv().unwrap();
            Ok(PageText::from_ocr_chars(Vec::new()))
        })))
    }
    fn apply_command(&mut self, _cmd: &DocumentCommand) -> Result<MutationSummary, EngineError> {
        Ok(MutationSummary {
            label: String::new(),
            page_sizes: self.sizes.clone(),
            invalidated: InvalidationScope::AllPages,
            dirty: true,
            can_undo: false,
            can_redo: false,
            undo_label: None,
            redo_label: None,
        })
    }
    fn extract_page_links(&self, page: PageIndex) -> Result<Vec<PageLink>, EngineError> {
        assert!(page != BROKEN_PAGE, "a bug set off by this page");
        Ok(Vec::new())
    }
}

fn tile_key(page: u32, col: u32) -> TileKey {
    TileKey {
        doc_id: DocumentId(1),
        page: PageIndex::new(page),
        zoom_bucket: ZoomBucket(0),
        rotation: PageRotation::Deg0,
        coord: TileCoord::new(col, 0),
    }
}

#[test]
fn lru_budget_eviction_and_trim() {
    // 2 tiles fit inside 2000 bytes (each 10x10x4 = 400 bytes -> budget = 800 bytes).
    let mut cache = DualTierCache::new(800, 800);
    let sz = PixelSize::new(10, 10);
    let no_prot = HashSet::new();

    assert!(cache.insert_tile(tile_key(0, 0), 10, sz, &no_prot).tile_slices.is_empty());
    assert!(cache.insert_tile(tile_key(0, 1), 11, sz, &no_prot).tile_slices.is_empty());
    // Touch tile 0 so tile 1 becomes oldest.
    assert_eq!(cache.get_tile(&tile_key(0, 0)).unwrap().slice, 10);

    let ev = cache.insert_tile(tile_key(0, 2), 12, sz, &no_prot);
    assert_eq!(ev.tile_slices, vec![11]);
    assert!(cache.contains_tile(&tile_key(0, 0)));
    assert!(!cache.contains_tile(&tile_key(0, 1)));
    assert!(cache.contains_tile(&tile_key(0, 2)));

    // Trim protecting tile 0 only should evict tile 2.
    let mut prot = HashSet::new();
    prot.insert(tile_key(0, 0));
    let ev2 = cache.trim_to_fraction(0.2, &HashSet::new(), &prot);
    assert_eq!(ev2.tile_slices, vec![12]);
    assert!(cache.contains_tile(&tile_key(0, 0)));
}

#[test]
fn buffer_pool_recycles() {
    let pool = TileBufferPool::new(4);
    let b = pool.acquire(512 * 512 * 4);
    let ptr = b.as_ptr();
    pool.release(b);
    assert_eq!(pool.retained_count(), 1);
    let b2 = pool.acquire(512 * 512 * 4);
    assert_eq!(b2.as_ptr(), ptr);
}

#[test]
fn scheduler_drops_stale_epoch_and_prioritizes_visible() {
    let epoch = Arc::new(AtomicU64::new(1));
    let pool = Arc::new(TileBufferPool::new(8));
    let scheduler = RenderScheduler::spawn(
        Box::new(FakeSession::new(5, Duration::from_millis(5))),
        Arc::clone(&epoch),
        pool,
        None,
    );

    // Queue a stale epoch 0 job -> must be dropped.
    scheduler.submit(SchedulerRequest::RenderTile {
        key: tile_key(0, 0),
        req: TileRenderRequest {
            page: PageIndex::new(0),
            scale_px_per_pt: 1.0,
            page_clip_pt: PageRect::new(0.0, 0.0, 100.0, 100.0),
            pixel_size: PixelSize::new(16, 16),
            tile_origin_px: (0.0, 0.0),
            rotation: PageRotation::Deg0,
        },
        epoch: 0,
        priority: JobPriority::VisibleTile,
    });

    // Queue a text job and a visible tile job on epoch 1.
    scheduler.submit(SchedulerRequest::ExtractText {
        doc_id: DocumentId(1),
        page: PageIndex::new(0),
        priority: JobPriority::TextExtract,
    });
    scheduler.submit(SchedulerRequest::RenderTile {
        key: tile_key(1, 0),
        req: TileRenderRequest {
            page: PageIndex::new(1),
            scale_px_per_pt: 1.0,
            page_clip_pt: PageRect::new(0.0, 0.0, 100.0, 100.0),
            pixel_size: PixelSize::new(16, 16),
            tile_origin_px: (0.0, 0.0),
            rotation: PageRotation::Deg0,
        },
        epoch: 1,
        priority: JobPriority::VisibleTile,
    });

    let mut events = Vec::new();
    for _ in 0..2 {
        events.push(
            scheduler
                .events_receiver()
                .recv_timeout(Duration::from_secs(2))
                .expect("expected event"),
        );
    }
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SchedulerEvent::TileReady { key, .. } if key.page == PageIndex::new(1)))
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, SchedulerEvent::TileReady { key, .. } if key.page == PageIndex::new(0)))
    );
}

#[test]
fn a_tile_asked_for_again_after_the_view_moved_is_still_drawn() {
    let epoch = Arc::new(AtomicU64::new(1));
    let scheduler = RenderScheduler::spawn(
        Box::new(FakeSession::new(5, Duration::from_millis(40))),
        Arc::clone(&epoch),
        Arc::new(TileBufferPool::new(8)),
        None,
    );
    let submit = |col: u32, epoch: u64| {
        scheduler.submit(SchedulerRequest::RenderTile {
            key: tile_key(0, col),
            req: TileRenderRequest {
                page: PageIndex::new(0),
                scale_px_per_pt: 1.0,
                page_clip_pt: PageRect::new(0.0, 0.0, 100.0, 100.0),
                pixel_size: PixelSize::new(16, 16),
                tile_origin_px: (0.0, 0.0),
                rotation: PageRotation::Deg0,
            },
            epoch,
            priority: JobPriority::VisibleTile,
        })
    };
    // One tile being drawn and one waiting when a zoom step replaces the epoch.
    submit(0, 1);
    submit(1, 1);
    std::thread::sleep(Duration::from_millis(10));
    let now = scheduler.bump_epoch();
    submit(0, now);
    submit(1, now);
    assert!(!submit(1, now), "the same request twice is still one job");

    let mut drawn = HashSet::new();
    while let Ok(ev) = scheduler.events_receiver().recv_timeout(Duration::from_millis(400)) {
        if let SchedulerEvent::TileReady { key, .. } = ev {
            drawn.insert(key.coord.col);
        }
    }
    assert_eq!(drawn, HashSet::from([0, 1]));
}

#[test]
fn a_page_that_crashes_does_not_stop_the_others() {
    let scheduler = RenderScheduler::spawn(
        Box::new(FakeSession::new(5, Duration::ZERO)),
        Arc::new(AtomicU64::new(1)),
        Arc::new(TileBufferPool::new(8)),
        None,
    );
    let doc_id = DocumentId(1);
    let next = || scheduler.events_receiver().recv_timeout(Duration::from_secs(5));
    for _ in 0..2 {
        scheduler.submit(SchedulerRequest::ExtractLinks { doc_id, page: BROKEN_PAGE });
        assert!(matches!(next(), Ok(SchedulerEvent::Error { .. })));
        scheduler.submit(SchedulerRequest::ExtractLinks { doc_id, page: PageIndex::new(0) });
        assert!(matches!(next(), Ok(SchedulerEvent::LinksReady { .. })));
    }
}

#[test]
fn edits_do_not_wait_for_text_recognition() {
    let (allow, recognize) = crossbeam_channel::unbounded();
    let mut session = FakeSession::new(5, Duration::ZERO);
    session.recognize = recognize;
    let scheduler = RenderScheduler::spawn(
        Box::new(session),
        Arc::new(AtomicU64::new(1)),
        Arc::new(TileBufferPool::new(8)),
        None,
    );
    let doc_id = DocumentId(1);
    let next = |ms| scheduler.events_receiver().recv_timeout(Duration::from_millis(ms));
    let read = || SchedulerRequest::ExtractText { doc_id, page: SCANNED_PAGE, priority: JobPriority::VisibleText };
    scheduler.submit(read());
    std::thread::sleep(Duration::from_millis(50));
    let edit = DocumentCommand::DeletePages { pages: vec![PageIndex::new(0)] };
    scheduler.submit(SchedulerRequest::ApplyCommand(edit));
    assert!(matches!(next(5000), Ok(SchedulerEvent::MutationApplied(_))));

    // What was recognized before the edit is out of date, so the page is read again.
    allow.send(()).unwrap();
    assert!(next(200).is_err());
    allow.send(()).unwrap();
    assert!(matches!(next(5000), Ok(SchedulerEvent::TextReady { text, .. }) if text.from_ocr));

    // Closing the document does not wait either.
    scheduler.submit(read());
    std::thread::sleep(Duration::from_millis(50));
    let closing = std::time::Instant::now();
    drop(scheduler);
    assert!(closing.elapsed() < Duration::from_secs(1));
}
