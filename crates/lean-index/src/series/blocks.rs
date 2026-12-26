//! Short axial blocks at different angles within the same series (disk blocks). C++
//! `sameUidDiskOrder` is the behavior reference. Blocks are presentation groups; never a single
//! volume. Sorting is done with `lean_geometry::center_height` (image center), not with IPP.z
//! alone. No anatomical names (L1-L2 etc.) are generated; blocks are only numbered.

use lean_geometry::{AXIAL_NORMAL_Z_THRESHOLD, ImagePlane, analyze_stack, center_height};

use crate::model::StackClass;

use super::Ctx;
use super::arena::Cand;
use super::model::*;

/// For presentation (C++ constants); NOT used in the physical volume decision.
const MIN_COS_TO_REFERENCE: f64 = 0.65;
const SAME_ORIENTATION_COS: f64 = 0.9985;
const MIN_LOCATION_GAP_MM: f64 = 0.2;
const MAX_SLICE_INTERVAL_MM: f64 = 16.0;
const SPACING_ABS_TOL: f64 = 1e-3;
const MAX_TOTAL_SPAN_MM: f64 = 450.0;
const MIN_BLOCK_CENTER_SEPARATION_MM: f64 = 5.0;
const MAX_BLOCK_GAP_MM: f64 = 115.0;

pub(super) fn run(cx: &mut Ctx<'_>) {
    let todo: Vec<usize> = cx
        .cands
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            c.all_planes
                && !c.technical
                && c.len() >= 4
                && c.rec.signature.decodable_pixels
                && c.frame().is_some()
                && matches!(
                    c.rec.class,
                    StackClass::MixedOrientation | StackClass::IrregularStack
                )
        })
        .map(|(i, _)| i)
        .collect();
    for i in todo {
        if cx.check_cancel() {
            return;
        }
        let c = &cx.cands[i];
        let Some((blocks, orientations)) = detect(c) else {
            continue;
        };
        cx.comparisons += c.len() as u64;
        let mut evidence = vec![
            Evidence::SameSeriesUid,
            Evidence::AngulatedAxialBlocks,
            Evidence::AcquisitionBlocks,
            Evidence::UniquePhysicalPositions,
        ];
        if orientations > 1 {
            evidence.push(Evidence::OrientationConflict);
        }
        let mut members = Vec::new();
        let mut sequence = Vec::new();
        for (k, b) in blocks.into_iter().enumerate() {
            let planes: Vec<ImagePlane> = b
                .iter()
                .filter_map(|&j| c.plane(j as usize).copied())
                .collect();
            members.push(Member {
                ordinal: k as u32 + 1,
                key: MemberKey::None,
                candidate: c.id,
                volume_eligible: analyze_stack(&planes).is_ok(),
                subset: Some(b.clone()),
            });
            sequence.extend(b.iter().map(|&j| InstanceRef {
                candidate: c.id,
                index: j,
            }));
        }
        let group = PresentationGroup {
            id: GroupId(0),
            kind: GroupKind::AngulatedBlocks,
            level: EvidenceLevel::Inferred,
            evidence,
            eligibility: Eligibility::NotPhysicalVolume(if orientations > 1 {
                VolumeBlock::MixedAngulatedBlocks
            } else {
                VolumeBlock::IrregularSpacing
            }),
            members,
            sequence,
            grid: None,
            volume: None,
            angles_deg: Vec::new(),
        };
        cx.push_group(group);
    }
}

struct Slab {
    idx: Vec<u32>,
    low: f64,
    high: f64,
    mean: f64,
}

/// (blocks in presentation order, number of orientation sets)
fn detect(c: &Cand<'_>) -> Option<(Vec<Vec<u32>>, usize)> {
    let n = c.len();
    // The reference orientation is chosen independently of input order: the plane closest to the
    // mean normal (tie: smallest index). Taking the first plane as reference produced
    // order-dependent accept/reject for a set like {+26°, 0°, −26°}.
    let r = c.plane(central(c)?)?;
    let (rn, rx, ry) = (r.normal(), r.x_direction(), r.y_direction());
    let rc = r.center().0;
    let fov =
        (f64::from(r.columns()) * r.spacing().column).min(f64::from(r.rows()) * r.spacing().row);
    let lateral = 20.0_f64.max(fov * 1.4);
    let mut groups: Vec<Vec<u32>> = Vec::new();
    for i in 0..n {
        let p = c.plane(i)?;
        let (pn, px, py) = (p.normal(), p.x_direction(), p.y_direction());
        let s = (p.spacing().row - r.spacing().row)
            .abs()
            .max((p.spacing().column - r.spacing().column).abs());
        let ctr = p.center().0;
        if p.rows() != r.rows()
            || p.columns() != r.columns()
            || s > SPACING_ABS_TOL
            || pn.z.abs() < AXIAL_NORMAL_Z_THRESHOLD
            || pn.dot(rn) < MIN_COS_TO_REFERENCE
            || px.dot(rx) < MIN_COS_TO_REFERENCE
            || py.dot(ry) < MIN_COS_TO_REFERENCE
            || (ctr.x - rc.x).hypot(ctr.y - rc.y) > lateral
        {
            return None;
        }
        let home = groups.iter().position(|g| {
            let o = c.plane(g[0] as usize).expect("plane");
            pn.dot(o.normal()) > SAME_ORIENTATION_COS
                && px.dot(o.x_direction()) > SAME_ORIENTATION_COS
                && py.dot(o.y_direction()) > SAME_ORIENTATION_COS
        });
        match home {
            Some(g) => groups[g].push(i as u32),
            None => groups.push(vec![i as u32]),
        }
    }
    let orientations = groups.len();
    let mut slabs: Vec<Slab> = Vec::new();
    for mut g in groups {
        let normal = c.plane(g[0] as usize)?.normal();
        let pos = |j: u32| {
            c.plane(j as usize)
                .map_or(f64::NAN, |p| p.origin().0.dot(normal))
        };
        g.sort_by(|&a, &b| pos(a).total_cmp(&pos(b)).then(a.cmp(&b)));
        let mut gaps = Vec::with_capacity(g.len());
        for w in g.windows(2) {
            let d = pos(w[1]) - pos(w[0]);
            if !d.is_finite() || d < MIN_LOCATION_GAP_MM {
                return None; // same position repeat / overlap
            }
            gaps.push(d);
        }
        let typical = median(&gaps);
        if !gaps.is_empty() && typical > MAX_SLICE_INTERVAL_MM {
            return None;
        }
        let mut chunks: Vec<Vec<u32>> = vec![Vec::new()];
        for (k, &j) in g.iter().enumerate() {
            if k > 0 && gaps[k - 1] > (typical * 2.7).max(typical + 5.0) {
                chunks.push(Vec::new());
            }
            chunks.last_mut()?.push(j);
        }
        for ch in chunks {
            if ch.len() < 2 {
                return None;
            }
            let mut steps = Vec::new();
            for w in ch.windows(2) {
                let (a, b) = (c.plane(w[0] as usize)?, c.plane(w[1] as usize)?);
                let d = b.origin().0 - a.origin().0;
                let step = d.dot(normal);
                if (d - normal * step).length() > 2.0_f64.max(step * 0.4) {
                    return None;
                }
                steps.push(step);
            }
            let interval = median(&steps);
            if interval > MAX_SLICE_INTERVAL_MM
                || steps
                    .iter()
                    .any(|s| (s - interval).abs() > 0.7_f64.max(interval * 0.3))
            {
                return None;
            }
            let heights: Vec<f64> = ch
                .iter()
                .map(|&j| c.plane(j as usize).map_or(f64::NAN, center_height))
                .collect();
            let low = heights.iter().copied().fold(f64::INFINITY, f64::min);
            let high = heights.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            slabs.push(Slab {
                mean: heights.iter().sum::<f64>() / heights.len() as f64,
                idx: ch,
                low,
                high,
            });
        }
    }
    if slabs.len() < 2 {
        return None;
    }
    slabs.sort_by(|a, b| b.mean.total_cmp(&a.mean).then(a.idx[0].cmp(&b.idx[0])));
    if slabs[0].high - slabs[slabs.len() - 1].low > MAX_TOTAL_SPAN_MM {
        return None;
    }
    for w in slabs.windows(2) {
        if w[0].mean - w[1].mean < MIN_BLOCK_CENTER_SEPARATION_MM
            || w[0].low - w[1].high > MAX_BLOCK_GAP_MM
        {
            return None;
        }
    }
    let height = |j: u32| c.plane(j as usize).map_or(f64::NAN, center_height);
    let blocks = slabs
        .into_iter()
        .map(|mut s| {
            s.idx
                .sort_by(|&a, &b| height(b).total_cmp(&height(a)).then(a.cmp(&b)));
            s.idx
        })
        .collect();
    Some((blocks, orientations))
}

fn central(c: &Cand<'_>) -> Option<usize> {
    let mut sum = lean_geometry::Vec3::new(0.0, 0.0, 0.0);
    for i in 0..c.len() {
        sum += c.plane(i)?.normal();
    }
    let mean = sum.try_normalize()?;
    let mut best: Option<(f64, usize)> = None;
    for i in 0..c.len() {
        let d = c.plane(i)?.normal().dot(mean);
        if best.is_none_or(|(b, _)| d > b) {
            best = Some((d, i));
        }
    }
    best.map(|b| b.1)
}

fn median(v: &[f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    s[s.len() / 2]
}
