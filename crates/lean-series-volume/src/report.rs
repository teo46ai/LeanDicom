//! Pure eligibility analysis: produces a volume plan or a classified rejection from a catalog
//! candidate (`StackCandidate`). No file, pixel or decode: only the metadata already in the index
//! is used.
//!
//! Slice order and regularity are verified from the physical position with
//! `lean-geometry::analyze_stack`; `InstanceNumber` and the file name are not a geometry source
//! anywhere.

use std::path::Path;
use std::sync::Arc;

use lean_decode::{ExpectedIdentity, SourceRevision};
use lean_geometry::{GeometryError, ImagePlane, Vec3, VolumeGeometry};
use lean_index::{
    DuplicateState, EchoConsistency, ImageRole, InstanceRecord, StackCandidate, StackClass,
    StudyIndex, UidKey,
};
use lean_resources::ByteCount;

/// Safe upper limit in production (same as Builder).
pub const MAX_SLICES: usize = 10_000;

/// Defines a candidate. Contains the index identity: a new scan creates a new identity; an old
/// result cannot be counted as belonging to the new index.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SeriesRef {
    pub index: u64,
    pub study: UidKey,
    pub series: UidKey,
    pub candidate: usize,
}

// `UnsupportedPixels` reasons are fixed; `Rejection::detail` maps them to codes.
pub const PIXELS_CLIP: &str = "multi-frame clip (time series): volume/MPR/MIP/3D disabled in this \
                               version";
pub const PIXELS_COLOR: &str = "color image: volume/MPR/MIP/3D disabled in this version";
pub const PIXELS_COLOR_SERIES: &str =
    "color image present in series: no incomplete volume is built by dropping the color slices";
pub const PIXELS_CODEC: &str = "codec or format";
pub const PIXELS_SAMPLES: &str = "SamplesPerPixel != 1";
pub const PIXELS_PHOTOMETRIC: &str = "photometric interpretation";
pub const PIXELS_BITS: &str = "bit width";
pub const PIXELS_TRANSFER_SYNTAX: &str = "transfer syntax";
/// `Inconsistent` reasons. The subcode is found by equality with these constants; text is not
/// parsed.
pub const INCONSISTENT_CLASS: &str = "catalog class is not regular";
pub const INCONSISTENT_GEOMETRY: &str = "catalog geometry differs";
pub const INCONSISTENT_SOURCE: &str = "no source record";
pub const PIXELS_LOSSY_50: &str = "lossy JPEG (.50): volume/MPR/MIP/3D disabled in this version";
pub const PIXELS_LOSSY: &str =
    "lossy or possibly lossy (.81, .91): volume/MPR/MIP/3D disabled in this version";

/// Classified rejection. In no case is there a silent correction, slice filling or unit guessing.
#[derive(Debug, Clone, PartialEq)]
pub enum Rejection {
    /// Key not in the index (index changed, series closed).
    NotFound,
    /// Localizer, scanogram or reference image: not a volume.
    NonVolumetric(ImageRole),
    TooFewSlices {
        count: usize,
    },
    TooManySlices {
        count: usize,
    },
    /// ImagePositionPatient/ImageOrientationPatient missing or invalid on some slices.
    MissingGeometry {
        missing: usize,
        total: usize,
    },
    MixedOrientation {
        index: usize,
    },
    DimensionMismatch {
        index: usize,
    },
    PixelSpacingMismatch {
        index: usize,
    },
    /// More than one slice at the same position; it is not known which one is valid.
    DuplicatePosition {
        first: usize,
        second: usize,
    },
    /// Spacing contains a gap equal to a whole multiple of the median spacing: slice missing. Not
    /// filled.
    MissingSlices {
        missing: usize,
        gaps: usize,
    },
    /// Irregular (not whole-multiple) spacing: grid assumption invalid.
    IrregularSpacing {
        index: usize,
        deviation_mm: f64,
    },
    /// There are copies for the same SOP UID, and equality of their content is not proven.
    UnverifiedDuplicates {
        count: usize,
    },
    IdentityConflict,
    /// Study/Series/SOP UID missing: identity cannot be verified.
    MissingUid(&'static str),
    UnsupportedPixels(&'static str),
    InvalidCalibration {
        index: usize,
    },
    MixedEcho,
    IncompleteEcho,
    /// Frames of an Enhanced object that cannot be trusted to be one stack: an unsupported
    /// dimension, missing parts, contradicting functional groups.
    UncertainGroup(&'static str),
    /// Geometry computation overflowed or is degenerate.
    Degenerate,
    /// Catalog result conflicts with geometry analysis (internal inconsistency).
    Inconsistent(&'static str),
    /// Experimental irregular MPR rule not met (fixed subcode; produced only by
    /// `assess_irregular`).
    IrregularPolicy(&'static str),
}

impl Rejection {
    /// Stable, short code (for logs and tests).
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::NonVolumetric(_) => "non_volumetric",
            Self::TooFewSlices { .. } => "too_few_slices",
            Self::TooManySlices { .. } => "too_many_slices",
            Self::MissingGeometry { .. } => "missing_geometry",
            Self::MixedOrientation { .. } => "mixed_orientation",
            Self::DimensionMismatch { .. } => "dimension_mismatch",
            Self::PixelSpacingMismatch { .. } => "pixel_spacing_mismatch",
            Self::DuplicatePosition { .. } => "duplicate_position",
            Self::MissingSlices { .. } => "missing_slices",
            Self::IrregularSpacing { .. } => "irregular_spacing",
            Self::UnverifiedDuplicates { .. } => "unverified_duplicates",
            Self::IdentityConflict => "identity_conflict",
            Self::MissingUid(_) => "missing_uid",
            Self::UnsupportedPixels(_) => "unsupported_pixels",
            Self::InvalidCalibration { .. } => "invalid_calibration",
            Self::MixedEcho => "mixed_echo",
            Self::UncertainGroup(_) => "uncertain_group",
            Self::IncompleteEcho => "incomplete_echo",
            Self::Degenerate => "degenerate",
            Self::Inconsistent(_) => "inconsistent",
            Self::IrregularPolicy(_) => "irregular_policy",
        }
    }
}

impl Rejection {
    /// Stable subcode for `UnsupportedPixels` (equality with constants; text not parsed). Same as
    /// `code()` for other rejections.
    pub fn detail(&self) -> &'static str {
        let w = match self {
            Self::UnsupportedPixels(w) => w,
            Self::IrregularPolicy(code) => return code,
            _ => return self.code(),
        };
        [
            (PIXELS_CLIP, "pixels_multiframe_clip"),
            (PIXELS_COLOR, "pixels_color"),
            (PIXELS_COLOR_SERIES, "pixels_color_in_series"),
            (PIXELS_CODEC, "pixels_codec_or_format"),
            (PIXELS_SAMPLES, "pixels_samples_per_pixel"),
            (PIXELS_PHOTOMETRIC, "pixels_photometric"),
            (PIXELS_BITS, "pixels_bit_depth"),
            (PIXELS_TRANSFER_SYNTAX, "pixels_transfer_syntax"),
            (PIXELS_LOSSY_50, "pixels_lossy_jpeg_50"),
            (PIXELS_LOSSY, "pixels_lossy"),
        ]
        .iter()
        .find(|(c, _)| c == w)
        .map_or("pixels_other", |(_, code)| code)
    }
}

impl Rejection {
    /// Stable subcode separate from the main code. Defined only for `Inconsistent`; the main code
    /// (`code`, `detail`) stays "inconsistent" for backward compatibility. Unknown reason is
    /// `inconsistent_unknown`.
    pub fn subcode(&self) -> Option<&'static str> {
        let Self::Inconsistent(w) = self else {
            return None;
        };
        Some(
            [
                (INCONSISTENT_CLASS, "inconsistent_class"),
                (INCONSISTENT_GEOMETRY, "inconsistent_geometry"),
                (INCONSISTENT_SOURCE, "inconsistent_source"),
            ]
            .iter()
            .find(|(c, _)| c == w)
            .map_or("inconsistent_unknown", |(_, code)| code),
        )
    }
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("series not in the index"),
            Self::NonVolumetric(r) => write!(f, "not a volume ({r:?})"),
            Self::TooFewSlices { count } => write!(f, "at least 2 slices required ({count})"),
            Self::TooManySlices { count } => write!(f, "too many slices ({count})"),
            Self::MissingGeometry { missing, total } => {
                write!(f, "geometry missing in {missing}/{total} slices")
            }
            Self::MixedOrientation { index } => write!(f, "different orientation (slice {index})"),
            Self::DimensionMismatch { index } => write!(f, "different size (slice {index})"),
            Self::PixelSpacingMismatch { index } => {
                write!(f, "different pixel spacing (slice {index})")
            }
            Self::DuplicatePosition { first, second } => {
                write!(f, "slices at the same position ({first}, {second})")
            }
            Self::MissingSlices { missing, gaps } => {
                write!(f, "missing slices: {missing} (gaps: {gaps})")
            }
            Self::IrregularSpacing {
                index,
                deviation_mm,
            } => write!(
                f,
                "irregular spacing (slice {index}, deviation {deviation_mm:.3} mm)"
            ),
            Self::UnverifiedDuplicates { count } => {
                write!(f, "content equality of {count} duplicate slices not proven")
            }
            Self::IdentityConflict => f.write_str("identity conflict"),
            Self::MissingUid(w) => write!(f, "missing UID: {w}"),
            Self::UnsupportedPixels(w) => write!(f, "unsupported pixel: {w}"),
            Self::InvalidCalibration { index } => write!(f, "invalid calibration (slice {index})"),
            Self::MixedEcho => f.write_str("different echo times"),
            Self::UncertainGroup(why) => f.write_str(why),
            Self::IncompleteEcho => f.write_str("echo time missing on some slices"),
            Self::Degenerate => f.write_str("degenerate geometry"),
            Self::Inconsistent(w) => write!(f, "internal inconsistency: {w}"),
            Self::IrregularPolicy(w) => {
                write!(f, "experimental variable spacing rule not met ({w})")
            }
        }
    }
}

impl std::error::Error for Rejection {}

/// Cases that do not reject but must be shown to the user or caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Warning {
    /// The same file path seen again; excluded from the stack.
    SamePathListedTwice(usize),
    /// FrameOfReferenceUID missing: this volume cannot be used in shared coordinates with another
    /// series.
    NoFrameOfReference,
    /// More than one AcquisitionNumber (not a separator; merged because the position grid is
    /// consistent).
    MultipleAcquisitionNumbers(u32),
    /// No rescale: values are unitless, not HU.
    NoRescale,
    /// Gantry tilt (in-plane shift): GPU path not suitable.
    Shear,
    /// DERIVED image type.
    Derived,
}

/// Which uses the volume is suitable for. Pure data; the interface shows the same reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Eligibility {
    /// Axial MIP/MinIP.
    pub projection: bool,
    /// Coronal/sagittal MPR and oblique plane.
    pub mpr: bool,
    /// GPU path (no shift and single calibration).
    pub gpu: bool,
    /// Reasons the GPU is disabled (the CPU path remains valid).
    pub gpu_reasons: Vec<&'static str>,
}

impl Eligibility {
    /// Plan stage: single calibration info is not yet known (only the shift is known).
    pub fn of_geometry(g: &VolumeGeometry) -> Self {
        let mut gpu_reasons = Vec::new();
        if has_shear(g) {
            gpu_reasons.push("shear");
        }
        Self {
            projection: true,
            mpr: true,
            gpu: gpu_reasons.is_empty(),
            gpu_reasons,
        }
    }

    /// Volume built: a calibration difference per slice disables the GPU, not the CPU.
    pub fn of_volume(v: &lean_volume::Volume) -> Self {
        let mut e = Self::of_geometry(v.geometry());
        let maps = v.slice_mappings();
        if let Some(first) = maps.first()
            && maps.iter().any(|m| {
                m.signed != first.signed
                    || m.slope.to_bits() != first.slope.to_bits()
                    || m.intercept.to_bits() != first.intercept.to_bits()
                    || m.padding != first.padding
            })
        {
            e.gpu_reasons.push("mixed_mapping");
            e.gpu = false;
        }
        e
    }
}

/// Limit for counting as no shift (mm/slice): the `step - normal * spacing` component.
const SHEAR_EPS_MM: f64 = 1e-6;

fn has_shear(g: &VolumeGeometry) -> bool {
    g.in_plane_shear_per_slice().length() > SHEAR_EPS_MM
}

/// Source and expected identity of a slice. `plane` is in input order (Builder index).
#[derive(Debug, Clone)]
pub struct SliceSource {
    pub path: Arc<Path>,
    /// Frame of the file (Enhanced objects); 0 for a classic image.
    pub frame: u32,
    pub revision: SourceRevision,
    pub expected: ExpectedIdentity,
    pub plane: ImagePlane,
    pub instance_number: Option<i64>,
}

/// Immutable plan computed before building the volume.
#[derive(Debug, Clone)]
pub struct Plan {
    pub key: SeriesRef,
    pub geometry: VolumeGeometry,
    /// Source slice indices in physical order (`slices` indices).
    pub order: Vec<usize>,
    pub slices: Vec<SliceSource>,
    pub warnings: Vec<Warning>,
    pub eligibility: Eligibility,
    pub rows: u32,
    pub columns: u32,
    pub bits_allocated: u16,
    pub signed: bool,
    /// MONOCHROME1: inverted for presentation; volume values stay raw (MPR derives the inversion
    /// from here).
    pub monochrome1: bool,
    /// Voxel data only: `rows*columns*slices*2`.
    pub volume_bytes: ByteCount,
}

impl Plan {
    pub fn slice_count(&self) -> usize {
        self.slices.len()
    }
    pub fn planes(&self) -> Vec<ImagePlane> {
        self.slices.iter().map(|s| s.plane).collect()
    }
}

pub(crate) fn resolve<'a>(index: &'a StudyIndex, key: &SeriesRef) -> Option<&'a StackCandidate> {
    if index.uid != key.index {
        return None;
    }
    let study = index.studies.iter().find(|s| s.key == key.study)?;
    let series = study.series.iter().find(|s| s.key == key.series)?;
    series.candidates.get(key.candidate)
}

/// Lists candidate keys (does not build a volume).
pub fn candidates(index: &StudyIndex) -> Vec<SeriesRef> {
    let mut out = Vec::new();
    for st in &index.studies {
        for se in &st.series {
            for i in 0..se.candidates.len() {
                out.push(SeriesRef {
                    index: index.uid,
                    study: st.key.clone(),
                    series: se.key.clone(),
                    candidate: i,
                });
            }
        }
    }
    out
}

pub(crate) fn from_geometry(e: GeometryError, planes: &[ImagePlane]) -> Rejection {
    match e {
        GeometryError::TooFewSlices { count } => Rejection::TooFewSlices { count },
        GeometryError::InvalidPlane { .. } => Rejection::MissingGeometry {
            missing: 1,
            total: planes.len(),
        },
        GeometryError::OrientationMismatch { index, .. } => Rejection::MixedOrientation { index },
        GeometryError::DimensionMismatch { index, .. } => Rejection::DimensionMismatch { index },
        GeometryError::PixelSpacingMismatch { index, .. } => {
            Rejection::PixelSpacingMismatch { index }
        }
        GeometryError::DuplicateSlice { first, second, .. } => {
            Rejection::DuplicatePosition { first, second }
        }
        GeometryError::IrregularSpacing {
            index,
            deviation_mm,
            ..
        } => diagnose_gaps(planes).unwrap_or(Rejection::IrregularSpacing {
            index,
            deviation_mm,
        }),
        GeometryError::DegenerateGeometry | GeometryError::SizeOverflow => Rejection::Degenerate,
    }
}

/// If the irregularity consists only of gaps that are whole multiples of the median spacing, it
/// counts as "missing slices". Normal-direction positions are used; the result is only a
/// classification, no slice is produced.
fn diagnose_gaps(planes: &[ImagePlane]) -> Option<Rejection> {
    let first = planes.first()?;
    let normal = first.normal();
    let mut pos: Vec<f64> = planes
        .iter()
        .map(|p| normal.dot(vec_of(p)))
        .collect::<Vec<_>>();
    if pos.iter().any(|v| !v.is_finite()) {
        return None;
    }
    pos.sort_by(|a, b| a.total_cmp(b));
    let mut gaps: Vec<f64> = pos.windows(2).map(|w| w[1] - w[0]).collect();
    if gaps.is_empty() {
        return None;
    }
    let mut sorted = gaps.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median = sorted[sorted.len() / 2];
    if median <= 0.0 {
        return None;
    }
    let tol = lean_geometry::volume::regular_stack_tolerance_mm(median);
    let mut missing = 0usize;
    let mut count = 0usize;
    for g in gaps.drain(..) {
        if (g - median).abs() <= tol {
            continue;
        }
        let k = (g / median).round();
        if k >= 2.0 && (g - k * median).abs() <= tol * k {
            missing += k as usize - 1;
            count += 1;
        } else {
            return None;
        }
    }
    (count > 0).then_some(Rejection::MissingSlices {
        missing,
        gaps: count,
    })
}

fn vec_of(p: &ImagePlane) -> Vec3 {
    p.origin().0
}

fn check_calibration(i: &InstanceRecord) -> bool {
    let c = &i.calibration;
    let slope_ok = c.raw_slope().is_none_or(|s| s.is_finite() && s != 0.0);
    let icpt_ok = c.raw_intercept().is_none_or(f64::is_finite);
    slope_ok && icpt_ok
}

/// Pre-checks before geometry analysis (role, echo, clip, color, catalog class, missing geometry,
/// count). The regular and experimental irregular path run in the same order.
pub(crate) fn precheck<'a>(
    index: &'a StudyIndex,
    key: &SeriesRef,
) -> Result<(&'a StackCandidate, Vec<ImagePlane>), Rejection> {
    let cand = resolve(index, key).ok_or(Rejection::NotFound)?;
    if matches!(
        cand.role,
        ImageRole::Localizer | ImageRole::Scanogram | ImageRole::Reference
    ) {
        return Err(Rejection::NonVolumetric(cand.role));
    }
    if let Some(why) = cand.group.as_ref().and_then(|g| g.refused) {
        return Err(Rejection::UncertainGroup(why));
    }
    match cand.echo {
        EchoConsistency::Consistent => {}
        EchoConsistency::Mixed => return Err(Rejection::MixedEcho),
        EchoConsistency::Incomplete => return Err(Rejection::IncompleteEcho),
    }
    // A classic multi-frame clip is a time series, not a spatial slice stack; no volume is built.
    // It is checked before the slice count: a single-file clip is rejected for its own reason, not
    // as "too few slices".
    if cand.signature.frames > 1 {
        return Err(Rejection::UnsupportedPixels(PIXELS_CLIP));
    }
    // A color image does not enter the volume. If there is a color stack in the same series, no
    // volume is built from the gray stack either: color slices are not silently dropped to produce
    // an incomplete volume.
    let color = |c: &StackCandidate| {
        c.signature.samples_per_pixel != 1
            || matches!(
                &*c.signature.photometric,
                "RGB"
                    | "YBR_FULL"
                    | "YBR_FULL_422"
                    | "YBR_PARTIAL_422"
                    | "YBR_PARTIAL_420"
                    | "YBR_ICT"
                    | "YBR_RCT"
            )
    };
    if color(cand) {
        return Err(Rejection::UnsupportedPixels(PIXELS_COLOR));
    }
    let series_has_color = index
        .studies
        .iter()
        .find(|s| s.key == key.study)
        .and_then(|st| st.series.iter().find(|s| s.key == key.series))
        .is_some_and(|se| se.candidates.iter().any(color));
    if series_has_color {
        return Err(Rejection::UnsupportedPixels(PIXELS_COLOR_SERIES));
    }
    let planes_present: Vec<Option<ImagePlane>> = cand.instances.iter().map(|i| i.plane).collect();
    let n = planes_present.len();
    match cand.class {
        StackClass::SingleImage => return Err(Rejection::TooFewSlices { count: n }),
        StackClass::DisplayableStack | StackClass::IncompleteGeometry => {
            return Err(Rejection::MissingGeometry {
                missing: planes_present.iter().filter(|p| p.is_none()).count(),
                total: n,
            });
        }
        StackClass::UnsupportedPixels => {
            return Err(Rejection::UnsupportedPixels(PIXELS_CODEC));
        }
        StackClass::IdentityConflict => return Err(Rejection::IdentityConflict),
        StackClass::MixedOrientation
        | StackClass::IrregularStack
        | StackClass::AmbiguousStack
        | StackClass::RegularVolumeCandidate => {}
    }
    let planes: Vec<ImagePlane> = match planes_present.iter().copied().collect::<Option<Vec<_>>>() {
        Some(p) => p,
        None => {
            return Err(Rejection::MissingGeometry {
                missing: planes_present.iter().filter(|p| p.is_none()).count(),
                total: n,
            });
        }
    };
    if n > MAX_SLICES {
        return Err(Rejection::TooManySlices { count: n });
    }
    Ok((cand, planes))
}

/// Eligibility analysis. `Ok` is returned only if catalog and geometry analysis agree.
pub fn assess(index: &StudyIndex, key: &SeriesRef) -> Result<Plan, Rejection> {
    let (cand, planes) = precheck(index, key)?;
    // Catalog class is only a hint; the definitive decision is in geometry analysis.
    let analysis = match lean_geometry::analyze_stack(&planes) {
        Ok(a) => a,
        Err(e) => return Err(from_geometry(e, &planes)),
    };
    if cand.class != StackClass::RegularVolumeCandidate {
        return Err(Rejection::Inconsistent(INCONSISTENT_CLASS));
    }
    match &cand.volume {
        Some(v) if v.geometry == analysis.geometry => {}
        _ => return Err(Rejection::Inconsistent(INCONSISTENT_GEOMETRY)),
    }
    let slices = source_checks(index, key, cand, &planes)?;
    let sig = &cand.signature;
    let mut warnings = common_warnings(cand);
    if has_shear(&analysis.geometry) {
        warnings.push(Warning::Shear);
    }
    if cand.role == ImageRole::Derived {
        warnings.push(Warning::Derived);
    }
    let bytes = analysis
        .geometry
        .voxel_count_checked()
        .and_then(|v| ByteCount::of_elements(v as u64, 2))
        .ok_or(Rejection::Degenerate)?;
    Ok(Plan {
        key: key.clone(),
        eligibility: Eligibility::of_geometry(&analysis.geometry),
        geometry: analysis.geometry,
        order: analysis.order,
        slices,
        warnings,
        rows: u32::from(sig.rows),
        columns: u32::from(sig.columns),
        bits_allocated: sig.bits_allocated,
        signed: sig.pixel_representation == 1,
        monochrome1: &*sig.photometric == "MONOCHROME1",
        volume_bytes: bytes,
    })
}

/// Common checks AFTER geometry analysis (duplicate, identity, pixel, UID, calibration, source) and
/// slice sources. The irregular path also runs in the same order, so a second rejection hidden
/// behind an early geometry rejection appears.
pub(crate) fn source_checks(
    index: &StudyIndex,
    key: &SeriesRef,
    cand: &StackCandidate,
    planes: &[ImagePlane],
) -> Result<Vec<SliceSource>, Rejection> {
    let n = planes.len();
    let unverified = cand
        .excluded_duplicates
        .iter()
        .filter(|d| !matches!(d.duplicate, DuplicateState::DuplicateSource { .. }))
        .count();
    if unverified > 0 {
        return Err(Rejection::UnverifiedDuplicates { count: unverified });
    }
    if cand.instances.iter().any(|i| {
        !matches!(
            i.duplicate,
            DuplicateState::Unique | DuplicateState::Original
        )
    }) {
        return Err(Rejection::IdentityConflict);
    }
    let sig = &cand.signature;
    if sig.samples_per_pixel != 1 {
        return Err(Rejection::UnsupportedPixels(PIXELS_SAMPLES));
    }
    if !matches!(&*sig.photometric, "MONOCHROME1" | "MONOCHROME2") {
        return Err(Rejection::UnsupportedPixels(PIXELS_PHOTOMETRIC));
    }
    if !matches!(sig.bits_allocated, 8 | 16) || sig.bits_stored == 0 {
        return Err(Rejection::UnsupportedPixels(PIXELS_BITS));
    }
    if !sig.decodable_pixels {
        return Err(Rejection::UnsupportedPixels(PIXELS_TRANSFER_SYNTAX));
    }
    // Lossy JPEG Baseline (`.50`) is shown experimentally in 2D; volume, MPR, MIP and 3D are
    // rejected in this phase for an explicit reason (no volume is built from lossy slices, and no
    // single frame is dropped).
    if sig.transfer_syntax == lean_dicom::TransferSyntax::JpegBaseline {
        return Err(Rejection::UnsupportedPixels(PIXELS_LOSSY_50));
    }
    // `.81` and `.91`: the same, also if the stream could be a lossless one.
    if sig.transfer_syntax.lossy() {
        return Err(Rejection::UnsupportedPixels(PIXELS_LOSSY));
    }
    if key.study.uid().is_none() {
        return Err(Rejection::MissingUid("study"));
    }
    if key.series.uid().is_none() {
        return Err(Rejection::MissingUid("series"));
    }
    if cand.instances.iter().any(|i| i.sop_uid.is_none()) {
        return Err(Rejection::MissingUid("sop"));
    }
    if let Some(i) = cand.instances.iter().position(|i| !check_calibration(i)) {
        return Err(Rejection::InvalidCalibration { index: i });
    }

    let mut slices = Vec::with_capacity(n);
    for (i, inst) in cand.instances.iter().enumerate() {
        let src = index
            .source(inst.source)
            .ok_or(Rejection::Inconsistent(INCONSISTENT_SOURCE))?;
        let plane = planes[i];
        let o = plane.origin();
        slices.push(SliceSource {
            path: Arc::from(src.path.as_path()),
            frame: inst.frame,
            revision: SourceRevision::new(src.file_size, src.modified),
            expected: ExpectedIdentity {
                study_instance_uid: key.study.uid().map(Into::into),
                series_instance_uid: key.series.uid().map(Into::into),
                sop_instance_uid: inst.sop_uid.clone(),
                rows: Some(sig.rows),
                columns: Some(sig.columns),
                image_position: Some([o.0.x, o.0.y, o.0.z]),
            },
            plane,
            instance_number: inst.instance_number,
        });
    }
    Ok(slices)
}

/// Warnings that do not depend on geometry.
pub(crate) fn common_warnings(cand: &StackCandidate) -> Vec<Warning> {
    let sig = &cand.signature;
    let mut warnings = Vec::new();
    let same_path = cand
        .excluded_duplicates
        .iter()
        .filter(|d| matches!(d.duplicate, DuplicateState::DuplicateSource { .. }))
        .count();
    if same_path > 0 {
        warnings.push(Warning::SamePathListedTwice(same_path));
    }
    if sig.frame_of_reference.as_deref().is_none_or(str::is_empty) {
        warnings.push(Warning::NoFrameOfReference);
    }
    if cand.distinct_acquisition_numbers > 1 {
        warnings.push(Warning::MultipleAcquisitionNumbers(
            cand.distinct_acquisition_numbers,
        ));
    }
    if cand
        .instances
        .iter()
        .any(|i| i.calibration.raw_slope().is_none() && i.calibration.raw_intercept().is_none())
    {
        warnings.push(Warning::NoRescale);
    }
    warnings
}
