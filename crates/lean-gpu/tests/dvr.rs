//! 09I: the GPU ray march against the CPU reference on a small asymmetric phantom, on real devices.

use lean_geometry::{ImagePlane, PatientPoint, PixelSpacing, Vec3};
use lean_gpu::dvr::{DvrRenderer, DvrVolume, plan_stride};
use lean_gpu::{
    Backend, CacheConfig, ConnectOptions, GpuCache, SyntheticFrame, SyntheticPixels, connect,
};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager, ResourcePriority};
use lean_volume::dvr::{
    Camera, Clip, Cut, Grid, Method, Preset, Screen, Shot, Surface, Transfer, View, march,
};
use lean_volume::{Builder, Mapping, Volume};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

const N: usize = 48;
const NZ: usize = 32;

/// HU of the phantom at voxel (i, j, k); `None` is padding.
fn hu(i: usize, j: usize, k: usize) -> Option<i32> {
    let (x, y, z) = (i as f64, j as f64, k as f64);
    if i < 4 && j < 4 {
        return None;
    }
    let ball = |cx: f64, cy: f64, cz: f64, r: f64| {
        ((x - cx).powi(2) + (y - cy).powi(2) + (z - cz).powi(2)).sqrt() <= r
    };
    // A bone-like sphere on the patient's left (+x), a weaker one on the right.
    if ball(34.0, 24.0, 16.0, 7.0) {
        return Some(900);
    }
    if ball(12.0, 20.0, 12.0, 5.0) {
        return Some(320);
    }
    // A vessel-like cylinder along z and a marker near the head, left side only.
    if ((x - 24.0).powi(2) + (y - 30.0).powi(2)).sqrt() <= 3.0 {
        return Some(250);
    }
    if ball(38.0, 14.0, 27.0, 3.0) {
        return Some(1400);
    }
    Some(if ball(24.0, 24.0, 16.0, 21.0) {
        40
    } else {
        -900
    })
}

fn volume(manager: &Arc<ResourceManager>) -> Arc<Volume> {
    let planes: Vec<ImagePlane> = (0..NZ)
        .map(|k| {
            ImagePlane::new(
                // 0.8 x 0.6 mm in plane, 1.5 mm slices, sheared half a millimeter per slice.
                PatientPoint::new(-18.0, -14.0 + 0.5 * k as f64, -20.0 + 1.5 * k as f64),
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
        // Odd slices are stored with a negative slope: the calibrated values are the same.
        let slope = if k % 2 == 0 { 1.0 } else { -1.0 };
        let map = Mapping {
            signed: true,
            slope,
            intercept: 0.0,
            padding: Some((-2048, -2048)),
        };
        let pixels: Vec<i16> = (0..N * N)
            .map(|at| match hu(at % N, at / N, k) {
                Some(v) => (f64::from(v) / slope) as i16,
                None => -2048,
            })
            .collect();
        b.push(k, &pixels, map, &|| false).unwrap();
    }
    Arc::new(b.finish().unwrap())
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
    assert_eq!(resident.bytes, (N * N * NZ * 2) as u64);
    assert_eq!(resident.range, (-900.0, 1400.0));
    let mut renderer = DvrRenderer::new(cache.clone()).unwrap();
    let grid = Grid::of(v.geometry()).unwrap();
    let (w, h) = (96u32, 80u32);
    // Plain, slab, value window, a cut drawn from the front then turned, smoothed normal.
    let cases = [
        (View::Anterior, Preset::Bone, true, (0.0, 0.0), 0),
        (View::Inferior, Preset::Vessel, false, (0.0, 0.0), 0),
        (View::Left, Preset::SoftTissue, true, (130.0, -45.0), 0),
        (View::Anterior, Preset::Generic, true, (-60.0, 70.0), 0),
        (View::Anterior, Preset::Generic, true, (-60.0, 70.0), 1),
        (View::Left, Preset::Generic, false, (130.0, -45.0), 2),
        (View::Anterior, Preset::Generic, true, (-60.0, 70.0), 3),
        (View::Left, Preset::SoftTissue, true, (130.0, -45.0), 4),
    ];
    for (view, preset, shading, drag, variant) in cases {
        let mut camera = Camera::looking(view);
        camera.rotate(drag.0, drag.1);
        let lut = Transfer {
            preset,
            ..Transfer::default()
        }
        .lut(resident.range);
        let mut clip = Clip::default();
        let mut cuts: Vec<Arc<Cut>> = Vec::new();
        match variant {
            1 => clip.slab = Some((-4.0, 5.0)),
            2 => clip.values = Some((30.0, 500.0)),
            3 => {
                let screen = Screen::of(&Camera::default(), &grid, w, h);
                let keep = [(10.0, 5.0), (90.0, 10.0), (70.0, 75.0), (15.0, 60.0)];
                let remove = [(30.0, 20.0), (60.0, 55.0), (60.0, 20.0), (30.0, 55.0)];
                cuts.push(Arc::new(Cut::new(&keep, &screen, true).unwrap()));
                cuts.push(Arc::new(Cut::new(&remove, &screen, false).unwrap()));
            }
            _ => {}
        }
        let shot = Shot {
            camera,
            width: w,
            height: h,
            step_mm: 0.45,
            shading,
            smooth: variant == 4,
            clip,
            surface: None,
        };
        renderer
            .render(&resident, &lut, &shot, &cuts, false)
            .unwrap();
        renderer.finish().unwrap();
        let (_, _, rgba) = renderer.readback().unwrap();
        let (mut off, mut lit, mut total, mut worst) = (0, 0, 0, 0.0f64);
        for y in (1..h).step_by(3) {
            for x in (1..w).step_by(3) {
                let want = march(&v, &grid, &lut, &shot, &cuts, x, y);
                let at = ((y * w + x) * 4) as usize;
                let diff = (0..4)
                    .map(|c| (f64::from(rgba[at + c]) - want[c] * 255.0).abs())
                    .fold(0.0, f64::max);
                total += 1;
                lit += usize::from(want[3] > 0.2);
                off += usize::from(diff > 4.0);
                worst = worst.max(diff);
            }
        }
        println!(
            "{backend:?} {view:?} {preset:?} v{variant}: {off}/{total} > 4, worst {worst:.1}, lit {lit}"
        );
        assert!(lit * 50 > total, "the picture is not empty: {lit}/{total}");
        // Samples that graze a surface may fall on the other side in single precision.
        assert!(off * 100 <= total, "{off}/{total} differ, worst {worst}");
    }
    // Left/right: from the front the patient's left (bright marker) is on the right of the screen.
    let lut = Transfer::default().lut(resident.range);
    let shot = Shot {
        camera: Camera::default(),
        width: w,
        height: h,
        step_mm: 0.45,
        shading: false,
        smooth: false,
        clip: Clip::default(),
        surface: None,
    };
    renderer.render(&resident, &lut, &shot, &[], false).unwrap();
    renderer.finish().unwrap();
    let (_, _, rgba) = renderer.readback().unwrap();
    let side = |from: u32| -> u64 {
        (0..h)
            .flat_map(|y| (from..from + w / 2).map(move |x| ((y * w + x) * 4) as usize))
            .map(|at| u64::from(rgba[at]))
            .sum()
    };
    assert!(side(w / 2) > 2 * side(0), "{} vs {}", side(w / 2), side(0));
    // The interactive filter draws the same object with one fetch per sample.
    renderer.render(&resident, &lut, &shot, &[], true).unwrap();
    renderer.finish().unwrap();
    assert!(renderer.readback().unwrap().2.iter().any(|&b| b > 100));
}

/// 12E: the layered soft tissue look against [`march`]: slab, HU window, cuts, shading off, another
/// opacity and threshold; skipping empty blocks changes nothing; half the step keeps the density.
fn tissue(backend: Backend) {
    let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)));
    let transport = connect(backend, &ConnectOptions::default()).unwrap();
    let cache = Arc::new(GpuCache::new(
        transport,
        manager.clone(),
        CacheConfig::default(),
    ));
    let v = volume(&manager);
    let resident = DvrVolume::upload(&cache, &v, &AtomicBool::new(false)).unwrap();
    let mut renderer = DvrRenderer::new(cache.clone()).unwrap();
    let grid = Grid::of(v.geometry()).unwrap();
    let (w, h) = (96u32, 80u32);
    let mut draw = |shot: &Shot, lut: &lean_volume::dvr::Lut, cuts: &[Arc<Cut>], skip: bool| {
        renderer.skip = skip;
        renderer.render(&resident, lut, shot, cuts, false).unwrap();
        renderer.finish().unwrap();
        renderer.readback().unwrap().2
    };
    for (view, drag, variant) in [
        (View::Anterior, (0.0, 0.0), 0),
        (View::Left, (130.0, -45.0), 0),
        (View::Anterior, (-60.0, 70.0), 1),
        (View::Left, (130.0, -45.0), 2),
        (View::Anterior, (-60.0, 70.0), 3),
        (View::Inferior, (20.0, 30.0), 4),
        (View::Anterior, (40.0, 10.0), 5),
    ] {
        let mut camera = Camera::looking(view);
        camera.rotate(drag.0, drag.1);
        let mut transfer = Transfer {
            method: Method::Surface,
            surface: Surface::Soft,
            ..Transfer::default()
        };
        assert!(transfer.layered());
        if variant == 5 {
            transfer.shift = 35.0;
            transfer.tissue.opacity = 0.5;
        }
        let lut = transfer.lut(resident.range);
        let mut clip = Clip::default();
        let mut cuts: Vec<Arc<Cut>> = Vec::new();
        match variant {
            1 => clip.slab = Some((-4.0, 5.0)),
            2 => clip.values = Some((30.0, 500.0)),
            3 => {
                let screen = Screen::of(&Camera::default(), &grid, w, h);
                let remove = [(30.0, 20.0), (60.0, 55.0), (60.0, 20.0), (30.0, 55.0)];
                cuts.push(Arc::new(Cut::new(&remove, &screen, false).unwrap()));
            }
            _ => {}
        }
        let shot = Shot {
            camera,
            width: w,
            height: h,
            step_mm: 0.3,
            shading: variant != 4,
            smooth: variant % 2 == 0,
            clip,
            surface: transfer.iso(),
        };
        let rgba = draw(&shot, &lut, &cuts, true);
        assert_eq!(rgba, draw(&shot, &lut, &cuts, false), "skipping is exact");
        let (mut off, mut lit, mut total, mut worst) = (0, 0, 0, 0.0f64);
        for y in (1..h).step_by(3) {
            for x in (1..w).step_by(3) {
                let want = march(&v, &grid, &lut, &shot, &cuts, x, y);
                let at = ((y * w + x) * 4) as usize;
                let diff = (0..4)
                    .map(|c| (f64::from(rgba[at + c]) - want[c] * 255.0).abs())
                    .fold(0.0, f64::max);
                total += 1;
                lit += usize::from(want[3] > 0.2);
                off += usize::from(diff > 4.0);
                worst = worst.max(diff);
            }
        }
        println!(
            "{backend:?} tissue {view:?} v{variant}: {off}/{total} > 4, worst {worst:.1}, lit {lit}"
        );
        assert!(lit * 50 > total, "the picture is not empty: {lit}/{total}");
        assert!(off * 100 <= total, "{off}/{total} differ, worst {worst}");
        let fine = draw(
            &Shot {
                step_mm: 0.15,
                ..shot
            },
            &lut,
            &cuts,
            true,
        );
        let mean = |a: &[u8]| a.iter().map(|&b| f64::from(b)).sum::<f64>() / a.len() as f64;
        let (a, b) = (mean(&rgba), mean(&fine));
        assert!((a - b).abs() < 0.03 * a, "step changes density: {a} {b}");
    }
}

#[test]
#[ignore = "requires a real GPU"]
fn dx12_tissue_matches_the_reference() {
    tissue(Backend::Dx12);
}

#[test]
#[ignore = "requires a real GPU"]
fn vulkan_tissue_matches_the_reference() {
    tissue(Backend::Vulkan);
}

#[test]
#[ignore = "requires a real GPU"]
fn dx12_matches_the_reference() {
    run(Backend::Dx12);
}

#[test]
#[ignore = "requires a real GPU"]
fn vulkan_matches_the_reference() {
    run(Backend::Vulkan);
}

#[test]
fn the_preview_stride_respects_the_budget_and_the_device() {
    let mib = |n: u64| n << 20;
    assert_eq!(
        plan_stride([512, 512, 300], 2048, mib(168)),
        Some([1, 1, 1])
    );
    assert_eq!(
        plan_stride([512, 512, 1000], 2048, mib(168)),
        Some([2, 2, 1])
    );
    assert_eq!(
        plan_stride([512, 512, 2000], 2048, mib(168)),
        Some([2, 2, 2])
    );
    assert_eq!(
        plan_stride([1024, 1024, 500], 2048, mib(168)),
        Some([2, 2, 2])
    );
    assert_eq!(
        plan_stride([512, 512, 3000], 2048, mib(2000)),
        Some([2, 2, 2])
    );
    assert_eq!(plan_stride([512, 512, 300], 2048, mib(1)), None);
}

/// 16×16×600 voxels of 0.2×0.2×2 mm: transparent air, then a dense block only at the far end.
fn long_volume(manager: &Arc<ResourceManager>) -> Arc<Volume> {
    let planes: Vec<ImagePlane> = (0..600)
        .map(|k| {
            ImagePlane::new(
                PatientPoint::new(0.0, 0.0, 2.0 * k as f64),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
                PixelSpacing::new(0.2, 0.2),
                16,
                16,
            )
            .unwrap()
        })
        .collect();
    let mut b = Builder::new(manager, &planes, &|| false).unwrap();
    while let Some(k) = b.next_index() {
        let map = Mapping {
            signed: true,
            slope: 1.0,
            intercept: 0.0,
            padding: None,
        };
        let value: i16 = if k >= 590 { 900 } else { -900 };
        b.push(k, &[value; 256][..], map, &|| false).unwrap();
    }
    Arc::new(b.finish().unwrap())
}

/// 12D: 2D frames left in the cache by scrolling give way to the 3D volume; it neither fails nor
/// gets coarser. A frame that is on screen stays.
#[test]
#[ignore = "requires a real GPU"]
fn idle_2d_frames_do_not_shrink_the_volume() {
    for backend in [Backend::Dx12, Backend::Vulkan] {
        let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)));
        let v = volume(&manager);
        let transport = connect(backend, &ConnectOptions::default()).unwrap();
        let cache = GpuCache::new(
            transport,
            manager.clone(),
            CacheConfig {
                gpu_budget: (24 << 20) + (256 << 10),
                ..Default::default()
            },
        );
        let frame = |side: u32| {
            let n = (side * side) as usize;
            SyntheticFrame::new(side, side, SyntheticPixels::U16(vec![side as u16; n])).unwrap()
        };
        let wait = std::time::Duration::from_secs(10);
        let shown = frame(128);
        let (held, _) = (cache.acquire_synthetic(&shown, ResourcePriority::Interactive)).unwrap();
        cache.wait(&held, wait, &|| false).unwrap();
        while cache.stats().gpu_reserved < 24 << 20 {
            let (g, _) =
                (cache.acquire_synthetic(&frame(1024), ResourcePriority::Interactive)).unwrap();
            cache.wait(&g, wait, &|| false).unwrap();
        }
        let resident = DvrVolume::upload(&cache, &v, &AtomicBool::new(false)).unwrap();
        assert_eq!(resident.stride, [1; 3], "{backend:?}");
        let (_, hit) = (cache.acquire_synthetic(&shown, ResourcePriority::Interactive)).unwrap();
        assert!(hit, "{backend:?}: the frame on screen was dropped");
        assert!(cache.stats().gpu_peak <= (24 << 20) + (256 << 10));
    }
}

#[test]
#[ignore = "requires a real GPU"]
fn a_long_ray_reaches_the_far_end() {
    for backend in [Backend::Dx12, Backend::Vulkan] {
        let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)));
        let volume = long_volume(&manager);
        let transport = connect(backend, &ConnectOptions::default()).unwrap();
        let cache = Arc::new(GpuCache::new(
            transport,
            manager.clone(),
            CacheConfig::default(),
        ));
        let dvr = DvrVolume::upload(&cache, &volume, &AtomicBool::new(false)).unwrap();
        let mut renderer = DvrRenderer::new(cache.clone()).unwrap();
        let grid = dvr.grid;
        let mut camera = Camera::looking(View::Inferior);
        camera.zoom = 20.0;
        let shot = Shot {
            camera,
            width: 256,
            height: 256,
            step_mm: grid.min_pitch() * 0.6,
            shading: false,
            smooth: false,
            clip: Clip::default(),
            surface: None,
        };
        let lut = Transfer {
            preset: Preset::Bone,
            ..Transfer::default()
        }
        .lut(dvr.range);
        renderer.render(&dvr, &lut, &shot, &[], false).unwrap();
        let (_, _, rgba) = renderer.readback().unwrap();
        let nominal = (2.0 * 599.0) / shot.step_mm;
        assert!(
            nominal > 8192.0,
            "the case needs more than the old limit: {nominal}"
        );
        for (x, y) in [(127, 127), (128, 130), (125, 124)] {
            let want = march(&volume, &grid, &lut, &shot, &[], x, y);
            let got = &rgba[(y as usize * 256 + x as usize) * 4..][..4];
            println!("{backend:?} {x},{y} got {got:?} want alpha {:.3}", want[3]);
            assert!(want[3] > 0.9, "the reference sees the block");
            for c in 0..4 {
                assert!((f64::from(got[c]) - want[c] * 255.0).abs() <= 4.0);
            }
        }
    }
}
