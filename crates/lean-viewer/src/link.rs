//! Link state between panes (sync, temporary group, reference region) and line calculation. The
//! geometry is in `lean_geometry::navigation`; here there is only session state and no pixel work.

use lean_geometry::navigation::{self, Frame};
use lean_geometry::{ImagePlane, intersect_planes, planes_parallel};

/// Largest movement allowed in a stationary Ctrl click, logical pixels (5.0 in C++).
pub const CTRL_CLICK_SLOP: f64 = 5.0;
/// Both screen dimensions of the Alt region must be at least this much, logical pixels.
pub const REGION_MIN: f64 = 4.0;

/// A rectangle in canvas (pixel edge) coordinates in the source pane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Region {
    pub pane: u64,
    pub first: (f64, f64),
    pub second: (f64, f64),
}

#[derive(Debug, Clone)]
pub struct Link {
    /// Tab: equal slice steps in the same plane.
    pub sync: bool,
    /// L: reference lines.
    pub lines: bool,
    /// Temporary Ctrl group (pane identities). All panes if empty.
    pub group: Vec<u64>,
    /// Ctrl click candidate: pane identity and press point.
    pub ctrl: Option<(u64, (f64, f64))>,
    /// An Alt selection in progress.
    pub selecting: Option<Region>,
    pub region: Option<Region>,
}

impl Default for Link {
    fn default() -> Self {
        Self {
            sync: false,
            lines: true,
            group: Vec::new(),
            ctrl: None,
            selecting: None,
            region: None,
        }
    }
}

impl Link {
    pub fn toggle_member(&mut self, pane: u64) {
        match self.group.iter().position(|&p| p == pane) {
            Some(at) => {
                self.group.remove(at);
            }
            None => self.group.push(pane),
        }
    }

    pub fn member(&self, pane: u64) -> bool {
        self.group.contains(&pane)
    }

    /// Only between members while there is a group.
    pub fn linked(&self, source: u64, target: u64) -> bool {
        self.group.is_empty() || (self.member(source) && self.member(target))
    }
}

/// New slice of a sync receiver: clamped at its own limit; both the current slice and the one to go
/// to must be in the same family as the source. `None` if it will not move.
pub fn sync_target<'a>(
    source: &ImagePlane,
    plane_at: impl Fn(usize) -> Option<&'a ImagePlane>,
    current: usize,
    count: usize,
    steps: i64,
) -> Option<usize> {
    let last = count.checked_sub(1)?;
    let next = (current as i64).saturating_add(steps).clamp(0, last as i64) as usize;
    let same = |i| plane_at(i).is_some_and(|p| navigation::same_family(source, p));
    (next != current && same(current) && same(next)).then_some(next)
}

/// What to draw in a target pane; everything in canvas (pixel edge) coordinates.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Overlay {
    /// Reference line (turquoise, with a P number).
    pub line: Option<[(f64, f64); 2]>,
    /// The intersection segment that corresponds to the Alt region.
    pub highlight: Option<[(f64, f64); 2]>,
    /// The selection frame on the source, or its projection in a coplanar target.
    pub outline: Option<[(f64, f64); 4]>,
}

pub fn corners(first: (f64, f64), second: (f64, f64)) -> [(f64, f64); 4] {
    let (l, r) = (first.0.min(second.0), first.0.max(second.0));
    let (t, b) = (first.1.min(second.1), first.1.max(second.1));
    [(l, t), (r, t), (r, b), (l, b)]
}

/// The trace of the active source in another pane. The SHOWN slice of both sides is given.
pub fn overlay(
    (source, source_frame): (&ImagePlane, Frame),
    (target, target_frame): (&ImagePlane, Frame),
    lines: bool,
    selection: Option<((f64, f64), (f64, f64))>,
) -> Overlay {
    let mut out = Overlay::default();
    if (!lines && selection.is_none()) || !navigation::registered(source_frame, target_frame) {
        return out;
    }
    if let Some((first, second)) = selection
        && planes_parallel(source, target)
    {
        out.outline = navigation::coplanar_region(source, target, first, second);
        return out;
    }
    let edge = |l: lean_geometry::PixelLine| {
        [
            (l.a.col + 0.5, l.a.row + 0.5),
            (l.b.col + 0.5, l.b.row + 0.5),
        ]
    };
    if lines && !navigation::same_family(source, target) {
        out.line = intersect_planes(source, target).map(edge);
    }
    if let Some((first, second)) = selection {
        out.highlight = navigation::selected_segment(source, target, first, second).map(edge);
    }
    out
}

/// Snaps a horizontal / vertical line that looks oblique only through numeric noise to the pixel
/// center (device pixels).
pub fn stable_line([mut a, mut b]: [(f64, f64); 2]) -> [(f64, f64); 2] {
    let (dx, dy) = ((a.0 - b.0).abs(), (a.1 - b.1).abs());
    if dx <= 0.05 && dy > 0.05 {
        a.0 = ((a.0 + b.0) * 0.5).floor() + 0.5;
        b.0 = a.0;
    } else if dy <= 0.05 && dx > 0.05 {
        a.1 = ((a.1 + b.1) * 0.5).floor() + 0.5;
        b.1 = a.1;
    }
    [a, b]
}

#[cfg(test)]
mod tests {
    use super::*;
    use lean_geometry::{PatientPoint, PixelSpacing, Vec3};

    fn plane(z: f64, x: Vec3, y: Vec3) -> ImagePlane {
        ImagePlane::new(
            PatientPoint(Vec3::new(0.0, 0.0, z)),
            x,
            y,
            PixelSpacing {
                column: 1.0,
                row: 1.0,
            },
            10,
            10,
        )
        .expect("plane")
    }

    #[test]
    fn group_toggles_and_restricts_only_when_not_empty() {
        let mut link = Link::default();
        assert!(link.lines && !link.sync && link.linked(1, 2));
        link.toggle_member(1);
        link.toggle_member(3);
        assert!(link.linked(1, 3) && !link.linked(1, 2) && !link.linked(2, 1));
        link.toggle_member(1);
        link.toggle_member(3);
        assert!(link.linked(2, 4));
    }

    #[test]
    fn synced_step_is_raw_clamped_and_family_checked() {
        let (x, y) = (Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0));
        let axial = plane(0.0, x, y);
        let sagittal = plane(0.0, y, Vec3::new(0.0, 0.0, -1.0));
        // 0..=3 axial, 4 localizer (sagittal).
        let stack = [axial, axial, axial, axial, sagittal];
        let go =
            |current, steps| sync_target(&axial, |i| stack.get(i), current, stack.len(), steps);
        assert_eq!(go(0, 2), Some(2));
        assert_eq!(go(1, 5), None, "the clamped target is in another family");
        assert_eq!(go(3, -9), Some(0));
        assert_eq!(go(0, -1), None, "does not move at the limit");
        assert_eq!(go(4, -2), None, "the current slice is in another family");
    }

    #[test]
    fn almost_vertical_lines_snap_but_oblique_ones_do_not() {
        let [a, b] = stable_line([(10.2, 0.0), (10.23, 50.0)]);
        assert_eq!((a.0, b.0), (10.5, 10.5));
        let oblique = [(10.0, 0.0), (11.0, 50.0)];
        assert_eq!(stable_line(oblique), oblique);
    }
}
