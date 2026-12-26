//! Time (phase), echo and diffusion (b) axes. Three separate concepts: each member is its own
//! source candidate; groups are NOT physical volumes; only position matching (navigation) is
//! provided.
//!
//! Explicit labels (TemporalPositionIdentifier, EchoNumbers, b-value) already produce separate
//! candidates in the indexing step; here, candidates with the same series/FoR/technical key are
//! matched as a grid. If there is no label and the structure supports a single interpretation,
//! INFERRED splitting is done within the candidate.

use std::collections::BTreeMap;

use lean_geometry::{
    GeometryError, ImagePlane, analyze_stack, display_order_superior_to_inferior, is_axial,
    volume_order,
};

use crate::model::{StackClass, StackSignature};

use super::Ctx;
use super::arena::{Axis, Cand, has_token, rest_key};
use super::grid::{Slot, match_grids};
use super::model::*;

pub(super) fn run(cx: &mut Ctx<'_>) {
    for axis in [Axis::Temporal, Axis::Echo, Axis::Diffusion] {
        explicit(cx, axis);
    }
    infer(cx);
}

fn value(sig: &StackSignature, axis: Axis) -> Option<f64> {
    match axis {
        Axis::Temporal => sig.temporal_position.map(|v| v as f64),
        Axis::Echo => sig.echo_number.map(|v| v as f64),
        Axis::Diffusion => sig.diffusion_b_value,
        Axis::Fixed => None,
    }
}

fn slots<'a>(c: &Cand<'a>, subset: Option<&[u32]>) -> Vec<Slot<'a>> {
    let n = c.len() as u32;
    let it: Box<dyn Iterator<Item = u32>> = match subset {
        Some(s) => Box::new(s.iter().copied()),
        None => Box::new(0..n),
    };
    it.filter_map(|i| {
        c.plane(i as usize).map(|p| {
            (
                InstanceRef {
                    candidate: c.id,
                    index: i,
                },
                p,
            )
        })
    })
    .collect()
}

fn is_adc(c: &Cand<'_>) -> bool {
    has_token(&c.rec.signature.image_type, "ADC")
}

fn explicit(cx: &mut Ctx<'_>, axis: Axis) {
    let kind = match axis {
        Axis::Temporal => GroupKind::TemporalGroup,
        Axis::Echo => GroupKind::EchoGroup,
        _ => GroupKind::DiffusionGroup,
    };
    let mut buckets: BTreeMap<_, Vec<usize>> = BTreeMap::new();
    for (i, c) in cx.cands.iter().enumerate() {
        if !c.spatial_ok() || value(&c.rec.signature, axis).is_none() {
            continue;
        }
        if axis == Axis::Diffusion && is_adc(c) {
            continue;
        }
        buckets.entry(rest_key(c, axis)).or_default().push(i);
    }
    let mut adc_done = false;
    for (_, mut ids) in buckets {
        if ids.len() < 2 || cx.check_cancel() {
            continue;
        }
        let frame_missing = cx.cands[ids[0]].frame().is_none();
        if frame_missing {
            for &i in &ids {
                let id = cx.cands[i].id;
                cx.warnings
                    .push(AnalysisWarning::MissingFrameOfReference { candidate: id });
                cx.cand_evidence[id.0 as usize].push(Evidence::MissingFrameOfReference);
            }
            continue;
        }
        ids.sort_by(|&a, &b| {
            let (x, y) = (
                value(&cx.cands[a].rec.signature, axis),
                value(&cx.cands[b].rec.signature, axis),
            );
            x.partial_cmp(&y)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.cmp(&b))
        });
        let vals: Vec<f64> = ids
            .iter()
            .map(|&i| value(&cx.cands[i].rec.signature, axis).unwrap_or(0.0))
            .collect();
        if vals.windows(2).any(|w| (w[1] - w[0]).abs() < 1e-3) || ids.len() > cx.opts.max_members {
            continue;
        }
        let members: Vec<Vec<Slot<'_>>> = ids.iter().map(|&i| slots(&cx.cands[i], None)).collect();
        let mut cmp = 0u64;
        let outcome = match_grids(&members, &mut cmp);
        cx.comparisons += cmp;
        let grid = match outcome {
            Ok(g) => g,
            Err(reason) => {
                cx.warnings
                    .push(AnalysisWarning::GridRejected { kind, reason });
                continue;
            }
        };
        let mut evidence = vec![
            Evidence::SameSeriesUid,
            Evidence::MatchingSpatialGrid,
            Evidence::UniquePhysicalPositions,
        ];
        match axis {
            Axis::Temporal => evidence.push(Evidence::ExplicitTemporalIdentifier),
            Axis::Echo => {
                evidence.push(Evidence::ExplicitEchoNumber);
                let times: Vec<Option<f64>> = ids
                    .iter()
                    .map(|&i| cx.cands[i].rec.instances.first().and_then(|r| r.echo_time))
                    .collect();
                if times.iter().all(Option::is_some) && times.windows(2).all(|w| w[0] != w[1]) {
                    evidence.extend([Evidence::EchoTimesDiffer, Evidence::CompatibleEchoMetadata]);
                } else {
                    evidence.push(Evidence::EchoTimeMissing);
                }
            }
            _ => evidence.extend([
                Evidence::DiffusionBValue,
                Evidence::GradientDirectionNotAvailable,
            ]),
        }
        if !grid.complete {
            evidence.push(Evidence::IncompletePhase);
        }
        let block = match axis {
            Axis::Temporal => VolumeBlock::MultipleTemporalPhases,
            Axis::Echo => VolumeBlock::MultipleEchoes,
            _ => VolumeBlock::MultipleBValues,
        };
        let mut sequence = Vec::new();
        let mut gm = Vec::new();
        for (k, &i) in ids.iter().enumerate() {
            let c = &cx.cands[i];
            sequence.extend(members[k].iter().map(|s| s.0));
            let v = value(&c.rec.signature, axis).unwrap_or(0.0);
            gm.push(Member {
                ordinal: k as u32 + 1,
                key: match axis {
                    Axis::Temporal => MemberKey::TemporalPosition(v as i64),
                    Axis::Echo => MemberKey::EchoNumber(v as i64),
                    _ => MemberKey::BValue(v),
                },
                candidate: c.id,
                subset: None,
                volume_eligible: c.rec.class == StackClass::RegularVolumeCandidate,
            });
        }
        let first_member = ids[0];
        let group = PresentationGroup {
            id: GroupId(0),
            kind,
            level: EvidenceLevel::Explicit,
            evidence,
            eligibility: Eligibility::NotPhysicalVolume(block),
            members: gm,
            sequence,
            grid: Some(Grid {
                complete: grid.complete,
                slots: grid.slots,
            }),
            volume: None,
            angles_deg: Vec::new(),
        };
        let gid = cx.push_group(group);
        if axis == Axis::Diffusion && gid.is_some() {
            adc_done |= link_adc(cx, first_member);
        }
    }
    let _ = adc_done;
}

/// Links ADC candidates (ADC token) in the same series/FoR to the b group by relation; ADC never
/// enters the b group.
fn link_adc(cx: &mut Ctx<'_>, reference: usize) -> bool {
    let (study, series, frame) = {
        let r = &cx.cands[reference];
        (r.study, r.series, r.frame())
    };
    let mut found = false;
    for i in 0..cx.cands.len() {
        let c = &cx.cands[i];
        if i == reference
            || c.study != study
            || c.series != series
            || !is_adc(c)
            || !c.spatial_ok()
            || c.frame() != frame
        {
            continue;
        }
        let pair = vec![slots(&cx.cands[reference], None), slots(c, None)];
        let mut cmp = 0;
        let ok = match_grids(&pair, &mut cmp).is_ok();
        cx.comparisons += cmp;
        let (a, b) = {
            let (x, y) = (cx.cands[reference].id, cx.cands[i].id);
            (x.min(y), x.max(y))
        };
        cx.cand_evidence[cx.cands[i].id.0 as usize].push(Evidence::AdcImage);
        if ok
            && !cx
                .relationships
                .iter()
                .any(|r| r.a == a && r.b == b && r.kind == RelationshipKind::DiffusionRelationship)
        {
            cx.relationships.push(Relationship {
                kind: RelationshipKind::DiffusionRelationship,
                a,
                b,
                level: EvidenceLevel::Explicit,
                evidence: vec![
                    Evidence::AdcImage,
                    Evidence::MatchingSpatialGrid,
                    Evidence::SameSeriesUid,
                ],
            });
            found = true;
        }
    }
    found
}

// ------------------------------------------------------------------ inferred split

#[derive(Clone, Copy, PartialEq)]
enum Interp {
    EchoTime,
    AcquisitionNumber,
    TriggerTime,
    TimeGap,
    InstanceChunks,
}

type Parts = Vec<(MemberKey, Vec<u32>)>;

fn by_key(
    c: &Cand<'_>,
    f: impl Fn(usize) -> Option<i64>,
    key: impl Fn(i64) -> MemberKey,
) -> Option<Parts> {
    let mut m: BTreeMap<i64, Vec<u32>> = BTreeMap::new();
    for i in 0..c.len() {
        m.entry(f(i)?).or_default().push(i as u32);
    }
    (m.len() >= 2).then(|| m.into_iter().map(|(k, v)| (key(k), v)).collect())
}

fn milli(v: f64) -> i64 {
    (v * 1000.0).round() as i64
}

fn partition(cx: &Ctx<'_>, c: &Cand<'_>, which: Interp) -> Option<Parts> {
    let ins = &c.rec.instances;
    match which {
        Interp::EchoTime => by_key(
            c,
            |i| ins[i].echo_time.map(milli),
            |k| MemberKey::EchoTime(k as f64 / 1000.0),
        ),
        Interp::AcquisitionNumber => by_key(
            c,
            |i| ins[i].acquisition_number,
            MemberKey::AcquisitionNumber,
        ),
        Interp::TriggerTime => by_key(
            c,
            |i| ins[i].trigger_time.map(milli),
            |k| MemberKey::TriggerTime(k as f64 / 1000.0),
        ),
        Interp::TimeGap => {
            let mut v: Vec<(f64, u32)> = Vec::new();
            for (i, r) in ins.iter().enumerate() {
                v.push((r.acquisition_time_s?, i as u32));
            }
            v.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            let mut parts: Parts = vec![(MemberKey::AcquisitionTimeCluster, vec![v[0].1])];
            for w in v.windows(2) {
                if w[1].0 - w[0].0 > cx.opts.acquisition_time_gap_s {
                    parts.push((MemberKey::AcquisitionTimeCluster, Vec::new()));
                }
                parts.last_mut()?.1.push(w[1].1);
            }
            (parts.len() >= 2).then_some(parts)
        }
        Interp::InstanceChunks => {
            let mut v: Vec<(i64, u32)> = Vec::new();
            for (i, r) in ins.iter().enumerate() {
                v.push((r.instance_number?, i as u32));
            }
            v.sort();
            if v.windows(2).any(|w| w[0].0 == w[1].0) {
                return None;
            }
            let n = v.len();
            for k in 2..=cx.opts.max_members.min(n / 2) {
                if !n.is_multiple_of(k) {
                    continue;
                }
                let per = n / k;
                let parts: Parts = v
                    .chunks(per)
                    .map(|ch| {
                        (
                            MemberKey::InstanceNumberChunk,
                            ch.iter().map(|x| x.1).collect(),
                        )
                    })
                    .collect();
                if valid(cx, c, &parts, &mut 0) {
                    return Some(parts);
                }
            }
            None
        }
    }
}

fn valid(cx: &Ctx<'_>, c: &Cand<'_>, parts: &Parts, cmp: &mut u64) -> bool {
    if parts.len() < 2 || parts.len() > cx.opts.max_members || parts.iter().any(|p| p.1.len() < 2) {
        return false;
    }
    let members: Vec<Vec<Slot<'_>>> = parts.iter().map(|p| slots(c, Some(&p.1))).collect();
    match_grids(&members, cmp).is_ok_and(|g| g.complete)
}

fn canonical(parts: &Parts) -> Vec<Vec<u32>> {
    let mut v: Vec<Vec<u32>> = parts
        .iter()
        .map(|p| {
            let mut x = p.1.clone();
            x.sort_unstable();
            x
        })
        .collect();
    v.sort();
    v
}

fn infer(cx: &mut Ctx<'_>) {
    let todo: Vec<usize> = cx
        .cands
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            c.rec.class == StackClass::AmbiguousStack
                && matches!(
                    c.rec.geometry_error,
                    Some(GeometryError::DuplicateSlice { .. })
                )
                && c.all_planes
                && !c.technical
                && c.rec.signature.decodable_pixels
                && c.len() >= 4
                && c.len() <= 16_384
        })
        .map(|(i, _)| i)
        .collect();
    for i in todo {
        if cx.check_cancel() {
            return;
        }
        let id = cx.cands[i].id;
        let ev =
            |cx: &mut Ctx<'_>, e: &[Evidence]| cx.cand_evidence[id.0 as usize].extend_from_slice(e);
        ev(cx, &[Evidence::RepeatedPosition]);
        if cx.cands[i].frame().is_none() {
            cx.warnings
                .push(AnalysisWarning::MissingFrameOfReference { candidate: id });
            ev(
                cx,
                &[
                    Evidence::MissingFrameOfReference,
                    Evidence::AmbiguousMetadata,
                ],
            );
            continue;
        }
        // A repeated position at the same b-value may be a gradient direction; it is not
        // interpreted as time.
        if cx.cands[i].rec.signature.diffusion_b_value.is_some() {
            ev(
                cx,
                &[
                    Evidence::DiffusionBValue,
                    Evidence::GradientDirectionNotAvailable,
                    Evidence::AmbiguousMetadata,
                ],
            );
            continue;
        }
        let mut found: Vec<(Interp, Parts)> = Vec::new();
        for which in [
            Interp::EchoTime,
            Interp::AcquisitionNumber,
            Interp::TriggerTime,
            Interp::TimeGap,
            Interp::InstanceChunks,
        ] {
            let parts = partition(cx, &cx.cands[i], which);
            if let Some(p) = parts {
                let mut cmp = 0;
                let ok = valid(cx, &cx.cands[i], &p, &mut cmp);
                cx.comparisons += cmp;
                if ok {
                    found.push((which, p));
                }
            }
        }
        if found.is_empty() {
            ev(cx, &[Evidence::AmbiguousMetadata]);
            continue;
        }
        let first = canonical(&found[0].1);
        let agreeing = found.iter().filter(|f| canonical(&f.1) == first).count();
        if agreeing != found.len() {
            // Conflicting valid interpretations: none is chosen.
            let distinct = {
                let mut d: Vec<_> = found.iter().map(|f| canonical(&f.1)).collect();
                d.sort();
                d.dedup();
                d.len()
            };
            cx.warnings.push(AnalysisWarning::AmbiguousPartition {
                candidate: id,
                interpretations: distinct as u32,
            });
            ev(cx, &[Evidence::AmbiguousMetadata]);
            continue;
        }
        let is_echo = found.iter().any(|f| f.0 == Interp::EchoTime);
        let mut evidence = vec![
            Evidence::SameSeriesUid,
            Evidence::MatchingSpatialGrid,
            Evidence::UniquePhysicalPositions,
        ];
        for (w, _) in &found {
            evidence.extend(match w {
                Interp::EchoTime => [Evidence::EchoTimesDiffer, Evidence::CompatibleEchoMetadata],
                Interp::AcquisitionNumber => [
                    Evidence::ExplicitAcquisitionNumber,
                    Evidence::AcquisitionBlocks,
                ],
                Interp::TriggerTime => [Evidence::TriggerTimeValues, Evidence::AcquisitionBlocks],
                Interp::TimeGap => [
                    Evidence::AcquisitionTimeClusters,
                    Evidence::AcquisitionBlocks,
                ],
                Interp::InstanceChunks => {
                    [Evidence::InstanceNumberChunks, Evidence::AcquisitionBlocks]
                }
            });
        }
        evidence.sort();
        evidence.dedup();
        // If there is an EchoTime interpretation, its split (the same split) is used.
        let parts = found
            .iter()
            .find(|f| f.0 == Interp::EchoTime)
            .unwrap_or(&found[0])
            .1
            .clone();
        let c = &cx.cands[i];
        let mut members = Vec::new();
        let mut sequence = Vec::new();
        let mut slot_members: Vec<Vec<Slot<'_>>> = Vec::new();
        for (k, (key, idxs)) in parts.iter().enumerate() {
            let planes: Vec<ImagePlane> = idxs
                .iter()
                .filter_map(|&j| c.plane(j as usize).copied())
                .collect();
            let perm = if is_axial(&planes[0]) {
                display_order_superior_to_inferior(&planes)
            } else {
                volume_order(&planes).unwrap_or_else(|_| (0..planes.len()).collect())
            };
            let ordered: Vec<u32> = perm.iter().map(|&p| idxs[p]).collect();
            let eligible = analyze_stack(&planes).is_ok();
            sequence.extend(ordered.iter().map(|&j| InstanceRef {
                candidate: c.id,
                index: j,
            }));
            slot_members.push(slots(c, Some(&ordered)));
            members.push(Member {
                ordinal: k as u32 + 1,
                key: *key,
                candidate: c.id,
                subset: Some(ordered),
                volume_eligible: eligible,
            });
        }
        let mut cmp = 0;
        let Ok(g) = match_grids(&slot_members, &mut cmp) else {
            continue;
        };
        cx.comparisons += cmp;
        let group = PresentationGroup {
            id: GroupId(0),
            kind: if is_echo {
                GroupKind::EchoGroup
            } else {
                GroupKind::TemporalGroup
            },
            level: EvidenceLevel::Inferred,
            evidence,
            eligibility: Eligibility::NotPhysicalVolume(if is_echo {
                VolumeBlock::MultipleEchoes
            } else {
                VolumeBlock::MultipleTemporalPhases
            }),
            members,
            sequence,
            grid: Some(Grid {
                complete: g.complete,
                slots: g.slots,
            }),
            volume: None,
            angles_deg: Vec::new(),
        };
        cx.push_group(group);
    }
}
