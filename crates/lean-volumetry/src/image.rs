//! Calibrated values of a region of the volume.

use lean_volume::{Mapping, Volume};

use crate::grid::Block;

/// Stored values with the calibration of every slice.
#[derive(Clone, Copy)]
pub struct Image<'a> {
    n: [usize; 3],
    codes: &'a [u16],
    maps: &'a [Mapping],
}

impl<'a> From<&'a Volume> for Image<'a> {
    fn from(v: &'a Volume) -> Self {
        let g = v.geometry();
        Self {
            n: [g.nx() as usize, g.ny() as usize, g.nz()],
            codes: v.biased_codes(),
            maps: v.slice_mappings(),
        }
    }
}

impl<'a> Image<'a> {
    /// `codes` are stored values, shifted by 32768 when the mapping says signed.
    pub fn new(n: [usize; 3], codes: &'a [u16], maps: &'a [Mapping]) -> Self {
        assert!(codes.len() == n[0] * n[1] * n[2] && maps.len() == n[2]);
        Self { n, codes, maps }
    }

    pub fn n(&self) -> [usize; 3] {
        self.n
    }

    pub fn row(&self, y: usize, z: usize) -> &'a [u16] {
        let at = (z * self.n[1] + y) * self.n[0];
        &self.codes[at..at + self.n[0]]
    }

    pub fn calibration(&self, z: usize) -> Calibration {
        Calibration::from(&self.maps[z])
    }

    /// `NaN` for padding.
    pub fn value(&self, p: [usize; 3]) -> f32 {
        self.calibration(p[2]).value(self.row(p[1], p[2])[p[0]])
    }

    pub fn read(&self, b: Block) -> Vec<f32> {
        let mut out = vec![0.0; b.len()];
        if b.is_empty() {
            return out;
        }
        crate::parallel(&mut out, b.n[0], 1 << 18, |first, part| {
            let from = first / b.n[0];
            for (r, dst) in part.chunks_exact_mut(b.n[0]).enumerate() {
                let r = from + r;
                let (y, z) = (b.lo[1] + r % b.n[1], b.lo[2] + r / b.n[1]);
                let c = self.calibration(z);
                let src = &self.row(y, z)[b.lo[0]..b.lo[0] + b.n[0]];
                for (d, &s) in dst.iter_mut().zip(src) {
                    *d = c.value(s);
                }
            }
        });
        out
    }

    /// The values of a slice across an axis, in the order of [`crate::contour::slice`].
    pub fn slice(&self, axis: usize, at: usize) -> Vec<f32> {
        if axis != 0 {
            return self.read(crate::contour::slice(self.n, axis, at));
        }
        let ny = self.n[1];
        let mut out = vec![0.0; ny * self.n[2]];
        crate::parallel(&mut out, ny, 1 << 14, |first, part| {
            for (r, dst) in part.chunks_exact_mut(ny).enumerate() {
                let z = first / ny + r;
                let c = self.calibration(z);
                for (y, d) in dst.iter_mut().enumerate() {
                    *d = c.value(self.row(y, z)[at]);
                }
            }
        });
        out
    }

    /// The smallest and the largest value, and the values below which the given parts of up to
    /// about a million evenly spread voxels lie.
    pub fn range(&self, parts: &[f64]) -> Option<(f32, f32, Vec<f32>)> {
        let total = self.codes.len();
        let each = (total >> 20).max(1);
        // A step that does not fall into the same columns of every row.
        let each = each + usize::from(each > 1 && self.n[0].is_multiple_of(each));
        let slice = self.n[0] * self.n[1];
        let mut v: Vec<f32> = (0..total)
            .step_by(each)
            .map(|i| self.calibration(i / slice).value(self.codes[i]))
            .filter(|v| v.is_finite())
            .collect();
        if v.is_empty() {
            return None;
        }
        v.sort_unstable_by(f32::total_cmp);
        let at = |p: f64| v[((v.len() - 1) as f64 * p.clamp(0.0, 1.0)).round() as usize];
        Some((v[0], v[v.len() - 1], parts.iter().map(|&p| at(p)).collect()))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Calibration {
    slope: f64,
    intercept: f64,
    /// Codes of the padding range; empty when `first > last`.
    first: u16,
    last: u16,
}

impl From<&Mapping> for Calibration {
    fn from(m: &Mapping) -> Self {
        let shift = if m.signed { 32768 } else { 0 };
        let (first, last) = m.padding.map_or((1, 0), |(a, b)| {
            (
                (a + shift).clamp(0, 65535) as u16,
                (b + shift).clamp(0, 65535) as u16,
            )
        });
        Self {
            slope: m.slope,
            intercept: m.intercept - m.slope * f64::from(shift),
            first,
            last,
        }
    }
}

impl Calibration {
    #[inline]
    pub fn is_padding(&self, code: u16) -> bool {
        self.first <= code && code <= self.last
    }

    #[inline]
    pub fn exact(&self, code: u16) -> f64 {
        f64::from(code) * self.slope + self.intercept
    }

    #[inline]
    pub fn value(&self, code: u16) -> f32 {
        if self.is_padding(code) {
            f32::NAN
        } else {
            self.exact(code) as f32
        }
    }
}
