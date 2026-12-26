mod common;

use common::*;
use lean_geometry::{PixelSpacing, VolumeGeometry};
use lean_mpr::plane::{Geo, Sampling, fitted_plane, is_source_aligned, source_plane};
use lean_mpr::reslice::reslice;
use lean_mpr::triad::{Basis, Triad, anatomical};
use lean_volume::Filter;

fn specs() -> Vec<(&'static str, Spec)> {
    let mut a = Spec::axial((24, 20, 12), (0.9, 1.1, 2.5));
    a.signed = true;
    let mut rot = Spec::axial((24, 20, 12), (0.8, 0.8, 3.0));
    let (c, s) = (30f64.to_radians().cos(), 30f64.to_radians().sin());
    rot.x = v(c, s, 0.0);
    rot.y = v(-s, c, 0.0);
    let mut sag = Spec::axial((20, 16, 14), (0.7, 0.7, 5.0));
    sag.x = v(0.0, 1.0, 0.0);
    sag.y = v(0.0, 0.0, -1.0);
    let mut rev = Spec::axial((18, 14, 10), (1.0, 1.0, 2.0));
    rev.reversed = true;
    let mut shear = Spec::axial((18, 14, 10), (1.0, 1.0, 2.0));
    shear.shear = v(0.0, 1.7, 0.0);
    let mut neg = Spec::axial((16, 12, 8), (1.2, 0.6, 1.5));
    neg.slope = -0.75;
    neg.intercept = 300.5;
    vec![
        ("axial-aniso", a),
        ("rot30", rot),
        ("sagittal-source", sag),
        ("reversed", rev),
        ("shear", shear),
        ("negative-slope", neg),
    ]
}

fn samplings(vol: &lean_volume::Volume, spec: &Spec) -> Vec<Sampling> {
    let g = Geo(vol.geometry());
    let mut out = Vec::new();
    let cursor = spec.center();
    let mut t = Triad::new();
    for basis in t.planes {
        out.push(fitted_plane(&g, basis, cursor, 256));
    }
    out.push(source_plane(&g, 2.0, 1));
    out.push(source_plane(&g, 2.4, 2));
    t.rotate_in_view(0, 0.5);
    t.rotate_in_view(1, -0.3);
    for basis in t.planes {
        out.push(fitted_plane(&g, basis, cursor + v_(1.3, -0.7, 0.4), 200));
    }
    out
}

fn v_(x: f64, y: f64, z: f64) -> lean_geometry::Vec3 {
    v(x, y, z)
}

/// Parallel reslice must be BIT-equal to `Volume::reslice` for every filter.
#[test]
fn parallel_reslice_is_bit_identical_to_the_09a_reference() {
    let m = manager();
    for (name, spec) in specs() {
        let vol = spec.build(&m);
        for plane in samplings(&vol, &spec) {
            for linear in [true, false] {
                let image = plane.to_image_plane().expect("plane");
                let reference = vol
                    .reslice(
                        image,
                        if linear {
                            Filter::Trilinear
                        } else {
                            Filter::Nearest
                        },
                        &|| false,
                    )
                    .expect("referans");
                for workers in [1usize, 3, 8] {
                    let got = reslice(&vol, &m, plane, linear, workers, &|| false).expect("mpr");
                    let (a, b) = (got.values.as_slice(), reference.values());
                    assert_eq!(a.len(), b.len(), "{name}");
                    for (n, (x, y)) in a.iter().zip(b).enumerate() {
                        assert!(
                            x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan()),
                            "{name} linear={linear} workers={workers} pixel {n}: {x} != {y}"
                        );
                    }
                }
            }
        }
    }
}

/// Independent analytic expectation: the linear ramp in voxel index is reproduced exactly on every
/// plane (oblique included); the value is computed from the patient position of the image pixel
/// with an independent formula.
#[test]
fn ramp_phantom_matches_the_independent_formula_on_every_plane() {
    let m = manager();
    for (name, spec) in specs() {
        let vol = spec.build(&m);
        for plane in samplings(&vol, &spec) {
            let got = reslice(&vol, &m, plane, true, 4, &|| false).expect("mpr");
            let mut checked = 0;
            for y in 0..plane.height {
                for x in 0..plane.width {
                    let p = plane.at(f64::from(x), f64::from(y));
                    let (i, j, k) = spec.index(p);
                    let inside = i >= -1e-6
                        && j >= -1e-6
                        && k >= -1e-6
                        && i <= f64::from(spec.n.0) - 1.0 + 1e-6
                        && j <= f64::from(spec.n.1) - 1.0 + 1e-6
                        && k <= f64::from(spec.n.2) - 1.0 + 1e-6;
                    let value =
                        got.values.as_slice()[y as usize * plane.width as usize + x as usize];
                    if inside
                        && !(i < 1e-5
                            || j < 1e-5
                            || k < 1e-5
                            || i > f64::from(spec.n.0) - 1.0 - 1e-5
                            || j > f64::from(spec.n.1) - 1.0 - 1e-5
                            || k > f64::from(spec.n.2) - 1.0 - 1e-5)
                    {
                        let want = ramp_expected(&spec, p);
                        assert!(
                            (value - want).abs() < 1e-6,
                            "{name}: ({x},{y}) {value} != {want}"
                        );
                        checked += 1;
                    } else if !inside {
                        assert!(
                            value.is_nan(),
                            "{name}: no data should be outside ({x},{y}) {value}"
                        );
                    }
                }
            }
            assert!(
                checked > 20,
                "{name}: not enough interior points ({checked})"
            );
        }
    }
}

#[test]
fn source_plane_is_the_acquired_slice_without_interpolation() {
    let m = manager();
    for (name, spec) in specs() {
        let vol = spec.build(&m);
        let g = Geo(vol.geometry());
        assert!(
            is_source_aligned(
                &g,
                Basis {
                    u: spec.x,
                    v: spec.y
                }
            ),
            "{name}"
        );
        for k in [0u32, 3, spec.n.2 - 1] {
            let p = source_plane(&g, f64::from(k), 1);
            let got = reslice(&vol, &m, p, true, 2, &|| false).expect("mpr");
            for j in 0..spec.n.1 {
                for i in 0..spec.n.0 {
                    let want = spec.value_at(i, j, k);
                    let have = got.values.as_slice()[(j * spec.n.0 + i) as usize];
                    assert_eq!(have.to_bits(), want.to_bits(), "{name} ({i},{j},{k})");
                }
            }
        }
    }
}

#[test]
fn padding_is_no_data_not_invented_tissue() {
    let m = manager();
    let mut spec = Spec::axial((12, 10, 6), (1.0, 1.0, 1.0));
    spec.padding = Some((-200, -200));
    let vol = spec.build(&m);
    let g = Geo(vol.geometry());
    let p = source_plane(&g, 0.0, 1);
    let got = reslice(&vol, &m, p, true, 1, &|| false).expect("mpr");
    // (0,0,0) = -200 → in the padding range → NaN; neighbor (1,0,0) = -199 → data present.
    assert!(got.values.as_slice()[0].is_nan());
    assert_eq!(got.values.as_slice()[1], -199.0);
    // Linear sampling gives no data at every point touching the padding (C++: missing contribution
    // = no data).
    let half = lean_mpr::plane::Sampling {
        origin: p.origin + v(0.5, 0.0, 0.0),
        ..p
    };
    let got = reslice(&vol, &m, half, true, 1, &|| false).expect("mpr");
    assert!(
        got.values.as_slice()[0].is_nan(),
        "a half-pixel shifted sample touches the padding"
    );
}

#[test]
fn physical_aspect_is_preserved_for_anisotropic_voxels() {
    // 0.7 × 0.7 × 5 mm: the sagittal/coronal image is at physical scale, neither squeezed nor
    // stretched.
    let m = manager();
    let spec = Spec::axial((40, 30, 20), (0.7, 0.7, 5.0));
    let vol = spec.build(&m);
    let g = Geo(vol.geometry());
    let t = Triad::new();
    for (view, ext) in [
        (1usize, (29.0 * 0.7, 19.0 * 5.0)),
        (2usize, (39.0 * 0.7, 19.0 * 5.0)),
    ] {
        let p = fitted_plane(&g, t.planes[view], spec.center(), 2048);
        assert!(
            (p.dx - 0.7).abs() < 1e-12 && (p.dy - 0.7).abs() < 1e-12,
            "pixel square and 0.7 mm"
        );
        let (w, h) = (p.width_mm(), p.height_mm());
        assert!(
            (w - ext.0 - 0.7).abs() <= 0.7 + 1e-9,
            "width mm {w} ~ {}",
            ext.0
        );
        assert!(
            (h - ext.1 - 0.7).abs() <= 0.7 + 1e-9,
            "height mm {h} ~ {}",
            ext.1
        );
    }
}

#[test]
fn spacing_swap_would_be_caught_by_direction_and_length_checks() {
    // Sphere of known radius: the physical diameter must measure the same mm in both in-plane
    // directions (rows and columns do not mix).
    fn sphere(i: u32, j: u32, k: u32) -> i32 {
        let (cx, cy, cz) = (20.0 * 0.5, 15.0 * 1.0, 10.0 * 2.0);
        let (x, y, z) = (f64::from(i) * 0.5, f64::from(j) * 1.0, f64::from(k) * 2.0);
        if ((x - cx).powi(2) + (y - cy).powi(2) + (z - cz).powi(2)).sqrt() <= 6.0 {
            1000
        } else {
            0
        }
    }
    let m = manager();
    let mut spec = Spec::axial((60, 40, 22), (0.5, 1.0, 2.0));
    spec.raw = sphere;
    let vol = spec.build(&m);
    let g = Geo(vol.geometry());
    let cursor = spec.world(20.0, 15.0, 10.0);
    for view in 0..3 {
        let p = fitted_plane(&g, Triad::new().planes[view], cursor, 2048);
        let got = reslice(&vol, &m, p, false, 4, &|| false).expect("mpr");
        let (mut x0, mut x1, mut y0, mut y1) = (u32::MAX, 0u32, u32::MAX, 0u32);
        for y in 0..p.height {
            for x in 0..p.width {
                if got.values.as_slice()[(y * p.width + x) as usize] > 500.0 {
                    x0 = x0.min(x);
                    x1 = x1.max(x);
                    y0 = y0.min(y);
                    y1 = y1.max(y);
                }
            }
        }
        let (wmm, hmm) = (f64::from(x1 - x0 + 1) * p.dx, f64::from(y1 - y0 + 1) * p.dy);
        // Diameter 12 mm; voxel sampling gives ±1 voxel (≤ 2 mm) uncertainty.
        assert!((wmm - 12.0).abs() <= 2.5, "viewport {view}: width {wmm} mm");
        assert!(
            (hmm - 12.0).abs() <= 2.5,
            "viewport {view}: height {hmm} mm"
        );
    }
}

#[test]
fn geometry_wrapper_roundtrip_matches_the_independent_inverse() {
    let m = manager();
    for (name, spec) in specs() {
        let vol = spec.build(&m);
        let g = Geo(vol.geometry());
        for (i, j, k) in [(0.0, 0.0, 0.0), (3.5, 2.25, 1.75), (5.0, 4.0, 6.0)] {
            let p = spec.world(i, j, k);
            let w = g.world(i, j, k);
            assert!((p - w).length() < 1e-9, "{name}: forward");
            let idx = g.index(p).expect("ters");
            assert!(
                (idx.i - i).abs() < 1e-9 && (idx.j - j).abs() < 1e-9 && (idx.k - k).abs() < 1e-9,
                "{name}"
            );
        }
        let _ = (anatomical(0), VolumeGeometry::origin);
        let _ = PixelSpacing::new(1.0, 1.0);
    }
}
