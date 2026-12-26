//! 11E: the shaded surface (first hit) on the GPU against the CPU reference, and the reference
//! against the phantom's known geometry. Synthetic data only.

use lean_geometry::{ImagePlane, PatientPoint, PixelSpacing, Vec3};
use lean_gpu::dvr::{DvrMesh, DvrRenderer, DvrVolume};
use lean_gpu::{Backend, CacheConfig, ConnectOptions, GpuCache, connect};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::dvr::{
    Body, Camera, Clip, Grid, Hit, Shot, Surface, Tissue, Transfer, View, first_hit,
};
use lean_volume::{Builder, Mapping, Volume};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

const N: usize = 64;
const NZ: usize = 40;
/// Airway tube, lung-like ball, thin bone ring (voxel units).
const TUBE: (f64, f64, f64) = (22.0, 30.0, 3.0);
const LUNG: (f64, f64, f64, f64) = (42.0, 24.0, 20.0, 6.0);
const RING: (f64, f64) = (40.0, 40.0);

/// HU at voxel (i, j, k); `None` is padding. Asymmetric: a dense marker on the patient's left.
fn hu(i: usize, j: usize, k: usize) -> Option<i32> {
    let (x, y, z) = (i as f64, j as f64, k as f64);
    if i < 7 && (26..38).contains(&j) {
        return None;
    }
    let e = ((x - 32.0) / 27.0).hypot((y - 32.0) / 23.0);
    if e > 1.0 {
        return Some(-1000);
    }
    if e > 0.93 {
        return Some(40); // skin
    }
    if e > 0.78 {
        return Some(-100); // fat
    }
    if (x - TUBE.0).hypot(y - TUBE.1) <= TUBE.2 {
        return Some(-1000); // airway
    }
    let (lx, ly, lz, lr) = LUNG;
    if ((x - lx).powi(2) + (y - ly).powi(2) + (z - lz).powi(2)).sqrt() <= lr {
        return Some(-850); // lung parenchyma: not an airway
    }
    let r = (x - RING.0).hypot(y - RING.1);
    if (6..34).contains(&k) && r <= 5.0 {
        return Some(if r > 4.0 { 1200 } else { 60 }); // one-voxel cortex around marrow
    }
    if ((x - 50.0).powi(2) + (y - 30.0).powi(2) + (z - 30.0).powi(2)).sqrt() <= 2.5 {
        return Some(1400);
    }
    Some(50) // muscle
}

fn volume(manager: &Arc<ResourceManager>) -> Arc<Volume> {
    let planes: Vec<ImagePlane> = (0..NZ)
        .map(|k| {
            ImagePlane::new(
                // 0.8 x 0.6 mm in plane, 1.2 mm slices, sheared 0.3 mm per slice.
                PatientPoint::new(-20.0, -16.0 + 0.3 * k as f64, -24.0 + 1.2 * k as f64),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
                PixelSpacing::new(0.6, 0.8),
                N as u32,
                N as u32,
            )
            .unwrap()
        })
        .collect();
    let mut b = Builder::new(manager, &planes, &|| false).unwrap();
    while let Some(k) = b.next_index() {
        // Odd slices: negative slope and another intercept, same calibrated values.
        let (slope, intercept) = if k % 2 == 0 { (1.0, 0.0) } else { (-2.0, 24.0) };
        let map = Mapping {
            signed: true,
            slope,
            intercept,
            padding: Some((-30000, -30000)),
        };
        let pixels: Vec<i16> = (0..N * N)
            .map(|at| match hu(at % N, at / N, k) {
                Some(v) => ((f64::from(v) - intercept) / slope) as i16,
                None => -30000,
            })
            .collect();
        b.push(k, &pixels, map, &|| false).unwrap();
    }
    Arc::new(b.finish().unwrap())
}

fn shot(view: View, drag: (f64, f64), surface: Surface, clip: Clip) -> Shot {
    let mut camera = Camera::looking(view);
    camera.rotate(drag.0, drag.1);
    Shot {
        camera,
        width: 96,
        height: 80,
        step_mm: 0.3,
        shading: true,
        smooth: false,
        clip,
        surface: Some(
            Transfer {
                surface,
                // The first hit; the layered look (12E, the default) has its own reference in
                // `tests/dvr.rs`.
                tissue: Tissue {
                    layered: false,
                    ..Tissue::default()
                },
                ..Transfer::default()
            }
            .iso()
            .unwrap(),
        ),
    }
}

/// Along the ray of the image center from the front, the hit lies `mm` behind the box front.
fn centre(v: &Volume, grid: &Grid, body: &Body, s: &Shot, x: u32, y: u32) -> Option<Hit> {
    first_hit(
        v,
        grid,
        s.surface.as_ref().unwrap(),
        Some(body),
        s,
        &[],
        x,
        y,
    )
}

/// 13D: "from the head end" and "from the feet end" by the pixels of an asymmetric volume, not by
/// the letters alone. The dense ball lies on the patient's left and in front of the bone ring.
#[test]
fn top_looks_down_from_the_head_and_bottom_looks_up_from_the_feet() {
    let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(64)));
    let v = volume(&manager);
    let grid = Grid::of(v.geometry()).unwrap();
    let body = Body::of(&v, [1; 3]).unwrap();
    for (view, from_head) in [(View::Superior, true), (View::Inferior, false)] {
        let s = shot(view, (0.0, 0.0), Surface::Bone, Clip::default());
        let f = s.camera.forward();
        // Pixel sums and the mean slice position of the hits on the ball and on the ring.
        let (mut ball, mut ring) = ([0.0; 4], [0.0; 4]);
        for y in 0..s.height {
            for x in 0..s.width {
                let Some(h) = centre(&v, &grid, &body, &s, x, y) else {
                    continue;
                };
                let p = s
                    .camera
                    .ray_origin(&grid, s.width, s.height, f64::from(x), f64::from(y));
                let q = grid.voxel_of(Vec3::new(p.x + f.x * h.t, p.y + f.y * h.t, p.z + f.z * h.t));
                let sum = if (q[0] - 50.0).hypot(q[1] - 30.0) <= 3.5 {
                    &mut ball
                } else if (q[0] - RING.0).hypot(q[1] - RING.1) <= 6.0 {
                    &mut ring
                } else {
                    continue;
                };
                for (a, b) in sum.iter_mut().zip([1.0, f64::from(x), f64::from(y), q[2]]) {
                    *a += b;
                }
            }
        }
        let mean = |s: [f64; 4], i: usize| s[i] / s[0];
        assert!(
            ball[0] > 10.0 && ring[0] > 20.0,
            "{view:?}: {ball:?} {ring:?}"
        );
        // The half of the ball that faces the camera is the one that is seen.
        assert_eq!(
            mean(ball, 3) > 30.0,
            from_head,
            "{view:?}: {}",
            mean(ball, 3)
        );
        // The patient's left stays on the right of the screen.
        assert!(mean(ball, 1) > mean(ring, 1), "{view:?}");
        // The front of the patient is down when seen from the head, up when seen from the feet.
        assert_eq!(mean(ball, 2) > mean(ring, 2), from_head, "{view:?}");
    }
}

#[test]
fn the_reference_finds_the_expected_surfaces() {
    let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(64)));
    let v = volume(&manager);
    let grid = Grid::of(v.geometry()).unwrap();
    let body = Body::of(&v, [1; 3]).unwrap();
    // Where each preset hits. From the top the box face cuts the body: those rays start inside
    // material and draw caps, so depth comparisons look from the front.
    let count = |view: View, surface: Surface, clip: Clip| {
        let s = shot(view, (0.0, 0.0), surface, clip);
        let mut hits = Vec::new();
        for y in 0..s.height {
            for x in 0..s.width {
                if let Some(h) = centre(&v, &grid, &body, &s, x, y) {
                    hits.push((x, y, h));
                }
            }
        }
        (s, hits)
    };
    let (_, skin) = count(View::Anterior, Surface::Skin, Clip::default());
    let (_, soft) = count(View::Anterior, Surface::Soft, Clip::default());
    let (s, air) = count(View::Anterior, Surface::Airway, Clip::default());
    let (top, bone) = count(View::Inferior, Surface::Bone, Clip::default());
    assert!(skin.len() > 1000, "skin {}", skin.len());
    // Soft tissue skips the thin skin over fat: wherever both hit, it is deeper.
    let deeper = soft
        .iter()
        .filter(|(x, y, h)| {
            skin.iter()
                .find(|(a, b, _)| a == x && b == y)
                .is_some_and(|(_, _, k)| h.t > k.t + 1.0)
        })
        .count();
    assert!(
        deeper * 10 > soft.len() * 9,
        "soft deeper {deeper}/{}",
        soft.len()
    );
    // Airways: only the tube. Outside air, padding and the lung ball give nothing.
    assert!(!air.is_empty(), "the airway is found");
    for (x, y, h) in &air {
        let p = s
            .camera
            .ray_origin(&grid, s.width, s.height, f64::from(*x), f64::from(*y));
        let q = grid.voxel_of(Vec3::new(
            p.x + s.camera.forward().x * h.t,
            p.y + s.camera.forward().y * h.t,
            p.z + s.camera.forward().z * h.t,
        ));
        let r = (q[0] - TUBE.0).hypot(q[1] - TUBE.1);
        assert!(r <= TUBE.2 + 1.0, "airway hit off the tube at {q:?}");
    }
    // The one-voxel cortex is drawn as a ring, not lost.
    let ring = bone
        .iter()
        .filter(|(x, y, h)| {
            let p =
                top.camera
                    .ray_origin(&grid, top.width, top.height, f64::from(*x), f64::from(*y));
            let f = top.camera.forward();
            let q = grid.voxel_of(Vec3::new(p.x + f.x * h.t, p.y + f.y * h.t, p.z + f.z * h.t));
            ((q[0] - RING.0).hypot(q[1] - RING.1) - 4.5).abs() < 1.5
        })
        .count();
    assert!(ring > 20, "cortex ring pixels {ring}");
    // A slab through the body: the ray starts inside material and draws the cap.
    let (_, capped) = count(
        View::Anterior,
        Surface::Skin,
        Clip {
            slab: Some((-3.0, 3.0)),
            values: None,
        },
    );
    assert!(capped.iter().filter(|h| h.2.cap).count() > 1000);
    // Padding is never skin: no hit lands inside the padded block.
    for (x, y, h) in &skin {
        let p = s
            .camera
            .ray_origin(&grid, s.width, s.height, f64::from(*x), f64::from(*y));
        let f = s.camera.forward();
        let q = grid.voxel_of(Vec3::new(p.x + f.x * h.t, p.y + f.y * h.t, p.z + f.z * h.t));
        assert!(
            !(q[0] < 6.0 && (27.0..37.0).contains(&q[1])),
            "hit in padding {q:?}"
        );
    }
}

fn run(backend: Backend) {
    let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)));
    let transport = connect(backend, &ConnectOptions::default()).unwrap();
    assert!(!transport.report().software);
    let cache = Arc::new(GpuCache::new(
        transport,
        manager.clone(),
        CacheConfig::default(),
    ));
    let v = volume(&manager);
    let resident = DvrVolume::upload(&cache, &v, &AtomicBool::new(false)).unwrap();
    assert_eq!(resident.stride, [1; 3]);
    let mut renderer = DvrRenderer::new(cache.clone()).unwrap();
    let grid = Grid::of(v.geometry()).unwrap();
    let body = Body::of(&v, [1; 3]).unwrap();
    let lut = Transfer::default().lut(resident.range);
    let slab = Clip {
        slab: Some((-4.0, 6.0)),
        values: None,
    };
    let cases = [
        (View::Anterior, (0.0, 0.0), Surface::Skin, Clip::default()),
        (
            View::Inferior,
            (40.0, -30.0),
            Surface::Bone,
            Clip::default(),
        ),
        (View::Inferior, (0.0, 0.0), Surface::Airway, Clip::default()),
        (View::Left, (130.0, -45.0), Surface::Soft, Clip::default()),
        (View::Posterior, (-60.0, 70.0), Surface::Bone, slab),
        (View::Superior, (0.0, 0.0), Surface::Airway, Clip::default()),
    ];
    for (view, drag, surface, clip) in cases {
        let s = shot(view, drag, surface, clip);
        let (w, h) = (s.width, s.height);
        let read = |renderer: &mut DvrRenderer, probe: bool| {
            renderer.depth_probe = probe;
            renderer.render(&resident, &lut, &s, &[], false).unwrap();
            renderer.finish().unwrap();
            renderer.readback().unwrap().2
        };
        let depth = read(&mut renderer, true);
        let colour = read(&mut renderer, false);
        // 12A.7: skipping empty blocks takes exactly the samples that matter: the same bytes.
        renderer.skip = false;
        let (depth_all, colour_all) = (read(&mut renderer, true), read(&mut renderer, false));
        renderer.skip = true;
        let differ =
            |a: &[u8], b: &[u8]| a.chunks(4).zip(b.chunks(4)).filter(|(x, y)| x != y).count();
        println!(
            "{backend:?} {view:?} {surface:?}: skip vs full march: depth {} color {} pixels differ",
            differ(&depth, &depth_all),
            differ(&colour, &colour_all)
        );
        assert!(depth == depth_all, "skipping changed the hit depth");
        assert!(colour == colour_all, "skipping changed the color");
        let (mut total, mut coverage, mut far_off, mut tint_off, mut lit, mut worst) =
            (0, 0, 0, 0, 0, 0.0f64);
        for y in 0..h {
            for x in 0..w {
                let at = ((y * w + x) * 4) as usize;
                let want = centre(&v, &grid, &body, &s, x, y);
                total += 1;
                let got = depth[at + 3] > 127;
                if got != want.is_some() {
                    coverage += 1;
                    continue;
                }
                let Some(want) = want else { continue };
                lit += 1;
                let code = u32::from(depth[at]) << 16
                    | u32::from(depth[at + 1]) << 8
                    | u32::from(depth[at + 2]);
                let diff = (f64::from(code) / 16.0 - want.t).abs();
                worst = worst.max(diff);
                far_off += usize::from(diff > 0.1);
                let tint = (0..3)
                    .map(|c| (f64::from(colour[at + c]) - want.rgb[c] * 255.0).abs())
                    .fold(0.0, f64::max);
                tint_off += usize::from(tint > 4.0);
            }
        }
        println!(
            "{backend:?} {view:?} {surface:?}: lit {lit}/{total}, coverage {coverage}, depth > 0.1 mm {far_off} (worst {worst:.3}), color > 4 {tint_off}"
        );
        assert!(lit > 30, "the picture is not empty: {lit}/{total}");
        // Rays that graze a surface may fall on the other side in single precision.
        assert!(coverage * 100 <= total, "coverage {coverage}/{total}");
        assert!(far_off * 100 <= lit, "depth {far_off}/{lit}, worst {worst}");
        assert!(tint_off * 100 <= lit, "color {tint_off}/{lit}");
        if surface == Surface::Soft {
            // The comparison above tells the two looks apart: the layered one is another picture.
            let mut layered = shot(view, drag, surface, clip);
            layered.surface = Transfer {
                surface,
                ..Transfer::default()
            }
            .iso();
            assert!(layered.surface.is_some_and(|i| i.layered.is_some()));
            renderer.depth_probe = false;
            renderer
                .render(&resident, &lut, &layered, &[], false)
                .unwrap();
            renderer.finish().unwrap();
            let other = renderer.readback().unwrap().2;
            let off = other
                .chunks(4)
                .zip(colour.chunks(4))
                .filter(|(a, b)| (0..3).any(|c| a[c].abs_diff(b[c]) > 4))
                .count();
            println!("{backend:?} layered look: {off}/{total} pixels are not the first hit");
            assert!(off * 100 > total, "{off}/{total}");
        }
    }
}

#[test]
#[ignore = "requires a real GPU"]
fn dx12_surface_matches_the_reference() {
    run(Backend::Dx12);
}

#[test]
#[ignore = "requires a real GPU"]
fn vulkan_surface_matches_the_reference() {
    run(Backend::Vulkan);
}

/// 12A: the persistent surface geometry against the reference (`first_hit`), same phantom,
/// cameras and slab as `run`. Thresholds fixed before the first run (docs/12A.md): the model is
/// linear inside each tetrahedron while the reference is trilinear along the ray, so the two
/// surfaces differ by less than one sample cell; binary edges (padding, body) sit half way, the
/// reference within half a sample of it.
/// - silhouette: pixels covered by one and not the other <= 2 % of the image;
/// - depth (mm): median <= 0.35, 95th percentile <= the largest sample pitch;
/// - color: channel difference > 24 of 255 on <= 5 % of the pixels both cover;
/// - the one-voxel bone cortex ring keeps >= 90 % of the reference's ring pixels.
///
/// Presets that `persistent` does not draw from geometry (airway, soft tissue) are measured and
/// printed but not asserted: the product keeps the reference renderer for them.
fn run_mesh(backend: Backend) {
    use lean_volume::mesh::{MAX_TRIANGLES, Spec, extract, persistent};
    let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(512)));
    let transport = connect(backend, &ConnectOptions::default()).unwrap();
    assert!(!transport.report().software);
    let cache = Arc::new(GpuCache::new(
        transport,
        manager.clone(),
        CacheConfig::default(),
    ));
    let v = volume(&manager);
    let resident = DvrVolume::upload(&cache, &v, &AtomicBool::new(false)).unwrap();
    let mut renderer = DvrRenderer::new(cache.clone()).unwrap();
    let grid = Grid::of(v.geometry()).unwrap();
    let body = Body::of(&v, [1; 3]).unwrap();
    let pitch = grid
        .axis
        .iter()
        .map(|a| (a.x * a.x + a.y * a.y + a.z * a.z).sqrt())
        .fold(0.0, f64::max);
    let slab = Clip {
        slab: Some((-4.0, 6.0)),
        values: None,
    };
    let cases = [
        (View::Anterior, (0.0, 0.0), Surface::Skin, Clip::default()),
        (
            View::Inferior,
            (40.0, -30.0),
            Surface::Bone,
            Clip::default(),
        ),
        (View::Inferior, (0.0, 0.0), Surface::Airway, Clip::default()),
        (View::Posterior, (-60.0, 70.0), Surface::Bone, slab),
        (View::Superior, (0.0, 0.0), Surface::Airway, Clip::default()),
        (View::Inferior, (0.0, 0.0), Surface::Bone, Clip::default()),
        (View::Anterior, (0.0, 0.0), Surface::Skin, slab),
        (View::Left, (130.0, -45.0), Surface::Skin, Clip::default()),
        (View::Superior, (25.0, 15.0), Surface::Bone, Clip::default()),
    ];
    assert!(persistent(Surface::Skin) && persistent(Surface::Bone));
    assert!(!persistent(Surface::Soft), "soft tissue depends on the ray");
    let mut models = std::collections::HashMap::new();
    for (view, drag, surface, clip) in cases {
        let s = shot(view, drag, surface, clip);
        let iso = s.surface.unwrap();
        let mesh = models.entry(surface).or_insert_with(|| {
            let m = extract(
                &v,
                &grid,
                &Spec {
                    iso,
                    values: None,
                    cuts: &[],
                    body: Some(&body),
                    stride: [1; 3],
                    max_triangles: MAX_TRIANGLES,
                    bone: None,
                },
                &AtomicBool::new(false),
            )
            .unwrap();
            DvrMesh::upload(&cache, &m, &AtomicBool::new(false)).unwrap()
        });
        let (w, h) = (s.width, s.height);
        let mut read = |probe: bool| {
            renderer.depth_probe = probe;
            renderer.render_mesh(&resident, mesh, &s).unwrap();
            renderer.finish().unwrap();
            renderer.readback().unwrap().2
        };
        let depth = read(true);
        let colour = read(false);
        let (mut total, mut silhouette, mut tint_off, mut both) = (0, 0, 0, 0);
        let (mut diffs, mut ring_ref, mut ring_mesh) = (Vec::new(), 0, 0);
        // 12A.7: where the deviations over half a millimeter are: reference caps or hits, the
        // mesh nearer or farther, and how far the reference hit lies from the tube axis.
        let mut off: Vec<(bool, f64, f64)> = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let at = ((y * w + x) * 4) as usize;
                let want = centre(&v, &grid, &body, &s, x, y);
                total += 1;
                let got = depth[at + 3] > 127;
                let code = u32::from(depth[at]) << 16
                    | u32::from(depth[at + 1]) << 8
                    | u32::from(depth[at + 2]);
                let t = f64::from(code) / 16.0;
                let on_ring = |t: f64| {
                    let p = s.camera.ray_origin(&grid, w, h, f64::from(x), f64::from(y));
                    let f = s.camera.forward();
                    let q = grid.voxel_of(Vec3::new(p.x + f.x * t, p.y + f.y * t, p.z + f.z * t));
                    ((q[0] - RING.0).hypot(q[1] - RING.1) - 4.5).abs() < 1.5
                };
                if let Some(want) = want
                    && on_ring(want.t)
                {
                    ring_ref += 1;
                }
                if got && on_ring(t) {
                    ring_mesh += 1;
                }
                if got != want.is_some() {
                    silhouette += 1;
                    continue;
                }
                let Some(want) = want else { continue };
                both += 1;
                diffs.push((t - want.t).abs());
                if (t - want.t).abs() > 0.5 {
                    let p = s.camera.ray_origin(&grid, w, h, f64::from(x), f64::from(y));
                    let f = s.camera.forward();
                    let q = grid.voxel_of(Vec3::new(
                        p.x + f.x * want.t,
                        p.y + f.y * want.t,
                        p.z + f.z * want.t,
                    ));
                    off.push((want.cap, t - want.t, (q[0] - TUBE.0).hypot(q[1] - TUBE.1)));
                }
                let tint = (0..3)
                    .map(|c| (f64::from(colour[at + c]) - want.rgb[c] * 255.0).abs())
                    .fold(0.0, f64::max);
                tint_off += usize::from(tint > 24.0);
            }
        }
        diffs.sort_by(f64::total_cmp);
        let q = |f: f64| {
            diffs
                .get(((diffs.len() as f64 - 1.0) * f) as usize)
                .copied()
                .unwrap_or(0.0)
        };
        let (median, p95) = (q(0.5), q(0.95));
        if !off.is_empty() {
            let caps = off.iter().filter(|o| o.0).count();
            let nearer = off.iter().filter(|o| o.1 < 0.0).count();
            let (lo, hi) = off
                .iter()
                .fold((f64::MAX, f64::MIN), |a, o| (a.0.min(o.2), a.1.max(o.2)));
            let (dl, dh) = off
                .iter()
                .fold((f64::MAX, f64::MIN), |a, o| (a.0.min(o.1), a.1.max(o.1)));
            println!(
                "  > 0.5 mm: {} pixels, reference caps {caps}, mesh nearer {nearer}, mesh - reference {dl:.2}..{dh:.2} mm, tube radius {lo:.2}..{hi:.2} voxels",
                off.len()
            );
        }
        println!(
            "{backend:?} mesh {view:?} {surface:?} slab {}: lit {both}/{total}, silhouette {silhouette}, depth median {median:.3} mm p95 {p95:.3} mm (pitch {pitch:.2}), color > 24 {tint_off}, triangles {}, ring {ring_mesh}/{ring_ref}",
            clip.slab.is_some(),
            mesh.triangles
        );
        if !persistent(surface) {
            continue;
        }
        assert!(both > 30, "the picture is not empty: {both}/{total}");
        assert!(silhouette * 50 <= total, "silhouette {silhouette}/{total}");
        assert!(median <= 0.35, "median {median}");
        assert!(p95 <= pitch, "p95 {p95} > pitch {pitch}");
        assert!(tint_off * 20 <= both, "color {tint_off}/{both}");
        if surface == Surface::Bone && view == View::Inferior && drag == (0.0, 0.0) {
            assert!(
                ring_ref > 20 && ring_mesh * 10 >= ring_ref * 9,
                "ring {ring_mesh}/{ring_ref}"
            );
        }
    }
}

#[test]
#[ignore = "requires a real GPU"]
fn dx12_mesh_matches_the_reference() {
    run_mesh(Backend::Dx12);
}

#[test]
#[ignore = "requires a real GPU"]
fn vulkan_mesh_matches_the_reference() {
    run_mesh(Backend::Vulkan);
}

/// 12A.8: the bone model (the C++ viewer's reconstructed bone, `lean_volume::bone`) against a
/// CPU ray search of the same surface: the zero set of the bone field interpolated linearly on
/// the six tetrahedra of each sample cube (the model is that surface; edge-linear crossings as
/// the C++ mesh), first hit along each pixel's ray, kept slab. Same limits as [`run_mesh`]:
/// silhouette <= 2 %,
/// depth median <= 0.35 mm and 95th percentile <= the largest pitch, the one-voxel ring kept
/// (>= 90 %); color (no slab): the GPU against `bone::shade` of the model's attributes
/// interpolated at the CPU's ray-triangle hit nearest the GPU depth, channel difference > 24 of
/// 255 on <= 5 % of the pixels both cover.
fn run_bone_mesh(backend: Backend) {
    use lean_volume::bone::{self, Levels, Look};
    use lean_volume::mesh::{MAX_TRIANGLES, Spec, extract};
    let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(512)));
    let transport = connect(backend, &ConnectOptions::default()).unwrap();
    assert!(!transport.report().software);
    let cache = Arc::new(GpuCache::new(
        transport,
        manager.clone(),
        CacheConfig::default(),
    ));
    let v = volume(&manager);
    let resident = DvrVolume::upload(&cache, &v, &AtomicBool::new(false)).unwrap();
    let mut renderer = DvrRenderer::new(cache.clone()).unwrap();
    let grid = Grid::of(v.geometry()).unwrap();
    let body = Body::of(&v, [1; 3]).unwrap();
    let levels = Levels::of(0.0);
    let mm = grid
        .axis
        .map(|a| (a.x * a.x + a.y * a.y + a.z * a.z).sqrt());
    let classes = bone::reconstruct(
        [N, N, NZ],
        mm,
        levels,
        &|i, j, k| hu(i, j, k).map(f64::from),
        &AtomicBool::new(false),
    )
    .unwrap();
    let counts = classes.counts();
    assert!(counts[1] > 0, "cortex {counts:?}");
    // The reference volume: the bone field plus the floor, padding kept.
    let derived = {
        let planes: Vec<ImagePlane> = (0..NZ)
            .map(|k| {
                ImagePlane::new(
                    PatientPoint::new(-20.0, -16.0 + 0.3 * k as f64, -24.0 + 1.2 * k as f64),
                    Vec3::new(1.0, 0.0, 0.0),
                    Vec3::new(0.0, 1.0, 0.0),
                    PixelSpacing::new(0.6, 0.8),
                    N as u32,
                    N as u32,
                )
                .unwrap()
            })
            .collect();
        let mut b = Builder::new(&manager, &planes, &|| false).unwrap();
        while let Some(k) = b.next_index() {
            let map = Mapping {
                signed: true,
                slope: 1.0,
                intercept: 0.0,
                padding: Some((-30000, -30000)),
            };
            let pixels: Vec<i16> = (0..N * N)
                .map(|at| {
                    let (i, j) = (at % N, at / N);
                    match hu(i, j, k) {
                        Some(h) => {
                            let f = bone::field(classes.class(i, j, k), f64::from(h), levels.floor);
                            (f + levels.floor).round() as i16
                        }
                        None => -30000,
                    }
                })
                .collect();
            b.push(k, &pixels, map, &|| false).unwrap();
        }
        b.finish().unwrap()
    };
    let pitch = grid
        .axis
        .iter()
        .map(|a| (a.x * a.x + a.y * a.y + a.z * a.z).sqrt())
        .fold(0.0, f64::max);
    let slab = Clip {
        slab: Some((-4.0, 6.0)),
        values: None,
    };
    let m = extract(
        &v,
        &grid,
        &Spec {
            iso: shot(View::Inferior, (0.0, 0.0), Surface::Bone, Clip::default())
                .surface
                .unwrap(),
            values: None,
            cuts: &[],
            body: Some(&body),
            stride: [1; 3],
            max_triangles: MAX_TRIANGLES,
            bone: Some(levels),
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(m.bone, Some(counts));
    let model = DvrMesh::upload(&cache, &m, &AtomicBool::new(false)).unwrap();
    assert!(model.bone);
    // Triangles by the 2 mm cell of their first corner.
    let mut cells: std::collections::HashMap<[i64; 3], Vec<usize>> = Default::default();
    let cell = |p: [f64; 3]| p.map(|c| (c / 2.0).floor() as i64);
    let pos = |i: u32| m.positions[i as usize].map(f64::from);
    for t in 0..m.triangles() {
        cells
            .entry(cell(pos(m.indices[3 * t])))
            .or_default()
            .push(t);
    }
    // The model triangle a ray (from `o` along `d`, both relative to the center) hits nearest
    // `t0`: its corners and barycentric weights.
    let hit = |o: [f64; 3], d: [f64; 3], t0: f64| -> Option<([u32; 3], [f64; 3])> {
        let p: [f64; 3] = std::array::from_fn(|a| o[a] + d[a] * t0);
        let c = cell(p);
        let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        let cross = |a: [f64; 3], b: [f64; 3]| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let mut best: Option<(f64, [u32; 3], [f64; 3])> = None;
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    for &t in cells
                        .get(&[c[0] + dx, c[1] + dy, c[2] + dz])
                        .into_iter()
                        .flatten()
                    {
                        let ids = [m.indices[3 * t], m.indices[3 * t + 1], m.indices[3 * t + 2]];
                        let (a, b, cc) = (pos(ids[0]), pos(ids[1]), pos(ids[2]));
                        let (e1, e2) = (sub(b, a), sub(cc, a));
                        let h = cross(d, e2);
                        let det = dot(e1, h);
                        if det.abs() < 1e-12 {
                            continue;
                        }
                        let s0 = sub(o, a);
                        let u = dot(s0, h) / det;
                        let q = cross(s0, e1);
                        let v = dot(d, q) / det;
                        if !(-1e-6..=1.0 + 1e-6).contains(&u) || v < -1e-6 || u + v > 1.0 + 1e-6 {
                            continue;
                        }
                        let tt = dot(e2, q) / det;
                        if best.is_none_or(|b| (tt - t0).abs() < (b.0 - t0).abs()) {
                            best = Some((tt, ids, [1.0 - u - v, u, v]));
                        }
                    }
                }
            }
        }
        best.filter(|b| (b.0 - t0).abs() < 0.2).map(|b| (b.1, b.2))
    };
    let centre = grid.center();
    let cases = [
        (View::Inferior, (40.0, -30.0), Clip::default()),
        (View::Posterior, (-60.0, 70.0), slab),
        (View::Inferior, (0.0, 0.0), Clip::default()),
        (View::Superior, (25.0, 15.0), Clip::default()),
        (View::Left, (130.0, -45.0), Clip::default()),
    ];
    // The bone field at a sample, very negative in padding and outside the grid.
    let sample = |i: isize, j: isize, k: isize| -> f64 {
        if i < 0 || j < 0 || k < 0 || i >= N as isize || j >= N as isize || k >= NZ as isize {
            return -1e4;
        }
        let (i, j, k) = (i as usize, j as usize, k as usize);
        hu(i, j, k).map_or(-1e4, |h| {
            bone::field(classes.class(i, j, k), f64::from(h), levels.floor)
        })
    };
    // Piecewise-linear field at sample coordinates `q` (Kuhn tetrahedra along the main diagonal).
    let linear = |q: [f64; 3]| -> f64 {
        let n = [N, N, NZ];
        if (0..3).any(|a| q[a] < 0.0 || q[a] > (n[a] - 1) as f64) {
            return -1e4;
        }
        let b: [isize; 3] = std::array::from_fn(|a| (q[a].floor() as isize).min(n[a] as isize - 2));
        let r: [f64; 3] = std::array::from_fn(|a| q[a] - b[a] as f64);
        let mut order = [0usize, 1, 2];
        order.sort_by(|&x, &y| r[y].total_cmp(&r[x]));
        let mut c = b;
        let mut v = (1.0 - r[order[0]]) * sample(c[0], c[1], c[2]);
        for (step, &a) in order.iter().enumerate() {
            c[a] += 1;
            let next = if step < 2 { r[order[step + 1]] } else { 0.0 };
            v += (r[a] - next) * sample(c[0], c[1], c[2]);
        }
        v
    };
    for (case, (view, drag, clip)) in cases.into_iter().enumerate() {
        // 12A.9: the full look and the near-C++ look (no tone, no occlusion) in turn.
        let look = if case == 3 { Look::Cpp } else { Look::Full };
        let mut s = shot(view, drag, Surface::Bone, clip);
        let tint = s.surface.unwrap().rgb;
        s.surface.as_mut().unwrap().side = lean_volume::dvr::Side::Above(levels.floor);
        let (w, h) = (s.width, s.height);
        renderer.set_bone_look(look);
        let mut read = |probe: bool| {
            renderer.depth_probe = probe;
            renderer.render_mesh(&resident, &model, &s).unwrap();
            renderer.finish().unwrap();
            renderer.readback().unwrap().2
        };
        let depth = read(true);
        let colour = read(false);
        let f = s.camera.forward();
        let (right, up) = (s.camera.right, s.camera.up);
        let v3 = |v: Vec3| [v.x, v.y, v.z];
        let (mut total, mut silhouette, mut tint_off, mut both) = (0, 0, 0, 0);
        let (mut diffs, mut ring_ref, mut ring_mesh) = (Vec::new(), 0, 0);
        let mut tri: Vec<f64> = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let at = ((y * w + x) * 4) as usize;
                let trilinear = first_hit(
                    &derived,
                    &grid,
                    s.surface.as_ref().unwrap(),
                    Some(&body),
                    &s,
                    &[],
                    x,
                    y,
                );
                total += 1;
                let got = depth[at + 3] > 127;
                let code = u32::from(depth[at]) << 16
                    | u32::from(depth[at + 1]) << 8
                    | u32::from(depth[at + 2]);
                let t = f64::from(code) / 16.0;
                let o = s.camera.ray_origin(&grid, w, h, f64::from(x), f64::from(y));
                let point = |t: f64| Vec3::new(o.x + f.x * t, o.y + f.y * t, o.z + f.z * t);
                // The reference: march 0.05 mm, then bisect; a ray inside material where it
                // enters the slab or the grid is a cap.
                let want = {
                    let depth = |t: f64| {
                        let p = point(t);
                        (p.x - centre.x) * f.x + (p.y - centre.y) * f.y + (p.z - centre.z) * f.z
                    };
                    let kept = |t: f64| clip.slab.is_none_or(|(a, b)| (a..=b).contains(&depth(t)));
                    let at = |t: f64| linear(grid.voxel_of(point(t)));
                    let end = 4.0 * grid.radius() + 10.0;
                    let mut found = None;
                    let mut before: Option<f64> = None;
                    let mut t = 0.0;
                    while t < end {
                        if kept(t) {
                            let inside = at(t) >= 0.0;
                            if inside {
                                found = Some(match before {
                                    None => (t, true),
                                    Some(lo) => {
                                        let (mut lo, mut hi) = (lo, t);
                                        for _ in 0..24 {
                                            let mid = 0.5 * (lo + hi);
                                            if at(mid) >= 0.0 { hi = mid } else { lo = mid }
                                        }
                                        (hi, false)
                                    }
                                });
                                break;
                            }
                            before = Some(t);
                        } else if before.is_some() {
                            break;
                        }
                        t += 0.05;
                    }
                    found
                };
                if let (Some(a), Some(b)) = (want, trilinear) {
                    tri.push((a.0 - b.t).abs());
                }
                let on_ring = |t: f64| {
                    let q = grid.voxel_of(point(t));
                    ((q[0] - RING.0).hypot(q[1] - RING.1) - 4.5).abs() < 1.5
                };
                if let Some(want) = want
                    && on_ring(want.0)
                {
                    ring_ref += 1;
                }
                if got && on_ring(t) {
                    ring_mesh += 1;
                }
                if got != want.is_some() {
                    silhouette += 1;
                    continue;
                }
                let Some((want_t, want_cap)) = want else {
                    continue;
                };
                both += 1;
                diffs.push((t - want_t).abs());
                if clip.slab.is_some() || want_cap {
                    continue;
                }
                let Some((ids, w3)) =
                    hit([o.x - centre.x, o.y - centre.y, o.z - centre.z], v3(f), t)
                else {
                    continue;
                };
                if ids.iter().any(|&i| m.normals[i as usize][3] == i16::MAX) {
                    continue;
                }
                let unit = |i: u32| {
                    let n = m.normals[i as usize].map(f64::from);
                    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-9);
                    [n[0] / l, n[1] / l, n[2] / l]
                };
                let n: [f64; 3] =
                    std::array::from_fn(|a| (0..3).map(|k| w3[k] * unit(ids[k])[a]).sum());
                let sh: [f64; 2] = std::array::from_fn(|a| {
                    (0..3)
                        .map(|k| w3[k] * f64::from(m.shade[ids[k] as usize][a]) / 65535.0)
                        .sum()
                });
                let rgb = bone::shade(
                    look,
                    tint,
                    n,
                    v3(right),
                    v3(up),
                    v3(f),
                    [0.0, 0.0, 1.0],
                    sh[1],
                    sh[0],
                );
                let off = (0..3)
                    .map(|c| (f64::from(colour[at + c]) - rgb[c] * 255.0).abs())
                    .fold(0.0, f64::max);
                tint_off += usize::from(off > 24.0);
            }
        }
        diffs.sort_by(f64::total_cmp);
        let q = |f: f64| {
            diffs
                .get(((diffs.len() as f64 - 1.0) * f) as usize)
                .copied()
                .unwrap_or(0.0)
        };
        let (median, p95) = (q(0.5), q(0.95));
        tri.sort_by(f64::total_cmp);
        println!(
            "  piecewise-linear vs trilinear surface: median {:.3} mm, p95 {:.3} mm, worst {:.3} mm over {} pixels (not asserted)",
            tri.get(tri.len() / 2).copied().unwrap_or(0.0),
            tri.get((tri.len().max(1) - 1) * 95 / 100)
                .copied()
                .unwrap_or(0.0),
            tri.last().copied().unwrap_or(0.0),
            tri.len()
        );
        println!(
            "{backend:?} bone model {view:?} {look:?} slab {}: lit {both}/{total}, silhouette {silhouette}, depth median {median:.3} mm p95 {p95:.3} mm (pitch {pitch:.2}), color > 24 {tint_off}, triangles {}, classes {counts:?}, ring {ring_mesh}/{ring_ref}",
            clip.slab.is_some(),
            model.triangles
        );
        assert!(both > 30, "the picture is not empty: {both}/{total}");
        assert!(silhouette * 50 <= total, "silhouette {silhouette}/{total}");
        assert!(median <= 0.35, "median {median}");
        assert!(p95 <= pitch, "p95 {p95} > pitch {pitch}");
        assert!(tint_off * 20 <= both, "color {tint_off}/{both}");
        if view == View::Inferior && drag == (0.0, 0.0) {
            assert!(
                ring_ref > 20 && ring_mesh * 10 >= ring_ref * 9,
                "ring {ring_mesh}/{ring_ref}"
            );
        }
    }
}

#[test]
#[ignore = "requires a real GPU"]
fn dx12_bone_model_matches_the_reference() {
    run_bone_mesh(Backend::Dx12);
}

#[test]
#[ignore = "requires a real GPU"]
fn vulkan_bone_model_matches_the_reference() {
    run_bone_mesh(Backend::Vulkan);
}
