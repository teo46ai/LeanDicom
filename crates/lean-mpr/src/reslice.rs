//! Parallel reslice. Bit-for-bit identical to the arithmetic `Volume::reslice`: the row start and
//! column step are computed with the same formula, and sampling uses the same `sample_voxel`; the
//! result is bit-equal (tested). Only the rows are split among threads. Values are calibrated
//! (slope/intercept applied) and BEFORE windowing; NaN = no data (padding or outside the volume).

use std::sync::{Arc, Mutex};

use lean_geometry::{PixelPoint, VoxelCoord};
use lean_resources::{
    BufferError, ResourceClass, ResourceManager, ResourcePriority, TrackedBuffer,
};
use lean_volume::{Filter, IrregularVolume, Volume};

use crate::plane::Sampling;
use crate::source::Source;

#[derive(Debug, Clone, PartialEq)]
pub enum ResliceError {
    Cancelled,
    InvalidPlane,
    Memory(String),
}

impl From<BufferError> for ResliceError {
    fn from(e: BufferError) -> Self {
        Self::Memory(format!("{e:?}"))
    }
}

/// Sampled plane: values in row-major order, `width × height`.
pub struct Sampled {
    pub plane: Sampling,
    pub values: TrackedBuffer<f64>,
    pub linear: bool,
}

const CHUNK_ROWS: usize = 4;

pub fn reslice(
    volume: &Volume,
    manager: &Arc<ResourceManager>,
    plane: Sampling,
    linear: bool,
    workers: usize,
    cancel: &(dyn Fn() -> bool + Sync),
) -> Result<Sampled, ResliceError> {
    if cancel() {
        return Err(ResliceError::Cancelled);
    }
    let image = plane.to_image_plane().ok_or(ResliceError::InvalidPlane)?;
    let g = volume.geometry();
    let w = plane.width as usize;
    let n = w
        .checked_mul(plane.height as usize)
        .ok_or(ResliceError::InvalidPlane)?;
    let mut values = TrackedBuffer::new_filled(
        manager,
        ResourceClass::ProjectionScratch,
        ResourcePriority::Interactive,
        n,
        f64::NAN,
    )?;
    let filter = if linear {
        Filter::Trilinear
    } else {
        Filter::Nearest
    };
    // The voxel-space equivalent of one column step (the difference of two large coordinates is not
    // taken).
    let d = image.x_direction() * image.spacing().column;
    let dk = d.dot(g.normal()) / g.normal_spacing();
    let local = d - g.step() * dk;
    let di = local.dot(g.x_direction()) / g.column_spacing();
    let dj = local.dot(g.y_direction()) / g.row_spacing();
    if !VoxelCoord::new(di, dj, dk).is_finite() {
        return Err(ResliceError::InvalidPlane);
    }
    let failure: Mutex<Option<ResliceError>> = Mutex::new(None);
    let fail = |e: ResliceError| {
        let mut slot = failure.lock().unwrap_or_else(|p| p.into_inner());
        slot.get_or_insert(e);
    };
    let row_job = |r: usize, row: &mut [f64]| -> Result<(), ResliceError> {
        let start = g
            .patient_to_voxel(image.pixel_to_patient(PixelPoint::new(0.0, r as f64)))
            .ok_or(ResliceError::InvalidPlane)?;
        for (col, dst) in row.iter_mut().enumerate() {
            if col % 1024 == 0 && cancel() {
                return Err(ResliceError::Cancelled);
            }
            let t = col as f64;
            let v = VoxelCoord::new(start.i + t * di, start.j + t * dj, start.k + t * dk);
            if !v.is_finite() {
                return Err(ResliceError::InvalidPlane);
            }
            *dst = volume.sample_voxel(v, filter).unwrap_or(f64::NAN);
        }
        Ok(())
    };
    let workers = workers.clamp(1, 32);
    if workers == 1 || n < 16_384 {
        for (r, row) in values.as_mut_slice().chunks_mut(w).enumerate() {
            row_job(r, row)?;
        }
    } else {
        let queue = Mutex::new(values.as_mut_slice().chunks_mut(w * CHUNK_ROWS).enumerate());
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    loop {
                        let item = queue.lock().unwrap_or_else(|p| p.into_inner()).next();
                        let Some((chunk, rows)) = item else { return };
                        if failure.lock().unwrap_or_else(|p| p.into_inner()).is_some() {
                            return;
                        }
                        for (k, row) in rows.chunks_mut(w).enumerate() {
                            if let Err(e) = row_job(chunk * CHUNK_ROWS + k, row) {
                                fail(e);
                                return;
                            }
                        }
                    }
                });
            }
        });
        if let Some(e) = failure.into_inner().unwrap_or_else(|p| p.into_inner()) {
            return Err(e);
        }
    }
    if cancel() {
        return Err(ResliceError::Cancelled);
    }
    Ok(Sampled {
        plane,
        values,
        linear,
    })
}

/// Sampling by source: [`reslice`] on a regular volume (the unchanged fast path),
/// [`reslice_irregular`] on an irregular source (experimental).
pub fn reslice_source(
    source: &Source,
    manager: &Arc<ResourceManager>,
    plane: Sampling,
    linear: bool,
    workers: usize,
    cancel: &(dyn Fn() -> bool + Sync),
) -> Result<Sampled, ResliceError> {
    match source {
        Source::Regular(v) => reslice(v, manager, plane, linear, workers, cancel),
        Source::Irregular(v) => reslice_irregular(v, manager, plane, linear, workers, cancel),
    }
}

/// Experimental: direct sampling from a variable-spacing source. Each pixel center is converted to
/// patient coordinates and sampled with [`IrregularVolume::sample`] (the neighboring source slices
/// are found by binary search; an incremental voxel step is not used, because the slice axis is not
/// linear). Values are calibrated and before windowing; NaN = no data.
pub fn reslice_irregular(
    volume: &IrregularVolume,
    manager: &Arc<ResourceManager>,
    plane: Sampling,
    linear: bool,
    workers: usize,
    cancel: &(dyn Fn() -> bool + Sync),
) -> Result<Sampled, ResliceError> {
    if cancel() {
        return Err(ResliceError::Cancelled);
    }
    let image = plane.to_image_plane().ok_or(ResliceError::InvalidPlane)?;
    let w = plane.width as usize;
    let n = w
        .checked_mul(plane.height as usize)
        .ok_or(ResliceError::InvalidPlane)?;
    let mut values = TrackedBuffer::new_filled(
        manager,
        ResourceClass::ProjectionScratch,
        ResourcePriority::Interactive,
        n,
        f64::NAN,
    )?;
    let filter = if linear {
        Filter::Trilinear
    } else {
        Filter::Nearest
    };
    let failure: Mutex<Option<ResliceError>> = Mutex::new(None);
    let row_job = |r: usize, row: &mut [f64]| -> Result<(), ResliceError> {
        for (col, dst) in row.iter_mut().enumerate() {
            if col % 1024 == 0 && cancel() {
                return Err(ResliceError::Cancelled);
            }
            let p = image.pixel_to_patient(PixelPoint::new(col as f64, r as f64));
            if !p.is_finite() {
                return Err(ResliceError::InvalidPlane);
            }
            *dst = volume.sample(p, filter).unwrap_or(f64::NAN);
        }
        Ok(())
    };
    let workers = workers.clamp(1, 32);
    if workers == 1 || n < 16_384 {
        for (r, row) in values.as_mut_slice().chunks_mut(w).enumerate() {
            row_job(r, row)?;
        }
    } else {
        let queue = Mutex::new(values.as_mut_slice().chunks_mut(w * CHUNK_ROWS).enumerate());
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    loop {
                        let item = queue.lock().unwrap_or_else(|p| p.into_inner()).next();
                        let Some((chunk, rows)) = item else { return };
                        if failure.lock().unwrap_or_else(|p| p.into_inner()).is_some() {
                            return;
                        }
                        for (k, row) in rows.chunks_mut(w).enumerate() {
                            if let Err(e) = row_job(chunk * CHUNK_ROWS + k, row) {
                                failure
                                    .lock()
                                    .unwrap_or_else(|p| p.into_inner())
                                    .get_or_insert(e);
                                return;
                            }
                        }
                    }
                });
            }
        });
        if let Some(e) = failure.into_inner().unwrap_or_else(|p| p.into_inner()) {
            return Err(e);
        }
    }
    if cancel() {
        return Err(ResliceError::Cancelled);
    }
    Ok(Sampled {
        plane,
        values,
        linear,
    })
}
