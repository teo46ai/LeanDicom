//! Numeric references: expected values were calculated by hand.

use lean_geometry::roi::{Scale, contains, members, statistics};
use lean_geometry::{
    PixelPoint, PixelSpacing, RoiError, RoiShape, Stats, angle_degrees, distance_mm,
    is_simple_polygon, polygon_area_mm2,
};

fn p(col: f64, row: f64) -> PixelPoint {
    PixelPoint::new(col, row)
}

const NEVER: fn() -> bool = || false;

fn close(a: f64, b: f64) {
    assert!((a - b).abs() <= 1e-9 * b.abs().max(1.0), "{a} != {b}");
}

fn check(s: Stats, count: u64, mean: f64, min: f64, max: f64, sd: f64) {
    assert_eq!(s.count, count);
    close(s.mean, mean);
    close(s.min, min);
    close(s.max, max);
    close(s.sd, sd);
}

/// Reference A: spacing [2 mm row, 0.5 mm column].
#[test]
fn reference_a_anisotropic_geometry() {
    let spacing = PixelSpacing::new(2.0, 0.5);
    let (a, b) = (p(1.0, 1.0), p(7.0, 3.0));
    // dx=6 px → 3 mm, dy=2 px → 4 mm.
    close(distance_mm(a, b, spacing).unwrap(), 5.0);
    let rectangle = [p(1.0, 1.0), p(7.0, 1.0), p(7.0, 3.0), p(1.0, 3.0)];
    close(polygon_area_mm2(&rectangle, spacing).unwrap(), 12.0);
    // The ellipse area is π/4 times the same box.
    close(
        12.0 * std::f64::consts::PI / 4.0,
        3.0 * std::f64::consts::PI,
    );
}

/// Angles at unequal spacing: pixel angle 45°, physical angle atan(dy·2 / dx·0.5).
#[test]
fn angles_with_unequal_spacing() {
    let spacing = PixelSpacing::new(2.0, 0.5);
    let vertex = p(0.0, 0.0);
    let flat = p(4.0, 0.0);
    close(
        angle_degrees(flat, vertex, p(4.0, 1.0), spacing).unwrap(),
        45.0,
    );
    close(
        angle_degrees(flat, vertex, p(1.0, 1.0), spacing).unwrap(),
        4.0_f64.atan().to_degrees(),
    );
    close(
        angle_degrees(flat, vertex, p(0.0, 7.0), spacing).unwrap(),
        90.0,
    );
    close(
        angle_degrees(flat, vertex, p(-4.0, 0.0), spacing).unwrap(),
        180.0,
    );
    assert_eq!(angle_degrees(vertex, vertex, flat, spacing), None);
    // Cobb: directed angle 120° → 60°.
    let one = PixelSpacing::new(1.0, 1.0);
    let a = angle_degrees(p(1.0, 0.0), vertex, p(-0.5, 0.75_f64.sqrt()), one).unwrap();
    close(a, 120.0);
    close(a.min(180.0 - a), 60.0);
}

#[test]
fn invalid_polygons() {
    assert!(!is_simple_polygon(&[p(0.0, 0.0), p(1.0, 1.0)]));
    assert!(!is_simple_polygon(&[p(0.0, 0.0), p(1.0, 1.0), p(2.0, 2.0)]));
    assert!(!is_simple_polygon(&[
        p(0.0, 0.0),
        p(2.0, 2.0),
        p(2.0, 0.0),
        p(0.0, 2.0)
    ]));
    assert!(!is_simple_polygon(&[
        p(0.0, 0.0),
        p(2.0, 0.0),
        p(2.0, 0.0),
        p(0.0, 2.0)
    ]));
    assert!(!is_simple_polygon(&[
        p(0.0, 0.0),
        p(f64::NAN, 0.0),
        p(0.0, 2.0)
    ]));
    assert!(is_simple_polygon(&[p(0.0, 0.0), p(2.0, 0.0), p(0.0, 2.0)]));
}

fn all() -> RoiShape<'static> {
    RoiShape::Rectangle(p(0.0, 0.0), p(2.0, 2.0))
}

/// Reference B: 2×2 [0,1,2,3], slope 2, intercept −1 → [−1, 1, 3, 5].
#[test]
fn reference_b_statistics() {
    let pixels = [0_i16, 1, 2, 3];
    let mut scale = Scale {
        slope: 2.0,
        intercept: -1.0,
        padding: None,
    };
    let s = statistics(&pixels, 2, 2, all(), scale, NEVER).unwrap();
    check(s, 4, 2.0, -1.0, 5.0, 5.0_f64.sqrt());
    scale.padding = Some((0, 0));
    let s = statistics(&pixels, 2, 2, all(), scale, NEVER).unwrap();
    check(s, 3, 3.0, 1.0, 5.0, (8.0_f64 / 3.0).sqrt());
    let one = RoiShape::Rectangle(p(1.0, 1.0), p(2.0, 2.0));
    let s = statistics(&pixels, 2, 2, one, scale, NEVER).unwrap();
    check(s, 1, 5.0, 5.0, 5.0, 0.0);
    scale.padding = Some((0, 3));
    assert_eq!(
        statistics(&pixels, 2, 2, all(), scale, NEVER),
        Err(RoiError::Empty)
    );
}

#[test]
fn stored_types_slopes_and_extremes() {
    // Signed 12-bit range.
    let s = statistics(
        &[-2048_i16, 2047, -2048, 2047],
        2,
        2,
        all(),
        Scale::default(),
        NEVER,
    )
    .unwrap();
    check(s, 4, -0.5, -2048.0, 2047.0, 2047.5);
    let s = statistics(
        &[0_u16, 65535, 0, 65535],
        2,
        2,
        all(),
        Scale::default(),
        NEVER,
    )
    .unwrap();
    check(s, 4, 32767.5, 0.0, 65535.0, 32767.5);
    // Fractional negative slope: the smallest stored value becomes the largest modality value.
    let scale = Scale {
        slope: -0.5,
        intercept: 10.0,
        padding: None,
    };
    let s = statistics(&[0_u8, 2, 4, 6], 2, 2, all(), scale, NEVER).unwrap();
    check(s, 4, 8.5, 7.0, 10.0, 1.25_f64.sqrt());
    // Very large offset: small differences are not lost (Welford).
    let scale = Scale {
        slope: 1.0,
        intercept: 1e12,
        padding: None,
    };
    let s = statistics(&[0_u8, 1, 2, 3], 2, 2, all(), scale, NEVER).unwrap();
    assert_eq!(s.count, 4);
    assert!((s.sd - 1.25_f64.sqrt()).abs() < 1e-6, "{}", s.sd);
    let scale = Scale {
        slope: f64::MAX,
        intercept: f64::MAX,
        padding: None,
    };
    assert_eq!(
        statistics(&[1_u8, 2, 3, 4], 2, 2, all(), scale, NEVER),
        Err(RoiError::Overflow)
    );
    // Padding range in the stored domain, ends included.
    let scale = Scale {
        padding: Some((-2000, -1000)),
        ..Scale::default()
    };
    let s = statistics(&[-2000_i16, -1000, -999, -2001], 2, 2, all(), scale, NEVER).unwrap();
    check(s, 2, -1500.0, -2001.0, -999.0, 501.0);
}

#[test]
fn outside_partial_tiny_missing_and_canceled() {
    let pixels = [0_i16, 1, 2, 3];
    let scale = Scale::default();
    let outside = RoiShape::Rectangle(p(10.0, 10.0), p(20.0, 20.0));
    assert_eq!(
        statistics(&pixels, 2, 2, outside, scale, NEVER),
        Err(RoiError::Empty)
    );
    let left = RoiShape::Rectangle(p(-100.0, -100.0), p(1.0, 100.0));
    let s = statistics(&pixels, 2, 2, left, scale, NEVER).unwrap();
    check(s, 2, 1.0, 0.0, 2.0, 1.0);
    // Tiny ROI that does not contain the center, and zero width.
    for shape in [
        RoiShape::Rectangle(p(0.1, 0.1), p(0.4, 0.4)),
        RoiShape::Rectangle(p(0.5, 0.0), p(0.5, 2.0)),
        RoiShape::Ellipse(p(0.0, 0.0), p(0.0, 2.0)),
    ] {
        assert_eq!(
            statistics(&pixels, 2, 2, shape, scale, NEVER),
            Err(RoiError::Empty)
        );
    }
    assert_eq!(
        statistics(&pixels, 3, 2, all(), scale, NEVER),
        Err(RoiError::Missing)
    );
    assert_eq!(
        statistics(&pixels, 2, 2, all(), scale, || true),
        Err(RoiError::Canceled)
    );
}

/// Edge and corner equality: rectangle and ellipse include them; polygon includes top/left,
/// excludes bottom/right.
#[test]
fn edge_rules() {
    let r = RoiShape::Rectangle(p(2.5, 2.5), p(0.5, 0.5));
    for q in [p(0.5, 0.5), p(2.5, 2.5), p(2.5, 1.0)] {
        assert!(contains(r, q), "{q:?}");
    }
    assert!(!contains(r, p(2.5000001, 1.0)));
    let e = RoiShape::Ellipse(p(0.0, 0.0), p(4.0, 2.0));
    for q in [p(0.0, 1.0), p(4.0, 1.0), p(2.0, 0.0), p(2.0, 2.0)] {
        assert!(contains(e, q), "{q:?}");
    }
    assert!(!contains(e, p(0.0, 0.0)));
    let square = [p(0.5, 0.5), p(2.5, 0.5), p(2.5, 2.5), p(0.5, 2.5)];
    let s = RoiShape::Polygon(&square);
    assert!(contains(s, p(0.5, 0.5)));
    assert!(contains(s, p(0.5, 1.5)));
    assert!(!contains(s, p(2.5, 1.5)));
    assert!(!contains(s, p(1.5, 2.5)));
}

/// The row-scan optimization gives exactly the same set as point-by-point membership.
#[test]
fn scan_matches_pointwise_membership() {
    const W: usize = 23;
    const H: usize = 19;
    let pixels: Vec<u16> = (0..W * H).map(|i| (i * 7919 % 4093) as u16).collect();
    let mut seed = 0x2545_f491_u64;
    let mut next = move |scale: f64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        // A half-pixel grid often produces edge equality.
        ((seed % ((scale as u64 + 6) * 2)) as f64) / 2.0 - 3.0
    };
    for round in 0..600 {
        let points: Vec<PixelPoint> = (0..3 + round % 5)
            .map(|_| p(next(W as f64), next(H as f64)))
            .collect();
        for shape in [
            RoiShape::Polygon(&points),
            RoiShape::Rectangle(points[0], points[1]),
            RoiShape::Ellipse(points[0], points[1]),
        ] {
            let mut naive = Vec::new();
            for y in 0..H {
                for x in 0..W {
                    if contains(shape, p(x as f64 + 0.5, y as f64 + 0.5)) {
                        naive.push(y * W + x);
                    }
                }
            }
            assert_eq!(set(W, H, shape), naive, "{shape:?}");
            let naive: Vec<f64> = naive.iter().map(|&i| f64::from(pixels[i])).collect();
            match statistics(&pixels, W, H, shape, Scale::default(), NEVER) {
                Ok(s) => {
                    assert_eq!(s.count as usize, naive.len(), "{shape:?}");
                    close(s.mean, naive.iter().sum::<f64>() / naive.len() as f64);
                }
                Err(e) => assert_eq!((e, naive.len()), (RoiError::Empty, 0), "{shape:?}"),
            }
        }
    }
}

fn set(columns: usize, rows: usize, shape: RoiShape) -> Vec<usize> {
    let mut out = Vec::new();
    members(columns, rows, shape, NEVER, |run| out.extend(run)).expect("tarama");
    out
}

fn drawn(mask: &[&str]) -> Vec<usize> {
    mask.concat()
        .bytes()
        .enumerate()
        .filter_map(|(i, c)| (c == b'#').then_some(i))
        .collect()
}

/// Hand-drawn expected mask: ellipse (1,1)–(7,5).
#[test]
fn hand_drawn_ellipse_mask() {
    let want = drawn(&[
        "........", "..####..", ".######.", ".######.", "..####..", "........",
    ]);
    for (a, b) in [(p(1.0, 1.0), p(7.0, 5.0)), (p(7.0, 5.0), p(1.0, 1.0))] {
        assert_eq!(set(8, 6, RoiShape::Ellipse(a, b)), want);
    }
}

/// Difference found by the C++/Qt comparison: `QRectF` stores width, and the center becomes `left +
/// width / 2`. If the average of the corners is taken, pixel (3,1) is counted as an extra member.
#[test]
fn qt_rectangle_arithmetic_at_one_ulp() {
    let shape = RoiShape::Ellipse(
        p(1.500_000_000_000_000_2, 1.500_000_000_000_000_2),
        p(5.500_000_000_000_001, 4.500_000_000_000_001),
    );
    assert!(!set(8, 8, shape).contains(&(8 + 3)));
    assert!(!contains(shape, p(3.5, 1.5)));
}
