//! //! LUT combined with calibration: `LUT[stored - stored_lo] =
//! quantize(presentation(voi(calibration(stored))))`. The table is BitsStored wide (8 bit → 256, 12
//! bit → 4096, 16 bit → 65536); signed values do not produce negative indexes thanks to the
//! `stored_lo` offset.

use std::sync::Arc;

use lean_pixel::{Curve, voi_unit};
use lean_resources::{ResourceClass, ResourceManager, ResourcePriority, TrackedBuffer};

use crate::output::{OutputFormat, level16_to_8, quantize16};
use crate::pipeline::RenderPlan;
use crate::{RenderError, padding};

/// /// Transform identity. Slice-independent (no row/column, no path): frames with the same
/// conditions share it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LutKey {
    bits_stored: u8,
    signed: bool,
    /// (slope, intercept) canonical bits; `None`: without calibration.
    calibration: Option<(u64, u64)>,
    curve: u8,
    center: u64,
    width: u64,
    /// /// DICOM polarity XOR user (single boolean).
    invert: bool,
    output: u8,
    padding_policy: u8,
    padding: Option<(i32, i32)>,
}

/// /// -0.0 and 0.0 are the same key. NaN never appears in a valid plan (verified).
fn canon(f: f64) -> u64 {
    if f == 0.0 { 0 } else { f.to_bits() }
}

impl LutKey {
    pub fn of(plan: &RenderPlan) -> Self {
        Self {
            bits_stored: plan.bits_stored,
            signed: plan.signed,
            calibration: match plan.calibration {
                crate::CalibrationPlan::Uncalibrated => None,
                crate::CalibrationPlan::Rescale { slope, intercept } => {
                    Some((canon(slope), canon(intercept)))
                }
            },
            curve: match plan.window.curve {
                Curve::Linear => 0,
                Curve::LinearExact => 1,
                Curve::Sigmoid => 2,
            },
            center: canon(plan.window.center),
            width: canon(plan.window.width),
            invert: plan.invert,
            output: plan.output.code(),
            padding_policy: plan.padding_policy as u8,
            padding: plan.padding.map(|p| (p.low(), p.high())),
        }
    }
}

#[derive(Debug)]
pub(crate) enum LutTable {
    Gray8(TrackedBuffer<u8>),
    Gray16(TrackedBuffer<u16>),
}

/// The key and the table are built together only by `CpuRenderer::build_lut`; both are read-only.
///
/// ```
/// fn read(l: &lean_render::Lut) -> usize {
///     let _ = l.key();
///     l.gray8().map_or(0, <[u8]>::len) + l.gray16().map_or(0, <[u16]>::len)
/// }
/// ```
/// ```compile_fail,E0616
/// fn attach(a: &mut lean_render::Lut, b: &lean_render::Lut) {
///     a.key = b.key().clone();
/// }
/// ```
#[derive(Debug)]
pub struct Lut {
    pub(crate) key: LutKey,
    pub(crate) table: LutTable,
}

impl Lut {
    pub fn key(&self) -> &LutKey {
        &self.key
    }
    pub fn gray8(&self) -> Option<&[u8]> {
        match &self.table {
            LutTable::Gray8(b) => Some(b.as_slice()),
            LutTable::Gray16(_) => None,
        }
    }
    pub fn gray16(&self) -> Option<&[u16]> {
        match &self.table {
            LutTable::Gray16(b) => Some(b.as_slice()),
            LutTable::Gray8(_) => None,
        }
    }
    pub fn len(&self) -> usize {
        match &self.table {
            LutTable::Gray8(b) => b.len(),
            LutTable::Gray16(b) => b.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn bytes(&self) -> u64 {
        match &self.table {
            LutTable::Gray8(b) => b.reserved_bytes().as_bytes(),
            LutTable::Gray16(b) => b.reserved_bytes().as_bytes(),
        }
    }
}

/// /// Final 16-bit level for a single stored value. The SCALAR REFERENCE runs the stages
/// EXPLICITLY and separately: padding → calibration → VOI → presentation (inverse) → quantization.
#[inline]
pub(crate) fn level16(plan: &RenderPlan, stored: i32) -> u16 {
    if plan.padding_policy != crate::PaddingPolicy::WindowAsPixel
        && padding::is_padding(&plan.padding, stored)
    {
        return match plan.padding_policy {
            crate::PaddingPolicy::BackgroundWhite => u16::MAX,
            _ => 0,
        };
    }
    if plan.identity_16 {
        // /// Exact integer mapping (see `pipeline::is_full_range_identity`).
        let code = (stored - plan.stored_lo) as u16;
        return if plan.invert { u16::MAX - code } else { code };
    }
    let modality = plan.calibration.modality(stored);
    let voi = voi_unit(
        plan.window.curve,
        modality,
        plan.window.center,
        plan.window.width,
    );
    let shown = if plan.invert { 1.0 - voi } else { voi };
    quantize16(shown)
}

#[inline]
pub(crate) fn level(plan: &RenderPlan, stored: i32) -> LevelOut {
    let l = level16(plan, stored);
    match plan.output {
        OutputFormat::Gray16 => LevelOut::G16(l),
        OutputFormat::Gray8 => LevelOut::G8(level16_to_8(l)),
    }
}

#[derive(Clone, Copy)]
pub(crate) enum LevelOut {
    G8(u8),
    G16(u16),
}

pub fn table_len(plan: &RenderPlan) -> usize {
    1usize << plan.bits_stored
}

pub fn build_lut(
    plan: &RenderPlan,
    manager: &Arc<ResourceManager>,
    priority: ResourcePriority,
    cancel: &crate::RenderCancellation,
) -> Result<Lut, RenderError> {
    let n = table_len(plan);
    let class = ResourceClass::WindowLut;
    let table = match plan.output {
        OutputFormat::Gray8 => {
            let mut b = TrackedBuffer::new_filled(manager, class, priority, n, 0u8)?;
            fill(plan, cancel, b.as_mut_slice(), level16_to_8)?;
            LutTable::Gray8(b)
        }
        OutputFormat::Gray16 => {
            let mut b = TrackedBuffer::new_filled(manager, class, priority, n, 0u16)?;
            fill(plan, cancel, b.as_mut_slice(), |l| l)?;
            LutTable::Gray16(b)
        }
    };
    Ok(Lut {
        key: LutKey::of(plan),
        table,
    })
}

fn fill<T>(
    plan: &RenderPlan,
    cancel: &crate::RenderCancellation,
    out: &mut [T],
    conv: impl Fn(u16) -> T,
) -> Result<(), RenderError> {
    for (i, slot) in out.iter_mut().enumerate() {
        if i % 4096 == 0 && cancel.is_cancelled() {
            return Err(RenderError::Cancelled);
        }
        *slot = conv(level16(plan, plan.stored_lo + i as i32));
    }
    Ok(())
}
