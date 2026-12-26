//! 12F: the Cinematic Render against closed-form answers and its own reference mode, on real
//! devices. Random numbers come from fixed seeds, so every run sees the same picture.

use lean_geometry::{ImagePlane, PatientPoint, PixelSpacing, Vec3};
use lean_gpu::cinematic::{CineRenderer, Pipelines, Tile};
use lean_gpu::dvr::DvrVolume;
use lean_gpu::{Backend, CacheConfig, ConnectOptions, GpuCache, WgpuTransport, connect};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::cinematic::{Light, Look, Material, Scene, Tone};
use lean_volume::dvr::{Camera, Clip, Cut, Grid, Screen, View};
use lean_volume::{Builder, Mapping, Volume};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

const PAD: i16 = -2048;
const AIR: i16 = -1000;

struct Bench {
    manager: Arc<ResourceManager>,
    cache: Arc<GpuCache<WgpuTransport>>,
    renderer: CineRenderer,
}

/// A volume centered on the patient origin.
fn build(
    manager: &Arc<ResourceManager>,
    n: [usize; 3],
    pitch: [f64; 3],
    hu: impl Fn([usize; 3]) -> i16,
) -> Volume {
    let first: [f64; 3] = std::array::from_fn(|a| -(n[a] as f64 - 1.0) / 2.0 * pitch[a]);
    let planes: Vec<ImagePlane> = (0..n[2])
        .map(|k| {
            ImagePlane::new(
                PatientPoint::new(first[0], first[1], first[2] + k as f64 * pitch[2]),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
                PixelSpacing::new(pitch[1], pitch[0]),
                n[1] as u32,
                n[0] as u32,
            )
            .unwrap()
        })
        .collect();
    let mut b = Builder::new(manager, &planes, &|| false).unwrap();
    while let Some(k) = b.next_index() {
        // Slices with different calibration hold the same values.
        let slope = [1.0, -1.0, 0.5][k % 3];
        let map = Mapping {
            signed: true,
            slope,
            intercept: 0.0,
            padding: Some((i32::from(PAD) * 4, i32::from(PAD) * 4)),
        };
        let pixels: Vec<i16> = (0..n[0] * n[1])
            .map(|at| match hu([at % n[0], at / n[0], k]) {
                PAD => PAD * 4,
                v => (f64::from(v) / slope) as i16,
            })
            .collect();
        b.push(k, &pixels, map, &|| false).unwrap();
    }
    b.finish().unwrap()
}

impl Bench {
    fn new(backend: Backend) -> Self {
        let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(512)));
        let transport = connect(backend, &ConnectOptions::default()).unwrap();
        assert!(!transport.report().software);
        let cache = Arc::new(GpuCache::new(
            transport,
            manager.clone(),
            CacheConfig::default(),
        ));
        let pipes = Arc::new(Pipelines::new(&cache).unwrap());
        let renderer = CineRenderer::new(cache.clone(), pipes).unwrap();
        Self {
            manager,
            cache,
            renderer,
        }
    }

    fn load(
        &self,
        n: [usize; 3],
        pitch: [f64; 3],
        hu: impl Fn([usize; 3]) -> i16,
    ) -> (DvrVolume, Grid) {
        let v = build(&self.manager, n, pitch, hu);
        let grid = Grid::of(v.geometry()).unwrap();
        (
            DvrVolume::upload(&self.cache, &v, &AtomicBool::new(false)).unwrap(),
            grid,
        )
    }

    /// Light and coverage of `side`² pixels after `spp` samples.
    fn shoot(
        &mut self,
        volume: &DvrVolume,
        scene: &Scene,
        cuts: &[Arc<Cut>],
        side: u32,
        spp: u32,
    ) -> Vec<[f32; 4]> {
        self.renderer.unbind();
        let tile = Tile::all((side, side));
        let mut left = spp;
        while left > 0 {
            let n = left.min(16);
            self.renderer
                .add(volume, scene, cuts, 0, tile, &Tone::default(), n)
                .unwrap();
            self.renderer.finish().unwrap();
            left -= n;
        }
        assert_eq!(self.renderer.samples(), spp);
        let out = self.renderer.light().unwrap();
        assert!(out.iter().flatten().all(|v| v.is_finite() && *v >= 0.0));
        out
    }
}

fn scene(look: Look, view: View) -> Scene {
    Scene {
        camera: Camera::looking(view),
        clip: Clip::default(),
        material: Material::of(look, (0.0, 1000.0)),
        light: Light::default(),
        bounces: 2,
    }
}

/// Mean over the pixels (x, y) with `pick`.
fn mean(image: &[[f32; 4]], side: u32, pick: impl Fn(f64, f64) -> bool) -> [f64; 4] {
    let mut sum = [0.0; 4];
    let mut n = 0.0;
    for (i, p) in image.iter().enumerate() {
        let (x, y) = (i as u32 % side, i as u32 / side);
        let at = |v: u32| (f64::from(v) + 0.5) / f64::from(side) * 2.0 - 1.0;
        if pick(at(x), at(y)) {
            n += 1.0;
            for c in 0..4 {
                sum[c] += f64::from(p[c]);
            }
        }
    }
    assert!(n > 0.0);
    sum.map(|s| s / n)
}

fn middle(image: &[[f32; 4]], side: u32) -> [f64; 4] {
    mean(image, side, |x, y| x.hypot(y) < 0.12)
}

/// Beer-Lambert in a uniform block: the share of rays that meet something is `1 - exp(-σ·L)`,
/// whatever the voxel pitch, the direction, the zoom, the image size and the cell skipping.
fn homogeneous(b: &mut Bench) {
    const HU: i16 = 180;
    let mut s = scene(Look::Bone, View::Anterior);
    s.material.opacity = 0.1;
    let sigma = s
        .material
        .table((f64::from(HU), f64::from(HU) + 1.0))
        .sigma(f64::from(HU));
    // The same 60 mm cube: fine, coarse, and thick slices.
    for (n, pitch) in [
        ([61, 61, 61], [1.0, 1.0, 1.0]),
        ([31, 31, 31], [2.0, 2.0, 2.0]),
        ([121, 61, 13], [0.5, 1.0, 5.0]),
    ] {
        let (volume, _) = b.load(n, pitch, |_| HU);
        for (view, yaw, zoom, side) in [
            (View::Anterior, 0.0, 1.0, 64),
            (View::Inferior, 0.0, 3.0, 64),
            (View::Anterior, 45.0f64, 2.0, 96),
        ] {
            let mut s = s;
            s.camera = Camera::looking(view);
            s.camera.zoom = zoom;
            s.camera
                .rotate(yaw.to_radians() / lean_volume::dvr::DRAG_RADIANS, 0.0);
            // Under 45 degrees the rays through the middle cross the diagonal.
            let near = 0.02 / zoom;
            let length = if yaw > 0.0 { 60.0 * 2f64.sqrt() } else { 60.0 };
            let want = 1.0 - (-sigma * length).exp();
            for skip in [true, false] {
                b.renderer.skip = skip;
                let image = b.shoot(&volume, &s, &[], side, 1024);
                let got = mean(&image, side, |x, y| {
                    x.abs() < near.max(0.03) && y.abs() < 0.2
                })[3];
                println!("{n:?} {view:?} {yaw} skip {skip}: {got:.4} vs {want:.4}");
                assert!(want > 0.2 && want < 0.95);
                assert!((got - want).abs() < 0.012, "{got} vs {want}");
            }
        }
    }
    b.renderer.skip = true;
}

/// Two dense plates: the nearer one is seen, from either side.
fn order(b: &mut Bench) {
    let (volume, _) = b.load([64, 64, 64], [1.0; 3], |[_, j, _]| match j {
        20..28 => 55,
        36..44 => 1000,
        _ => AIR,
    });
    let red = |c: [f64; 4]| c[0] / c[2].max(1e-6);
    let front = middle(
        &b.shoot(&volume, &scene(Look::Muscle, View::Anterior), &[], 48, 64),
        48,
    );
    let back = middle(
        &b.shoot(&volume, &scene(Look::Muscle, View::Posterior), &[], 48, 64),
        48,
    );
    println!("order: {front:?} {back:?}");
    assert!(front[3] > 0.98 && back[3] > 0.98);
    assert!(red(front) > 2.0 * red(back), "{front:?} {back:?}");
}

/// A ball above a wall: the shadow falls away from the lamp, moves with the lamp only, and leaves
/// with the ball when a cut removes it.
fn shadows(b: &mut Bench) {
    let ball = |[i, j, k]: [usize; 3]| {
        let d = |v: usize, c: f64| (v as f64 - c).powi(2);
        (d(i, 48.0) + d(j, 40.0) + d(k, 48.0)).sqrt() < 9.0
    };
    let wall = |at: [usize; 3]| (70..76).contains(&at[1]);
    let with = |at: [usize; 3]| if ball(at) || wall(at) { 1000 } else { AIR };
    let (volume, grid) = b.load([96, 96, 96], [1.0; 3], with);
    let (bare, _) = b.load(
        [96, 96, 96],
        [1.0; 3],
        |at| if wall(at) { 1000 } else { AIR },
    );
    let mut s = scene(Look::Bone, View::Anterior);
    s.bounces = 0;
    s.light.rim_power = 0.0;
    s.light.softness = 0.02;
    let side = 96;
    let left = |x: f64, y: f64| (-0.42..-0.26).contains(&x) && y.abs() < 0.08;
    let right = |x: f64, y: f64| (0.26..0.42).contains(&x) && y.abs() < 0.08;
    s.light.aim([-1.0, 0.0, 1.0]);
    let from_left = b.shoot(&volume, &s, &[], side, 64);
    s.light.aim([1.0, 0.0, 1.0]);
    let from_right = b.shoot(&volume, &s, &[], side, 64);
    let shade = |i: &[[f32; 4]]| (mean(i, side, left)[1], mean(i, side, right)[1]);
    let (a, c) = (shade(&from_left), shade(&from_right));
    println!("shadow: lamp left {a:?}, lamp right {c:?}");
    assert!(a.1 < 0.25 * a.0 && c.0 < 0.25 * c.1);

    // Cut the ball away from the front: the wall is as bright as if it had never been there.
    let screen = Screen::of(&Camera::looking(View::Left), &grid, 96, 96);
    let mm = screen.mm_per_pixel;
    // Seen from the left the ball is 8 mm in front of the middle.
    let (cx, cy) = (48.0 - 7.5 / mm, 48.0);
    let r = 13.0 / mm;
    let outline = [
        (cx - r, cy - r),
        (cx + r, cy - r),
        (cx + r, cy + r),
        (cx - r, cy + r),
    ];
    let cut = Arc::new(Cut::new(&outline, &screen, false).unwrap());
    let removed = b.shoot(&volume, &s, &[cut], side, 64);
    let never = b.shoot(&bare, &s, &[], side, 64);
    let (removed, never) = (shade(&removed), shade(&never));
    println!("cut: {removed:?}, never there {never:?}");
    assert!((removed.0 / never.0 - 1.0).abs() < 0.03);
    assert!((removed.1 / never.1 - 1.0).abs() < 0.03);

    // Between fixed and attached lamps only the turned camera makes a difference.
    let mut fixed = s;
    fixed.light.attach(false, &s.camera);
    let same = shade(&b.shoot(&volume, &fixed, &[], side, 64));
    assert!((same.1 / c.1 - 1.0).abs() < 0.02);
}

/// 1500 slices with one plate at the far end, and thin mist all the way: nothing ends the ray.
fn long_ray(b: &mut Bench) {
    let (volume, _) = b.load([24, 24, 1500], [1.0, 1.0, 1.0], |[_, _, k]| {
        if k < 5 { 1000 } else { AIR }
    });
    let mut s = scene(Look::Bone, View::Inferior);
    s.camera.zoom = 20.0;
    for skip in [true, false] {
        b.renderer.skip = skip;
        let c = middle(&b.shoot(&volume, &s, &[], 32, 16), 32);
        println!("long ray, skip {skip}: {c:?}");
        assert!(c[3] > 0.995 && c[1] > 0.05, "{c:?}");
    }
    b.renderer.skip = true;
}

/// Padding is not air and not tissue, no opacity is black, and a slab keeps only its part.
fn nothing(b: &mut Bench) {
    // Without the padding rule -2048 would sit next to 1000 and draw a false border at 200 HU.
    let (volume, _) = b.load([48, 48, 48], [1.0, 1.0, 2.0], |[i, _, _]| {
        if i < 24 { PAD } else { AIR }
    });
    let mut s = scene(Look::Bone, View::Anterior);
    let empty = b.shoot(&volume, &s, &[], 48, 8);
    assert!(empty.iter().flatten().all(|&v| v == 0.0));
    let (volume, _) = b.load([48, 48, 48], [1.0, 1.0, 2.0], |[i, j, _]| match (i, j) {
        (0..24, _) => PAD,
        (_, 10..14) => 1000,
        _ => AIR,
    });
    let side = 48;
    let image = b.shoot(&volume, &s, &[], side, 32);
    let half = |x0: f64, x1: f64| mean(&image, side, |x, y| (x0..x1).contains(&x) && y.abs() < 0.2);
    assert_eq!(half(-0.3, -0.05)[3], 0.0);
    assert!(half(0.08, 0.3)[3] > 0.99);
    // The plate is 12 mm in front of the middle: a slab behind it is empty.
    s.clip.slab = Some((0.0, 20.0));
    assert!(
        b.shoot(&volume, &s, &[], side, 8)
            .iter()
            .all(|p| p[3] == 0.0)
    );
    s.clip.slab = Some((-20.0, 0.0));
    assert!(middle(&b.shoot(&volume, &s, &[], side, 8), side)[3] > 0.4);
    s.clip.slab = None;
    s.material.upper = Some(150.0);
    assert!(
        b.shoot(&volume, &s, &[], side, 8)
            .iter()
            .all(|p| p[3] == 0.0)
    );
}

/// Tiles are the whole picture cut up; exposure adds no sample; any scene change starts again.
fn bookkeeping(b: &mut Bench) {
    let (volume, _) = b.load([40, 40, 40], [1.0; 3], |[i, j, k]| {
        let r = [i, j, k]
            .iter()
            .map(|&v| (v as f64 - 19.5).powi(2))
            .sum::<f64>()
            .sqrt();
        if r < 14.0 { 700 } else { AIR }
    });
    let s = scene(Look::Bone, View::Anterior);
    let whole = b.shoot(&volume, &s, &[], 96, 16);
    let tone = Tone::default();
    for at in [(0, 0), (40, 0), (0, 40), (40, 40)] {
        let tile = Tile {
            whole: (96, 96),
            at,
            size: (56, 56),
        };
        b.renderer.unbind();
        b.renderer
            .add(&volume, &s, &[], 0, tile, &tone, 16)
            .unwrap();
        let part = b.renderer.light().unwrap();
        for (i, p) in part.iter().enumerate() {
            let (x, y) = (i % 56 + at.0 as usize, i / 56 + at.1 as usize);
            let w = whole[y * 96 + x];
            assert!(
                (0..4).all(|c| (p[c] - w[c]).abs() <= 2e-3),
                "{at:?} {x},{y}"
            );
        }
    }
    let tile = Tile::all((96, 96));
    b.renderer.add(&volume, &s, &[], 0, tile, &tone, 4).unwrap();
    b.renderer.add(&volume, &s, &[], 0, tile, &tone, 4).unwrap();
    assert_eq!(b.renderer.samples(), 8);
    b.renderer.finish().unwrap();
    let before = b.renderer.readback().unwrap().2;
    let (dark, dressed) = (
        Tone {
            exposure: -2.0,
            ..tone
        },
        b.renderer.dressings,
    );
    b.renderer.develop(&volume, &dark).unwrap();
    b.renderer.finish().unwrap();
    let after = b.renderer.readback().unwrap().2;
    assert_eq!(b.renderer.samples(), 8);
    assert!(
        before.iter().map(|&v| u64::from(v)).sum::<u64>()
            > after.iter().map(|&v| u64::from(v)).sum()
    );
    let mut turned = s;
    turned.camera.rotate(10.0, 0.0);
    b.renderer
        .add(&volume, &turned, &[], 0, tile, &tone, 2)
        .unwrap();
    assert_eq!(b.renderer.samples(), 2, "another camera shares nothing");
    b.renderer
        .add(&volume, &turned, &[], 1, tile, &tone, 2)
        .unwrap();
    assert_eq!(b.renderer.samples(), 2, "another cut list shares nothing");
    assert_eq!(
        b.renderer.dressings, dressed,
        "the camera prepares nothing again"
    );
}

/// 12F.1: the picture shows a small ball where [`Camera::project`] says, turned, zoomed, shifted and
/// in perspective, whole or as a tile; a cut drawn around that place in a perspective removes it.
fn projection(b: &mut Bench) {
    let at = [44.0, 15.0, 20.0];
    let (volume, grid) = b.load([60, 60, 40], [1.0, 1.0, 1.5], |[i, j, k]| {
        let d = [i as f64 - at[0], j as f64 - at[1], (k as f64 - at[2]) * 1.5];
        let r = d.iter().map(|v| v * v).sum::<f64>().sqrt();
        if r < 3.0 { 900 } else { AIR }
    });
    let from = |c: Vec3, k: f64, a: Vec3| Vec3::new(c.x + a.x * k, c.y + a.y * k, c.z + a.z * k);
    let place = (0..3).fold(grid.origin, |p, a| from(p, at[a], grid.axis[a]));
    let ball = from(place, -1.0, grid.center());
    let (w, h) = (220u32, 160u32);
    for (fov, turn, zoom, pan) in [
        (0.0, (0.0, 0.0), 1.0, (0.0, 0.0)),
        (0.0, (70.0, -35.0), 1.6, (9.0, -5.0)),
        (10.0, (0.0, 0.0), 1.0, (0.0, 0.0)),
        (45.0, (-110.0, 60.0), 1.3, (-7.0, 6.0)),
        (60.0, (200.0, 20.0), 1.0, (3.0, 2.0)),
    ] {
        let mut s = scene(Look::Bone, View::Anterior);
        (s.camera.fov, s.camera.zoom, s.camera.pan) = (fov, zoom, pan);
        s.camera.rotate(turn.0, turn.1);
        let want = s.camera.project(&grid, w, h, ball);
        let whole = Tile::all((w, h));
        let part = Tile {
            whole: (w, h),
            at: (want.0 as u32 - 30, want.1 as u32 - 30),
            size: (56, 60),
        };
        let mut centre = |tile: Tile, cuts: &[Arc<Cut>]| {
            b.renderer.unbind();
            b.renderer
                .add(
                    &volume,
                    &s,
                    cuts,
                    cuts.len() as u64,
                    tile,
                    &Tone::default(),
                    32,
                )
                .unwrap();
            let (mut sum, mut x, mut y) = (0.0, 0.0, 0.0);
            for (i, p) in b.renderer.light().unwrap().iter().enumerate() {
                let (px, py) = (i as u32 % tile.size.0, i as u32 / tile.size.0);
                let c = f64::from(p[3]);
                sum += c;
                x += c * (f64::from(px + tile.at.0) + 0.5);
                y += c * (f64::from(py + tile.at.1) + 0.5);
            }
            (sum, x / sum, y / sum)
        };
        for tile in [whole, part] {
            let (sum, x, y) = centre(tile, &[]);
            assert!(sum > 20.0, "{fov} {turn:?}: {sum}");
            let off = (x - want.0).hypot(y - want.1);
            println!("fov {fov} {turn:?}: {off:.3} px");
            assert!(off < 0.4, "{fov} {turn:?}: {x} {y}, {want:?}");
        }
        let square = [(-14.0, -14.0), (14.0, -14.0), (14.0, 14.0), (-14.0, 14.0)]
            .map(|p| (want.0 + p.0, want.1 + p.1));
        let cut = |keep| {
            let screen = Screen::of(&s.camera, &grid, w, h);
            [Arc::new(Cut::new(&square, &screen, keep).unwrap())]
        };
        let (all, ..) = centre(whole, &[]);
        assert_eq!(centre(whole, &cut(false)).0, 0.0, "{fov}: removed");
        assert!(
            (centre(whole, &cut(true)).0 / all - 1.0).abs() < 0.02,
            "{fov}: kept"
        );
    }
}

/// 12F.1: a tilted, evenly blurred cylinder in long voxels. Normals point along the true ones in
/// millimeters, and the shading along the cylinder does not show where inside a voxel the edge lies.
fn tilted_cylinder(b: &mut Bench) {
    let (n, pitch) = ([90, 90, 44], [0.6, 0.6, 1.8]);
    let way = {
        let l = (0.35f64 * 0.35 + 0.25 * 0.25 + 1.0).sqrt();
        [0.35 / l, 0.25 / l, 1.0 / l]
    };
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let across = |p: [f64; 3]| -> [f64; 3] {
        let t = dot(p, way);
        std::array::from_fn(|a| p[a] - way[a] * t)
    };
    const RADIUS: f64 = 14.0;
    let (volume, grid) = b.load(n, pitch, |q| {
        let p = std::array::from_fn(|a| (q[a] as f64 - (n[a] as f64 - 1.0) / 2.0) * pitch[a]);
        let r = across(p);
        let x = ((RADIUS - dot(r, r).sqrt()) / 1.0 * 0.5 + 0.5).clamp(0.0, 1.0);
        (-80.0 + 1280.0 * x * x * (3.0 - 2.0 * x)).round() as i16
    });
    let s = scene(Look::Bone, View::Anterior);
    let side = 200;
    // Enough samples that steps, not noise, decide.
    let light = b.shoot(&volume, &s, &[], side, 1024);
    let normals = b.renderer.normals().unwrap();
    let ahead = s.camera.forward();
    let ahead = [ahead.x, ahead.y, ahead.z];
    let (mut errors, mut ripple) = (Vec::new(), Vec::new());
    for x in 0..side {
        let mut column = Vec::new();
        for y in side / 4..side * 3 / 4 {
            let o = s
                .camera
                .ray_origin(&grid, side, side, f64::from(x), f64::from(y));
            let c = grid.center();
            let (o, d) = (across([o.x - c.x, o.y - c.y, o.z - c.z]), across(ahead));
            let (a, h, k) = (dot(d, d), dot(o, d), dot(o, o) - RADIUS * RADIUS);
            // The outer fifth is seen at a graze.
            if (h * h - a * k) / (a * RADIUS * RADIUS) < 0.36 {
                continue;
            }
            let t = (-h - (h * h - a * k).sqrt()) / a;
            let want: [f64; 3] = std::array::from_fn(|i| (o[i] + d[i] * t) / RADIUS);
            let slot = (y * side + x) as usize;
            let got = normals[slot].map(f64::from);
            let c = dot(got, want) / dot(got, got).sqrt();
            errors.push(c.clamp(-1.0, 1.0).acos().to_degrees());
            column.push((want, f64::from(light[slot][1])));
        }
        // Along a column the true normal changes slowly: neighbors four pixels apart differ by
        // noise and by steps only.
        for w in column.windows(9) {
            let mean = w.iter().map(|p| p.1).sum::<f64>() / 9.0;
            ripple.push((w[4].1 / mean - 1.0).abs());
        }
    }
    errors.sort_by(f64::total_cmp);
    ripple.sort_by(f64::total_cmp);
    let (mean, p95) = (
        errors.iter().sum::<f64>() / errors.len() as f64,
        errors[errors.len() * 95 / 100],
    );
    let wave = ripple[ripple.len() * 95 / 100] * 100.0;
    println!("normals: mean {mean:.2} deg, p95 {p95:.2} deg; ripple p95 {wave:.2} %");
    assert!(errors.len() > 3000);
    assert!(mean < 2.0 && p95 < 5.0, "{mean} {p95}");
    assert!(wave < 4.0, "{wave}");
}

/// 12F.1: a surface takes its color from inside its own body: not from what the slab or a cut
/// took away behind it, and not from another body behind a gap.
fn own_colour(b: &mut Bench) {
    // Vessel density, and touching it from behind bone (j grows away from the viewer).
    let vessel = |j: usize, back: i16| match j {
        12..15 => 460,
        15..30 => back,
        _ => AIR,
    };
    let (with, _) = b.load([40, 40, 40], [1.0; 3], |[_, j, _]| vessel(j, 1300));
    let mut s = scene(Look::Vessel, View::Anterior);
    let red = |p: [f64; 4]| p[0] / p[2];
    // Everything from 14.6 on is taken away.
    s.clip.slab = Some((-100.0, 14.6 - 19.5));
    let slab = red(middle(&b.shoot(&with, &s, &[], 64, 256), 64));
    let (never, _) = b.load([40, 40, 40], [1.0; 3], |[_, j, _]| vessel(j, 460));
    let clean = red(middle(&b.shoot(&never, &s, &[], 64, 256), 64));
    s.clip.slab = None;
    let (apart, _) = b.load([40, 40, 40], [1.0; 3], |[_, j, _]| match j {
        12 | 13 => 460,
        15..30 => 1300,
        _ => AIR,
    });
    let gap = red(middle(&b.shoot(&apart, &s, &[], 64, 256), 64));
    println!("red over blue: slab {slab:.2}, never there {clean:.2}, behind a gap {gap:.2}");
    assert!((slab / clean - 1.0).abs() < 0.15, "{slab} {clean}");
    assert!(gap > 0.5 * clean, "{gap} {clean}");
}

fn run(backend: Backend) {
    let mut b = Bench::new(backend);
    homogeneous(&mut b);
    order(&mut b);
    shadows(&mut b);
    long_ray(&mut b);
    nothing(&mut b);
    bookkeeping(&mut b);
    projection(&mut b);
    tilted_cylinder(&mut b);
    own_colour(&mut b);
}

#[test]
#[ignore = "requires a real GPU"]
fn dx12_cinematic() {
    run(Backend::Dx12);
}

#[test]
#[ignore = "requires a real GPU"]
fn vulkan_cinematic() {
    run(Backend::Vulkan);
}
