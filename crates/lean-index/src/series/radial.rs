//! Upright 2D planes rotating around a common center. C++ `RadialSeries::compatibleFan` is the
//! behavior reference. There is NO resampling, interpolation or volume; only order. No "MRCP" claim
//! is made from the geometry; the class name is the generic `RadialFan`.

use lean_geometry::{ImagePlane, Vec3};

use crate::model::StackClass;

use super::Ctx;
use super::model::*;

const MIN_PLANES: usize = 3;
const MAX_PLANES: usize = 4096;
/// Upright orientation: |n.z| ≤ this value, and one of the plane axes ≥ UPRIGHT_AXIS_Z (C++).
const MAX_NORMAL_Z: f64 = 0.45;
const UPRIGHT_AXIS_Z: f64 = 0.85;
const SAME_PLANE_COS: f64 = 0.9998;
/// Minimum angular coverage (radians, ≈7°).
const MIN_COVERAGE_RAD: f64 = 0.12;
/// Angle gaps treated as equal (≈0.006°): the start of the ordering must not depend on
/// floating-point noise.
const TIE_RAD: f64 = 1e-4;

pub(super) fn run(cx: &mut Ctx<'_>) {
    let todo: Vec<usize> = cx
        .cands
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            c.all_planes
                && !c.technical
                && matches!(
                    c.rec.class,
                    StackClass::MixedOrientation | StackClass::IrregularStack
                )
                && (MIN_PLANES..=MAX_PLANES).contains(&c.len())
                && c.plane(0).is_some_and(upright)
        })
        .map(|(i, _)| i)
        .collect();
    for i in todo {
        if cx.check_cancel() {
            return;
        }
        let c = &cx.cands[i];
        cx.comparisons += c.len() as u64;
        match fan(c) {
            Ok((order, angles)) => {
                let members = vec![Member {
                    ordinal: 1,
                    key: MemberKey::None,
                    candidate: c.id,
                    subset: Some(order.clone()),
                    volume_eligible: false,
                }];
                let group = PresentationGroup {
                    id: GroupId(0),
                    kind: GroupKind::RadialFan,
                    level: EvidenceLevel::Inferred,
                    evidence: vec![
                        Evidence::SameSeriesUid,
                        Evidence::CommonRadialCenter,
                        Evidence::AngularCoverage,
                    ],
                    eligibility: Eligibility::NotPhysicalVolume(VolumeBlock::RadialFan),
                    members,
                    sequence: order
                        .iter()
                        .map(|&j| InstanceRef {
                            candidate: c.id,
                            index: j,
                        })
                        .collect(),
                    grid: None,
                    volume: None,
                    angles_deg: angles,
                };
                cx.push_group(group);
            }
            Err(reason) => {
                let id = c.id;
                cx.warnings.push(AnalysisWarning::RadialRejected {
                    candidate: id,
                    reason,
                });
            }
        }
    }
}

fn upright(p: &ImagePlane) -> bool {
    p.normal().z.abs() <= MAX_NORMAL_Z
        && p.x_direction().z.abs().max(p.y_direction().z.abs()) >= UPRIGHT_AXIS_Z
}

type Fan = (Vec<u32>, Vec<f64>);

fn fan(c: &super::arena::Cand<'_>) -> Result<Fan, RadialReject> {
    let n = c.len();
    let r = c.plane(0).ok_or(RadialReject::TooFewOrTooMany)?;
    let fov =
        (f64::from(r.columns()) * r.spacing().column).min(f64::from(r.rows()) * r.spacing().row);
    let (c_tol, h_tol) = (18.0_f64.max(fov * 0.20), 12.0_f64.max(fov * 0.075));
    let mut sum = Vec3::new(0.0, 0.0, 0.0);
    let mut centers = Vec::with_capacity(n);
    for i in 0..n {
        let p = c.plane(i).ok_or(RadialReject::TooFewOrTooMany)?;
        let (sr, sc) = (p.spacing().row, p.spacing().column);
        if p.rows() != r.rows()
            || p.columns() != r.columns()
            || (sr - r.spacing().row).abs() > 0.002_f64.max(r.spacing().row * 0.01)
            || (sc - r.spacing().column).abs() > 0.002_f64.max(r.spacing().column * 0.01)
        {
            return Err(RadialReject::DimensionOrSpacing);
        }
        if !upright(p) {
            return Err(RadialReject::NotUpright);
        }
        let ctr = p.center().0;
        sum += ctr;
        centers.push(ctr);
    }
    // Reference: the centroid of all centers (independent of input order).
    let mean = sum * (1.0 / n as f64);
    if centers
        .iter()
        .any(|c| (*c - mean).length() > c_tol || (c.z - mean.z).abs() > h_tol)
    {
        return Err(RadialReject::CenterTooFar);
    }
    // Plane angle: the horizontal projection of the normal. A reversed normal gives the same plane,
    // so [0, π).
    let mut ang: Vec<(f64, u32)> = (0..n)
        .map(|i| {
            let nrm = c
                .plane(i)
                .map(ImagePlane::normal)
                .unwrap_or(Vec3::new(1.0, 0.0, 0.0));
            let mut t = nrm.y.atan2(nrm.x);
            if t < 0.0 {
                t += std::f64::consts::PI;
            }
            if t >= std::f64::consts::PI {
                t -= std::f64::consts::PI;
            }
            (t, i as u32)
        })
        .collect();
    ang.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    // Repetition of the same plane (adjacent angle pairs, cyclic).
    for k in 0..n {
        let (a, b) = (ang[k].1 as usize, ang[(k + 1) % n].1 as usize);
        let d = c
            .plane(a)
            .zip(c.plane(b))
            .map_or(1.0, |(p, q)| p.normal().dot(q.normal()).abs());
        if d > SAME_PLANE_COS {
            return Err(RadialReject::RepeatedPlane);
        }
    }
    // Largest cyclic gap: the order starts after this gap; coverage = π − gap.
    let (mut gap, mut start) = (0.0_f64, 0usize);
    // On a tied gap, the wrap-around gap (last→first) is preferred: the order starts at the
    // smallest angle.
    for k in (0..n).rev() {
        let next = if k + 1 < n {
            ang[k + 1].0
        } else {
            ang[0].0 + std::f64::consts::PI
        };
        let d = next - ang[k].0;
        if d > gap + TIE_RAD {
            gap = d;
            start = (k + 1) % n;
        }
    }
    if std::f64::consts::PI - gap < MIN_COVERAGE_RAD {
        return Err(RadialReject::InsufficientCoverage);
    }
    let order: Vec<u32> = (0..n).map(|k| ang[(start + k) % n].1).collect();
    let angles = (0..n)
        .map(|k| ang[(start + k) % n].0.to_degrees())
        .collect();
    Ok((order, angles))
}
