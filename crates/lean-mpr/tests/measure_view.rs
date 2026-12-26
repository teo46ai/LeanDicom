mod common;

use common::*;
use lean_mpr::measure::{Measurement, Reject, Store, Tool};
use lean_mpr::plane::Sampling;
use lean_mpr::triad::{Basis, Triad, anatomical};
use lean_mpr::view::{
    Hit, Map, Rect, ViewState, guides, hit_test, navigation_area, rescale_pan, rotation_angle,
    zoom_at,
};

fn plane() -> Sampling {
    Sampling {
        origin: v(-10.0, -8.0, 4.0),
        basis: anatomical(2),
        dx: 0.5,
        dy: 0.5,
        width: 40,
        height: 32,
    }
}

#[test]
fn distance_is_physical_in_anisotropic_and_oblique_planes() {
    let b = anatomical(2);
    let mut m = Measurement::new(Tool::Distance, b, v(0.0, 0.0, 4.0));
    m.b = v(3.0, 4.0, 4.0);
    assert!((m.value() - 5.0).abs() < 1e-12);
    // Oblique plane: u,v rotated 30°; two points 10 mm apart on the plane.
    let t = {
        let mut t = Triad::new();
        t.rotate_in_view(0, 0.5);
        t
    };
    let ob = t.planes[1];
    let a = v(1.0, 2.0, 3.0);
    let mut m = Measurement::new(Tool::Distance, ob, a);
    m.b = a + ob.u * 6.0 + ob.v * 8.0;
    assert!((m.value() - 10.0).abs() < 1e-9);
}

#[test]
fn area_of_known_polygons_and_self_intersection_rejection() {
    let b = anatomical(2);
    let o = v(0.0, 0.0, 4.0);
    let mut m = Measurement::new(Tool::Area, b, o);
    for p in [(20.0, 0.0), (20.0, 10.0), (0.0, 10.0)] {
        m.push_point(o + b.u * p.0 + b.v * p.1).unwrap();
    }
    m.b = *m.points.last().unwrap();
    assert!(
        (m.value() - 200.0).abs() < 1e-9,
        "20x10 mm rectangle = 200 mm²"
    );
    assert!(m.clone().finish().is_ok());
    // Butterfly (self-intersecting) is rejected.
    let mut bow = Measurement::new(Tool::Area, b, o);
    for p in [(10.0, 10.0), (10.0, 0.0), (0.0, 6.0)] {
        bow.push_point(o + b.u * p.0 + b.v * p.1).unwrap();
    }
    assert_eq!(bow.finish().err(), Some(Reject::SelfIntersecting));
}

#[test]
fn measurement_is_visible_only_on_its_own_plane_and_never_moves_to_another() {
    let p = plane();
    let mut m = Measurement::new(Tool::Distance, p.basis, v(0.0, 0.0, 4.0));
    m.b = v(2.0, 0.0, 4.0);
    assert!(m.visible_on(&p));
    // Other slice (0.5 mm above): not visible.
    let other = Sampling {
        origin: p.origin + v(0.0, 0.0, 0.5),
        ..p
    };
    assert!(!m.visible_on(&other));
    // Visible again when returning to the same position.
    assert!(m.visible_on(&Sampling {
        origin: p.origin + v(0.0, 0.0, 0.0),
        ..p
    }));
    // Plane rotated: the normal differs, so it is not visible even at the same place.
    let mut t = Triad::new();
    t.rotate_in_view(1, 0.3);
    let rot = Sampling {
        basis: t.planes[0],
        ..p
    };
    assert!(!m.visible_on(&rot));
    // A sagittal plane never shows the axial measurement.
    assert!(!m.visible_on(&Sampling {
        basis: anatomical(0),
        ..p
    }));
}

#[test]
fn measurement_value_is_independent_of_zoom_pan_and_resize() {
    let p = plane();
    let area = Rect::new(0.0, 0.0, 640.0, 480.0);
    let mut m = Measurement::new(Tool::Distance, p.basis, v(0.0, 0.0, 4.0));
    m.b = v(7.0, -3.0, 4.0);
    let want = m.value();
    for (zoom, pan) in [
        (1.0, (0.0, 0.0)),
        (4.5, (120.0, -60.0)),
        (0.2, (-300.0, 10.0)),
    ] {
        let st = ViewState { zoom, pan };
        let map = Map::new(area, &p, &st).unwrap();
        // Draw on screen, read back from screen: same patient point, same mm.
        let (sa, sb) = (map.screen_of(m.a), map.screen_of(m.b));
        let (pa, pb) = (map.patient_at(sa), map.patient_at(sb));
        assert!(
            ((pb - pa).length() - want).abs() < 1e-9,
            "zoom {zoom}: {}",
            (pb - pa).length()
        );
    }
}

#[test]
fn escape_cancels_a_half_finished_measurement_and_store_limits_hold() {
    let b = anatomical(2);
    let mut s = Store::default();
    s.begin(0, Measurement::new(Tool::Distance, b, v(0.0, 0.0, 0.0)));
    assert!(s.draft().is_some());
    assert!(s.cancel());
    assert!(s.draft().is_none() && s.total() == 0);
    for n in 0..256 {
        let mut m = Measurement::new(Tool::Distance, b, v(0.0, 0.0, 0.0));
        m.b = v(1.0 + f64::from(n), 0.0, 0.0);
        s.begin(1, m);
        s.finish().unwrap();
    }
    let mut m = Measurement::new(Tool::Distance, b, v(0.0, 0.0, 0.0));
    m.b = v(1.0, 0.0, 0.0);
    s.begin(1, m);
    assert_eq!(s.finish().err(), Some(Reject::Full));
    s.clear();
    assert_eq!(s.total(), 0);
}

#[test]
fn zoom_is_anchored_at_the_cursor_and_clamped() {
    let p = plane();
    let area = Rect::new(0.0, 0.0, 800.0, 600.0);
    let mut st = ViewState::default();
    let at = (250.0, 180.0);
    let before = Map::new(area, &p, &st).unwrap().patient_at(at);
    for _ in 0..5 {
        assert!(zoom_at(&mut st, area, &p, at, 120.0));
    }
    let after = Map::new(area, &p, &st).unwrap().patient_at(at);
    assert!(
        (after - before).length() < 1e-9,
        "point under the cursor stays fixed"
    );
    assert!((st.zoom - (120.0f64 * 0.0015).exp().powi(5)).abs() < 1e-12);
    for _ in 0..100 {
        zoom_at(&mut st, area, &p, at, 120.0);
    }
    assert_eq!(st.zoom, 16.0);
    for _ in 0..200 {
        zoom_at(&mut st, area, &p, at, -120.0);
    }
    assert_eq!(st.zoom, 0.15);
}

#[test]
fn resize_keeps_the_image_in_place_proportionally() {
    let p = plane();
    let old = Rect::new(0.0, 0.0, 400.0, 300.0);
    let new = Rect::new(0.0, 0.0, 800.0, 600.0);
    let mut st = ViewState {
        zoom: 2.0,
        pan: (40.0, -20.0),
    };
    rescale_pan(&mut st, old, new, &p);
    assert!((st.pan.0 - 80.0).abs() < 1e-9 && (st.pan.1 + 40.0).abs() < 1e-9);
}

#[test]
fn guides_hit_testing_and_rotation_follow_the_original_radii() {
    let p = plane();
    let widget = Rect::new(0.0, 0.0, 640.0, 480.0);
    let area = navigation_area(widget, true);
    let st = ViewState::default();
    let map = Map::new(area, &p, &st).unwrap();
    let t = Triad::new();
    let cursor = v(0.0, 0.0, 4.0);
    let gs = guides(&map, 0, cursor, &t, widget, true);
    assert_eq!(
        gs.len(),
        2,
        "sagittal and coronal traces on the axial image"
    );
    let pivot = map.screen_of(cursor);
    // Center: drags the cursor within ≤9 px.
    assert_eq!(
        hit_test(&gs, pivot, (pivot.0 + 5.0, pivot.1 + 4.0), true),
        Hit::Cursor
    );
    // Ring: within 12 px of the end and >14 px from the center.
    let g = gs[0];
    assert_eq!(
        hit_test(&gs, pivot, (g.p1.0 + 4.0, g.p1.1 + 3.0), true),
        Hit::Rotate
    );
    assert_eq!(hit_test(&gs, pivot, (5.0, 5.0), true), Hit::None);
    // Rotation angle: a clockwise increase around the pivot gives a positive signed angle.
    let a = rotation_angle(
        pivot,
        (pivot.0 + 50.0, pivot.1),
        (pivot.0 + 50.0, pivot.1 + 50.0),
    )
    .unwrap();
    assert!((a - std::f64::consts::FRAC_PI_4).abs() < 1e-9);
    assert!(rotation_angle(pivot, (pivot.0 + 5.0, pivot.1), (pivot.0 + 50.0, pivot.1)).is_none());
}

#[test]
fn guide_geometry_matches_the_physical_plane_intersection() {
    // The coronal plane (normal ±y) is the horizontal line y = cursor.y on the axial image.
    let p = plane();
    let widget = Rect::new(0.0, 0.0, 640.0, 480.0);
    let map = Map::new(navigation_area(widget, false), &p, &ViewState::default()).unwrap();
    let t = Triad::new();
    let cursor = v(2.0, 1.5, 4.0);
    let gs = guides(&map, 0, cursor, &t, widget, false);
    let cor = gs.iter().find(|g| g.other == 2).expect("coronal trace");
    assert!((cor.p1.1 - cor.p2.1).abs() < 1e-9, "yatay");
    let want_y = map.screen_of(cursor).1;
    assert!((cor.p1.1 - want_y).abs() < 1e-9);
    let sag = gs.iter().find(|g| g.other == 1).expect("sagittal trace");
    assert!((sag.p1.0 - sag.p2.0).abs() < 1e-9, "dikey");
    assert!((sag.p1.0 - map.screen_of(cursor).0).abs() < 1e-9);
    let _ = Basis {
        u: v(1.0, 0.0, 0.0),
        v: v(0.0, 1.0, 0.0),
    };
}

#[test]
fn releasing_on_the_last_point_does_not_make_a_degenerate_polygon() {
    let b = anatomical(2);
    let o = v(0.0, 0.0, 4.0);
    let mut m = Measurement::new(Tool::Area, b, o);
    for p in [
        (20.0, 0.0),
        (20.0, 10.0),
        (0.0, 10.0),
        (0.0, 1.0),
        (0.0, 1.0),
    ] {
        m.push_point(o + b.u * p.0 + b.v * p.1).unwrap();
    }
    assert_eq!(m.points.len(), 5, "duplicate last point discarded");
    assert!(m.finish().is_ok());
}

/// Screen mapping INDEPENDENT check: pixel center half a pixel inside, zoom factor applied once,
/// mm/px inversely proportional.
#[test]
fn screen_mapping_has_independent_pixel_center_and_single_zoom() {
    let p = plane();
    let area = Rect::new(0.0, 0.0, 640.0, 480.0);
    let m1 = Map::new(area, &p, &ViewState::default()).unwrap();
    // The center of the first pixel is half a pixel width inside the image edge.
    let half = m1.rect.width() / f64::from(p.width) / 2.0;
    assert!((m1.widget_point((0.0, 0.0)).0 - (m1.rect.x0 + half)).abs() < 1e-9);
    assert!((m1.image_point((m1.rect.x0 + half, m1.rect.y0 + half)).0).abs() < 1e-9);
    // Zoom 2: the image becomes twice as large (not four times), mm per pixel halves.
    let m2 = Map::new(
        area,
        &p,
        &ViewState {
            zoom: 2.0,
            pan: (0.0, 0.0),
        },
    )
    .unwrap();
    assert!((m2.rect.width() / m1.rect.width() - 2.0).abs() < 1e-9);
    assert!((m2.mm_per_pixel() * 2.0 - m1.mm_per_pixel()).abs() < 1e-12);
    // 100 screen pixels = 100 · mm/px millimeters (in patient space).
    let (a, b) = (m2.patient_at((100.0, 100.0)), m2.patient_at((200.0, 100.0)));
    assert!(((b - a).length() - 100.0 * m1.mm_per_pixel() / 2.0).abs() < 1e-9);
}

/// Even if the measurement point is on the oblique plane, it is not visible if the NORMAL differs
/// (it is not carried to another plane).
#[test]
fn a_tilted_plane_through_the_same_point_never_shows_the_measurement() {
    let p = plane();
    let mut m = Measurement::new(Tool::Distance, p.basis, p.origin);
    m.b = p.origin + p.basis.u * 3.0;
    assert!(m.visible_on(&p));
    for angle in [1e-3, 0.05, 0.4, 1.2] {
        let mut t = Triad::new();
        t.rotate_in_view(1, angle);
        let tilted = Sampling {
            basis: t.planes[0],
            ..p
        };
        assert!(
            (m.a - tilted.origin).dot(tilted.basis.normal()).abs() < 1e-12,
            "point on the plane"
        );
        assert!(
            !m.visible_on(&tilted),
            "{angle} rad: must not be visible on the oblique plane"
        );
    }
}
