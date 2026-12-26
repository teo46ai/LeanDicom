//! Image placement and toolbar overflow. Units are physical pixels.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn contains(&self, p: (f64, f64)) -> bool {
        p.0 >= self.x && p.1 >= self.y && p.0 < self.x + self.w && p.1 < self.y + self.h
    }
}

/// The user view: `zoom` is a factor on the fit scale, `pan` is the offset from the center.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub zoom: f64,
    pub pan: (f64, f64),
}

impl Default for View {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: (0.0, 0.0),
        }
    }
}

/// Image orientation (C++ `DisplayOrientation` + the fine rotation in degrees; 90° / flip keeps the
/// fine angle). `[a b; c d]` carries the source axes to the screen axes; rotation and flipping are
/// applied in screen space (`display_orientation.h:14-17`). `fine` is −180…180 degrees, clockwise
/// (`fine_rotation_math.h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Turn {
    pub a: i8,
    pub b: i8,
    pub c: i8,
    pub d: i8,
    pub fine: i32,
}

impl Default for Turn {
    fn default() -> Self {
        Self {
            a: 1,
            b: 0,
            c: 0,
            d: 1,
            fine: 0,
        }
    }
}

impl Turn {
    pub fn rotate_right(self) -> Self {
        Self {
            a: -self.c,
            b: -self.d,
            c: self.a,
            d: self.b,
            fine: self.fine,
        }
    }
    pub fn rotate_left(self) -> Self {
        Self {
            a: self.c,
            b: self.d,
            c: -self.a,
            d: -self.b,
            fine: self.fine,
        }
    }
    pub fn mirror_horizontal(self) -> Self {
        Self {
            a: -self.a,
            b: -self.b,
            ..self
        }
    }
    pub fn mirror_vertical(self) -> Self {
        Self {
            c: -self.c,
            d: -self.d,
            ..self
        }
    }
    /// Source to screen `[a, b, c, d]` (C++ `FineRotation::compose`).
    pub fn matrix(&self) -> [f64; 4] {
        let (a, b, c, d) = (
            f64::from(self.a),
            f64::from(self.b),
            f64::from(self.c),
            f64::from(self.d),
        );
        if self.fine == 0 {
            return [a, b, c, d];
        }
        let r = f64::from(self.fine.clamp(-180, 180)).to_radians();
        let (s, k) = r.sin_cos();
        [k * a - s * c, k * b - s * d, s * a + k * c, s * b + k * d]
    }
}

/// C++ `FineRotation::dragDegrees`: the angle between two vectors (screen y down; clockwise is
/// positive).
pub fn drag_degrees(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 * b.1 - a.1 * b.0)
        .atan2(a.0 * b.0 + a.1 * b.1)
        .to_degrees()
}

/// C++ `FineRotation::normalizedDegrees`: an integer in −180…180.
pub fn normalized_degrees(d: f64) -> i32 {
    // IEEE `remainder`: a half value is rounded to even (180 → 180).
    let r = d - 360.0 * (d / 360.0).round_ties_even();
    r.round() as i32
}

/// When the orientation changes, the source point at the center of the image area stays in place
/// (C++ `setOrientation`): `pan' = M' Mᵀ pan`.
pub fn keep_center(pan: (f64, f64), before: [f64; 4], after: [f64; 4]) -> (f64, f64) {
    let l = (
        before[0] * pan.0 + before[2] * pan.1,
        before[1] * pan.0 + before[3] * pan.1,
    );
    (
        after[0] * l.0 + after[1] * l.1,
        after[2] * l.0 + after[3] * l.1,
    )
}

/// Fit with an orientation: the box of the rotated image fits the area; zoom is relative to the
/// unrotated fit (C++ `FineRotation::fitZoom`).
pub fn fit_turned(viewport: Rect, image: (f64, f64), m: [f64; 4]) -> View {
    let turned = (
        m[0].abs() * image.0 + m[1].abs() * image.1,
        m[2].abs() * image.0 + m[3].abs() * image.1,
    );
    let base = fit_scale(viewport, image);
    View {
        zoom: if base > 0.0 {
            (fit_scale(viewport, turned) / base).clamp(0.05, 40.0)
        } else {
            1.0
        },
        pan: (0.0, 0.0),
    }
}

/// Size of the image with its physical aspect ratio preserved (including pixel spacing), in source
/// pixel units.
pub fn shape(columns: u32, rows: u32, spacing_column: f64, spacing_row: f64) -> (f64, f64) {
    let aspect = if spacing_column > 0.0 && spacing_row > 0.0 {
        spacing_row / spacing_column
    } else {
        1.0
    };
    (f64::from(columns), f64::from(rows) * aspect)
}

pub fn fit_scale(viewport: Rect, image: (f64, f64)) -> f64 {
    (viewport.w / image.0).min(viewport.h / image.1).max(0.0)
}

/// Rectangle of the image on screen.
pub fn placed(viewport: Rect, image: (f64, f64), view: View) -> Rect {
    let scale = fit_scale(viewport, image) * view.zoom;
    let (w, h) = (image.0 * scale, image.1 * scale);
    // Snapping to whole pixels prevents a half-pixel shift at 1:1 scale.
    Rect {
        x: (viewport.x + (viewport.w - w) / 2.0 + view.pan.0).round(),
        y: (viewport.y + (viewport.h - h) / 2.0 + view.pan.1).round(),
        w: w.round(),
        h: h.round(),
    }
}

/// Zoom such that the image point under `anchor` stays fixed (C++ `applyZoomAt`, 0.05–40).
pub fn zoom_at(view: View, viewport: Rect, anchor: (f64, f64), factor: f64) -> View {
    let zoom = (view.zoom * factor).clamp(0.05, 40.0);
    let f = zoom / view.zoom;
    let center = (viewport.x + viewport.w / 2.0, viewport.y + viewport.h / 2.0);
    View {
        zoom,
        pan: (
            anchor.0 - center.0 - (anchor.0 - center.0 - view.pan.0) * f,
            anchor.1 - center.1 - (anchor.1 - center.1 - view.pan.1) * f,
        ),
    }
}

/// Source pixel = screen pixel.
pub fn native(viewport: Rect, image: (f64, f64)) -> View {
    let fit = fit_scale(viewport, image);
    View {
        zoom: if fit > 0.0 {
            (1.0 / fit).clamp(0.05, 40.0)
        } else {
            1.0
        },
        pan: (0.0, 0.0),
    }
}

/// Fit and center the selected area with a 12 px margin (MOU-BZ-03).
pub fn box_zoom(view: View, viewport: Rect, a: (f64, f64), b: (f64, f64)) -> Option<View> {
    let (w, h) = ((a.0 - b.0).abs(), (a.1 - b.1).abs());
    if w < 4.0 || h < 4.0 {
        return None;
    }
    let factor = ((viewport.w - 24.0) / w).min((viewport.h - 24.0) / h);
    if factor <= 0.0 {
        return None;
    }
    let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let zoomed = zoom_at(view, viewport, mid, factor);
    let center = (viewport.x + viewport.w / 2.0, viewport.y + viewport.h / 2.0);
    Some(View {
        zoom: zoomed.zoom,
        pan: (
            zoomed.pan.0 + center.0 - mid.0,
            zoomed.pan.1 + center.1 - mid.1,
        ),
    })
}

/// A single-row toolbar: which items are visible. The item with the smallest `rank` overflows last.
/// The order is kept; if anything overflows, room is reserved for a "more" button of width `more`.
pub fn visible(available: f32, widths: &[f32], ranks: &[u8], more: f32) -> Vec<bool> {
    if widths.iter().sum::<f32>() <= available {
        return vec![true; widths.len()];
    }
    let mut order: Vec<usize> = (0..widths.len()).collect();
    order.sort_by_key(|&i| (ranks[i], i));
    let mut shown = vec![false; widths.len()];
    let mut used = more;
    for i in order {
        if used + widths[i] > available {
            break;
        }
        used += widths[i];
        shown[i] = true;
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The group of C++ `DisplayOrientation`: four right turns, two flips, and right + left are the
    /// identity; a fine angle of 90° = a right turn; the canvas ↔ screen round trip of an oriented
    /// quad and the corner positions.
    #[test]
    fn turn_follows_the_cpp_orientation_group() {
        let id = Turn::default();
        let r = id.rotate_right();
        assert_eq!(r.matrix(), [0.0, -1.0, 1.0, 0.0]);
        assert_eq!(r.rotate_right().rotate_right().rotate_right(), id);
        assert_eq!(r.rotate_left(), id);
        assert_eq!(id.mirror_horizontal().mirror_horizontal(), id);
        assert_eq!(id.mirror_vertical().mirror_vertical(), id);
        // In screen space: flip then turn ≠ turn then flip.
        assert_ne!(
            id.mirror_horizontal().rotate_right(),
            id.rotate_right().mirror_horizontal()
        );
        let fine = Turn { fine: 90, ..id }.matrix();
        for (a, b) in fine.iter().zip(r.matrix()) {
            assert!((a - b).abs() < 1e-12);
        }
        let quad = crate::gpu::ImageQuad {
            rect: Rect {
                x: 100.0,
                y: 50.0,
                w: 200.0,
                h: 100.0,
            },
            clip: Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            },
            smooth: false,
            turn: r.matrix(),
        };
        let size = (20.0, 10.0);
        // 90° to the right: the top-left corner of the source goes to the top right on screen.
        let tl = quad.to_screen((0.0, 0.0), size);
        assert_eq!(tl, (250.0, 0.0));
        let back = quad
            .to_canvas(quad.to_screen((3.25, 7.5), size), size)
            .unwrap();
        assert!((back.0 - 3.25).abs() < 1e-9 && (back.1 - 7.5).abs() < 1e-9);
        let b = quad.bounds();
        assert_eq!((b.x, b.y, b.w, b.h), (150.0, 0.0, 100.0, 200.0));
        // The center is kept: pan rotates.
        assert_eq!(
            keep_center((10.0, 0.0), id.matrix(), r.matrix()),
            (0.0, 10.0)
        );
        // Fit is relative to the rotated box.
        let v = fit_turned(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 400.0,
            },
            (400.0, 200.0),
            r.matrix(),
        );
        assert!((v.zoom - 1.0).abs() < 1e-12);
        // C++ `dragDegrees` / `normalizedDegrees` (IEEE remainder).
        assert!((drag_degrees((1.0, 0.0), (0.0, 1.0)) - 90.0).abs() < 1e-12);
        assert_eq!(normalized_degrees(180.0), 180);
        assert_eq!(normalized_degrees(-180.0), -180);
        assert_eq!(normalized_degrees(190.0), -170);
        assert_eq!(
            normalized_degrees(540.0),
            -180,
            "IEEE: 1.5 rounds to even (2)"
        );
        assert_eq!(normalized_degrees(-44.6), -45);
    }

    const VP: Rect = Rect {
        x: 100.0,
        y: 50.0,
        w: 800.0,
        h: 600.0,
    };

    fn image_point(view: View, p: (f64, f64)) -> (f64, f64) {
        let r = placed(VP, (512.0, 512.0), view);
        ((p.0 - r.x) / r.w, (p.1 - r.y) / r.h)
    }

    #[test]
    fn aspect_uses_spacing_and_fit_keeps_it() {
        let s = shape(100, 50, 1.0, 2.0);
        assert_eq!(s, (100.0, 100.0));
        let r = placed(VP, s, View::default());
        assert_eq!((r.w, r.h), (600.0, 600.0));
        assert_eq!((r.x, r.y), (200.0, 50.0));
    }

    #[test]
    fn zoom_keeps_the_anchored_image_point() {
        let anchor = (300.0, 200.0);
        let before = image_point(View::default(), anchor);
        let after = image_point(zoom_at(View::default(), VP, anchor, 2.0), anchor);
        assert!((before.0 - after.0).abs() < 2e-3 && (before.1 - after.1).abs() < 2e-3);
    }

    #[test]
    fn native_scale_is_one_to_one() {
        let r = placed(VP, (512.0, 512.0), native(VP, (512.0, 512.0)));
        assert_eq!((r.w, r.h), (512.0, 512.0));
    }

    #[test]
    fn box_zoom_centres_selection() {
        let v = box_zoom(View::default(), VP, (400.0, 250.0), (500.0, 350.0)).unwrap();
        assert!((v.zoom - 5.76).abs() < 1e-9);
        assert!(box_zoom(View::default(), VP, (1.0, 1.0), (2.0, 2.0)).is_none());
    }

    #[test]
    fn overflow_drops_low_priority_first_and_reserves_more_button() {
        let shown = visible(100.0, &[30.0, 30.0, 30.0, 30.0], &[0, 2, 1, 3], 20.0);
        assert_eq!(shown, [true, false, true, false]);
        assert_eq!(visible(500.0, &[30.0, 30.0], &[0, 1], 20.0), [true, true]);
    }

    #[test]
    fn letterbox_keeps_first_and_last_pixel_inside_and_centred() {
        // A square image in a wide area: margins at the sides; it fits exactly vertically.
        let vp = Rect {
            x: 10.0,
            y: 20.0,
            w: 901.0,
            h: 500.0,
        };
        let r = placed(vp, (512.0, 512.0), View::default());
        assert_eq!(
            (r.y, r.h),
            (vp.y, vp.h),
            "first and last row are in the area"
        );
        assert_eq!(r.w, 500.0);
        let (left, right) = (r.x - vp.x, vp.x + vp.w - (r.x + r.w));
        assert!((left - right).abs() <= 1.0, "centered: {left} {right}");
        assert_eq!(r.x.fract(), 0.0, "snaps to whole pixels");
    }
}
