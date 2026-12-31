use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, unbounded};
use oxie_core::{
    DocumentCommand, DocumentId, EngineError, Export, MutationSummary, OcrMode, PageFormLayout, PageIndex, PageLink,
    PageMarkup, PageReading, PageRotation, PageText, PdfDocumentSession, PixelSize, RenderOutcome, SaveMode,
    SaveOutcome, TileKey, TileRenderRequest,
};
use oxie_core::preview::{Spot, meant_by, preview_area};
use oxie_core::word::PageParagraph;
use parking_lot::{Condvar, Mutex};

use crate::speed;
use crate::pool::TileBufferPool;

/// Lower numeric value = higher scheduling priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum JobPriority {
    Mutation = 0,
    VisibleTile = 1,
    VisibleOverview = 2,
    VisibleText = 3,
    Thumbnail = 4,
    Prefetch = 5,
    TextExtract = 6,
    LinksExtract = 7,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JobKey {
    Mutation(u64),
    Tile(TileKey),
    Overview(DocumentId, PageIndex),
    Thumbnail(DocumentId, PageIndex),
    /// The number is that of the visit.
    Preview(DocumentId, u64),
    Text(DocumentId, PageIndex),
    Links(DocumentId, PageIndex),
    Markups(DocumentId, PageIndex),
    FormLayout(DocumentId, PageIndex),
    Paragraphs(DocumentId, PageIndex),
}

#[derive(Debug, Clone)]
pub enum SchedulerRequest {
    RenderTile {
        key: TileKey,
        req: TileRenderRequest,
        epoch: u64,
        priority: JobPriority,
    },
    RenderOverview {
        doc_id: DocumentId,
        page: PageIndex,
        target_width_px: u32,
        rotation: PageRotation,
        epoch: u64,
        priority: JobPriority,
    },
    RenderThumbnail {
        doc_id: DocumentId,
        page: PageIndex,
        target_width_px: u32,
    },
    /// Draw what a link leads to.
    RenderPreview {
        doc_id: DocumentId,
        spot: Spot,
        /// Which of the asked previews this is.
        visit: u64,
        backing_scale: f32,
    },
    ExtractText {
        doc_id: DocumentId,
        page: PageIndex,
        priority: JobPriority,
    },
    ExtractLinks {
        doc_id: DocumentId,
        page: PageIndex,
    },
    ExtractMarkups {
        doc_id: DocumentId,
        page: PageIndex,
    },
    ExtractFormLayout {
        doc_id: DocumentId,
        page: PageIndex,
        page_text: Option<PageText>,
    },
    ExtractParagraphs {
        doc_id: DocumentId,
        page: PageIndex,
        page_text: Option<PageText>,
    },
    ApplyCommand(DocumentCommand),
    Undo,
    Redo,
    Save(SaveMode),
}

impl SchedulerRequest {
    pub fn job_key(&self) -> JobKey {
        match *self {
            Self::RenderTile { key, .. } => JobKey::Tile(key),
            Self::RenderOverview { doc_id, page, .. } => JobKey::Overview(doc_id, page),
            Self::RenderThumbnail { doc_id, page, .. } => JobKey::Thumbnail(doc_id, page),
            Self::RenderPreview { doc_id, visit, .. } => JobKey::Preview(doc_id, visit),
            Self::ExtractText { doc_id, page, .. } => JobKey::Text(doc_id, page),
            Self::ExtractLinks { doc_id, page } => JobKey::Links(doc_id, page),
            Self::ExtractMarkups { doc_id, page } => JobKey::Markups(doc_id, page),
            Self::ExtractFormLayout { doc_id, page, .. } => JobKey::FormLayout(doc_id, page),
            Self::ExtractParagraphs { doc_id, page, .. } => JobKey::Paragraphs(doc_id, page),
            Self::ApplyCommand(_) | Self::Undo | Self::Redo | Self::Save(_) => {
                JobKey::Mutation(0)
            }
        }
    }

    pub fn is_mutation(&self) -> bool {
        matches!(
            self,
            Self::ApplyCommand(_) | Self::Undo | Self::Redo | Self::Save(_)
        )
    }

    pub fn priority(&self) -> JobPriority {
        match *self {
            Self::RenderTile { priority, .. } => priority,
            Self::RenderOverview { priority, .. } => priority,
            Self::RenderThumbnail { .. } => JobPriority::Thumbnail,
            Self::ExtractText { priority, .. } => priority,
            Self::ExtractLinks { .. } | Self::ExtractMarkups { .. } => JobPriority::LinksExtract,
            Self::ExtractFormLayout { .. } | Self::ExtractParagraphs { .. } | Self::RenderPreview { .. } => {
                JobPriority::VisibleText
            }
            Self::ApplyCommand(_) | Self::Undo | Self::Redo | Self::Save(_) => {
                JobPriority::Mutation
            }
        }
    }

    pub fn epoch(&self) -> Option<u64> {
        match *self {
            Self::RenderTile { epoch, .. } => Some(epoch),
            Self::RenderOverview { epoch, .. } => Some(epoch),
            _ => None,
        }
    }
}

pub enum SchedulerEvent {
    TileReady {
        key: TileKey,
        size: PixelSize,
        bytes: Vec<u8>,
        epoch: u64,
    },
    OverviewReady {
        doc_id: DocumentId,
        page: PageIndex,
        size: PixelSize,
        bytes: Vec<u8>,
    },
    ThumbnailReady {
        doc_id: DocumentId,
        page: PageIndex,
        size: PixelSize,
        bytes: Vec<u8>,
    },
    PreviewReady {
        visit: u64,
        size: PixelSize,
        bytes: Vec<u8>,
        /// Pixels for each point on the screen.
        backing_scale: f32,
    },
    TextReady {
        doc_id: DocumentId,
        page: PageIndex,
        text: PageText,
    },
    LinksReady {
        doc_id: DocumentId,
        page: PageIndex,
        links: Vec<PageLink>,
    },
    MarkupsReady {
        doc_id: DocumentId,
        page: PageIndex,
        markups: Vec<PageMarkup>,
    },
    ParagraphsReady {
        page: PageIndex,
        paragraphs: Vec<PageParagraph>,
    },
    FormLayoutReady {
        doc_id: DocumentId,
        page: PageIndex,
        layout: PageFormLayout,
    },
    MutationApplied(MutationSummary),
    SaveCompleted(SaveOutcome),
    MutationFailed(String),
    /// The file at `path` was not written.
    SaveFailed {
        path: PathBuf,
        message: String,
    },
    Error {
        job: JobKey,
        message: String,
    },
}

/// How wide a preview gets on the screen, in points.
const PREVIEW_WIDTH: f32 = 440.0;

struct QueuedJob {
    priority: JobPriority,
    seq: u64,
    request: SchedulerRequest,
}

impl PartialEq for QueuedJob {
    fn eq(&self, other: &Self) -> bool {
        self.priority == other.priority && self.seq == other.seq
    }
}
impl Eq for QueuedJob {}
impl PartialOrd for QueuedJob {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for QueuedJob {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse order because BinaryHeap is a max-heap and lower priority number runs first.
        other
            .priority
            .cmp(&self.priority)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

/// A page whose text is recognized outside the worker.
struct Picture {
    doc_id: DocumentId,
    page: PageIndex,
    priority: JobPriority,
    mode: OcrMode,
    /// How often the document had been edited when the picture was taken.
    edits: u64,
}

type Recognize = Box<dyn FnOnce() -> Result<PageText, EngineError> + Send>;

/// The threads that recognize text in pictures of pages: one for pages somebody looks at, one for
/// the rest. It takes seconds, minutes the first time ever, and edits and saves must not wait.
#[derive(Default)]
struct Readers([Option<Sender<(Picture, Recognize)>>; 2]);

impl Readers {
    fn start(&mut self, picture: Picture, recognize: Recognize, shared: &Arc<SharedState>) {
        let unhurried = can_wait(picture.priority, shared);
        let reader = self.0[usize::from(unhurried)].get_or_insert_with(|| {
            let (tx, rx) = unbounded::<(Picture, Recognize)>();
            let shared = Arc::clone(shared);
            // Nobody waits for this thread: closing the document ends it after its page.
            thread::Builder::new()
                .name("oxie-page-reader".to_string())
                .spawn(move || {
                    speed::set(unhurried);
                    for (picture, recognize) in rx {
                        if shared.cancel_all.load(AtomicOrdering::Acquire) {
                            return;
                        }
                        let text = catch_unwind(AssertUnwindSafe(recognize)).unwrap_or_else(|_| {
                            Err(EngineError::Render("Something went wrong inside Oxie.".to_string()))
                        });
                        shared.mailbox.lock().recognized.push((picture, text));
                        shared.cv.notify_one();
                    }
                })
                .expect("spawn oxie page reader");
            tx
        });
        let _ = reader.send((picture, recognize));
    }
}

struct Mailbox {
    heap: BinaryHeap<QueuedJob>,
    /// What the readers have finished.
    recognized: Vec<(Picture, Result<PageText, EngineError>)>,
    /// Queued or running jobs, with the epoch of the newest request for each.
    in_flight: HashMap<JobKey, Option<u64>>,
    next_seq: u64,
    shutdown: bool,
    /// The worker is doing something nobody waits for, on the cores that save energy.
    unhurried: bool,
    /// Speeds the worker up until that job is done, as something urgent waits behind it.
    push: Option<speed::Push>,
}

impl Mailbox {
    /// Forget a job, unless a newer request for the same thing is still queued.
    fn finish(&mut self, key: &JobKey, epoch: Option<u64>) {
        if self.in_flight.get(key) == Some(&epoch) {
            self.in_flight.remove(key);
        }
    }
}

/// Draws over the picture of a page once it is made.
pub trait PagePainter: Send + Sync {
    /// `scale` is in pixels per point, and `origin` is where the picture begins on the whole page.
    fn paint(&self, page: PageIndex, buf: &mut [u8], size: PixelSize, scale: Option<f32>, origin: (f32, f32), rotation: PageRotation);
}

struct SharedState {
    mailbox: Mutex<Mailbox>,
    painter: Mutex<Option<Arc<dyn PagePainter>>>,
    cv: Condvar,
    epoch: Arc<AtomicU64>,
    cancel_all: AtomicBool,
    /// Somebody waits for the text of all pages.
    hurry: AtomicBool,
}

/// Dedicated single-owner PDFium worker scheduler.
/// Guarantees PDFium is only accessed from one thread per document session,
/// prioritizes visible tiles above background indexing, and drops stale epochs immediately.
pub struct RenderScheduler {
    shared: Arc<SharedState>,
    events_rx: Receiver<SchedulerEvent>,
    pool: Arc<TileBufferPool>,
    worker: Option<JoinHandle<()>>,
}

impl RenderScheduler {
    pub fn spawn(
        session: Box<dyn PdfDocumentSession>,
        epoch: Arc<AtomicU64>,
        pool: Arc<TileBufferPool>,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        let (tx, rx) = unbounded();
        let shared = Arc::new(SharedState {
            mailbox: Mutex::new(Mailbox {
                heap: BinaryHeap::new(),
                recognized: Vec::new(),
                in_flight: HashMap::new(),
                next_seq: 0,
                shutdown: false,
                unhurried: false,
                push: None,
            }),
            painter: Mutex::new(None),
            cv: Condvar::new(),
            epoch,
            cancel_all: AtomicBool::new(false),
            hurry: AtomicBool::new(false),
        });

        let worker_shared = Arc::clone(&shared);
        let worker_pool = Arc::clone(&pool);
        let worker = thread::Builder::new()
            .name("oxie-pdf-worker".to_string())
            .spawn(move || worker_loop(session, worker_shared, worker_pool, tx, wake))
            .expect("spawn oxie pdf worker");

        Self {
            shared,
            events_rx: rx,
            pool,
            worker: Some(worker),
        }
    }

    /// Draw over pages from now on, or no longer. What is in memory has to be made anew.
    pub fn set_painter(&self, painter: Option<Arc<dyn PagePainter>>) {
        *self.shared.painter.lock() = painter;
    }

    /// Read text at full speed from now on, or go back to doing it on the side.
    pub fn set_hurry(&self, on: bool) {
        self.shared.hurry.store(on, AtomicOrdering::Release);
        if on {
            self.push_worker(&mut self.shared.mailbox.lock());
        }
    }

    /// Finish quickly what the worker is doing on the side.
    fn push_worker(&self, mailbox: &mut Mailbox) {
        if mailbox.unhurried
            && mailbox.push.is_none()
            && let Some(worker) = &self.worker
        {
            mailbox.push = speed::push(worker);
        }
    }

    pub fn epoch(&self) -> u64 {
        self.shared.epoch.load(AtomicOrdering::Acquire)
    }

    pub fn bump_epoch(&self) -> u64 {
        self.shared.epoch.fetch_add(1, AtomicOrdering::AcqRel) + 1
    }

    pub fn submit(&self, request: SchedulerRequest) -> bool {
        let is_mutation = request.is_mutation();
        let priority = request.priority();
        let promote_text = matches!(
            request,
            SchedulerRequest::ExtractText {
                priority: JobPriority::VisibleText,
                ..
            }
        );
        let mut mailbox = self.shared.mailbox.lock();
        if mailbox.shutdown {
            return false;
        }
        let seq = mailbox.next_seq;
        mailbox.next_seq = mailbox.next_seq.wrapping_add(1);
        let key = if is_mutation {
            JobKey::Mutation(seq)
        } else {
            request.job_key()
        };
        if !is_mutation {
            // A job from an older epoch will be dropped when its turn comes, so it must not
            // stand in for this request.
            let epoch = request.epoch();
            let pending = mailbox.in_flight.insert(key, epoch);
            if pending == Some(epoch) && !promote_text {
                return false;
            }
        }
        mailbox.heap.push(QueuedJob {
            priority,
            seq,
            request,
        });
        if !can_wait(priority, &self.shared) {
            self.push_worker(&mut mailbox);
        }
        self.shared.cv.notify_one();
        true
    }

    pub fn drain_events(&self) -> Vec<SchedulerEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.events_rx.try_recv() {
            out.push(ev);
        }
        out
    }

    pub fn events_receiver(&self) -> &Receiver<SchedulerEvent> {
        &self.events_rx
    }

    pub fn recycle_buffer(&self, buf: Vec<u8>) {
        self.pool.release(buf);
    }

    pub fn is_in_flight(&self, key: &JobKey) -> bool {
        self.shared.mailbox.lock().in_flight.contains_key(key)
    }
}

impl Drop for RenderScheduler {
    fn drop(&mut self) {
        self.shared.cancel_all.store(true, AtomicOrdering::Release);
        {
            let mut mailbox = self.shared.mailbox.lock();
            mailbox.shutdown = true;
            self.shared.cv.notify_all();
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

/// Export on a thread of its own. It goes on if the document is closed meanwhile.
fn export_aside(export: Export, tx: Sender<SchedulerEvent>, wake: Option<Arc<dyn Fn() + Send + Sync>>) {
    let work = move || {
        speed::set(false);
        let result = catch_unwind(AssertUnwindSafe(export))
            .unwrap_or_else(|_| Err(EngineError::Edit("Something went wrong inside Oxie.".to_string())));
        let event = match result {
            Ok(outcome) => SchedulerEvent::SaveCompleted(outcome),
            Err(e) => SchedulerEvent::SaveFailed { path: PathBuf::new(), message: e.to_string() },
        };
        if tx.send(event).is_ok()
            && let Some(cb) = &wake
        {
            cb();
        }
    };
    thread::Builder::new().name("oxie-export".to_string()).spawn(work).expect("spawn oxie export");
}

/// Whether a job is only done ahead of time.
fn can_wait(priority: JobPriority, shared: &SharedState) -> bool {
    priority >= JobPriority::TextExtract && !shared.hurry.load(AtomicOrdering::Acquire)
}

/// How long a document sits still before its worker frees its caches.
const IDLE_RELEASE_AFTER: Duration = Duration::from_secs(5);

fn worker_loop(
    mut session: Box<dyn PdfDocumentSession>,
    shared: Arc<SharedState>,
    pool: Arc<TileBufferPool>,
    tx: Sender<SchedulerEvent>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    let mut caches_warm = false;
    let mut unhurried = false;
    let mut readers = Readers::default();
    let mut edits = 0_u64;
    speed::set(unhurried);
    loop {
        let job = {
            let mut mailbox = shared.mailbox.lock();
            loop {
                if mailbox.shutdown {
                    return;
                }
                // What was urgent has either been waiting for this moment or is next.
                mailbox.push = None;
                let recognized = std::mem::take(&mut mailbox.recognized);
                let any = !recognized.is_empty();
                for (picture, text) in recognized {
                    let Picture { doc_id, page, priority, mode, .. } = picture;
                    let key = JobKey::Text(doc_id, page);
                    if picture.edits != edits {
                        // The page may look different by now.
                        let seq = mailbox.next_seq;
                        mailbox.next_seq = mailbox.next_seq.wrapping_add(1);
                        let request = SchedulerRequest::ExtractText { doc_id, page, priority };
                        mailbox.heap.push(QueuedJob { priority, seq, request });
                        continue;
                    }
                    mailbox.finish(&key, None);
                    let event = match text {
                        Ok(text) => {
                            session.keep_page_text(page, mode, &text);
                            SchedulerEvent::TextReady { doc_id, page, text }
                        }
                        Err(e) => SchedulerEvent::Error { job: key, message: e.to_string() },
                    };
                    if tx.send(event).is_err() {
                        return;
                    }
                    if let Some(cb) = &wake {
                        parking_lot::MutexGuard::unlocked(&mut mailbox, || cb());
                    }
                }
                if any {
                    continue;
                }
                if let Some(next) = mailbox.heap.pop() {
                    mailbox.unhurried = can_wait(next.priority, &shared);
                    if mailbox.unhurried != unhurried {
                        unhurried = mailbox.unhurried;
                        speed::set(unhurried);
                    }
                    break next;
                }
                if caches_warm {
                    // After a pause, let go of what only speeds up drawing, then sleep until
                    // there is work: an idle document costs no wakeups.
                    if shared.cv.wait_for(&mut mailbox, IDLE_RELEASE_AFTER).timed_out() {
                        caches_warm = false;
                        parking_lot::MutexGuard::unlocked(&mut mailbox, || {
                            session.release_caches();
                            pool.clear();
                        });
                    }
                } else {
                    shared.cv.wait(&mut mailbox);
                }
            }
        };

        caches_warm = true;
        let is_mutation = job.request.is_mutation();
        let key = if is_mutation {
            JobKey::Mutation(job.seq)
        } else {
            job.request.job_key()
        };
        let cur_epoch = shared.epoch.load(AtomicOrdering::Acquire);
        let job_epoch = job.request.epoch();
        let stale = job_epoch.is_some_and(|e| e != cur_epoch);

        if stale || shared.cancel_all.load(AtomicOrdering::Acquire) {
            if !is_mutation {
                shared.mailbox.lock().finish(&key, job_epoch);
            }
            continue;
        }

        if matches!(job.request, SchedulerRequest::ApplyCommand(_) | SchedulerRequest::Undo | SchedulerRequest::Redo) {
            edits += 1;
        }
        let mut being_read = false;

        // One page that trips a bug must not end the thread that draws all the others.
        let run = AssertUnwindSafe(|| match job.request {
            SchedulerRequest::RenderTile { key: tile_key, req, epoch, .. } => {
                let mut buf = pool.acquire(req.pixel_size.byte_len_rgba8());
                let cancel = || {
                    shared.cancel_all.load(AtomicOrdering::Acquire)
                        || shared.epoch.load(AtomicOrdering::Acquire) != epoch
                };
                match session.render_tile(&req, &mut buf, &cancel) {
                    Ok(RenderOutcome::Completed) => {
                        let painter = shared.painter.lock().clone();
                        if let Some(painter) = painter {
                            let scale = Some(req.scale_px_per_pt);
                            painter.paint(req.page, &mut buf, req.pixel_size, scale, req.tile_origin_px, req.rotation);
                        }
                        Some(SchedulerEvent::TileReady { key: tile_key, size: req.pixel_size, bytes: buf, epoch })
                    }
                    Ok(RenderOutcome::Cancelled) => {
                        pool.release(buf);
                        None
                    }
                    Err(e) => {
                        pool.release(buf);
                        Some(SchedulerEvent::Error {
                            job: key,
                            message: e.to_string(),
                        })
                    }
                }
            }
            SchedulerRequest::RenderOverview {
                doc_id,
                page,
                target_width_px,
                rotation,
                ..
            } => {
                let mut buf = Vec::new();
                match session.render_overview(page, target_width_px, rotation, &mut buf) {
                    Ok(size) => {
                        let painter = shared.painter.lock().clone();
                        if let Some(painter) = painter {
                            painter.paint(page, &mut buf, size, None, (0.0, 0.0), rotation);
                        }
                        Some(SchedulerEvent::OverviewReady { doc_id, page, size, bytes: buf })
                    }
                    Err(e) => Some(SchedulerEvent::Error {
                        job: key,
                        message: e.to_string(),
                    }),
                }
            }
            SchedulerRequest::RenderThumbnail {
                doc_id,
                page,
                target_width_px,
            } => {
                let mut buf = Vec::new();
                match session.render_overview(page, target_width_px, PageRotation::Deg0, &mut buf) {
                    Ok(size) => Some(SchedulerEvent::ThumbnailReady {
                        doc_id,
                        page,
                        size,
                        bytes: buf,
                    }),
                    Err(e) => Some(SchedulerEvent::Error {
                        job: key,
                        message: e.to_string(),
                    }),
                }
            }
            SchedulerRequest::RenderPreview { spot, visit, backing_scale, .. } => {
                let sizes = session.page_sizes();
                let read = |page: PageIndex| session.extract_page_text(page).ok();
                let (page, area) = match meant_by(&spot, sizes, read) {
                    Some(meant) => meant,
                    None => {
                        let size = *sizes.get(spot.to.as_usize())?;
                        (spot.to, preview_area(spot.at, read(spot.to).as_ref(), size))
                    }
                };
                // Narrow columns are shown a little larger than on paper, wide ones to fit.
                let scale = (PREVIEW_WIDTH / area.width).clamp(0.5, 1.4) * backing_scale;
                let pixel_size = PixelSize::new((area.width * scale) as u32, (area.height * scale) as u32);
                let request = TileRenderRequest {
                    page,
                    scale_px_per_pt: scale,
                    page_clip_pt: area,
                    pixel_size,
                    tile_origin_px: (area.x * scale, area.y * scale),
                    rotation: PageRotation::Deg0,
                };
                let mut bytes = vec![0; pixel_size.byte_len_rgba8()];
                let cancel = || shared.cancel_all.load(AtomicOrdering::Acquire);
                match session.render_tile(&request, &mut bytes, &cancel) {
                    Ok(RenderOutcome::Completed) => {
                        Some(SchedulerEvent::PreviewReady { visit, size: pixel_size, bytes, backing_scale })
                    }
                    _ => None,
                }
            }
            SchedulerRequest::ExtractText {
                doc_id,
                page,
                priority,
            } => {
                let allow_ocr = priority == JobPriority::VisibleText || session.page_count() <= 30;
                let ocr_mode = if priority == JobPriority::VisibleText {
                    OcrMode::Accurate
                } else {
                    OcrMode::Fast
                };
                let reading = if allow_ocr {
                    session.begin_page_text(page, ocr_mode)
                } else {
                    session.extract_page_text_with_options(page, false, ocr_mode).map(PageReading::Text)
                };
                match reading {
                    Ok(PageReading::Picture(recognize)) => {
                        let picture = Picture { doc_id, page, priority, mode: ocr_mode, edits };
                        readers.start(picture, recognize, &shared);
                        being_read = true;
                        None
                    }
                    Ok(PageReading::Text(text)) => Some(SchedulerEvent::TextReady { doc_id, page, text }),
                    Err(e) => Some(SchedulerEvent::Error {
                        job: key,
                        message: e.to_string(),
                    }),
                }
            }
            SchedulerRequest::ExtractLinks { doc_id, page } => {
                match session.extract_page_links(page) {
                    Ok(links) => Some(SchedulerEvent::LinksReady {
                        doc_id,
                        page,
                        links,
                    }),
                    Err(e) => Some(SchedulerEvent::Error {
                        job: key,
                        message: e.to_string(),
                    }),
                }
            }
            SchedulerRequest::ExtractMarkups { doc_id, page } => {
                match session.extract_page_markups(page) {
                    Ok(markups) => Some(SchedulerEvent::MarkupsReady {
                        doc_id,
                        page,
                        markups,
                    }),
                    Err(e) => Some(SchedulerEvent::Error {
                        job: key,
                        message: e.to_string(),
                    }),
                }
            }
            SchedulerRequest::ExtractParagraphs { page, page_text, .. } => {
                // A page that cannot be read has none.
                let paragraphs = session.extract_paragraphs(page, page_text.as_ref()).unwrap_or_default();
                Some(SchedulerEvent::ParagraphsReady { page, paragraphs })
            }
            SchedulerRequest::ExtractFormLayout {
                doc_id,
                page,
                page_text,
            } => match session.extract_page_form_layout(page, page_text.as_ref()) {
                Ok(layout) => Some(SchedulerEvent::FormLayoutReady {
                    doc_id,
                    page,
                    layout,
                }),
                Err(e) => Some(SchedulerEvent::Error {
                    job: key,
                    message: e.to_string(),
                }),
            },
            SchedulerRequest::ApplyCommand(cmd) => match session.apply_command(&cmd) {
                Ok(summary) => Some(SchedulerEvent::MutationApplied(summary)),
                Err(e) => Some(SchedulerEvent::MutationFailed(e.to_string())),
            },
            SchedulerRequest::Undo => match session.undo() {
                Ok(Some(summary)) => Some(SchedulerEvent::MutationApplied(summary)),
                Ok(None) => None,
                Err(e) => Some(SchedulerEvent::MutationFailed(e.to_string())),
            },
            SchedulerRequest::Redo => match session.redo() {
                Ok(Some(summary)) => Some(SchedulerEvent::MutationApplied(summary)),
                Ok(None) => None,
                Err(e) => Some(SchedulerEvent::MutationFailed(e.to_string())),
            },
            SchedulerRequest::Save(mode) => match session.begin_export(&mode).and_then(|export| match export {
                Some(export) => {
                    export_aside(export, tx.clone(), wake.clone());
                    Ok(None)
                }
                None => session.save_pdf(&mode).map(Some),
            }) {
                Ok(outcome) => outcome.map(SchedulerEvent::SaveCompleted),
                Err(e) => {
                    let path = match mode {
                        SaveMode::SaveInPlace { path } | SaveMode::WorkingCopy { path } => path,
                        _ => PathBuf::new(),
                    };
                    Some(SchedulerEvent::SaveFailed { path, message: e.to_string() })
                }
            },
        });
        let event = catch_unwind(run).unwrap_or_else(|_| {
            let message = "Something went wrong inside Oxie.".to_string();
            Some(if is_mutation {
                SchedulerEvent::MutationFailed(message)
            } else {
                SchedulerEvent::Error { job: key, message }
            })
        });

        if !is_mutation && !being_read {
            shared.mailbox.lock().finish(&key, job_epoch);
        }

        if let Some(ev) = event {
            if tx.send(ev).is_err() {
                return;
            }
            if let Some(cb) = &wake {
                cb();
            }
        }
    }
}
