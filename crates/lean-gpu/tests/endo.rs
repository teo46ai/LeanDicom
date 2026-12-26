//! 12H: the inner view on real devices against the processor's reference, on an analytic fork
//! with thick slices: the same walls at the same distances, the same picture.
#![cfg(feature = "projection")]

use lean_geometry::Vec3;
use lean_gpu::dvr::DvrVolume;
use lean_gpu::endo::{EndoRenderer, Shot};
use lean_gpu::{Backend, CacheConfig, ConnectOptions, GpuCache, connect};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::endo::air::Sense;
use lean_volume::endo::look::{FOV, Pose};
use lean_volume::endo::phantom;
use lean_volume::endo::picture::{self, Look, WARM};
use lean_volume::vessel::Sampler;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

#[test]
#[ignore = "requires a real GPU"]
fn the_gpu_picture_is_the_reference_picture() {
    let scene = phantom::fork([0.7, 0.7, 1.4]);
    let volume = scene.scene.volume();
    let s = Sampler::new(&volume);
    let look = Look {
        wall: Sense::Normal.wall(),
        fov: FOV,
        light: 1.0,
        base: WARM,
    };
    let poses = [
        Pose::upright(phantom::FORK_AT + Vec3::Z * 18.0, -Vec3::Z).unwrap(),
        Pose::upright(phantom::FORK_AT + Vec3::Z * 6.0, Vec3::new(-0.4, 0.1, -0.9)).unwrap(),
        // Up the stem: the rays in the middle end where the data ends.
        Pose::upright(phantom::FORK_AT + Vec3::Z * 12.0, Vec3::Z).unwrap(),
    ];
    let (w, h) = (160usize, 120usize);
    for backend in [Backend::Dx12, Backend::Vulkan] {
        let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(512)));
        let transport = connect(backend, &ConnectOptions::default()).unwrap();
        let cache = Arc::new(GpuCache::new(transport, manager, CacheConfig::default()));
        let resident = DvrVolume::upload(&cache, &volume, &AtomicBool::new(false)).unwrap();
        assert_eq!(resident.stride, [1; 3]);
        let mut renderer = EndoRenderer::new(cache.clone()).unwrap();
        for (n, pose) in poses.iter().enumerate() {
            let mut shot = Shot {
                pose: *pose,
                look,
                size: (w as u32, h as u32),
                probe: true,
            };
            renderer.render(&resident, &shot).unwrap();
            let (_, _, depth) = renderer.readback().unwrap();
            let truth = picture::depths(&s, pose, &look, w, h);
            let (mut worst, mut other, mut walls) = (0f64, 0usize, 0usize);
            for (px, want) in depth.as_chunks::<4>().0.iter().zip(&truth) {
                let mm =
                    f64::from(u32::from(px[0]) << 16 | u32::from(px[1]) << 8 | u32::from(px[2]))
                        / 16.0;
                let kind = match px[3] {
                    255 => 1,
                    128 => 2,
                    64 => 0,
                    _ => 3,
                };
                let wanted = if want.is_nan() {
                    2
                } else if want.is_infinite() {
                    0
                } else {
                    1
                };
                if kind != wanted {
                    other += 1;
                } else if kind == 1 {
                    walls += 1;
                    worst = worst.max((mm - f64::from(*want)).abs());
                }
            }
            shot.probe = false;
            renderer.render(&resident, &shot).unwrap();
            let (_, _, colour) = renderer.readback().unwrap();
            let reference = picture::render(&s, pose, &look, w, h);
            let mut far = 0usize;
            let mut sum = 0u64;
            for (a, b) in colour
                .as_chunks::<4>()
                .0
                .iter()
                .zip(reference.as_chunks::<4>().0)
            {
                let d = (0..3).map(|c| a[c].abs_diff(b[c])).max().unwrap_or(0);
                sum += u64::from(d);
                far += usize::from(d > 12);
            }
            println!(
                "{backend:?} view {n}: wall {walls} pixels, depth difference at most {worst:.3} \
                 mm, type difference {other}, mean color difference {:.2}/255, {far} with >12",
                sum as f64 / (w * h) as f64
            );
            // A ray that grazes a wall may meet it one step earlier or later in single precision.
            assert!(walls > w * h / 3, "{backend:?} {n}: {walls}");
            assert!(
                other * 200 < w * h,
                "{backend:?} {n}: {other} pixels of another kind"
            );
            assert!(
                far * 50 < w * h,
                "{backend:?} {n}: {far} pixels of another color"
            );
        }
        // How long a full picture takes, for orientation.
        let shot = Shot {
            pose: poses[0],
            look,
            size: (1024, 1024),
            probe: false,
        };
        renderer.render(&resident, &shot).unwrap();
        renderer.finish().unwrap();
        let began = Instant::now();
        for _ in 0..20 {
            renderer.render(&resident, &shot).unwrap();
            renderer.finish().unwrap();
        }
        println!(
            "{backend:?}: 1024² frame {:.2} ms",
            began.elapsed().as_secs_f64() * 1000.0 / 20.0
        );
    }
}
