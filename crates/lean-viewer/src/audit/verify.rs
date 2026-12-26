//! `--verify-volumes` (only with `--mode full`): builds real volumes with the product builder
//! (`lean_series_volume::build_volume_with_stats`) from stacks that are statically eligible,
//! complete, and had all source frames decoded successfully in the same run. Same `ResourceManager`
//! and budget; one volume at a time; no `Volume` is kept between stacks. No window, interface or
//! GPU is started. The source is read-only.
//!
//! After the build: the structure (geometry equal to the plan, size, slice count, mapping table)
//! and, at five pixel positions on the first / middle / last physical slice, the volume sampler
//! (`Volume::sample_voxel`, nearest) is compared with a separate read of the source file
//! (`lean_dicom::DicomReader::read_frame`, a second physical decode whose cost is counted
//! separately) plus the value expected from the file's own calibration / padding tags. Because the
//! same decoder family is used, this checks placement, order and calibration; it is not a display,
//! GPU or clinical verification. If all sample points are padding, only the structural check
//! counts.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use lean_decode::SourceProblem;
use lean_geometry::VoxelCoord;
use lean_index::StudyIndex;
use lean_resources::ResourceManager;
use lean_series_volume::{BuildError, BuildOptions, Plan, SeriesRef};
use lean_volume::{Filter, Volume};

use super::collect::{Audit, Counter};
use super::{Stop, StopKind};

#[derive(Default)]
pub struct VerifyTally {
    pub requested: bool,
    pub ran: bool,
    pub eligible: u64,
    pub attempted: u64,
    /// Built and passed the checks.
    pub passed: u64,
    /// Built but failed the structural or sample check (not a subset of the failed ones; a separate
    /// column).
    pub built_check_failed: u64,
    /// The build failed (budget, source, decode, ...).
    pub failed: u64,
    /// Interrupted by cancellation or the time limit.
    pub interrupted: u64,
    pub failure: Counter,
    pub check_failure: Counter,
    pub interrupt: Counter,
    /// Statically eligible stacks that were never started, by reason.
    pub not_started: Counter,
    /// Among those that passed, the ones with a structural check only (all sample points are
    /// padding).
    pub passed_structure_only: u64,
    pub sample_points_compared: u64,
    pub sample_points_padding: u64,
    /// Sheared (`shear`) stacks: among the statically eligible, and among those that passed.
    pub shear_eligible: u64,
    pub shear_passed: u64,
    /// Slices decoded by the volume builder, and source slices read separately for the sample check
    /// (not added to the 2D counts).
    pub build_slices_decoded: u64,
    pub reference_reads: u64,
    pub seconds: f64,
    /// Managed reservation peak (sampled during the build; not process RAM).
    pub reserved_peak: u64,
}

impl VerifyTally {
    /// Attempted = passed + built but failed the check + could not be built + interrupted; eligible
    /// = attempted + not started.
    pub fn reconciles(&self) -> bool {
        self.attempted == self.passed + self.built_check_failed + self.failed + self.interrupted
            && self.eligible == self.attempted + self.not_started.values().sum::<u64>()
            && self.failure.values().sum::<u64>() == self.failed
            && self.check_failure.values().sum::<u64>() == self.built_check_failed
            && self.interrupt.values().sum::<u64>() == self.interrupted
    }
}

fn failure_code(e: &BuildError) -> &'static str {
    match e {
        BuildError::Budget(_) => "budget",
        BuildError::Source {
            problem: SourceProblem::Changed,
            ..
        } => "source_changed",
        BuildError::Source { .. } => "source_unreadable",
        BuildError::Mismatch { .. } => "identity_mismatch",
        BuildError::Decode { .. } | BuildError::Format { .. } => "decode_or_format",
        BuildError::Volume(_) | BuildError::Shutdown | BuildError::Cancelled => "volume_error",
    }
}

#[cfg(test)]
thread_local! {
    /// Test hook: after the builder has written this many slices, it behaves as if the user had
    /// cancelled (`DUR`).
    pub static TRIP_AFTER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// Test hook: the build uses a separate manager limited to this many bytes (to test a budget
    /// rejection).
    pub static TEST_BUDGET: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Builds and checks the statically eligible stacks one after the other. After `stop`, no new stack
/// is started.
pub fn run(
    audit: &mut Audit,
    index: &StudyIndex,
    manager: &Arc<ResourceManager>,
    stop: &Stop,
    opts: &BuildOptions,
) -> VerifyTally {
    let started = Instant::now();
    #[cfg(test)]
    let small = TEST_BUDGET.with(std::cell::Cell::get).map(|b| {
        ResourceManager::new(lean_resources::ResourceLimits::new(
            lean_resources::ByteCount::new(b),
        ))
    });
    #[cfg(test)]
    let manager = small.as_ref().unwrap_or(manager);
    let vol = &audit.inventory.volume;
    let mut t = VerifyTally {
        requested: true,
        ran: true,
        eligible: vol.eligible_refs.len() as u64,
        ..VerifyTally::default()
    };
    let refs: Vec<(SeriesRef, bool)> = vol
        .eligible_refs
        .iter()
        .cloned()
        .zip(
            vol.eligible_decoded
                .iter()
                .copied()
                .chain(std::iter::repeat(false)),
        )
        .collect();
    for (key, decoded) in refs {
        let plan = lean_series_volume::assess(index, &key);
        let shear = plan
            .as_ref()
            .is_ok_and(|p| p.eligibility.gpu_reasons.contains(&"shear"));
        t.shear_eligible += u64::from(shear);
        let skip = if stop.poll().is_some() {
            Some("stopped_before_start")
        } else if !decoded {
            // Not all source frames were decoded in the same run (missing, lost, failed or not
            // attempted).
            Some("decode_incomplete")
        } else if plan.is_err() {
            Some("plan_changed")
        } else {
            None
        };
        if let Some(code) = skip {
            *t.not_started.entry(code).or_default() += 1;
            continue;
        }
        let Ok(plan) = plan else { continue };
        t.attempted += 1;
        match build_one(&plan, manager, stop, opts, &mut t) {
            Ok(volume) => {
                let check = check(&plan, &volume, &mut t);
                drop(volume);
                match check {
                    Ok(()) => {
                        t.passed += 1;
                        t.shear_passed += u64::from(shear);
                    }
                    Err(code) => {
                        t.built_check_failed += 1;
                        *t.check_failure.entry(code).or_default() += 1;
                    }
                }
            }
            Err(BuildError::Cancelled) => {
                t.interrupted += 1;
                let code = match stop.hit() {
                    Some(StopKind::Deadline) => "deadline",
                    _ => "user_cancel",
                };
                *t.interrupt.entry(code).or_default() += 1;
            }
            Err(e) => {
                t.failed += 1;
                *t.failure.entry(failure_code(&e)).or_default() += 1;
            }
        }
        audit.sample_memory(manager);
    }
    t.seconds = started.elapsed().as_secs_f64();
    t
}

fn build_one(
    plan: &Plan,
    manager: &Arc<ResourceManager>,
    stop: &Stop,
    opts: &BuildOptions,
    t: &mut VerifyTally,
) -> Result<Volume, BuildError> {
    let cancel = AtomicBool::new(false);
    let peak = std::cell::Cell::new(t.reserved_peak);
    let decoded = std::cell::Cell::new(0u64);
    // After every slice: the global `DUR` / time check is connected to the builder's cancel flag
    // (the builder reads the flag every 20 ms in its wait loop). The reservation peak is sampled
    // here as well.
    let progress = |p: lean_series_volume::Progress| {
        peak.set(peak.get().max(manager.snapshot().reserved.as_bytes()));
        decoded.set(p.done as u64);
        #[cfg(test)]
        if TRIP_AFTER
            .with(std::cell::Cell::get)
            .is_some_and(|n| p.done >= n)
        {
            stop.trip(StopKind::User);
        }
        if stop.poll().is_some() {
            cancel.store(true, Ordering::Release);
        }
    };
    let r = lean_series_volume::build_volume_with_stats(manager, plan, opts, &cancel, &progress);
    t.reserved_peak = peak.get();
    t.build_slices_decoded += decoded.get();
    r.map(|(v, _)| v)
}

/// Structural and sample check. The error code is fixed.
fn check(plan: &Plan, volume: &Volume, t: &mut VerifyTally) -> Result<(), &'static str> {
    let g = volume.geometry();
    let n = plan.slices.len();
    if *g != plan.geometry
        || g.nz() != n
        || g.nx() != plan.columns
        || g.ny() != plan.rows
        || volume.slice_mappings().len() != n
        || volume.biased_codes().len() != g.voxel_count_checked().unwrap_or(usize::MAX)
        || plan.order.len() != n
    {
        return Err("structure");
    }
    let (nx, ny) = (g.nx() as usize, g.ny() as usize);
    let points = [
        (0, 0),
        (nx - 1, 0),
        (0, ny - 1),
        (nx - 1, ny - 1),
        (nx / 2, ny / 2),
    ];
    let reader = lean_dicom::DicomReader::default();
    let (mut compared, mut padding) = (0u64, 0u64);
    let mut ks = vec![0, n / 2, n - 1];
    ks.dedup();
    for k in ks {
        let src = &plan.slices[plan.order[k]];
        t.reference_reads += 1;
        let Ok((meta, frame)) = reader.read_frame(&src.path) else {
            return Err("reference_unreadable");
        };
        let rescale = meta
            .calibration
            .rescale()
            .map_err(|_| "reference_calibration")?;
        let pad = meta
            .calibration
            .padding(&frame.format)
            .map_err(|_| "reference_calibration")?;
        for &(i, j) in &points {
            let at = j * nx + i;
            let stored: i32 = match &frame.pixels {
                lean_dicom::PixelBuffer::U8(b) => b.get(at).map(|&v| i32::from(v)),
                lean_dicom::PixelBuffer::I8(b) => b.get(at).map(|&v| i32::from(v)),
                lean_dicom::PixelBuffer::U16(b) => b.get(at).map(|&v| i32::from(v)),
                lean_dicom::PixelBuffer::I16(b) => b.get(at).map(|&v| i32::from(v)),
                lean_dicom::PixelBuffer::Rgb8(_) => None,
            }
            .ok_or("reference_format")?;
            let is_pad = pad.is_some_and(|p| (p.low()..=p.high()).contains(&stored));
            let want = (!is_pad).then(|| rescale.map_or(f64::from(stored), |r| r.apply(stored)));
            let got = volume.sample_voxel(
                VoxelCoord::new(i as f64, j as f64, k as f64),
                Filter::Nearest,
            );
            match (want, got) {
                (None, None) => padding += 1,
                (Some(a), Some(b)) if (a - b).abs() <= 1e-9 * a.abs().max(1.0) => compared += 1,
                _ => return Err("sample_mismatch"),
            }
        }
    }
    t.sample_points_compared += compared;
    t.sample_points_padding += padding;
    if compared == 0 {
        t.passed_structure_only += 1;
    }
    Ok(())
}

/// "none" if the `BTreeMap` is empty.
pub fn list(c: &BTreeMap<&'static str, u64>) -> String {
    if c.is_empty() {
        return "none".into();
    }
    c.iter()
        .map(|(k, v)| format!("{k} {v}"))
        .collect::<Vec<_>>()
        .join(" · ")
}
