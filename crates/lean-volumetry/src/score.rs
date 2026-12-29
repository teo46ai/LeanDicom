//! How far a segmentation is from a reference.

use crate::grid::Grid;
use crate::mask::Mask;
use crate::{Cancel, Cancelled, distance, measure};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Score {
    pub dice: f64,
    pub iou: f64,
    /// Largest and 95 % surface distance, and the mean of both directions, millimeters.
    pub hausdorff: f64,
    pub hd95: f64,
    pub assd: f64,
    pub volume_error_ml: f64,
    /// Volume error in percent of the reference.
    pub volume_error: f64,
    pub false_positive_ml: f64,
    pub false_negative_ml: f64,
    pub centroid_mm: f64,
}

/// `None` when one of the two is empty.
pub fn score(
    found: &Mask,
    truth: &Mask,
    g: &Grid,
    cancel: Cancel<'_>,
) -> Result<Option<Score>, Cancelled> {
    if found.is_empty() || truth.is_empty() {
        return Ok(None);
    }
    let both = measure::volume_mm3(&found.and(truth), g);
    let (a, b) = (measure::volume_mm3(found, g), measure::volume_mm3(truth, g));
    let block = found
        .bounds()
        .union(&truth.bounds())
        .grown([1; 3], found.n());
    let border = |m: &Mask| -> Vec<u8> {
        let v = m.read(block);
        (0..v.len())
            .map(|i| {
                let mut edge = false;
                if v[i] != 0 {
                    crate::edit::faces(block, block.place(i), None, |j| edge |= v[j] == 0);
                }
                u8::from(edge)
            })
            .collect()
    };
    let (x, y) = (border(found), border(truth));
    let dx = distance::squared(&x, block, g, None, cancel)?;
    let dy = distance::squared(&y, block, g, None, cancel)?;
    let gather = |on: &[u8], d: &[f32]| -> Vec<f64> {
        let mut out: Vec<f64> = on
            .iter()
            .zip(d)
            .filter(|(o, d)| **o != 0 && d.is_finite())
            .map(|(_, d)| f64::from(*d).sqrt())
            .collect();
        out.sort_unstable_by(f64::total_cmp);
        out
    };
    let (p, q) = (gather(&x, &dy), gather(&y, &dx));
    let last = |v: &[f64], part: f64| {
        v.get(((v.len().max(1) - 1) as f64 * part).round() as usize)
            .copied()
            .unwrap_or(0.0)
    };
    let middle = |m: &Mask| -> Result<lean_geometry::Vec3, Cancelled> {
        Ok(measure::shape(m, g, cancel)?.map_or(g.origin(), |s| s.center))
    };
    Ok(Some(Score {
        dice: 2.0 * both / (a + b),
        iou: both / (a + b - both),
        hausdorff: last(&p, 1.0).max(last(&q, 1.0)),
        hd95: last(&p, 0.95).max(last(&q, 0.95)),
        assd: (p.iter().sum::<f64>() + q.iter().sum::<f64>()) / (p.len() + q.len()).max(1) as f64,
        volume_error_ml: (a - b) / 1000.0,
        volume_error: (a - b) / b * 100.0,
        false_positive_ml: (a - both) / 1000.0,
        false_negative_ml: (b - both) / 1000.0,
        centroid_mm: middle(found)?.distance(middle(truth)?),
    }))
}
