//! Relationships between candidates with different SeriesInstanceUIDs. Sources are never merged in
//! any case and no physical volume is produced; only a relationship record is produced (future
//! user-controlled merging can be fed from these records).
//!
//! Candidate sets are built by (study, modality, dimensions, SOP class); there is a set limit and a
//! total pair budget. If the FoR differs, spatial matching is NOT done (if it is the same grid, a
//! `ConflictingRelationship` description is produced); if the FoR is missing, no relationship is
//! produced.

use std::collections::BTreeMap;

use lean_geometry::{ImagePlane, analyze_stack};

use crate::model::StackClass;

use super::Ctx;
use super::arena::Cand;
use super::grid::{GRID_ORIGIN_TOLERANCE_MM, Slot, compatible, match_grids};
use super::model::*;

pub(super) fn run(cx: &mut Ctx<'_>) {
    let mut buckets: BTreeMap<_, Vec<usize>> = BTreeMap::new();
    for (i, c) in cx.cands.iter().enumerate() {
        let ok = c.all_planes
            && !c.technical
            && matches!(
                c.rec.class,
                StackClass::RegularVolumeCandidate
                    | StackClass::IrregularStack
                    | StackClass::SingleImage
            );
        if ok {
            let s = &c.rec.signature;
            buckets
                .entry((
                    c.study,
                    s.modality.as_deref(),
                    s.rows,
                    s.columns,
                    s.sop_class.as_deref(),
                ))
                .or_default()
                .push(i);
        }
    }
    let mut pairs = 0u64;
    'outer: for (_, ids) in buckets {
        if ids.len() < 2 || cx.check_cancel() {
            continue;
        }
        if ids.len() > cx.opts.max_bucket_candidates {
            cx.warnings.push(AnalysisWarning::BucketTooLarge {
                candidates: ids.len() as u32,
            });
            continue;
        }
        let ranges: Vec<(f64, f64)> = ids.iter().map(|&i| range(&cx.cands[i])).collect();
        let mut warned = vec![false; ids.len()];
        for x in 0..ids.len() {
            for y in x + 1..ids.len() {
                if cx.cands[ids[x]].series == cx.cands[ids[y]].series {
                    continue;
                }
                pairs += 1;
                if pairs > cx.opts.max_pair_checks {
                    cx.warnings.push(AnalysisWarning::PairBudgetExceeded);
                    break 'outer;
                }
                if pairs.is_multiple_of(4096) && cx.check_cancel() {
                    return;
                }
                let (a, b) = (&cx.cands[ids[x]], &cx.cands[ids[y]]);
                if a.frame().is_none() || b.frame().is_none() {
                    for (k, c) in [(x, a), (y, b)] {
                        if c.frame().is_none() && !warned[k] {
                            warned[k] = true;
                            let id = c.id;
                            cx.warnings
                                .push(AnalysisWarning::MissingFrameOfReference { candidate: id });
                            cx.cand_evidence[id.0 as usize].push(Evidence::MissingFrameOfReference);
                        }
                    }
                    continue;
                }
                let mut cmp = 0;
                let rel = relate(a, b, ranges[x], ranges[y], &mut cmp);
                cx.comparisons += cmp + 1;
                if let Some((kind, level, evidence)) = rel {
                    if cx.relationships.len() >= cx.opts.max_relationships {
                        cx.warnings.push(AnalysisWarning::RelationshipLimit);
                        break 'outer;
                    }
                    let (a, b) = (a.id.min(b.id), a.id.max(b.id));
                    cx.relationships.push(Relationship {
                        kind,
                        a,
                        b,
                        level,
                        evidence,
                    });
                }
            }
        }
    }
}

/// Position range along the candidate's own first normal.
fn range(c: &Cand<'_>) -> (f64, f64) {
    let n = c.plane(0).map(ImagePlane::normal);
    let Some(n) = n else {
        return (f64::NAN, f64::NAN);
    };
    (0..c.len()).filter_map(|i| c.plane(i)).fold(
        (f64::INFINITY, f64::NEG_INFINITY),
        |(lo, hi), p| {
            let v = p.origin().0.dot(n);
            (lo.min(v), hi.max(v))
        },
    )
}

fn slots<'a>(c: &Cand<'a>) -> Vec<Slot<'a>> {
    (0..c.len())
        .filter_map(|i| {
            c.plane(i).map(|p| {
                (
                    InstanceRef {
                        candidate: c.id,
                        index: i as u32,
                    },
                    p,
                )
            })
        })
        .collect()
}

fn relate(
    a: &Cand<'_>,
    b: &Cand<'_>,
    ra: (f64, f64),
    rb: (f64, f64),
    cmp: &mut u64,
) -> Option<(RelationshipKind, EvidenceLevel, Vec<Evidence>)> {
    let (pa, pb) = (a.plane(0)?, b.plane(0)?);
    if compatible(pa, pb).is_err() {
        return None;
    }
    // The inverse normal represents the same plane: flip the second range relative to the first
    // normal.
    let flip = pa.normal().dot(pb.normal()) < 0.0;
    let rb = if flip { (-rb.1, -rb.0) } else { rb };
    let same_grid_hint = a.len() == b.len()
        && (ra.0 - rb.0).abs() <= GRID_ORIGIN_TOLERANCE_MM
        && (ra.1 - rb.1).abs() <= GRID_ORIGIN_TOLERANCE_MM;
    let identical =
        same_grid_hint && match_grids(&[slots(a), slots(b)], cmp).is_ok_and(|g| g.complete);
    let (fa, fb) = (a.frame()?, b.frame()?);
    if fa != fb {
        return identical.then(|| {
            (
                RelationshipKind::ConflictingRelationship,
                EvidenceLevel::Rejected,
                vec![
                    Evidence::FrameOfReferenceMismatch,
                    Evidence::MatchingSpatialGrid,
                ],
            )
        });
    }
    let (sa, sb) = (&a.rec.signature, &b.rec.signature);
    if identical {
        let differs_echo = sa.echo_number != sb.echo_number || ea(a) != ea(b);
        let (kind, level, extra) = if differs_echo && (sa.echo_number.is_some() || ea(a).is_some())
        {
            (
                RelationshipKind::EchoRelationship,
                EvidenceLevel::Explicit,
                Evidence::CompatibleEchoMetadata,
            )
        } else if sa.diffusion_b_value != sb.diffusion_b_value {
            (
                RelationshipKind::DiffusionRelationship,
                EvidenceLevel::Explicit,
                Evidence::DiffusionBValue,
            )
        } else if sa.temporal_position != sb.temporal_position {
            (
                RelationshipKind::TemporalRelationship,
                EvidenceLevel::Explicit,
                Evidence::ExplicitTemporalIdentifier,
            )
        } else {
            (
                RelationshipKind::MatchingGeometry,
                EvidenceLevel::GeometryValidated,
                Evidence::UniquePhysicalPositions,
            )
        };
        return Some((kind, level, vec![Evidence::MatchingSpatialGrid, extra]));
    }
    let disjoint = ra.1 < rb.0 || rb.1 < ra.0;
    if disjoint {
        let planes: Vec<ImagePlane> = (0..a.len())
            .filter_map(|i| a.plane(i).copied())
            .chain((0..b.len()).filter_map(|i| b.plane(i).copied()))
            .collect();
        *cmp += planes.len() as u64;
        if analyze_stack(&planes).is_ok() {
            return Some((
                RelationshipKind::PossibleSpatialContinuation,
                EvidenceLevel::GeometryValidated,
                vec![
                    Evidence::ContiguousAlongNormal,
                    Evidence::StrictGeometryValidated,
                ],
            ));
        }
        return None;
    }
    Some((
        RelationshipKind::PresentationCompatibility,
        EvidenceLevel::Inferred,
        vec![Evidence::OverlappingRanges],
    ))
}

fn ea(c: &Cand<'_>) -> Option<i64> {
    c.rec
        .instances
        .first()
        .and_then(|r| r.echo_time)
        .map(|v| (v * 1000.0).round() as i64)
}
