//! Ordering and geometry classification. The geometry math is in `lean-geometry`; here only the
//! choice of which function is called when, and the fallback order, are determined.
//!
//! Three separate concepts:
//! 1. Source order: by path (`SourceId`). It carries no meaning; it is only deterministic.
//! 2. Presentation order: `StackCandidate::instances` order.
//! 3. Physical volume order: `VolumeInfo::order` (only `RegularVolumeCandidate`).

use lean_geometry::{
    GeometryError, ImagePlane, VolumeGeometry, analyze_stack, display_order_superior_to_inferior,
    is_axial, volume_order,
};

use crate::identity::Collected;
use crate::model::{EchoConsistency, StackClass};

pub(crate) struct Analysis {
    /// Member indexes, in presentation order.
    pub presentation: Vec<usize>,
    pub class: StackClass,
    pub error: Option<GeometryError>,
    /// (geometry, member indexes ascending by physical position)
    pub volume: Option<(VolumeGeometry, Vec<usize>)>,
}

/// Fallback order: InstanceNumber (missing ones last), then SOP UID, then source order. Since
/// members arrive sorted by path, the index is the final tie-breaker.
fn fallback_order(members: &[&Collected]) -> Vec<usize> {
    let mut o: Vec<usize> = (0..members.len()).collect();
    o.sort_by(|&a, &b| {
        let (x, y) = (&members[a].common, &members[b].common);
        (
            x.instance_number.is_none(),
            x.instance_number,
            x.sop.as_deref(),
        )
            .cmp(&(
                y.instance_number.is_none(),
                y.instance_number,
                y.sop.as_deref(),
            ))
            .then(a.cmp(&b))
    });
    o
}

pub(crate) fn analyze(
    members: &[&Collected],
    decodable: bool,
    conflict: bool,
    unresolved: bool,
    echo: EchoConsistency,
) -> Analysis {
    let fallback = || fallback_order(members);
    let done = |presentation, class, error, volume| Analysis {
        presentation,
        class,
        error,
        volume,
    };

    let planes: Vec<ImagePlane> = members.iter().filter_map(|m| m.common.plane).collect();
    let all_planes = planes.len() == members.len();

    if conflict {
        return done(fallback(), StackClass::IdentityConflict, None, None);
    }
    if unresolved {
        return done(fallback(), StackClass::AmbiguousStack, None, None);
    }
    if !decodable {
        return done(fallback(), StackClass::UnsupportedPixels, None, None);
    }
    if members.len() == 1 {
        return done(vec![0], StackClass::SingleImage, None, None);
    }
    if planes.is_empty() {
        return done(fallback(), StackClass::DisplayableStack, None, None);
    }
    if !all_planes {
        return done(fallback(), StackClass::IncompleteGeometry, None, None);
    }

    // All planes valid (member order = plane order).
    let (presentation, class_hint) = if is_axial(&planes[0]) {
        (display_order_superior_to_inferior(&planes), None)
    } else {
        match volume_order(&planes) {
            Ok(o) => (o, None),
            Err(e) => (fallback(), Some(e)),
        }
    };
    // Volume analysis is done with the planes in presentation order. `assess` and the volume
    // constructor analyze the same array (`StackCandidate::instances` order), so the
    // `analyze_stack` reference (first plane) is the same slice in both stages and does not depend
    // on InstanceNumber or file order. Previously the member (InstanceNumber) order was used: with
    // direction/pixel-spacing differences within tolerance in a stack, the catalog and `assess`
    // could produce different `VolumeGeometry` with different references, yielding inconsistent
    // rejections. Error indexes (`GeometryError`) are presentation positions.
    let shown: Vec<ImagePlane> = presentation.iter().map(|&m| planes[m]).collect();
    match analyze_stack(&shown) {
        // Even if geometry is regular, if TE is mixed or missing it is NOT a single homogeneous
        // volume: presentation order is kept, and the volume decision is left uncertain.
        Ok(_) if echo != EchoConsistency::Consistent => {
            done(presentation, StackClass::AmbiguousStack, None, None)
        }
        Ok(a) => {
            let order = a.order.into_iter().map(|p| presentation[p]).collect();
            done(
                presentation,
                StackClass::RegularVolumeCandidate,
                None,
                Some((a.geometry, order)),
            )
        }
        Err(e) => {
            let class = match e {
                GeometryError::OrientationMismatch { .. } => StackClass::MixedOrientation,
                GeometryError::IrregularSpacing { .. } => StackClass::IrregularStack,
                GeometryError::DuplicateSlice { .. }
                | GeometryError::DimensionMismatch { .. }
                | GeometryError::PixelSpacingMismatch { .. } => StackClass::AmbiguousStack,
                _ => StackClass::IncompleteGeometry,
            };
            // With Mixed or failed volume ordering, the presentation order is still stable.
            let presentation = if class_hint.is_some() {
                fallback()
            } else {
                presentation
            };
            done(presentation, class, Some(e), None)
        }
    }
}
