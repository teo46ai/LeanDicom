//! The ROI statistics job: a bounded queue that coalesces per measurement, and a computation
//! thread.
//!
//! Pixels are read from the IMMUTABLE raw buffer of the shown frame in the decode cache; if it has
//! been evicted from the cache, it is decoded again with the same key and identity expectation. No
//! GPU read-back and no windowed output are used; no frame is held per measurement. While jobs for
//! the same frame are pending, a single frame handle (a single reservation) is shared and released
//! when the last job finishes.
//!
//! Order: the newest job of the visible frames first; the invisible ones in arrival order. The same
//! frame with the same geometry is computed only once.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use lean_decode::{
    DecodedFrame, Engine as DecodeEngine, ExpectedIdentity, FrameHandle, FrameKey, FramePixels,
    FrameRequest, SeriesTag, SourceRevision, ViewportId,
};
use lean_geometry::roi::{Scale, statistics};
use lean_geometry::{RoiError, Stats};
use lean_resources::ResourcePriority;

use crate::measure::{LIMIT, Measurement};

/// Does not collide with the pane slots (0..9) or the thumbnail slot (100).
const ROI_VIEW: ViewportId = ViewportId(101);

pub struct Job {
    pub id: u64,
    pub version: u64,
    pub study: u64,
    pub series: usize,
    pub key: FrameKey,
    pub expected: ExpectedIdentity,
    pub measurement: Measurement,
    pub cancel: Arc<AtomicBool>,
    pub queued: Instant,
}

/// Numbers and unit, or a visible error text.
pub type Outcome = Result<(Stats, &'static str), &'static str>;

pub struct Done {
    pub id: u64,
    pub version: u64,
    pub study: u64,
    pub key: FrameKey,
    pub outcome: Outcome,
    pub queued: Instant,
    /// Scan time only (after the frame is ready).
    pub compute: Duration,
    /// Where the raw frame came from.
    pub source: Source,
    /// Total physical decode count of the engine (measurement).
    pub physical_decodes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A handle held from the previous job of the same frame.
    Held,
    /// Decode cache hit.
    Cache,
    /// It was not in the cache: this request decoded it or waited for a decode in progress.
    Decoded,
}

#[derive(Default)]
struct State {
    jobs: VecDeque<Job>,
    running: Vec<(u64, Arc<AtomicBool>)>,
    visible: Vec<FrameKey>,
    closed: bool,
}

#[derive(Default)]
pub struct Queue {
    state: Mutex<State>,
    ready: Condvar,
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A pending or running job of the same measurement is cancelled and replaced by the new one.
    /// `false` if the queue is full.
    pub fn push(&self, job: Job) -> bool {
        let mut state = self.lock();
        cancel_in(&mut state, job.id);
        if state.closed || state.jobs.len() >= LIMIT {
            return false;
        }
        state.jobs.push_back(job);
        self.ready.notify_one();
        true
    }

    pub fn cancel(&self, id: u64) {
        cancel_in(&mut self.lock(), id);
    }

    pub fn cancel_all(&self) {
        let mut state = self.lock();
        state.jobs.clear();
        for (_, flag) in &state.running {
            flag.store(true, Ordering::Relaxed);
        }
    }

    pub fn close(&self) {
        self.cancel_all();
        self.lock().closed = true;
        self.ready.notify_all();
    }

    /// `(pending, running)`.
    #[cfg(test)]
    pub fn depth(&self) -> (usize, usize) {
        let state = self.lock();
        (state.jobs.len(), state.running.len())
    }

    /// The frames on screen; they determine the order of pending jobs.
    pub fn show(&self, keys: Vec<FrameKey>) {
        self.lock().visible = keys;
    }

    /// The next job and the others that ask for the same frame and geometry.
    fn take(&self) -> Option<Vec<Job>> {
        let mut state = self.lock();
        state.running.clear();
        loop {
            if state.closed {
                return None;
            }
            let next = state
                .jobs
                .iter()
                .rposition(|j| state.visible.contains(&j.key))
                .unwrap_or(0);
            if let Some(first) = state.jobs.remove(next) {
                let mut group = vec![first];
                let mut i = 0;
                while i < state.jobs.len() {
                    let (a, b) = (&group[0], &state.jobs[i]);
                    if a.key == b.key
                        && a.measurement.kind == b.measurement.kind
                        && a.measurement.points == b.measurement.points
                    {
                        group.extend(state.jobs.remove(i));
                    } else {
                        i += 1;
                    }
                }
                state.running = group.iter().map(|j| (j.id, j.cancel.clone())).collect();
                return Some(group);
            }
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Finishes the running group; `true` if a job is waiting for the same frame.
    fn finished(&self, key: &FrameKey) -> bool {
        let mut state = self.lock();
        state.running.clear();
        state.jobs.iter().any(|j| j.key == *key)
    }
}

fn cancel_in(state: &mut State, id: u64) {
    state.jobs.retain(|j| j.id != id);
    for (running, flag) in &state.running {
        if *running == id {
            flag.store(true, Ordering::Relaxed);
        }
    }
}

/// The reason written instead of ROI intensity statistics on a color frame.
pub const COLOR_STATS: &str = "No gray intensity / HU statistics on a color image";

/// Calibrated statistics over the stored values. Sign, inversion and window have no effect.
pub fn compute(
    frame: &DecodedFrame,
    measurement: &Measurement,
    canceled: impl Fn() -> bool,
) -> Option<Outcome> {
    // No gray / HU statistics on a color frame (there is no reduction to gray).
    if frame.is_color() {
        return Some(Err(COLOR_STATS));
    }
    let calibration = frame.calibration();
    if calibration.has_modality_lut_sequence() {
        return Some(Err(
            "Intensity statistics are not supported with a Modality LUT",
        ));
    }
    let (slope, intercept, unit) = match frame.rescale() {
        Ok(Some(r)) if calibration.rescale_type() == Some("HU") => (r.slope, r.intercept, "HU"),
        Ok(Some(r)) => (r.slope, r.intercept, "value"),
        Ok(None) => (1.0, 0.0, "raw value"),
        Err(_) => return Some(Err("Invalid rescale information")),
    };
    let Ok(padding) = frame.padding() else {
        return Some(Err("Invalid padding information"));
    };
    let scale = Scale {
        slope,
        intercept,
        padding: padding.map(|p| (p.low(), p.high())),
    };
    let shape = measurement.shape()?;
    let (w, h) = (frame.columns() as usize, frame.rows() as usize);
    let result = match frame.pixels() {
        FramePixels::U8(b) => statistics(b.as_slice(), w, h, shape, scale, canceled),
        FramePixels::I8(b) => statistics(b.as_slice(), w, h, shape, scale, canceled),
        FramePixels::U16(b) => statistics(b.as_slice(), w, h, shape, scale, canceled),
        FramePixels::I16(b) => statistics(b.as_slice(), w, h, shape, scale, canceled),
        FramePixels::Rgb8(_) => return Some(Err(COLOR_STATS)),
    };
    match result {
        Ok(stats) => Some(Ok((stats, unit))),
        Err(RoiError::Canceled) => None,
        Err(RoiError::Empty) => Some(Err("No valid pixels inside the ROI")),
        Err(RoiError::Overflow) => Some(Err("The ROI statistics exceed the number range")),
        Err(RoiError::Missing) => Some(Err("Missing pixel data")),
    }
}

/// Computes in order until the queue closes. A cancelled job publishes no result.
pub fn run(queue: &Queue, engine: &DecodeEngine, publish: impl Fn(Done)) {
    let mut held: Option<(FrameKey, FrameHandle)> = None;
    while let Some(group) = queue.take() {
        let job = &group[0];
        let canceled = || group.iter().all(|j| j.cancel.load(Ordering::Relaxed));
        // A held frame is used only for the same key and the same revision on disk.
        let kept = held.take().filter(|(key, _)| {
            *key == job.key
                && SourceRevision::probe(&key.path).is_ok_and(|now| key.revision.matches(&now))
        });
        let (decoded, source) = match kept {
            Some((_, frame)) => (Some(Ok(frame)), Source::Held),
            None => {
                let ticket = engine.viewport(ROI_VIEW).request(
                    FrameRequest::new(job.key.clone(), SeriesTag(job.series as u64))
                        .expect(job.expected.clone()),
                    ResourcePriority::Visible,
                );
                let since = Instant::now();
                loop {
                    if canceled() || since.elapsed() > Duration::from_secs(30) {
                        break (None, Source::Decoded);
                    }
                    if let Some(outcome) = ticket.wait(Duration::from_millis(5)) {
                        let source = if outcome.from_cache {
                            Source::Cache
                        } else {
                            Source::Decoded
                        };
                        break (Some(outcome.result), source);
                    }
                }
            }
        };
        let start = Instant::now();
        let outcome = match &decoded {
            _ if canceled() => None,
            Some(Ok(frame)) => compute(frame, &job.measurement, canceled),
            Some(Err(_)) => Some(Err(
                "The pixel data could not be read; the source may have changed",
            )),
            None => Some(Err("Pixel data timed out")),
        };
        let compute = start.elapsed();
        if queue.finished(&job.key)
            && let Some(Ok(frame)) = decoded
        {
            held = Some((job.key.clone(), frame));
        }
        let Some(outcome) = outcome else {
            continue;
        };
        for job in &group {
            if !job.cancel.load(Ordering::Relaxed) {
                publish(Done {
                    id: job.id,
                    version: job.version,
                    study: job.study,
                    key: job.key.clone(),
                    outcome,
                    queued: job.queued,
                    compute,
                    source,
                    physical_decodes: engine.metrics().physical_decodes,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::measure::{Kind, RoiState};
    use lean_decode::DecodeConfig;
    use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
    use std::path::Path;

    fn job(id: u64, version: u64) -> Job {
        Job {
            id,
            version,
            study: 1,
            series: 0,
            key: FrameKey::new(Path::new("x"), 0, SourceRevision::new(1, None)),
            expected: ExpectedIdentity {
                study_instance_uid: None,
                series_instance_uid: None,
                sop_instance_uid: None,
                rows: None,
                columns: None,
                image_position: None,
            },
            measurement: Measurement {
                id,
                kind: Kind::Rectangle,
                points: Vec::new(),
                label_offset: (0.0, 0.0),
                version,
                stats: RoiState::Pending,
            },
            cancel: Arc::default(),
            queued: Instant::now(),
        }
    }

    #[test]
    fn newer_version_replaces_queued_and_running_work() {
        let queue = Queue::default();
        assert!(queue.push(job(1, 1)));
        assert!(queue.push(job(1, 2)));
        assert_eq!(queue.depth(), (1, 0));
        let running = queue.take().unwrap().remove(0);
        assert_eq!((running.version, queue.depth()), (2, (0, 1)));
        assert!(queue.push(job(1, 3)));
        assert!(running.cancel.load(Ordering::Relaxed));
        assert_eq!(queue.depth(), (1, 1));
        queue.cancel(1);
        assert_eq!(queue.depth(), (0, 1));
    }

    #[test]
    fn queue_is_bounded_and_closes() {
        let queue = Queue::default();
        for id in 0..LIMIT as u64 {
            assert!(queue.push(job(id, 1)));
        }
        assert!(!queue.push(job(LIMIT as u64, 1)));
        assert!(queue.push(job(0, 2)), "the same measurement makes room");
        queue.close();
        assert_eq!(queue.depth(), (0, 0));
        assert!(!queue.push(job(1, 3)));
        assert!(queue.take().is_none());
    }

    /// When the raw frame is not in the cache, the pending jobs of the same frame share a single
    /// decode.
    #[test]
    fn evicted_frame_is_decoded_once_for_queued_jobs() {
        let dir = crate::fixture::measure_large(64).expect("fixture");
        let path = std::fs::read_dir(dir.path())
            .expect("folder")
            .map(|e| e.expect("entry").path())
            .find(|p| p.is_file())
            .expect("dosya");
        let config = DecodeConfig {
            cache: lean_decode::CacheConfig {
                max_bytes: ByteCount::new(0),
                protected_percent: 80,
            },
            ..DecodeConfig::default()
        };
        let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(64)));
        let engine = DecodeEngine::new(config, manager).expect("motor");
        let key = FrameKey::new(
            path.as_path(),
            0,
            SourceRevision::probe(&path).expect("revizyon"),
        );
        let queue = Queue::default();
        for id in 0..6_u64 {
            let mut j = job(id, 1);
            j.key = key.clone();
            // Different geometry: the computation cannot be merged; only the frame is shared.
            j.measurement.points = [(1.0, 1.0), (20.0 + id as f64, 20.0)]
                .map(|(col, row)| lean_geometry::PixelPoint::new(col, row))
                .to_vec();
            assert!(queue.push(j));
        }
        let done = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                run(&queue, &engine, |d| {
                    assert!(d.outcome.is_ok(), "{:?}", d.outcome);
                    if done.fetch_add(1, Ordering::Relaxed) == 5 {
                        queue.close();
                    }
                });
            });
        });
        assert_eq!(done.load(Ordering::Relaxed), 6);
        assert_eq!(engine.metrics().physical_decodes, 1);
        engine.shutdown();
    }

    #[test]
    fn newest_visible_job_goes_first_and_same_geometry_is_grouped() {
        let queue = Queue::default();
        let hidden = FrameKey::new(Path::new("h"), 0, SourceRevision::new(1, None));
        let shape = |id: u64, key: &FrameKey, right: f64| {
            let mut j = job(id, 1);
            j.key = key.clone();
            j.measurement.points = vec![lean_geometry::PixelPoint::new(right, 1.0)];
            j
        };
        let shown = job(0, 1).key;
        queue.show(vec![shown.clone()]);
        for (id, key, right) in [(1, &hidden, 1.0), (2, &shown, 2.0), (3, &shown, 3.0)] {
            assert!(queue.push(shape(id, key, right)));
        }
        assert!(queue.push(shape(4, &shown, 2.0)));
        let ids = |g: Vec<Job>| g.into_iter().map(|j| j.id).collect::<Vec<_>>();
        // The newest visible one (4) together with 2, which has the same geometry; then 3; the
        // invisible one last.
        assert_eq!(queue.take().map(ids), Some(vec![4, 2]));
        queue.cancel(2);
        assert_eq!(queue.take().map(ids), Some(vec![3]));
        assert_eq!(queue.take().map(ids), Some(vec![1]));
    }

    /// State of the raw frame at the time of the ROI request, per size (`--ignored --nocapture`).
    /// The main view requests frame 0; with `other` another frame is decoded too, like a thumbnail.
    #[test]
    #[ignore = "writes a 4096² fixture; for measurement output"]
    fn roi_frame_source_by_size_and_cache_state() {
        for side in [512, 2048, 4096] {
            let dir = crate::fixture::measure_large(side).expect("fixture");
            let mut files: Vec<_> = std::fs::read_dir(dir.path())
                .expect("folder")
                .map(|e| e.expect("entry").path())
                .filter(|p| p.is_file())
                .collect();
            files.sort();
            let key = |i: usize| {
                let path = files[i].as_path();
                FrameKey::new(path, 0, SourceRevision::probe(path).expect("revizyon"))
            };
            for (state, other) in [("sicak", false), ("baska_kare_sonrasi", true)] {
                let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(384)));
                let engine = DecodeEngine::new(DecodeConfig::default(), manager).expect("motor");
                let view = |i: usize, id: u64| {
                    engine
                        .viewport(ViewportId(id as u32))
                        .request(
                            FrameRequest::new(key(i), SeriesTag(0)),
                            ResourcePriority::Visible,
                        )
                        .wait(Duration::from_secs(30))
                        .expect("decode")
                        .result
                        .expect("kare")
                };
                drop(view(0, 0));
                if other {
                    drop(view(1, 100));
                }
                let before = engine.metrics().physical_decodes;
                let outcome = engine
                    .viewport(ROI_VIEW)
                    .request(
                        FrameRequest::new(key(0), SeriesTag(0)),
                        ResourcePriority::Visible,
                    )
                    .wait(Duration::from_secs(30))
                    .expect("decode");
                println!(
                    "{side} {state}: from_cache={} ek_fiziksel_decode={}",
                    outcome.from_cache,
                    engine.metrics().physical_decodes - before
                );
                engine.shutdown();
            }
        }
    }
}
