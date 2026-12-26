//! W/L: calibrated f64 values → Gray8. Windowing is applied AFTER the reslice; no resampling is
//! needed.
//! DICOM C.11.2 LINEAR (including the w=1 threshold) via `lean_pixel::voi_unit`; no data (NaN) is
//! always black, and inversion does not turn black into white (C++ `window()`).

use std::sync::Mutex;

use lean_pixel::{Curve, voi_unit};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Voi {
    pub center: f64,
    pub width: f64,
    /// Result of the user's inversion or of the MONOCHROME1 inversion (one flag in total).
    pub invert: bool,
}

impl Voi {
    pub fn sanitized(self) -> Self {
        Self {
            center: if self.center.is_finite() {
                self.center
            } else {
                0.0
            },
            width: if self.width.is_finite() {
                self.width.max(1.0)
            } else {
                1.0
            },
            invert: self.invert,
        }
    }
}

/// Gray8 for a single value.
#[inline]
pub fn gray8(value: f64, voi: Voi) -> u8 {
    if !value.is_finite() {
        return 0;
    }
    let y = voi_unit(Curve::Linear, value, voi.center, voi.width);
    let y = if voi.invert { 1.0 - y } else { y };
    (y * 255.0).round() as u8
}

pub fn to_gray8(values: &[f64], voi: Voi, out: &mut [u8], workers: usize) {
    debug_assert_eq!(values.len(), out.len());
    let voi = voi.sanitized();
    let workers = workers.clamp(1, 32);
    if workers == 1 || values.len() < 65_536 {
        for (o, v) in out.iter_mut().zip(values) {
            *o = gray8(*v, voi);
        }
        return;
    }
    let chunk = values.len().div_ceil(workers * 4).max(4096);
    let queue = Mutex::new(out.chunks_mut(chunk).zip(values.chunks(chunk)));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let item = queue.lock().unwrap_or_else(|p| p.into_inner()).next();
                    let Some((o, v)) = item else { return };
                    for (o, v) in o.iter_mut().zip(v) {
                        *o = gray8(*v, voi);
                    }
                }
            });
        }
    });
}
