//! MPR session: the requested state (shared physical cursor, triad base, W/L), a validity key per
//! viewport, the published frames and counters. Used on one thread (UI); the computation is done in
//! `Engine`.
//!
//! Rules (evidence: the counters in `tests/session.rs`):
//! - If the plane is the same (the cursor moved only within the plane), there is NO RESAMPLING;
//!   only the overlay is updated.
//! - If only W/L changed, re-window from the sampled values; the volume and the plane are
//!   untouched.
//! - Each published frame carries its own plane geometry, cursor and base; the overlay (lines,
//!   text) is computed from that frame. New geometry is not overlaid on an old image.
//! - An older result does not overwrite a newer image or a plane that is no longer requested.

use std::sync::Arc;

use lean_geometry::Vec3;
use lean_resources::ResourceManager;
use lean_volume::Volume;

use crate::engine::{Done, Engine, EngineError, EngineStats, Image, Job, Task};
use crate::labels::axis_name;
use crate::measure::Store;
use crate::plane::{Grid, Sampling, Space, fitted_plane, is_source_aligned, source_plane};
use crate::reaper;
use crate::source::Source;
use crate::triad::{Basis, Triad, VIEW_AXES, VIEW_COUNT, anatomical};
use crate::view::ViewState;
use crate::window::Voi;

pub const DEFAULT_MAX_SIDE: u32 = 1024;
const SAME_MM: f64 = 1e-9;
const SAME_DIR: f64 = 1e-12;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Request {
    pub cursor: Vec3,
    pub triad: Triad,
    pub voi: Voi,
    pub linear: bool,
    pub max_side: u32,
}

#[derive(Debug, Clone)]
pub struct FrameMeta {
    pub volume_id: u64,
    pub view: usize,
    /// Request sequence that produced the image.
    pub image_seq: u64,
    /// Publish sequence of this overlay (cursor/base).
    pub publish_seq: u64,
    pub plane: Sampling,
    pub cursor: Vec3,
    pub triad: Triad,
    pub voi: Voi,
    pub linear: bool,
    pub title: String,
    /// If it is exactly on a source slice (1-based slice, slice count).
    pub source_slice: Option<(usize, usize)>,
}

pub struct Frame {
    pub meta: FrameMeta,
    pub image: Arc<Image>,
}

#[derive(Debug, Clone, Default)]
pub struct Counters {
    pub changes: u64,
    pub resample_jobs: [u64; VIEW_COUNT],
    pub window_jobs: [u64; VIEW_COUNT],
    pub overlay_only: [u64; VIEW_COUNT],
    pub deduped: [u64; VIEW_COUNT],
    pub published: [u64; VIEW_COUNT],
    pub stale_volume: u64,
    pub superseded: u64,
    pub errors: u64,
    pub last_error: String,
    pub queued_ms_total: f64,
    pub compute_ms_total: f64,
    pub compute_ms_max: f64,
}

impl Counters {
    pub fn resamples(&self) -> u64 {
        self.resample_jobs.iter().sum()
    }
}

struct Slot {
    frame: Option<Arc<Frame>>,
    /// Results older than this sequence are not accepted.
    floor: u64,
    /// The last submitted resampling (plan, W/L, linear): prevents the same job from being
    /// submitted twice.
    requested: Option<(Sampling, Voi, bool)>,
    snapshots: Vec<(u64, Request)>,
    /// Sequence of the last resampling whose result has not yet been received (0: none). A new
    /// request invalidates it only while such a job exists; W/L jobs do NOT discard each other
    /// (intermediate frames stay visible).
    resample_seq: u64,
    /// Message if the last request failed.
    error: Option<String>,
}

pub struct Session {
    volume: Option<Source>,
    volume_id: u64,
    engine: Engine,
    requested: Request,
    initial: (Vec3, Voi),
    slots: [Slot; VIEW_COUNT],
    seq: u64,
    publish_seq: u64,
    counters: Counters,
    pub views: [ViewState; VIEW_COUNT],
    pub measurements: Store,
    active: usize,
}

fn same_plane(a: &Sampling, b: &Sampling) -> bool {
    (a.origin - b.origin).length() <= SAME_MM
        && (a.basis.u - b.basis.u).length() <= SAME_DIR
        && (a.basis.v - b.basis.v).length() <= SAME_DIR
        && (a.dx - b.dx).abs() <= SAME_DIR
        && (a.dy - b.dy).abs() <= SAME_DIR
        && a.width == b.width
        && a.height == b.height
}

/// The sampling plane of the viewport in the request state.
pub fn plane_for(volume: &Source, basis: Basis, cursor: Vec3, max_side: u32) -> Sampling {
    let g = volume.grid();
    if is_source_aligned(&g, basis) {
        let k = g
            .index(cursor)
            .map_or(0.0, |v| v.k.clamp(0.0, g.nz() as f64 - 1.0));
        source_plane(&g, k, 1)
    } else {
        fitted_plane(&g, basis, cursor, max_side)
    }
}

fn title_of(
    volume: &Source,
    view: usize,
    plane: &Sampling,
    cursor: Vec3,
) -> (String, Option<(usize, usize)>) {
    let g = volume.grid();
    let name = axis_name(view);
    let tilted = plane
        .basis
        .normal()
        .dot(anatomical(VIEW_AXES[view]).normal())
        .abs()
        < 0.99999;
    if is_source_aligned(&g, plane.basis) {
        let k = g
            .index(cursor)
            .map_or(0.0, |v| v.k.clamp(0.0, g.nz() as f64 - 1.0));
        let nearest = k.round();
        let ident = format!("{name}{}", if tilted { " · Oblique" } else { "" });
        if (k - nearest).abs() < 1e-6 {
            let n = nearest as usize;
            return (
                format!("{ident} · Source · {}/{}", n + 1, g.nz()),
                Some((n + 1, g.nz())),
            );
        }
        return (format!("{ident} · MPR intermediate slice"), None);
    }
    (
        format!("{name}{}", if tilted { " · Oblique MPR" } else { " · MPR" }),
        None,
    )
}

impl Session {
    pub fn new(
        volume: impl Into<Source>,
        manager: Arc<ResourceManager>,
        volume_id: u64,
        initial_cursor: Vec3,
        voi: Voi,
        workers: usize,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let volume: Source = volume.into();
        let cursor = volume.grid().clamp(initial_cursor);
        let engine = Engine::new(volume.clone(), manager, workers, wake);
        let requested = Request {
            cursor,
            triad: Triad::new(),
            voi: voi.sanitized(),
            linear: true,
            max_side: DEFAULT_MAX_SIDE,
        };
        let slot = || Slot {
            frame: None,
            floor: 0,
            resample_seq: 0,
            error: None,
            requested: None,
            snapshots: Vec::new(),
        };
        let mut s = Self {
            volume: Some(volume),
            volume_id,
            engine,
            requested,
            initial: (cursor, requested.voi),
            slots: [slot(), slot(), slot()],
            seq: 0,
            publish_seq: 0,
            counters: Counters::default(),
            views: [ViewState::default(); VIEW_COUNT],
            measurements: Store::default(),
            active: 0,
        };
        s.refresh();
        s
    }

    fn vol(&self) -> &Source {
        self.volume.as_ref().expect("hacim")
    }

    /// REGULAR volume only (for consumers that need regular geometry, such as MIP/MinIP/3D). On an
    /// irregular source (experimental): `None`.
    pub fn volume(&self) -> Option<Arc<Volume>> {
        self.volume.as_ref().and_then(Source::regular).cloned()
    }
    /// The session's source (`None` after shutdown).
    pub fn source(&self) -> Option<&Source> {
        self.volume.as_ref()
    }
    /// Whether the source is an experimental variable-spacing source.
    pub fn is_irregular(&self) -> bool {
        self.volume.as_ref().is_some_and(Source::is_irregular)
    }
    /// Diagnostics: the session's volume (`None` after shutdown).
    #[doc(hidden)]
    pub fn test_volume(&self) -> Option<&Arc<Volume>> {
        self.volume.as_ref().and_then(Source::regular)
    }

    pub fn volume_id(&self) -> u64 {
        self.volume_id
    }
    pub fn requested(&self) -> &Request {
        &self.requested
    }
    pub fn counters(&self) -> &Counters {
        &self.counters
    }
    /// Number of pending and in-flight jobs (to merge the planes into one presentation).
    pub fn pending_jobs(&self) -> usize {
        self.engine.pending_jobs()
    }
    pub fn engine_stats(&self) -> EngineStats {
        self.engine.stats()
    }
    pub fn frame(&self, view: usize) -> Option<&Arc<Frame>> {
        self.slots.get(view)?.frame.as_ref()
    }
    pub fn active(&self) -> usize {
        self.active
    }
    pub fn set_active(&mut self, view: usize) {
        self.active = view.min(VIEW_COUNT - 1);
        self.engine.set_active(self.active);
    }
    pub fn geo(&self) -> Space<'_> {
        self.vol().grid()
    }
    pub fn initial_cursor(&self) -> Vec3 {
        self.initial.0
    }

    /// Is each viewport's displayed frame consistent with the requested state, with no jobs left?
    pub fn is_settled(&self) -> bool {
        self.engine.pending_jobs() == 0
            && (0..VIEW_COUNT).all(|v| {
                if self.slots[v].error.is_some() {
                    return true;
                }
                self.slots[v].frame.as_ref().is_some_and(|f| {
                    let want = self.desired(v);
                    same_plane(&f.meta.plane, &want)
                        && f.meta.voi == self.requested.voi
                        && (f.meta.cursor - self.requested.cursor).length() <= SAME_MM
                        && f.meta.triad == self.requested.triad
                })
            })
    }

    pub fn wait_settled(&mut self, timeout: std::time::Duration) -> bool {
        let end = std::time::Instant::now() + timeout;
        loop {
            self.poll();
            if self.is_settled() {
                return true;
            }
            if std::time::Instant::now() >= end {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_micros(300));
        }
    }

    fn desired(&self, view: usize) -> Sampling {
        plane_for(
            self.vol(),
            self.requested.triad.planes[view],
            self.requested.cursor,
            self.requested.max_side,
        )
    }

    // ------------------------------------------------------------------ request changes

    pub fn set_cursor(&mut self, p: Vec3) {
        let c = self.geo().clamp(p);
        if (c - self.requested.cursor).length() > 0.0 {
            self.requested.cursor = c;
            self.changed();
        }
    }

    /// Patient point selection: rejected if outside the volume (C++ `pointSelected`).
    pub fn pick_point(&mut self, p: Vec3) -> bool {
        if !self.geo().contains(p) {
            return false;
        }
        self.set_cursor(p);
        true
    }

    /// Esc: exact return to the cursor and base at the start of the drag.
    pub fn restore_geometry(&mut self, cursor: Vec3, triad: Triad) {
        let c = self.geo().clamp(cursor);
        if c != self.requested.cursor || triad != self.requested.triad {
            self.requested.cursor = c;
            self.requested.triad = triad;
            self.changed();
        }
    }

    pub fn rotate(&mut self, view: usize, radians: f64) {
        let before = self.requested.triad;
        self.requested.triad.rotate_in_view(view, radians);
        if before != self.requested.triad {
            self.changed();
        }
    }

    pub fn step(&mut self, view: usize, steps: i64) {
        if steps == 0 || view >= VIEW_COUNT || self.slots[view].frame.is_none() {
            return;
        }
        let g = self.geo();
        let basis = self.requested.triad.planes[view];
        let target = if is_source_aligned(&g, basis) {
            let Some(p) = g.index(self.requested.cursor) else {
                return;
            };
            let z = (p.k.round() + steps as f64).clamp(0.0, g.nz() as f64 - 1.0);
            g.world(p.i, p.j, z)
        } else {
            let n = basis.normal();
            g.clamp(self.requested.cursor + n * (g.step_along(n) * steps as f64))
        };
        self.set_cursor(target);
    }

    /// Slice rail (0..1): position inside the volume along the plane normal.
    pub fn set_slice_fraction(&mut self, view: usize, fraction: f64) {
        let Some((lo, hi)) = self.slice_travel(view) else {
            return;
        };
        let n = crate::triad::unit(self.requested.triad.planes[view].normal());
        let t = lo + fraction.clamp(0.0, 1.0) * (hi - lo);
        let p = self.requested.cursor + n * t;
        self.set_cursor(p);
    }

    /// The (minimum, maximum) distance in mm the cursor can travel along the plane normal.
    pub fn slice_travel(&self, view: usize) -> Option<(f64, f64)> {
        self.travel(self.requested.triad.planes[view], self.requested.cursor)
    }

    fn travel(&self, basis: Basis, cursor: Vec3) -> Option<(f64, f64)> {
        let n = crate::triad::unit(basis.normal());
        if n.length() < 1e-12 {
            return None;
        }
        self.geo().travel(cursor, n)
    }
    /// Display of the slice rail: (0..1 position, 1-based slice number for the user, slice count).
    pub fn rail(&self, view: usize) -> Option<(f64, Option<usize>, Option<usize>)> {
        self.rail_at(view, &self.requested.triad, self.requested.cursor)
    }

    /// `rail` for a given state (e.g. the cursor and base of the frame on screen).
    pub fn rail_at(
        &self,
        view: usize,
        triad: &Triad,
        cursor: Vec3,
    ) -> Option<(f64, Option<usize>, Option<usize>)> {
        let (lo, hi) = self.travel(triad.planes[view], cursor)?;
        let fraction = (-lo / (hi - lo)).clamp(0.0, 1.0);
        let g = self.geo();
        if is_source_aligned(&g, triad.planes[view]) {
            let k = g.index(cursor)?.k.clamp(0.0, g.nz() as f64 - 1.0);
            return Some((
                g.rail_fraction(k),
                Some(k.round() as usize + 1),
                Some(g.nz()),
            ));
        }
        Some((fraction, None, None))
    }

    /// Message if the viewport's last request failed (a new request clears it).
    pub fn view_error(&self, view: usize) -> Option<&str> {
        self.slots.get(view)?.error.as_deref()
    }

    pub fn set_voi(&mut self, center: f64, width: f64) {
        let v = Voi {
            center,
            width,
            invert: self.requested.voi.invert,
        }
        .sanitized();
        if v != self.requested.voi {
            self.requested.voi = v;
            self.changed();
        }
    }

    pub fn set_invert(&mut self, invert: bool) {
        if self.requested.voi.invert != invert {
            self.requested.voi.invert = invert;
            self.changed();
        }
    }

    pub fn set_linear(&mut self, linear: bool) {
        if self.requested.linear != linear {
            self.requested.linear = linear;
            self.changed();
        }
    }

    /// Reset the planes: cursor to the start, base to unit, zoom/pan to zero.
    pub fn reset_planes(&mut self) {
        self.requested.cursor = self.initial.0;
        self.requested.triad = Triad::new();
        self.views = [ViewState::default(); VIEW_COUNT];
        self.changed();
    }

    fn changed(&mut self) {
        self.counters.changes += 1;
        self.refresh();
    }

    // ------------------------------------------------------------------ job generation

    /// TEST: submits a job for another volume; its result must NEVER be published (`stale_volume`).
    #[doc(hidden)]
    pub fn test_inject_foreign(&mut self, view: usize, volume_id: u64) {
        let plane = self.desired(view);
        let voi = self.requested.voi;
        let seq = self.next_seq();
        self.engine.submit(Job {
            view,
            seq,
            volume_id,
            task: Task::Resample {
                plane,
                linear: true,
                voi,
            },
        });
    }

    /// TEST: waits until the engine has no pending jobs.
    #[doc(hidden)]
    pub fn test_wait_engine(&self, timeout: std::time::Duration) -> bool {
        self.engine.wait_idle(timeout)
    }

    /// Test barrier (see `Engine::test_hold`).
    #[doc(hidden)]
    pub fn test_hold(&self, on: bool) {
        self.engine.test_hold(on);
    }

    #[doc(hidden)]
    pub fn test_fail_next(&self) {
        self.engine.test_fail_next();
    }

    /// Test: the number of job records the viewport's result is expected to have.
    #[doc(hidden)]
    pub fn test_snapshot_len(&self, view: usize) -> usize {
        self.slots[view].snapshots.len()
    }

    /// Diagnostics: the last job sequence issued so far.
    pub fn last_seq(&self) -> u64 {
        self.seq
    }

    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    fn refresh(&mut self) {
        for view in 0..VIEW_COUNT {
            self.refresh_view(view);
        }
    }

    fn refresh_view(&mut self, view: usize) {
        let want = self.desired(view);
        let req = self.requested;
        let shown = self.slots[view].frame.clone();
        if let Some(f) = shown
            && same_plane(&f.meta.plane, &want)
            && f.meta.linear == req.linear
        {
            if f.meta.voi == req.voi {
                // The published frame became the requested one again: another plane job on the way
                // is no longer wanted. A different W/L job on the way is also dropped (A→B→A): the
                // result must not be an intermediate frame.
                let other_voi = self.slots[view]
                    .snapshots
                    .iter()
                    .any(|(q, r)| *q > f.meta.image_seq && r.voi != req.voi);
                let abandoned =
                    (std::mem::take(&mut self.slots[view].resample_seq) != 0) | other_voi;
                self.slots[view].error = None;
                if abandoned {
                    let seq = self.next_seq();
                    self.slots[view].floor = seq;
                    self.slots[view].requested = None;
                }
                // Overlay only: pixels and plane are valid.
                if (f.meta.cursor - req.cursor).length() > 0.0 || f.meta.triad != req.triad {
                    let seq = self.next_seq();
                    self.slots[view].floor = seq;
                    self.slots[view].requested = None;
                    self.counters.overlay_only[view] += 1;
                    self.publish(view, f.image.clone(), f.meta.image_seq, req);
                }
                return;
            }
            // W/L only: from the sampled values.
            let seq = self.next_seq();
            if std::mem::take(&mut self.slots[view].resample_seq) != 0 {
                self.slots[view].floor = seq;
            }
            self.slots[view].requested = None;
            self.slots[view].snapshots.push((seq, req));
            self.counters.window_jobs[view] += 1;
            self.submit(Job {
                view,
                seq,
                volume_id: self.volume_id,
                task: Task::Window {
                    sampled: f.image.sampled.clone(),
                    voi: req.voi,
                },
            });
            return;
        }
        if self.slots[view].requested == Some((want, req.voi, req.linear)) {
            self.counters.deduped[view] += 1;
            return;
        }
        let seq = self.next_seq();
        self.slots[view].requested = Some((want, req.voi, req.linear));
        self.slots[view].resample_seq = seq;
        self.slots[view].snapshots.push((seq, req));
        self.counters.resample_jobs[view] += 1;
        self.submit(Job {
            view,
            seq,
            volume_id: self.volume_id,
            task: Task::Resample {
                plane: want,
                linear: req.linear,
                voi: req.voi,
            },
        });
    }

    fn submit(&mut self, job: Job) {
        let view = job.view;
        if let Some(old) = self.engine.submit(job) {
            self.slots[view].snapshots.retain(|(q, _)| *q != old);
        }
    }

    fn publish(&mut self, view: usize, image: Arc<Image>, image_seq: u64, at: Request) {
        self.publish_seq += 1;
        let plane = image.sampled.plane;
        let (title, source_slice) = title_of(self.vol(), view, &plane, at.cursor);
        let frame = Frame {
            meta: FrameMeta {
                volume_id: self.volume_id,
                view,
                image_seq,
                publish_seq: self.publish_seq,
                plane,
                cursor: at.cursor,
                triad: at.triad,
                voi: image.voi,
                linear: image.sampled.linear,
                title,
                source_slice,
            },
            image,
        };
        self.counters.published[view] += 1;
        let old = self.slots[view].frame.replace(Arc::new(frame));
        if let Some(old) = old {
            reaper::dispose(old);
        }
        let plane = self.slots[view].frame.as_ref().map(|f| f.meta.plane);
        if let Some(plane) = plane {
            self.measurements.drop_draft_if_hidden(view, &plane);
        }
    }

    /// Takes the finished jobs. Return value: number of frames published (a redraw is needed).
    pub fn poll(&mut self) -> usize {
        let mut published = 0;
        while let Some(done) = self.engine.take() {
            published += self.apply(done);
        }
        published
    }

    fn apply(&mut self, done: Done) -> usize {
        let Done {
            view,
            seq,
            volume_id,
            result,
            queued,
            compute,
            ..
        } = done;
        self.counters.queued_ms_total += queued.as_secs_f64() * 1e3;
        let ms = compute.as_secs_f64() * 1e3;
        self.counters.compute_ms_total += ms;
        self.counters.compute_ms_max = self.counters.compute_ms_max.max(ms);
        if volume_id != self.volume_id {
            self.counters.stale_volume += 1;
            return 0;
        }
        let snapshot = {
            let s = &mut self.slots[view].snapshots;
            let at = s.iter().position(|(q, _)| *q == seq);
            let snap = at.map(|i| s[i].1);
            s.retain(|(q, _)| *q > seq);
            snap
        };
        let image = match result {
            Ok(mut i) => {
                i.timing.received = std::time::Instant::now();
                Arc::new(i)
            }
            Err(EngineError::Cancelled) => return 0,
            Err(EngineError::Failed(m)) => {
                self.counters.errors += 1;
                self.counters.last_error = m;
                // An error from an old job (replaced by a newer request) does not touch the new
                // job's record.
                if seq < self.slots[view].floor || !self.slots[view].snapshots.is_empty() {
                    return 0;
                }
                // The key is removed so a failed request is not repeated; a new change retries it.
                self.slots[view].requested = None;
                self.slots[view].resample_seq = 0;
                self.slots[view].error = Some(self.counters.last_error.clone());
                return 1;
            }
        };
        let newest_shown = self.slots[view]
            .frame
            .as_ref()
            .map_or(0, |f| f.meta.image_seq);
        if seq < self.slots[view].floor || (seq <= newest_shown && newest_shown != 0) {
            self.counters.superseded += 1;
            return 0;
        }
        let at = snapshot.unwrap_or(self.requested);
        if seq >= self.slots[view].resample_seq {
            self.slots[view].resample_seq = 0;
        }
        self.slots[view].error = None;
        self.publish(view, image, seq, at);
        // If the cursor moved within the plane in the meantime, the frame is republished
        // immediately with the current overlay.
        self.refresh_view(view);
        1
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.engine.close();
        let frames: Vec<_> = self
            .slots
            .iter_mut()
            .filter_map(|s| s.frame.take())
            .collect();
        let volume = self.volume.take();
        reaper::dispose((frames, volume));
    }
}
