//! Parts under the same SeriesInstanceUID that are technically compatible but kept separate.
//! Candidate discovery: same study/series, same technical key (including the first three Image Type
//! values), same valid FrameOfReference. Volume decision only via `analyze_stack` (strict
//! tolerances). Missing slices are not produced; gaps between disconnected parts stay as
//! `IrregularSpacing`.

use std::collections::BTreeMap;

use lean_geometry::{
    ImagePlane, analyze_stack, display_order_superior_to_inferior, is_axial, volume_order,
};

use crate::model::VolumeInfo;

use super::Ctx;
use super::arena::{Axis, Cand, rest_key};
use super::model::*;

pub(super) fn run(cx: &mut Ctx<'_>) {
    let mut buckets: BTreeMap<_, Vec<usize>> = BTreeMap::new();
    for (i, c) in cx.cands.iter().enumerate() {
        if c.spatial_ok() {
            buckets.entry(rest_key(c, Axis::Fixed)).or_default().push(i);
        }
    }
    for (_, ids) in buckets {
        if ids.len() < 2 || cx.check_cancel() {
            continue;
        }
        if cx.cands[ids[0]].frame().is_none() {
            for &i in &ids {
                let id = cx.cands[i].id;
                cx.warnings
                    .push(AnalysisWarning::MissingFrameOfReference { candidate: id });
                cx.cand_evidence[id.0 as usize].push(Evidence::MissingFrameOfReference);
            }
            continue;
        }
        build(cx, &ids);
    }
}

fn build(cx: &mut Ctx<'_>, ids: &[usize]) {
    let members: Vec<&Cand<'_>> = ids.iter().map(|&i| &cx.cands[i]).collect();
    let mut refs: Vec<InstanceRef> = Vec::new();
    let mut planes: Vec<ImagePlane> = Vec::new();
    for m in &members {
        for i in 0..m.len() {
            let Some(p) = m.plane(i) else { return };
            refs.push(InstanceRef {
                candidate: m.id,
                index: i as u32,
            });
            planes.push(*p);
        }
    }
    let perm: Vec<usize> = if is_axial(&planes[0]) {
        display_order_superior_to_inferior(&planes)
    } else {
        volume_order(&planes).unwrap_or_else(|_| (0..planes.len()).collect())
    };
    let mut evidence = vec![Evidence::SameSeriesUid, Evidence::AcquisitionBlocks];
    let (eligibility, level, volume) = match analyze_stack(&planes) {
        Ok(a) => {
            evidence.extend([
                Evidence::StrictGeometryValidated,
                Evidence::UniquePhysicalPositions,
                Evidence::ContiguousAlongNormal,
            ]);
            let mut inv = vec![0u32; perm.len()];
            for (k, &p) in perm.iter().enumerate() {
                inv[p] = k as u32;
            }
            let order = a.order.iter().map(|&i| inv[i]).collect();
            (
                Eligibility::PhysicalVolumeCandidate,
                EvidenceLevel::GeometryValidated,
                Some(VolumeInfo {
                    geometry: a.geometry,
                    order,
                }),
            )
        }
        Err(e) => {
            evidence.push(Evidence::GeometryRejected);
            match e {
                lean_geometry::GeometryError::DuplicateSlice { .. } => {
                    evidence.push(Evidence::RepeatedPosition)
                }
                lean_geometry::GeometryError::OrientationMismatch { .. } => {
                    evidence.push(Evidence::OrientationConflict)
                }
                _ => {}
            }
            (
                Eligibility::NotPhysicalVolume(VolumeBlock::Geometry(e)),
                EvidenceLevel::Rejected,
                None,
            )
        }
    };
    let group = PresentationGroup {
        id: GroupId(0),
        kind: GroupKind::FragmentedStack,
        level,
        evidence,
        eligibility,
        members: members
            .iter()
            .enumerate()
            .map(|(k, m)| Member {
                ordinal: k as u32 + 1,
                key: MemberKey::None,
                candidate: m.id,
                subset: None,
                volume_eligible: m.rec.class == crate::model::StackClass::RegularVolumeCandidate,
            })
            .collect(),
        sequence: perm.iter().map(|&p| refs[p]).collect(),
        grid: None,
        volume,
        angles_deg: Vec::new(),
    };
    cx.comparisons += planes.len() as u64;
    cx.push_group(group);
}
