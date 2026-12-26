//! //! Plan building (validation happens here) and application (scalar reference / combined LUT).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use lean_decode::{DecodedFrame, FramePixels};
use lean_dicom::PixelPadding;
use lean_pixel::Curve;
use lean_resources::{ResourceManager, ResourcePriority};

use crate::automatic::{FrameStats, auto_window, scan_stats, with_pixels};
use crate::calibration::CalibrationPlan;
use crate::cancellation::RenderCancellation;
use crate::error::RenderError;
use crate::lut::{self, LevelOut, Lut, LutKey, LutTable};
use crate::lut_cache::LutCache;
use crate::metrics::{LutCacheMetrics, RenderPath, RenderStats};
use crate::output::{OutputFormat, RenderTarget, RenderedFrame, alloc_output, pixel_count};
use crate::padding::{PaddingPolicy, padding_of};
use crate::presentation::{PresentationPolicy, resolve_invert};
use crate::window::{WindowSource, WindowSpec, curve_of, dicom_presets, first_valid_preset};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RenderMode {
    /// /// LUT or scalar depending on the pixel count threshold (threshold
    /// `AUTO_LUT_PIXELS_PER_ENTRY` × table entries).
    #[default]
    Auto,
    Scalar,
    Lut,
}

#[derive(Debug, Clone, Copy)]
pub struct RenderOptions {
    pub window: WindowSource,
    /// `None`: DICOM VOI LUT Function (LINEAR if absent).
    pub curve: Option<Curve>,
    pub user_invert: bool,
    pub padding: PaddingPolicy,
    pub presentation: PresentationPolicy,
    pub output: OutputFormat,
    pub mode: RenderMode,
    pub priority: ResourcePriority,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            window: WindowSource::AutoMinMax,
            curve: None,
            user_invert: false,
            padding: PaddingPolicy::default(),
            presentation: PresentationPolicy::default(),
            output: OutputFormat::Gray8,
            mode: RenderMode::Auto,
            priority: ResourcePriority::Interactive,
        }
    }
}

/// /// Validated transform plan, specific to the frame but INDEPENDENT of pixel data.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderPlan {
    /// /// The decode instance the plan was derived from (`DecodedFrame::instance`): low-level
    /// application works only with this frame.
    pub(crate) frame_instance: u64,
    pub(crate) rows: u32,
    pub(crate) columns: u32,
    pub(crate) bits_stored: u8,
    pub(crate) signed: bool,
    pub(crate) stored_lo: i32,
    pub(crate) stored_hi: i32,
    pub(crate) calibration: CalibrationPlan,
    pub(crate) padding: Option<PixelPadding>,
    pub(crate) padding_policy: PaddingPolicy,
    pub(crate) window: WindowSpec,
    /// /// DICOM polarity XOR user.
    pub(crate) invert: bool,
    pub(crate) output: OutputFormat,
    /// /// 16-bit full-range identity window (see `is_full_range_identity`): level = stored - lower
    /// bound.
    pub(crate) identity_16: bool,
    pub(crate) auto_constant: bool,
    pub(crate) auto_all_padding: bool,
    pub(crate) voi_lut_sequence_ignored: bool,
}

impl RenderPlan {
    pub fn rows(&self) -> u32 {
        self.rows
    }
    pub fn columns(&self) -> u32 {
        self.columns
    }
    pub fn bits_stored(&self) -> u8 {
        self.bits_stored
    }
    pub fn calibration(&self) -> CalibrationPlan {
        self.calibration
    }
    pub fn padding(&self) -> Option<PixelPadding> {
        self.padding
    }
    pub fn window(&self) -> WindowSpec {
        self.window
    }
    /// /// Final inversion (DICOM polarity XOR user).
    pub fn invert(&self) -> bool {
        self.invert
    }
    pub fn output(&self) -> OutputFormat {
        self.output
    }
    pub fn auto_constant(&self) -> bool {
        self.auto_constant
    }
    pub fn auto_all_padding(&self) -> bool {
        self.auto_all_padding
    }
    pub fn pixel_count(&self) -> Result<usize, RenderError> {
        pixel_count(self.rows, self.columns)
    }
    pub fn lut_key(&self) -> LutKey {
        LutKey::of(self)
    }
    /// /// Base of the combined LUT index: `index = stored - stored_lo`.
    pub fn stored_lo(&self) -> i32 {
        self.stored_lo
    }
    /// /// The plan can be used only with the decode instance it came from (the same check applies
    /// to the GPU path).
    pub fn check_frame(&self, frame: &DecodedFrame) -> Result<(), RenderError> {
        let f = frame.format();
        if self.frame_instance != frame.instance()
            || (self.rows, self.columns) != (frame.rows(), frame.columns())
            || (self.bits_stored, self.signed) != (f.bits_stored(), f.signed())
        {
            return Err(RenderError::PlanMismatch);
        }
        Ok(())
    }
}

/// /// 16-bit full-range window + identity calibration: mathematically `y = (x - lo) / 65535`, so
/// `trunc(y * 65535) = x - lo` EXACTLY. f64 floating point would give 1 less for this equality in
/// some code (in the earlier test, 14_Gray16: 38 268 pixels). The narrow integer path is used only
/// under these conditions: BitsStored = 16, no calibration or slope = 1 / intercept = 0, and
/// LINEAR_EXACT (c = (lo+hi)/2, w = hi-lo) or LINEAR (c = (lo+hi+1)/2, w = hi-lo+1). Every other
/// window, SIGMOID, a different bit depth, and calibration stay on the general truncation policy.
pub fn is_full_range_identity(
    bits_stored: u8,
    cal: &CalibrationPlan,
    w: &WindowSpec,
    lo: i32,
    hi: i32,
) -> bool {
    let cal_ok = match *cal {
        CalibrationPlan::Uncalibrated => true,
        CalibrationPlan::Rescale { slope, intercept } => slope == 1.0 && intercept == 0.0,
    };
    let (lo, hi) = (f64::from(lo), f64::from(hi));
    bits_stored == 16
        && cal_ok
        && match w.curve {
            Curve::LinearExact => w.center == (lo + hi) / 2.0 && w.width == hi - lo,
            Curve::Linear => w.center == (lo + hi + 1.0) / 2.0 && w.width == hi - lo + 1.0,
            Curve::Sigmoid => false,
        }
}

/// /// Auto: if no READY table exists, a new LUT is built only when the pixel count ≥ this
/// multiplier × table entries. Building a table costs about one scalar pixel of work per entry; 2×
/// was chosen with a safety margin above the measured break-even point (≈1.2×)
/// (docs/RENDER_BENCHMARK_06B.md: 256² 16-bit LINEAR/SIGMOID favors scalar, 12/8 bit always favors
/// LUT).
pub const AUTO_LUT_PIXELS_PER_ENTRY: usize = 2;

#[derive(Clone, PartialEq, Eq)]
struct StatsKey {
    /// /// Decode instance identity (`DecodedFrame::instance`): even if path/size/mtime stay the
    /// same, new content is a new instance. It does not hold the frame (no Arc); the inputs of dead
    /// instances age out in FIFO order.
    instance: u64,
    padding: Option<(i32, i32)>,
    include_padding: bool,
}

pub struct CpuRenderer {
    manager: Arc<ResourceManager>,
    luts: LutCache,
    stats: Mutex<VecDeque<(StatsKey, FrameStats)>>,
}

const STATS_CAP: usize = 16;

impl CpuRenderer {
    /// /// `lut_entries`/`lut_bytes`: LUT cache limits. Cache tables use
    /// `ResourceClass::WindowLut`.
    pub fn new(manager: Arc<ResourceManager>, lut_entries: usize, lut_bytes: u64) -> Self {
        Self {
            manager,
            luts: LutCache::new(lut_entries, lut_bytes),
            stats: Mutex::default(),
        }
    }

    pub fn lut_metrics(&self) -> LutCacheMetrics {
        self.luts.metrics()
    }

    pub fn clear_luts(&self) {
        self.luts.clear();
    }

    fn frame_stats(
        &self,
        frame: &DecodedFrame,
        padding: Option<PixelPadding>,
        include_padding: bool,
        cancel: &RenderCancellation,
    ) -> Result<(FrameStats, bool), RenderError> {
        let key = StatsKey {
            instance: frame.instance(),
            padding: padding.map(|p| (p.low(), p.high())),
            include_padding,
        };
        {
            let g = self.stats.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, s)) = g.iter().find(|(k, _)| *k == key) {
                return Ok((*s, false));
            }
        }
        let s = scan_stats(frame, padding, include_padding, cancel)?; // outside the lock
        let mut g = self.stats.lock().unwrap_or_else(|e| e.into_inner());
        if g.len() >= STATS_CAP {
            g.pop_front();
        }
        g.push_back((key, s));
        Ok((s, true))
    }

    /// /// All validation happens here; the pixel loop only applies the ready plan.
    pub fn plan(
        &self,
        frame: &DecodedFrame,
        o: &RenderOptions,
        cancel: &RenderCancellation,
    ) -> Result<(RenderPlan, bool), RenderError> {
        // A color frame has no gray plane (W/L, VOI, HU, inversion).
        if frame.is_color() {
            return Err(RenderError::ColorFrame);
        }
        let calibration = CalibrationPlan::from_frame(frame)?;
        let padding = padding_of(frame)?;
        let invert = resolve_invert(frame, o.presentation, o.user_invert)?;
        let curve = match o.curve {
            Some(c) => c,
            None => curve_of(frame.display())?,
        };
        let mut scanned = false;
        let (mut constant, mut allpad, mut seq_ignored) = (false, false, false);
        let window = match o.window {
            WindowSource::Manual { center, width } => WindowSpec::new(curve, center, width)?,
            WindowSource::DicomFirst | WindowSource::DicomPreset(_) => {
                let presets = dicom_presets(frame.display())?;
                let idx = match o.window {
                    WindowSource::DicomPreset(i) => i,
                    _ => first_valid_preset(&presets, curve)?,
                };
                let p = presets.get(idx).ok_or(RenderError::InvalidPreset {
                    index: idx,
                    count: presets.len(),
                })?;
                seq_ignored = frame.display().voi_lut_sequence;
                WindowSpec::new(curve, p.center, p.width)?
            }
            WindowSource::AutoMinMax => {
                let include = o.padding == PaddingPolicy::WindowAsPixel;
                let (st, did) = self.frame_stats(frame, padding, include, cancel)?;
                scanned = did;
                let a = auto_window(&st, &calibration, curve)?;
                constant = a.constant;
                allpad = a.all_padding;
                a.spec
            }
        };
        let (lo, hi) = frame.format().stored_range();
        Ok((
            RenderPlan {
                frame_instance: frame.instance(),
                rows: frame.rows(),
                columns: frame.columns(),
                bits_stored: frame.format().bits_stored(),
                signed: frame.format().signed(),
                stored_lo: lo,
                stored_hi: hi,
                calibration,
                padding,
                padding_policy: o.padding,
                window,
                invert,
                output: o.output,
                identity_16: is_full_range_identity(
                    frame.format().bits_stored(),
                    &calibration,
                    &window,
                    lo,
                    hi,
                ),
                auto_constant: constant,
                auto_all_padding: allpad,
                voi_lut_sequence_ignored: seq_ignored,
            },
            scanned,
        ))
    }

    /// /// Render into the caller's buffer. On cancel or error the content of `target` is UNDEFINED
    /// (partial output does not count as a completed image).
    pub fn render_into(
        &self,
        frame: &DecodedFrame,
        o: &RenderOptions,
        target: &mut RenderTarget<'_>,
        cancel: &RenderCancellation,
    ) -> Result<RenderStats, RenderError> {
        let t0 = Instant::now();
        let (plan, scanned) = self.plan(frame, o, cancel)?;
        let plan_time = t0.elapsed();
        let mut st = self.render_planned(frame, &plan, o, target, cancel)?;
        st.plan_time = plan_time;
        st.auto_scan_performed = scanned;
        Ok(st)
    }

    /// /// Render into an existing tracked output (no new allocation). The output's
    /// rows/columns/format must match the plan (`BufferSize`/`FormatMismatch`). On error or cancel
    /// the content is UNDEFINED; the caller must not present it (`RenderSurface` ensures this by
    /// keeping the previous successful frame).
    pub fn render_into_frame(
        &self,
        frame: &DecodedFrame,
        o: &RenderOptions,
        out: &mut RenderedFrame,
        cancel: &RenderCancellation,
    ) -> Result<RenderStats, RenderError> {
        let t0 = Instant::now();
        let (plan, scanned) = self.plan(frame, o, cancel)?;
        let plan_time = t0.elapsed();
        if out.rows != plan.rows || out.columns != plan.columns {
            return Err(RenderError::BufferSize {
                expected: plan.pixel_count()?,
                got: out.pixel_len(),
            });
        }
        let mut target = match &mut out.pixels {
            crate::output::RenderedPixels::Gray8(b) => RenderTarget::Gray8(b.as_mut_slice()),
            crate::output::RenderedPixels::Gray16(b) => RenderTarget::Gray16(b.as_mut_slice()),
        };
        let mut st = self.render_planned(frame, &plan, o, &mut target, cancel)?;
        st.plan_time = plan_time;
        st.auto_scan_performed = scanned;
        Ok(st)
    }

    pub(crate) fn manager(&self) -> &Arc<ResourceManager> {
        &self.manager
    }

    /// /// Render with a tracked output buffer. On cancel the buffer is dropped (no partial
    /// delivery).
    pub fn render(
        &self,
        frame: &DecodedFrame,
        o: &RenderOptions,
        cancel: &RenderCancellation,
    ) -> Result<(RenderedFrame, RenderStats), RenderError> {
        let t0 = Instant::now();
        let (plan, scanned) = self.plan(frame, o, cancel)?;
        let plan_time = t0.elapsed();
        let n = plan.pixel_count()?;
        let mut out = alloc_output(
            &self.manager,
            o.priority,
            o.output,
            n,
            plan.rows,
            plan.columns,
        )?;
        let mut st = {
            let mut target = match &mut out.pixels {
                crate::output::RenderedPixels::Gray8(b) => RenderTarget::Gray8(b.as_mut_slice()),
                crate::output::RenderedPixels::Gray16(b) => RenderTarget::Gray16(b.as_mut_slice()),
            };
            self.render_planned(frame, &plan, o, &mut target, cancel)?
        };
        st.plan_time = plan_time;
        st.auto_scan_performed = scanned;
        Ok((out, st))
    }

    fn render_planned(
        &self,
        frame: &DecodedFrame,
        plan: &RenderPlan,
        o: &RenderOptions,
        target: &mut RenderTarget<'_>,
        cancel: &RenderCancellation,
    ) -> Result<RenderStats, RenderError> {
        let n = plan.pixel_count()?;
        if target.format() != plan.output {
            return Err(RenderError::FormatMismatch);
        }
        if target.len() != n {
            return Err(RenderError::BufferSize {
                expected: n,
                got: target.len(),
            });
        }
        if frame.pixels().len() != n {
            return Err(RenderError::BufferSize {
                expected: n,
                got: frame.pixels().len(),
            });
        }
        let mut st = RenderStats {
            pixels: n as u64,
            auto_constant: plan.auto_constant,
            auto_all_padding: plan.auto_all_padding,
            voi_lut_sequence_ignored: plan.voi_lut_sequence_ignored,
            calibrated: plan.calibration.is_calibrated(),
            ..Default::default()
        };
        let use_lut = match o.mode {
            RenderMode::Scalar => false,
            RenderMode::Lut => true,
            RenderMode::Auto => n >= AUTO_LUT_PIXELS_PER_ENTRY * lut::table_len(plan),
        };
        let lut: Option<Arc<Lut>> = if use_lut {
            self.lut_for(plan, o.priority, cancel, &mut st)?
        } else if o.mode == RenderMode::Auto {
            // Below the threshold no new LUT is built, but a READY table is used if one exists
            // (measured: 4× faster).
            let l = self.luts.peek(&plan.lut_key());
            st.lut_cache_hit = l.is_some();
            l
        } else {
            None
        };
        let t = Instant::now();
        match &lut {
            Some(l) => {
                st.path = RenderPath::Lut;
                apply_lut(frame.pixels(), plan, l, target, cancel)?;
            }
            None => {
                st.path = RenderPath::Scalar;
                apply_scalar(frame.pixels(), plan, target, cancel)?;
            }
        }
        st.apply_time = t.elapsed();
        Ok(st)
    }

    fn lut_for(
        &self,
        plan: &RenderPlan,
        priority: ResourcePriority,
        cancel: &RenderCancellation,
        st: &mut RenderStats,
    ) -> Result<Option<Arc<Lut>>, RenderError> {
        let key = plan.lut_key();
        if let Some(l) = self.luts.get(&key) {
            st.lut_cache_hit = true;
            return Ok(Some(l));
        }
        let t = Instant::now();
        match lut::build_lut(plan, &self.manager, priority, cancel) {
            Ok(l) => {
                st.lut_build_time = t.elapsed();
                Ok(Some(self.luts.insert(Arc::new(l))))
            }
            Err(RenderError::Cancelled) => Err(RenderError::Cancelled),
            // No resource/allocation: the image is still produced by the scalar path (no
            // corruption, just slower).
            Err(_) => {
                self.luts.note_build_failure();
                Ok(None)
            }
        }
    }

    /// /// Scalar reference path only (plan given from outside): for tests and benchmarks.
    pub fn render_scalar_into(
        &self,
        frame: &DecodedFrame,
        plan: &RenderPlan,
        target: &mut RenderTarget<'_>,
        cancel: &RenderCancellation,
    ) -> Result<(), RenderError> {
        check_target(plan, frame, target)?;
        apply_scalar(frame.pixels(), plan, target, cancel)
    }

    /// /// LUT application only (LUT given from outside): for tests and benchmarks.
    pub fn render_with_lut_into(
        &self,
        frame: &DecodedFrame,
        plan: &RenderPlan,
        lut: &Lut,
        target: &mut RenderTarget<'_>,
        cancel: &RenderCancellation,
    ) -> Result<(), RenderError> {
        check_target(plan, frame, target)?;
        apply_lut(frame.pixels(), plan, lut, target, cancel)
    }

    pub fn build_lut(
        &self,
        plan: &RenderPlan,
        priority: ResourcePriority,
        cancel: &RenderCancellation,
    ) -> Result<Lut, RenderError> {
        lut::build_lut(plan, &self.manager, priority, cancel)
    }
}

fn check_target(
    plan: &RenderPlan,
    frame: &DecodedFrame,
    target: &RenderTarget<'_>,
) -> Result<(), RenderError> {
    if plan.frame_instance != frame.instance() {
        return Err(RenderError::PlanMismatch);
    }
    let n = plan.pixel_count()?;
    if target.format() != plan.output {
        return Err(RenderError::FormatMismatch);
    }
    if target.len() != n || frame.pixels().len() != n {
        return Err(RenderError::BufferSize {
            expected: n,
            got: target.len().min(frame.pixels().len()),
        });
    }
    Ok(())
}

fn block_len(columns: u32) -> usize {
    let cols = (columns as usize).max(1);
    (65_536 / cols).max(1) * cols
}

fn apply_scalar(
    px: &FramePixels,
    plan: &RenderPlan,
    target: &mut RenderTarget<'_>,
    cancel: &RenderCancellation,
) -> Result<(), RenderError> {
    let block = block_len(plan.columns);
    let (lo, hi) = (plan.stored_lo, plan.stored_hi);
    with_pixels!(px, src => {
        match target {
            RenderTarget::Gray8(dst) => {
                for (s, d) in src.chunks(block).zip(dst.chunks_mut(block)) {
                    if cancel.is_cancelled() {
                        return Err(RenderError::Cancelled);
                    }
                    for (v, o) in s.iter().zip(d.iter_mut()) {
                        let v = i32::from(*v);
                        if v < lo || v > hi {
                            return Err(RenderError::StoredOutOfRange);
                        }
                        if let LevelOut::G8(x) = lut::level(plan, v) {
                            *o = x;
                        }
                    }
                    #[cfg(test)]
                    crate::test_hook::block_done();
                }
            }
            RenderTarget::Gray16(dst) => {
                for (s, d) in src.chunks(block).zip(dst.chunks_mut(block)) {
                    if cancel.is_cancelled() {
                        return Err(RenderError::Cancelled);
                    }
                    for (v, o) in s.iter().zip(d.iter_mut()) {
                        let v = i32::from(*v);
                        if v < lo || v > hi {
                            return Err(RenderError::StoredOutOfRange);
                        }
                        if let LevelOut::G16(x) = lut::level(plan, v) {
                            *o = x;
                        }
                    }
                    #[cfg(test)]
                    crate::test_hook::block_done();
                }
            }
        }
    });
    Ok(())
}

fn apply_lut(
    px: &FramePixels,
    plan: &RenderPlan,
    lut: &Lut,
    target: &mut RenderTarget<'_>,
    cancel: &RenderCancellation,
) -> Result<(), RenderError> {
    if lut.key != plan.lut_key() {
        return Err(RenderError::FormatMismatch); // table of another transform
    }
    let block = block_len(plan.columns);
    let lo = i64::from(plan.stored_lo);
    with_pixels!(px, src => {
        match (&lut.table, target) {
            (LutTable::Gray8(t), RenderTarget::Gray8(dst)) => {
                let t = t.as_slice();
                for (s, d) in src.chunks(block).zip(dst.chunks_mut(block)) {
                    if cancel.is_cancelled() {
                        return Err(RenderError::Cancelled);
                    }
                    for (v, o) in s.iter().zip(d.iter_mut()) {
                        match t.get((i64::from(i32::from(*v)) - lo) as usize) {
                            Some(x) => *o = *x,
                            None => return Err(RenderError::StoredOutOfRange),
                        }
                    }
                    #[cfg(test)]
                    crate::test_hook::block_done();
                }
            }
            (LutTable::Gray16(t), RenderTarget::Gray16(dst)) => {
                let t = t.as_slice();
                for (s, d) in src.chunks(block).zip(dst.chunks_mut(block)) {
                    if cancel.is_cancelled() {
                        return Err(RenderError::Cancelled);
                    }
                    for (v, o) in s.iter().zip(d.iter_mut()) {
                        match t.get((i64::from(i32::from(*v)) - lo) as usize) {
                            Some(x) => *o = *x,
                            None => return Err(RenderError::StoredOutOfRange),
                        }
                    }
                    #[cfg(test)]
                    crate::test_hook::block_done();
                }
            }
            _ => return Err(RenderError::FormatMismatch),
        }
    });
    Ok(())
}
