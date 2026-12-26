//! Source-grid slabs on the CPU: the exact reference of `lean-gpu`'s slab shader. Bounds are inclusive voxel
//! indices along the projection axis; output rows of sagittal and coronal slabs run from high Z to low Z.
//! Padding and calibration are applied per slice; an all-padding ray is NaN.
use super::{Axis, Error, Mapping, Volume, projection::Mode};

/// Shape of a source-grid slab result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub width: u32,
    pub height: u32,
}
struct Geometry {
    w: u32,
    h: u32,
    col: usize,
    row: usize,
    stride: usize,
    n: u32,
    flip: bool,
    xy: usize,
}
fn geometry(v: &Volume, axis: Axis, first: u32, last: u32) -> Result<Geometry, Error> {
    let g = v.geometry();
    let (x, y, z) = (g.nx(), g.ny(), g.nz() as u32);
    let xy = (x as usize)
        .checked_mul(y as usize)
        .ok_or(Error::Overflow)?;
    xy.checked_mul(z as usize).ok_or(Error::Overflow)?;
    let (w, h, col, row, stride, n, flip) = match axis {
        Axis::Axial => (x, y, 1, x as usize, xy, z, false),
        Axis::Coronal => (x, z, 1, xy, x as usize, y, true),
        Axis::Sagittal => (y, z, x as usize, xy, 1, x, true),
    };
    if first > last || last >= n {
        return Err(Error::OutOfRange);
    }
    Ok(Geometry {
        w,
        h,
        col,
        row,
        stride,
        n: last - first + 1,
        flip,
        xy,
    })
}
impl Volume {
    /// Output size of a slab; also validates the bounds.
    pub fn slab_shape(&self, axis: Axis, first: u32, last: u32) -> Result<Shape, Error> {
        let g = geometry(self, axis, first, last)?;
        Ok(Shape {
            width: g.w,
            height: g.h,
        })
    }
    /// Reduces the slab into `out` (`width * height` values) with up to `threads` scoped workers. Rows are
    /// split in fixed chunks, so the result never depends on the thread count. `stop` is polled by every
    /// worker; any worker seeing it ends the call with `Cancelled`.
    #[allow(clippy::too_many_arguments)]
    pub fn slab_into(
        &self,
        axis: Axis,
        first: u32,
        last: u32,
        mode: Mode,
        out: &mut [f64],
        threads: usize,
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<(), Error> {
        let g = geometry(self, axis, first, last)?;
        if out.len() != g.w as usize * g.h as usize {
            return Err(Error::BadSlice);
        }
        if stop() {
            return Err(Error::Cancelled);
        }
        let base0 = first as usize * g.stride;
        let (codes, maps) = (self.biased_codes(), self.slice_mappings());
        let rows = |j0: usize, chunk: &mut [f64]| -> Result<(), Error> {
            for (dj, line) in chunk.chunks_mut(g.w as usize).enumerate() {
                if stop() {
                    return Err(Error::Cancelled);
                }
                let j = j0 + dj;
                let base = base0 + if g.flip { g.h as usize - 1 - j } else { j } * g.row;
                for (i, cell) in line.iter_mut().enumerate() {
                    let mut best = f64::NAN;
                    for k in 0..g.n as usize {
                        let idx = base + i * g.col + k * g.stride;
                        if let Some(val) = value(codes[idx], maps[idx / g.xy]) {
                            best = match mode {
                                Mode::Mip => best.max(val),
                                Mode::MinIp => best.min(val),
                            }
                        }
                    }
                    *cell = best;
                }
            }
            Ok(())
        };
        let per = (g.h as usize).div_ceil(threads.clamp(1, 16)).max(1);
        if threads <= 1 || (g.h as usize) <= per {
            return rows(0, out);
        }
        let mut failure: Result<(), Error> = Ok(());
        std::thread::scope(|scope| {
            let handles: Vec<_> = out
                .chunks_mut(per * g.w as usize)
                .enumerate()
                .map(|(c, chunk)| {
                    let rows = &rows;
                    scope.spawn(move || rows(c * per, chunk))
                })
                .collect();
            for h in handles {
                match h.join() {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        if failure.is_ok() {
                            failure = Err(e);
                        }
                    }
                    Err(_) => {
                        if failure.is_ok() {
                            failure = Err(Error::Incomplete);
                        }
                    }
                }
            }
        });
        failure
    }
}
fn value(code: u16, m: Mapping) -> Option<f64> {
    let raw = i32::from(code) - if m.signed { 32768 } else { 0 };
    if m.padding.is_some_and(|(lo, hi)| (lo..=hi).contains(&raw)) {
        None
    } else {
        Some(f64::from(raw) * m.slope + m.intercept)
    }
}
