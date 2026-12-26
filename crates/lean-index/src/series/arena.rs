//! Flat, read-only view of the raw index. No raw record is copied.

use lean_geometry::ImagePlane;

use crate::model::{ImageRole, StackCandidate, StackClass, StudyIndex};

use super::model::{CandidateId, Locator};

pub(super) struct Cand<'a> {
    pub id: CandidateId,
    pub study: u32,
    pub series: u32,
    pub rec: &'a StackCandidate,
    /// Every instance has a verified plane (and at least one instance).
    pub all_planes: bool,
    pub technical: bool,
}

impl<'a> Cand<'a> {
    pub fn len(&self) -> usize {
        self.rec.instances.len()
    }
    pub fn plane(&self, i: usize) -> Option<&'a ImagePlane> {
        self.rec.instances.get(i).and_then(|r| r.plane.as_ref())
    }
    pub fn frame(&self) -> Option<&'a str> {
        self.rec.signature.frame_of_reference.as_deref()
    }
    /// Can enter the same grid or relationship analysis: valid planes, resolved identity, not
    /// technical.
    pub fn spatial_ok(&self) -> bool {
        self.all_planes
            && !self.technical
            && matches!(
                self.rec.class,
                StackClass::RegularVolumeCandidate | StackClass::IrregularStack
            )
    }
}

pub(super) fn is_technical(role: ImageRole) -> bool {
    matches!(
        role,
        ImageRole::Localizer | ImageRole::Scanogram | ImageRole::Reference
    )
}

pub(super) fn build(idx: &StudyIndex) -> (Vec<Cand<'_>>, Vec<Locator>) {
    let mut out = Vec::new();
    let mut locs = Vec::new();
    for (si, st) in idx.studies.iter().enumerate() {
        for (ri, se) in st.series.iter().enumerate() {
            for (ci, c) in se.candidates.iter().enumerate() {
                let id = CandidateId(out.len() as u32);
                out.push(Cand {
                    id,
                    study: si as u32,
                    series: ri as u32,
                    rec: c,
                    all_planes: !c.instances.is_empty()
                        && c.instances.iter().all(|i| i.plane.is_some()),
                    technical: is_technical(c.role),
                });
                locs.push(Locator {
                    study: si as u32,
                    series: ri as u32,
                    candidate: ci as u32,
                    len: c.instances.len() as u32,
                });
            }
        }
    }
    (out, locs)
}

/// First three values of `ImageType` (pixel origin, original/derived, image type). The rest is
/// vendor-specific and is ignored in compatibility comparison.
pub(super) fn image_type_head(s: &str) -> &str {
    let mut seen = 0;
    for (i, b) in s.bytes().enumerate() {
        if b == b'\\' {
            seen += 1;
            if seen == 3 {
                return &s[..i];
            }
        }
    }
    s
}

pub(super) fn has_token(s: &str, tok: &str) -> bool {
    s.split('\\').any(|t| t.trim() == tok)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Axis {
    Temporal,
    Echo,
    Diffusion,
    /// None is free: fragment merge key.
    Fixed,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct RestKey<'a> {
    study: u32,
    series: u32,
    sop: Option<&'a str>,
    modality: Option<&'a str>,
    frame: Option<&'a str>,
    shape: [u16; 7],
    photo: &'a str,
    head: &'a str,
    decodable: bool,
    echo: Option<i64>,
    temporal: Option<i64>,
    b: Option<i64>,
}

pub(super) fn rest_key<'a>(c: &Cand<'a>, axis: Axis) -> RestKey<'a> {
    let s = &c.rec.signature;
    RestKey {
        study: c.study,
        series: c.series,
        sop: s.sop_class.as_deref(),
        modality: s.modality.as_deref(),
        frame: s.frame_of_reference.as_deref(),
        shape: [
            s.rows,
            s.columns,
            s.samples_per_pixel,
            s.bits_allocated,
            s.bits_stored,
            s.high_bit,
            s.pixel_representation,
        ],
        photo: &s.photometric,
        head: image_type_head(&s.image_type),
        decodable: s.decodable_pixels,
        echo: (axis != Axis::Echo).then_some(s.echo_number).flatten(),
        temporal: (axis != Axis::Temporal)
            .then_some(s.temporal_position)
            .flatten(),
        b: (axis != Axis::Diffusion)
            .then(|| s.diffusion_b_value.map(|v| (v * 1000.0).round() as i64))
            .flatten(),
    }
}
