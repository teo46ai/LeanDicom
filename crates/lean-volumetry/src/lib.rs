#![forbid(unsafe_code)]
//! Volumetry: segments drawn on a volume, the algorithms that propose and edit them, and the
//! numbers measured from them.
//!
//! * [`grid`]: where a voxel lies in the patient, and how much of the patient it is.
//! * [`mask`]: a segment is a set of voxels of the source grid, one bit each, in shared tiles.
//! * [`doc`]: segments with their names, protection and history. An undo step shares every tile
//!   that did not change, so it costs what changed and comes back bit for bit.
//! * [`image`]: calibrated values of a region; padding is `NaN`.
//! * [`brush`], [`grow`], [`seeds`], [`cut`], [`walk`]: proposals from marks and image values.
//! * [`edit`], [`distance`], [`contour`], [`interpolate`]: shapes, in millimeters.
//! * [`measure`], [`surface`]: numbers and the mesh for the preview and for export.
//!
//! Numbers always come from the mask in source resolution, never from the mesh.

pub mod brush;
pub mod contour;
pub mod cut;
pub mod dicomseg;
pub mod distance;
pub mod doc;
pub mod edit;
pub mod export;
pub mod grid;
pub mod grow;
pub mod image;
pub mod interpolate;
pub mod mask;
pub mod measure;
pub mod nifti;
pub mod phantom;
pub mod place;
pub mod project;
pub mod score;
pub mod seeds;
pub mod stroke;
pub mod surface;
pub mod walk;

/// Asked now and then by long computations; `true` ends them without a result.
pub type Cancel<'a> = &'a (dyn Fn() -> bool + Sync);

/// The computation was called off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cancelled;

/// Threads worth starting for `work` units, at least `grain` for each.
pub(crate) fn threads(work: usize, grain: usize) -> usize {
    let most = std::thread::available_parallelism().map_or(2, std::num::NonZero::get);
    (work / grain.max(1)).clamp(1, most.min(8))
}

/// Runs `f(first index, chunk)` on equal parts of `data`, whose items come in groups of `unit`.
pub(crate) fn parallel<T: Send>(
    data: &mut [T],
    unit: usize,
    grain: usize,
    f: impl Fn(usize, &mut [T]) + Sync,
) {
    let units = data.len() / unit.max(1);
    let n = threads(data.len(), grain).min(units.max(1));
    if n <= 1 {
        return f(0, data);
    }
    let each = units.div_ceil(n) * unit;
    std::thread::scope(|s| {
        for (i, part) in data.chunks_mut(each).enumerate() {
            let f = &f;
            s.spawn(move || f(i * each, part));
        }
    });
}
