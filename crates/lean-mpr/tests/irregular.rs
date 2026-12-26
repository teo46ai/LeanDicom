//! Experimental: MPR session with a variable-spacing source. Expectations come from an independent
//! analytic LPS function; the product's inverse transform or sampler does not produce the
//! reference.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use lean_geometry::{ImagePlane, PatientPoint, PixelSpacing, Vec3, analyze_irregular};
use lean_mpr::labels::edge_labels;
use lean_mpr::plane::{Grid, fitted_plane, source_plane};
use lean_mpr::reslice::{reslice, reslice_irregular};
use lean_mpr::session::Session;
use lean_mpr::source::Source;
use lean_mpr::triad::Triad;
use lean_mpr::window::Voi;
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{Builder, IrregularBuilder, IrregularVolume, Mapping};

const NX: u32 = 32;
const NY: u32 = 28;
const SX: f64 = 0.8;
const SY: f64 = 0.6;
const ORIGIN: Vec3 = Vec3::new(-12.0, -8.0, 30.0);
const PAD: i32 = -30000;

fn manager() -> Arc<ResourceManager> {
    ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)))
}

/// LPS analytic density: left-right asymmetric, bilinear in the plane, linear along the normal.
fn f(p: Vec3) -> f64 {
    50.0 + 4.0 * p.x - 2.0 * p.y + 30.0 * p.z + 0.03 * p.x * p.y
}

fn calib(k: usize) -> (f64, f64) {
    if k.is_multiple_of(3) {
        (-0.5, 2000.0)
    } else {
        (-0.25, 1500.0)
    }
}

/// 25 slices, step `1.2 + 0.011 sin(πi/23)`: cumulative deviation (around the median, residual >
/// 0.02 mm).
fn positions() -> Vec<f64> {
    let mut z = vec![0.0];
    for i in 0..24 {
        z.push(z[i] + 1.2 + 0.011 * (std::f64::consts::PI * i as f64 / 23.0).sin());
    }
    z
}

fn plane_at(z: f64) -> ImagePlane {
    ImagePlane::new(
        PatientPoint(ORIGIN + Vec3::new(0.0, 0.0, z)),
        Vec3::new(1.0, 0.0, 0.0),
        Vec3::new(0.0, 1.0, 0.0),
        PixelSpacing::new(SY, SX),
        NY,
        NX,
    )
    .unwrap()
}

fn stored(p: &ImagePlane, k: usize) -> Vec<i16> {
    let (s, c) = calib(k);
    (0..NY)
        .flat_map(|j| (0..NX).map(move |i| (i, j)))
        .map(|(i, j)| {
            if i == 0 {
                PAD as i16
            } else {
                let q =
                    p.pixel_to_patient(lean_geometry::PixelPoint::new(f64::from(i), f64::from(j)));
                ((f(q.0) - c) / s).round() as i16
            }
        })
        .collect()
}

fn mapping(k: usize) -> Mapping {
    let (slope, intercept) = calib(k);
    Mapping {
        signed: true,
        slope,
        intercept,
        padding: Some((PAD, PAD)),
    }
}

/// Input order is mixed (the physical order is rebuilt in the constructor).
fn irregular(m: &Arc<ResourceManager>, zs: &[f64]) -> Arc<IrregularVolume> {
    let n = zs.len();
    let input: Vec<usize> = (0..n).map(|i| (i * 7) % n).collect();
    let planes: Vec<ImagePlane> = input.iter().map(|&k| plane_at(zs[k])).collect();
    let a = analyze_irregular(&planes).expect("analiz");
    let mut b = IrregularBuilder::new(m, a.geometry, a.order, &|| false).expect("kurucu");
    while let Some(i) = b.next_index() {
        let k = input[i];
        b.push(i, &stored(&planes[i], k), mapping(k), &|| false)
            .expect("kesit");
    }
    Arc::new(b.finish().expect("hacim"))
}

fn wake() -> Arc<dyn Fn() + Send + Sync> {
    let n = Arc::new(AtomicU64::new(0));
    Arc::new(move || {
        n.fetch_add(1, Ordering::Relaxed);
    })
}

const Q: f64 = 0.25 + 1e-9;

#[test]
fn irregular_session_navigates_real_positions_and_samples_physically() {
    let m = manager();
    let before = m.snapshot().reserved.as_bytes();
    let zs = positions();
    let vol = irregular(&m, &zs);
    let src = Source::Irregular(vol.clone());
    let start = ORIGIN + Vec3::new(10.0 * SX, 9.0 * SY, zs[12]);
    let mut s = Session::new(
        src,
        m.clone(),
        5,
        start,
        Voi {
            center: 400.0,
            width: 1200.0,
            invert: false,
        },
        4,
        wake(),
    );
    assert!(s.is_irregular());
    assert!(
        s.volume().is_none() && s.test_volume().is_none(),
        "no volume is given to regular consumers"
    );
    assert!(s.wait_settled(Duration::from_secs(20)));

    // Axial (source-aligned) navigation goes to the real neighbor position; the header is the
    // original source slice.
    for step in 1..=5 {
        s.step(0, 1);
        assert!(s.wait_settled(Duration::from_secs(20)));
        let z = s.requested().cursor.z - ORIGIN.z;
        assert!((z - zs[12 + step]).abs() < 1e-9, "step {step}: {z}");
        let f0 = s.frame(0).unwrap();
        assert_eq!(f0.meta.source_slice, Some((13 + step, zs.len())));
        assert!(f0.meta.title.contains("Source"));
        let (frac, slice, total) = s.rail(0).unwrap();
        assert_eq!((slice, total), (Some(13 + step), Some(zs.len())));
        assert!(
            (frac - zs[12 + step] / zs[zs.len() - 1]).abs() < 1e-9,
            "physical fraction"
        );
    }
    // Intermediate position: not labeled as an original slice.
    let mut c = s.requested().cursor;
    c.z = ORIGIN.z + 0.5 * (zs[3] + zs[4]);
    s.set_cursor(c);
    assert!(s.wait_settled(Duration::from_secs(20)));
    let f0 = s.frame(0).unwrap();
    assert_eq!(f0.meta.source_slice, None);
    assert!(
        f0.meta.title.contains("intermediate slice"),
        "{}",
        f0.meta.title
    );

    // The slice rail uses the physical extent.
    s.set_slice_fraction(0, 0.5);
    let z = s.requested().cursor.z - ORIGIN.z;
    assert!(
        (z - 0.5 * zs[zs.len() - 1]).abs() < 1e-9,
        "fraction 0.5: {z}"
    );
    let (lo, hi) = s.slice_travel(1).unwrap();
    assert!(
        (hi - lo - f64::from(NX - 1) * SX).abs() < 1e-9,
        "sagittal navigation along x"
    );

    // Coronal/sagittal/axial frames use the analytic function; direction letters come from the
    // vector.
    assert!(s.wait_settled(Duration::from_secs(20)));
    let mut compared = 0;
    let mut max = 0.0f64;
    for view in 0..3 {
        let fr = s.frame(view).unwrap();
        let pl = fr.meta.plane;
        let vals = fr.image.sampled.values.as_slice();
        for y in 0..pl.height {
            for x in 0..pl.width {
                let got = vals[(y * pl.width + x) as usize];
                if got.is_nan() {
                    continue;
                }
                compared += 1;
                max = max.max((got - f(pl.at(f64::from(x), f64::from(y)))).abs());
            }
        }
    }
    assert!(compared > 2000, "{compared}");
    assert!(max <= Q, "three-plane error {max}");
    let fr = s.frame(1).unwrap();
    let labels = edge_labels(fr.meta.plane.basis.u, fr.meta.plane.basis.v);
    assert_eq!(
        labels,
        edge_labels(Triad::new().planes[1].u, Triad::new().planes[1].v)
    );

    // Oblique view: rotate, compare analytically; the step is physical (median slice step).
    s.rotate(0, 0.4);
    s.rotate(2, 0.3);
    assert!(s.wait_settled(Duration::from_secs(20)));
    let mut oblique = 0;
    for view in 0..3 {
        let fr = s.frame(view).unwrap();
        let pl = fr.meta.plane;
        for (i, &got) in fr.image.sampled.values.as_slice().iter().enumerate() {
            if got.is_nan() {
                continue;
            }
            let (x, y) = ((i as u32 % pl.width) as f64, (i as u32 / pl.width) as f64);
            oblique += 1;
            assert!((got - f(pl.at(x, y))).abs() <= Q, "oblique error");
        }
    }
    assert!(oblique > 2000);
    let before_step = s.requested().cursor;
    s.step(1, 1);
    let moved = (s.requested().cursor - before_step).length();
    let g = s.geo();
    assert!(moved > 0.0 && moved <= g.normal_spacing().max(SX).max(SY) + 1e-9);

    // A result for another volume is not published.
    s.test_inject_foreign(0, 999);
    assert!(s.test_wait_engine(Duration::from_secs(10)));
    s.poll();
    assert_eq!(s.counters().stale_volume, 1);

    drop(s);
    drop(vol);
    assert!(lean_mpr::reaper::wait_idle(Duration::from_secs(10)));
    // The worker lets go of its last reference just after it is idle; a leak still fails.
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while m.snapshot().reserved.as_bytes() != before && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        m.snapshot().reserved.as_bytes(),
        before,
        "reservation returned"
    );
}

/// On a regular stack the irregular sampler gives the same value as the regular sampler (both
/// source-aligned and oblique planes). The regular path itself is unchanged (bit-equal tests in
/// `reslice.rs`).
#[test]
fn irregular_sampler_agrees_with_the_regular_one_on_a_regular_stack() {
    let m = manager();
    let zs: Vec<f64> = (0..20).map(|k| 1.25 * f64::from(k)).collect();
    let planes: Vec<ImagePlane> = zs.iter().map(|&z| plane_at(z)).collect();
    let mut b = Builder::new(&m, &planes, &|| false).unwrap();
    while let Some(i) = b.next_index() {
        b.push(i, &stored(&planes[i], i), mapping(i), &|| false)
            .unwrap();
    }
    let regular = Arc::new(b.finish().unwrap());
    let irr = irregular(&m, &zs);
    let rg = lean_mpr::plane::Geo(regular.geometry());
    let tri = Triad::new();
    let center = Grid::center(&rg);
    let mut planes = vec![source_plane(&rg, 7.0, 1), source_plane(&rg, 7.4, 1)];
    for basis in tri.planes {
        planes.push(fitted_plane(&rg, basis, center, 200));
        planes.push(fitted_plane(
            &rg,
            basis.rotated(Vec3::new(0.3, 0.8, 0.5), 0.35),
            center,
            200,
        ));
    }
    let mut max = 0.0f64;
    let mut both = 0;
    for p in planes {
        for linear in [false, true] {
            let a = reslice(&regular, &m, p, linear, 2, &|| false).unwrap();
            let b = reslice_irregular(&irr, &m, p, linear, 2, &|| false).unwrap();
            for (x, y) in a.values.as_slice().iter().zip(b.values.as_slice()) {
                assert_eq!(x.is_nan(), y.is_nan(), "data present/absent: same");
                if !x.is_nan() {
                    both += 1;
                    max = max.max((x - y).abs());
                }
            }
        }
    }
    assert!(both > 10_000);
    assert!(max < 1e-9, "regular/irregular sampler difference {max}");
}
