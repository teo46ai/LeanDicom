//! Distance and area measurement in world coordinates (C++ `MprCanvas::Measurement`).
//!
//! The measurement is stored in patient coordinates; it has no relation to screen pixels, zoom,
//! panning or sampling resolution. It is visible only on the same plane normal and within <0.001 mm
//! of the plane. Because the normal changes when the plane rotates, the measurement is not carried
//! to another plane; it is only hidden.

use lean_geometry::{PixelPoint, PixelSpacing, Vec3, is_simple_polygon, polygon_area_mm2};

use crate::plane::Sampling;
use crate::triad::{Basis, VIEW_COUNT};

pub const MAX_PER_VIEW: usize = 256;
pub const MAX_POINTS: usize = 2048;
pub const NORMAL_TOLERANCE: f64 = 1e-6;
pub const PLANE_TOLERANCE_MM: f64 = 1e-3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    None,
    Distance,
    Area,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Measurement {
    pub tool: Tool,
    /// The base and one point of the plane where the measurement was made.
    pub basis: Basis,
    pub a: Vec3,
    pub b: Vec3,
    pub points: Vec<Vec3>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    TooSmall,
    SelfIntersecting,
    TooManyPoints,
    Full,
}

impl Reject {
    pub fn message(self) -> &'static str {
        match self {
            Self::TooSmall => "Measurement is too small.",
            Self::SelfIntersecting => {
                "The area outline must not cross itself. Draw a shorter, closed boundary."
            }
            Self::TooManyPoints => "The area outline has too many points.",
            Self::Full => "At most 256 measurements are kept in this viewport.",
        }
    }
}

impl Measurement {
    pub fn new(tool: Tool, basis: Basis, at: Vec3) -> Self {
        Self {
            tool,
            basis,
            a: at,
            b: at,
            points: if tool == Tool::Area {
                vec![at]
            } else {
                Vec::new()
            },
        }
    }

    /// In-plane (u, v) millimeter coordinate; `a` is the start point.
    fn planar(&self, p: Vec3) -> PixelPoint {
        let d = p - self.a;
        PixelPoint::new(d.dot(self.basis.u), d.dot(self.basis.v))
    }

    /// mm (distance) or mm² (area). 0 if invalid.
    pub fn value(&self) -> f64 {
        match self.tool {
            Tool::Distance => (self.b - self.a).length(),
            Tool::Area => {
                let poly: Vec<PixelPoint> = self.points.iter().map(|p| self.planar(*p)).collect();
                polygon_area_mm2(&poly, PixelSpacing::new(1.0, 1.0)).unwrap_or(0.0)
            }
            Tool::None => 0.0,
        }
    }

    pub fn unit(&self) -> &'static str {
        if self.tool == Tool::Area {
            "mm²"
        } else {
            "mm"
        }
    }

    /// Whether it is visible in the published image.
    pub fn visible_on(&self, plane: &Sampling) -> bool {
        (self.basis.normal() - plane.basis.normal()).length() < NORMAL_TOLERANCE
            && (self.a - plane.origin).dot(plane.basis.normal()).abs() < PLANE_TOLERANCE_MM
    }

    /// Adds a point to the area draft (the caller adds it if the pointer has moved at least 2 px on
    /// screen).
    pub fn push_point(&mut self, p: Vec3) -> Result<(), Reject> {
        // The same point is not added twice (the release point may be the same as the last move): a
        // zero-length edge would make the polygon "self-intersecting".
        if self.points.last().is_some_and(|l| (*l - p).length() < 1e-9) {
            return Ok(());
        }
        if self.points.len() >= MAX_POINTS {
            return Err(Reject::TooManyPoints);
        }
        self.points.push(p);
        Ok(())
    }

    /// Accepts the draft or returns the reason.
    pub fn finish(mut self) -> Result<Self, Reject> {
        if self.value() <= 1e-6 {
            return Err(Reject::TooSmall);
        }
        if self.tool == Tool::Area {
            let mut poly: Vec<PixelPoint> = self.points.iter().map(|p| self.planar(*p)).collect();
            if poly.len() > 2 {
                let (f, l) = (poly[0], poly[poly.len() - 1]);
                if (f.col - l.col).hypot(f.row - l.row) < 1e-8 {
                    poly.pop();
                    self.points.pop();
                }
            }
            if poly.len() < 3 || !is_simple_polygon(&poly) {
                return Err(Reject::SelfIntersecting);
            }
            if self.points.len() >= MAX_POINTS {
                return Err(Reject::TooManyPoints);
            }
        }
        Ok(self)
    }
}

/// Measurement lists per viewport and the draft in progress.
#[derive(Debug, Default)]
pub struct Store {
    lists: [Vec<Measurement>; VIEW_COUNT],
    draft: Option<(usize, Measurement)>,
}

impl Store {
    pub fn list(&self, view: usize) -> &[Measurement] {
        &self.lists[view]
    }
    pub fn draft(&self) -> Option<(usize, &Measurement)> {
        self.draft.as_ref().map(|(v, m)| (*v, m))
    }
    pub fn begin(&mut self, view: usize, m: Measurement) {
        self.draft = Some((view, m));
    }
    pub fn draft_mut(&mut self) -> Option<&mut Measurement> {
        self.draft.as_mut().map(|(_, m)| m)
    }
    /// Esc: cancels the incomplete measurement.
    pub fn cancel(&mut self) -> bool {
        self.draft.take().is_some()
    }
    pub fn finish(&mut self) -> Result<(), Reject> {
        let Some((view, m)) = self.draft.take() else {
            return Ok(());
        };
        if self.lists[view].len() >= MAX_PER_VIEW {
            return Err(Reject::Full);
        }
        let done = m.finish()?;
        self.lists[view].push(done);
        Ok(())
    }
    pub fn clear(&mut self) {
        for l in &mut self.lists {
            l.clear();
        }
        self.draft = None;
    }
    pub fn total(&self) -> usize {
        self.lists.iter().map(Vec::len).sum()
    }
    /// If the image is no longer visible (the plane changed), the draft is dropped (C++
    /// `setFrame`).
    pub fn drop_draft_if_hidden(&mut self, view: usize, plane: &Sampling) -> bool {
        if let Some((v, m)) = &self.draft
            && *v == view
            && !m.visible_on(plane)
        {
            self.draft = None;
            return true;
        }
        false
    }
}
