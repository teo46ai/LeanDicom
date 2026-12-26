use std::path::Path;
use std::sync::Arc;

use lean_resources::{ByteCount, ResourcePriority};

use crate::source::SourceRevision;

pub type DecodePriority = ResourcePriority;

/// The series tag chosen by the caller (for bulk invalidation). Its meaning belongs to the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SeriesTag(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ViewportId(pub u32);

/// A request generation per viewport that only increases. A `u64` overflow is practically
/// impossible; still, `wrapping` is not used: the increment is `checked`, and on overflow it
/// returns to 1 and the old ticket becomes stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RequestGeneration(pub u64);

/// Identity of the raw pixel cache. Window/zoom/pan/rotation/inversion/view size/color map do NOT
/// ENTER THIS KEY (they do not change the raw decode).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FrameKey {
    pub path: Arc<Path>,
    pub frame: u32,
    pub revision: SourceRevision,
}

impl FrameKey {
    pub fn new(path: impl Into<Arc<Path>>, frame: u32, revision: SourceRevision) -> Self {
        Self {
            path: path.into(),
            frame,
            revision,
        }
    }
}

/// The identity and geometry the index (presentation model) expects for this frame. If there is a
/// clear conflict with the identity REALLY read for the frame (`FrameIdentity`), the frame is not
/// presented to this subscriber (`MetadataMismatch`). Empty fields are not checked. The check is
/// applied to every subscriber separately: a cache hit, a verification waiter and a single-flight
/// subscriber. The error message and the `Debug` output contain only the field name/presence, not
/// the value (no UID or position is written).
#[derive(Clone, PartialEq, Default)]
pub struct ExpectedIdentity {
    pub study_instance_uid: Option<Box<str>>,
    pub series_instance_uid: Option<Box<str>>,
    pub sop_instance_uid: Option<Box<str>>,
    pub rows: Option<u16>,
    pub columns: Option<u16>,
    pub image_position: Option<[f64; 3]>,
}

impl std::fmt::Debug for ExpectedIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let set = |b: bool| if b { "set" } else { "yok" };
        f.debug_struct("ExpectedIdentity")
            .field("study", &set(self.study_instance_uid.is_some()))
            .field("series", &set(self.series_instance_uid.is_some()))
            .field("sop", &set(self.sop_instance_uid.is_some()))
            .field("rows", &self.rows)
            .field("columns", &self.columns)
            .field("position", &set(self.image_position.is_some()))
            .finish()
    }
}

/// Position comparison tolerance (mm). It absorbs decimal notation/rounding noise and catches a
/// real shift.
const POSITION_TOLERANCE_MM: f64 = 1e-3;

impl ExpectedIdentity {
    /// The name of the first conflicting field. An expected UID that is missing in the file is a
    /// conflict too.
    pub fn mismatch_frame(&self, m: &crate::frame::FrameIdentity) -> Option<&'static str> {
        let uid =
            |want: &Option<Box<str>>, got: &Option<Box<str>>, name: &'static str| match (want, got)
            {
                (Some(w), Some(g)) if w != g => Some(name),
                (Some(_), None) => Some(name),
                _ => None,
            };
        let fields = [
            uid(
                &self.sop_instance_uid,
                &m.sop_instance_uid,
                "sop_instance_uid",
            ),
            uid(
                &self.series_instance_uid,
                &m.series_instance_uid,
                "series_instance_uid",
            ),
            uid(
                &self.study_instance_uid,
                &m.study_instance_uid,
                "study_instance_uid",
            ),
            match self.rows {
                Some(r) if r != m.rows => Some("rows"),
                _ => None,
            },
            match self.columns {
                Some(c) if c != m.columns => Some("columns"),
                _ => None,
            },
            match (self.image_position, m.image_position) {
                (Some(w), Some(g))
                    if w.iter().zip(g).any(|(a, b)| {
                        // A non-finite expectation (caller) or file value never counts as
                        // "matched".
                        !a.is_finite() || !matches!((a - b).abs(), d if d <= POSITION_TOLERANCE_MM)
                    }) =>
                {
                    Some("image_position")
                }
                (Some(_), None) => Some("image_position"),
                _ => None,
            },
        ];
        fields.into_iter().flatten().next()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrameRequest {
    pub key: FrameKey,
    pub series: SeriesTag,
    /// The identity/geometry the index expects; `None`: not checked.
    pub expected: Option<ExpectedIdentity>,
    /// Estimated queue cost (rows×columns×bytes). `None`: the configuration default.
    pub estimated_bytes: Option<ByteCount>,
}

impl FrameRequest {
    pub fn new(key: FrameKey, series: SeriesTag) -> Self {
        Self {
            key,
            series,
            expected: None,
            estimated_bytes: None,
        }
    }
    pub fn expect(mut self, e: ExpectedIdentity) -> Self {
        self.expected = Some(e);
        self
    }
    pub fn estimate(mut self, b: ByteCount) -> Self {
        self.estimated_bytes = Some(b);
        self
    }
}

#[cfg(test)]
mod position_tests {
    use super::*;
    use crate::frame::FrameIdentity;

    fn check(want: [f64; 3], got: [f64; 3]) -> Option<&'static str> {
        let e = ExpectedIdentity {
            study_instance_uid: None,
            series_instance_uid: None,
            sop_instance_uid: None,
            rows: None,
            columns: None,
            image_position: Some(want),
        };
        e.mismatch_frame(&FrameIdentity {
            study_instance_uid: None,
            series_instance_uid: None,
            sop_instance_uid: None,
            rows: 1,
            columns: 1,
            image_position: Some(got),
        })
    }

    #[test]
    fn non_finite_positions_never_match_and_finite_tolerance_is_unchanged() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for i in 0..3 {
                let mut v = [0.0; 3];
                v[i] = bad;
                assert_eq!(
                    check(v, [0.0; 3]),
                    Some("image_position"),
                    "expectation {bad}"
                );
                assert_eq!(check([0.0; 3], v), Some("image_position"), "file {bad}");
                assert_eq!(check(v, v), Some("image_position"), "both {bad}");
            }
        }
        let t = POSITION_TOLERANCE_MM;
        assert_eq!(check([0.0; 3], [t, -t, 0.0]), None);
        assert_eq!(
            check([0.0; 3], [t * 1.001, 0.0, 0.0]),
            Some("image_position")
        );
    }
}
