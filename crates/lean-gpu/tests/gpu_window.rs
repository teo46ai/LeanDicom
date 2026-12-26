//! Windowing on a real GPU. Requires hardware: `--ignored --test-threads=1`. The reference is
//! always the CPU's Scalar path or a direct calculation from the input; the GPU LUT is NOT the
//! reference.
#![cfg(feature = "gpu")]

#[path = "../../lean-render/tests/common/mod.rs"]
mod common;

use std::time::{Duration, Instant};

use common::phantoms::{self, Phantom, fnv1a};
use common::{Rig, Spec};
use lean_decode::FrameHandle;
use lean_gpu::{
    Backend, BackendChoice, CacheConfig, ConnectOptions, GpuCache, GpuError, Produced, Pump,
    Quarantine, RenderChoice, RenderFailure, View, WgpuTransport, WindowView, connect,
    connect_in_background, render_once, self_test,
};
use lean_pixel::Curve;
use lean_render::{
    OutputFormat, PaddingPolicy, RenderCancellation, RenderMode, RenderOptions, WindowSource,
};
use lean_resources::ResourcePriority as P;

const T: Duration = Duration::from_secs(20);

type Cache = std::sync::Arc<GpuCache<WgpuTransport>>;

fn open(backend: Backend, rig: &Rig) -> Cache {
    // A software adapter is not accepted: a failure must not silently 'pass'.
    let gpu = connect(backend, &ConnectOptions::default()).expect("hardware adapter");
    let r = gpu.report().clone();
    assert!(!r.software, "software adapter: {r:?}");
    assert_eq!(r.backend, format!("{backend:?}"));
    println!("{r:?} pipeline={:?}", gpu.pipeline_time());
    std::sync::Arc::new(GpuCache::new(
        gpu,
        rig.manager.clone(),
        CacheConfig::default(),
    ))
}

fn bytes_le(o: &RenderOptions, rig: &Rig, frame: &FrameHandle) -> Vec<u8> {
    let scalar = RenderOptions {
        mode: RenderMode::Scalar,
        ..*o
    };
    let (out, _) = rig
        .renderer
        .render(frame, &scalar, &RenderCancellation::new())
        .unwrap();
    match o.output {
        OutputFormat::Gray8 => out.as_gray8().unwrap().to_vec(),
        OutputFormat::Gray16 => out
            .as_gray16()
            .unwrap()
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect(),
    }
}

/// Plan, draw on the GPU, wait, present, and read back.
fn on_gpu(c: &Cache, rig: &Rig, frame: &FrameHandle, o: &RenderOptions) -> Vec<u8> {
    let cancel = RenderCancellation::new();
    let (plan, _) = rig.renderer.plan(frame, o, &cancel).unwrap();
    let mut view = View::default();
    let ticket = view.begin_render(c, frame, &plan);
    let r = c
        .render(
            &ticket,
            frame,
            &plan,
            &rig.renderer,
            P::Interactive,
            &cancel,
        )
        .unwrap();
    c.wait(r.output(), T, &|| false).unwrap();
    assert!(view.present_rendered(c, &r));
    c.readback(r.output(), T).unwrap().to_vec()
}

/// Reports the first difference and the total number of differences; there is NO tolerance.
fn same(label: &str, expected: &[u8], actual: &[u8], bpp: usize, width: usize) {
    assert_eq!(expected.len(), actual.len(), "{label}: length");
    let mut diff = expected
        .chunks(bpp)
        .zip(actual.chunks(bpp))
        .enumerate()
        .filter(|(_, (e, a))| e != a);
    if let Some((i, (e, a))) = diff.next() {
        panic!(
            "{label}: first difference ({}, {}) expected {e:?} got {a:?}, total {}",
            i % width,
            i / width,
            1 + diff.count()
        );
    }
}

fn check(c: &Cache, rig: &Rig, frame: &FrameHandle, o: &RenderOptions, label: &str) -> Vec<u8> {
    let gpu = on_gpu(c, rig, frame, o);
    let bpp = if o.output == OutputFormat::Gray8 {
        1
    } else {
        2
    };
    same(
        &format!("{label} {o:?}"),
        &bytes_le(o, rig, frame),
        &gpu,
        bpp,
        frame.columns() as usize,
    );
    gpu
}

fn opts(window: WindowSource, curve: Curve, output: OutputFormat) -> RenderOptions {
    RenderOptions {
        window,
        curve: Some(curve),
        output,
        ..RenderOptions::default()
    }
}

fn manual(center: f64, width: f64) -> WindowSource {
    WindowSource::Manual { center, width }
}

const OUTPUTS: [OutputFormat; 2] = [OutputFormat::Gray8, OutputFormat::Gray16];

/// All codes of each format; for 16 bit over the full range, the expected value comes directly from
/// the input.
fn all_codes(backend: Backend) {
    let rig = Rig::new("gw-codes");
    let c = open(backend, &rig);
    let mut compared = 0usize;
    for (alloc, stored, signed) in [
        (8u16, 8u16, false),
        (8, 8, true),
        (16, 12, false),
        (16, 12, true),
        (16, 16, false),
        (16, 16, true),
    ] {
        let codes = 1usize << stored;
        let lo = if signed { -(codes as i32 / 2) } else { 0 };
        let side = (codes as f64).sqrt() as u16;
        let spec = Spec::new(side, side, alloc, stored, signed);
        // Asymmetric: a row/column swap or a vertical flip breaks equality.
        let values: Vec<i32> = (0..codes).map(|i| lo + i as i32).collect();
        let frame = rig.decode("c.dcm", &spec.build(&values));
        let mid = f64::from(lo) + codes as f64 / 2.0;
        for output in OUTPUTS {
            for invert in [false, true] {
                // LINEAR_EXACT full range: output code = stored - lo (16 bit).
                let o = RenderOptions {
                    user_invert: invert,
                    ..opts(
                        manual(mid - 0.5, codes as f64 - 1.0),
                        Curve::LinearExact,
                        output,
                    )
                };
                let got = check(&c, &rig, &frame, &o, "full range");
                if stored == 16 {
                    let want: Vec<u8> = (0..codes)
                        .flat_map(|i| {
                            let l = if invert { 65535 - i } else { i } as u16;
                            match output {
                                OutputFormat::Gray8 => vec![(l >> 8) as u8],
                                OutputFormat::Gray16 => l.to_le_bytes().to_vec(),
                            }
                        })
                        .collect();
                    same(
                        "expected from input",
                        &want,
                        &got,
                        want.len() / codes,
                        side as usize,
                    );
                }
                compared += codes;
                for curve in [Curve::Linear, Curve::Sigmoid] {
                    let o = RenderOptions {
                        user_invert: invert,
                        ..opts(manual(mid + 3.5, codes as f64 / 3.0), curve, output)
                    };
                    check(&c, &rig, &frame, &o, "all codes");
                    compared += codes;
                }
            }
        }
        // Independent boundary points: the lowest code is black, the highest code is white.
        let got = on_gpu(
            &c,
            &rig,
            &frame,
            &opts(manual(mid, 10.0), Curve::Linear, OutputFormat::Gray8),
        );
        assert_eq!((got[0], got[codes - 1]), (0, 255));
    }
    println!("{backend:?}: all codes {compared} pixels, difference 0");
}

/// Row widths, single row counts, presentation and padding variants.
fn shapes_and_presentation(backend: Backend) {
    let rig = Rig::new("gw-shapes");
    let c = open(backend, &rig);
    let mut compared = 0usize;
    for width in [1u16, 7, 127, 128, 129, 255, 256, 257, 511, 512, 513] {
        for (alloc, signed) in [(8u16, false), (8, true), (16, false), (16, true)] {
            let rows = 3u16;
            let n = usize::from(width) * usize::from(rows);
            let lo = if signed { -(1i32 << (alloc - 1)) } else { 0 };
            let values: Vec<i32> = (0..n)
                .map(|i| lo + ((i * 97 + i / usize::from(width) * 13) % (1 << alloc)) as i32)
                .collect();
            let spec = Spec::new(rows, width, alloc, alloc, signed);
            let frame = rig.decode("s.dcm", &spec.build(&values));
            for output in OUTPUTS {
                let o = opts(WindowSource::AutoMinMax, Curve::Linear, output);
                check(&c, &rig, &frame, &o, "width");
                compared += n;
            }
        }
    }
    // Presentation: slope (negative/fractional), MONOCHROME1, DICOM window/preset, padding
    // policies.
    let values: Vec<i32> = (0..33 * 17).map(|i| (i * 7) % 4096 - 2048).collect();
    let mut spec = Spec::new(17, 33, 16, 12, true);
    spec.windows = vec![(10.0, 300.0), (-200.0, 1200.0)];
    spec.padding = Some((-2048, Some(-2000)));
    for (slope, mono1) in [(1.0, false), (-1.0, false), (0.37, true), (-2.5, true)] {
        spec.slope = Some(slope);
        spec.intercept = Some(-17.25);
        spec.mono1 = mono1;
        let frame = rig.decode("p.dcm", &spec.build(&values));
        for window in [
            WindowSource::DicomFirst,
            WindowSource::DicomPreset(1),
            WindowSource::AutoMinMax,
            manual(3.0, 1.0),
        ] {
            for curve in [Curve::Linear, Curve::LinearExact, Curve::Sigmoid] {
                for padding in [
                    PaddingPolicy::BackgroundBlack,
                    PaddingPolicy::BackgroundWhite,
                    PaddingPolicy::default(),
                ] {
                    for (output, user_invert) in
                        [(OutputFormat::Gray8, false), (OutputFormat::Gray16, true)]
                    {
                        let o = RenderOptions {
                            padding,
                            user_invert,
                            ..opts(window, curve, output)
                        };
                        let cancel = RenderCancellation::new();
                        // Invalid combinations (e.g., narrow LINEAR) give the same error on both
                        // paths.
                        if rig.renderer.plan(&frame, &o, &cancel).is_ok() {
                            check(&c, &rig, &frame, &o, "sunum");
                            compared += values.len();
                        }
                    }
                }
            }
        }
    }
    println!("{backend:?}: format and presentation {compared} pixels, difference 0");
}

fn phantom_jobs() -> Vec<(Phantom, RenderOptions)> {
    let st = |c, w| opts(manual(c, w), Curve::Linear, OutputFormat::Gray8);
    let auto = |curve, out| opts(WindowSource::AutoMinMax, curve, out);
    let gray8 = OutputFormat::Gray8;
    vec![
        (phantoms::ct_calibration(), st(40.0, 400.0)),
        (phantoms::ct_calibration(), st(-600.0, 1500.0)),
        (phantoms::ct_calibration(), st(500.0, 2000.0)),
        (phantoms::ct_calibration(), st(40.0, 80.0)),
        (
            phantoms::ct_calibration(),
            RenderOptions {
                user_invert: true,
                ..st(40.0, 400.0)
            },
        ),
        (phantoms::smooth_gradient(), auto(Curve::Linear, gray8)),
        (phantoms::smooth_gradient(), auto(Curve::LinearExact, gray8)),
        (
            phantoms::smooth_gradient(),
            opts(manual(32768.0, 32768.0), Curve::Sigmoid, gray8),
        ),
        (phantoms::signed_pixels(), auto(Curve::Linear, gray8)),
        (phantoms::fractional_rescale(), auto(Curve::Linear, gray8)),
        (phantoms::padding(), auto(Curve::Linear, gray8)),
        (phantoms::monochrome1(), auto(Curve::Linear, gray8)),
        (phantoms::geometric(), auto(Curve::Linear, gray8)),
        (
            phantoms::full_range_ramp(),
            auto(Curve::LinearExact, OutputFormat::Gray16),
        ),
        (
            phantoms::sigmoid_span(),
            opts(manual(2048.0, 1024.0), Curve::Sigmoid, gray8),
        ),
    ]
}

fn phantom_set(backend: Backend) {
    let rig = Rig::new("gw-phantoms");
    let c = open(backend, &rig);
    let jobs = phantom_jobs();
    assert_eq!(jobs.len(), 15);
    let mut pixels = 0;
    for (i, (phantom, o)) in jobs.iter().enumerate() {
        let frame = rig.decode("f.dcm", &phantom.dicom());
        let got = check(&c, &rig, &frame, o, phantom.name);
        pixels += got.len()
            / if o.output == OutputFormat::Gray8 {
                1
            } else {
                2
            };
        if i == 13 {
            let words: Vec<u16> = got
                .chunks(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect();
            let unique: std::collections::HashSet<u16> = words.iter().copied().collect();
            assert_eq!(unique.len(), 65536);
            // Manifest method: 16-bit samples in big-endian byte order.
            let be: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
            assert_eq!(fnv1a(&be), 0xbc4d_6ad6_79b3_c61d);
        }
    }
    println!("{backend:?}: 15 phantoms {pixels} pixels, difference 0, 14_Gray16 FNV equal");
}

/// 1 decode, 1 raw upload, 100 different real shader results, 100 comparisons.
fn hundred_windows(backend: Backend) {
    for output in OUTPUTS {
        let rig = Rig::new("gw-100");
        let spec = Spec::new(128, 129, 16, 12, true);
        let values: Vec<i32> = (0..128 * 129).map(|i| (i % 4096) - 2048).collect();
        let decodes = rig.engine.metrics().physical_decodes;
        let frame = rig.decode("h.dcm", &spec.build(&values));
        let c = open(backend, &rig);
        let (mut seen, mut readbacks) = (std::collections::HashSet::new(), 0);
        let mut build = Duration::ZERO;
        let mut view = View::default();
        for i in 0..100 {
            let o = opts(
                manual(f64::from(i) * 9.0 - 450.0, 800.0),
                Curve::Linear,
                output,
            );
            let cancel = RenderCancellation::new();
            let (plan, _) = rig.renderer.plan(&frame, &o, &cancel).unwrap();
            let ticket = view.begin_render(&c, &frame, &plan);
            let r = c
                .render(
                    &ticket,
                    &frame,
                    &plan,
                    &rig.renderer,
                    P::Interactive,
                    &cancel,
                )
                .unwrap();
            c.wait(r.output(), T, &|| false).unwrap();
            assert!(view.present_rendered(&c, &r));
            build += r.timing().lut_build;
            let got = c.readback(r.output(), T).unwrap().to_vec();
            readbacks += 1;
            let bpp = if output == OutputFormat::Gray8 { 1 } else { 2 };
            same("100 windows", &bytes_le(&o, &rig, &frame), &got, bpp, 129);
            seen.insert(fnv1a(&got));
        }
        let s = c.stats();
        assert_eq!(rig.engine.metrics().physical_decodes - decodes, 1);
        assert_eq!(seen.len(), 100, "outputs must differ");
        assert_eq!(
            (s.uploads, s.draws, s.lut_uploads, readbacks),
            (1, 100, 100, 100)
        );
        println!(
            "{backend:?} {output:?}: decode=1 raw=1 shader={} lut={} readback={readbacks} \
             difference=0 lut-build={build:?}",
            s.draws, s.lut_uploads
        );
        c.shutdown(T).unwrap();
        // The reservation is held until the external owner (the front frame) is dropped.
        assert_eq!(c.stats().gpu_reserved, 128 * 129 * bpp_of(output) + 16);
        drop(view);
        assert_eq!(c.stats().gpu_reserved, 0);
    }
}

fn bpp_of(o: OutputFormat) -> u64 {
    if o == OutputFormat::Gray8 { 1 } else { 2 }
}

/// 100 requests without waiting; the last visible one is the 100th request. Reservations return at
/// the end.
fn fast_drag(backend: Backend) {
    let rig = Rig::new("gw-drag");
    let spec = Spec::new(512, 512, 16, 12, true);
    let values: Vec<i32> = (0..512 * 512).map(|i| (i % 4096) - 2048).collect();
    let frame = rig.decode("d.dcm", &spec.build(&values));
    let ram = rig.manager.snapshot().reserved.as_bytes();
    let c = open(backend, &rig);
    let mut view = WindowView::default();
    let o = |i: i32| {
        opts(
            manual(f64::from(i), 500.0),
            Curve::Linear,
            OutputFormat::Gray8,
        )
    };
    for i in 1..=100 {
        view.request(&c, &rig.renderer, &frame, &o(i)).unwrap();
        view.pump(&c, &rig.renderer).unwrap();
    }
    let start = Instant::now();
    while view.pump(&c, &rig.renderer).unwrap() != Pump::Idle {
        assert!(start.elapsed() < T);
        std::thread::yield_now();
    }
    let front = view.front(&c).expect("last frame").clone();
    let got = c.readback(&front, T).unwrap().to_vec();
    same(
        "100th request",
        &bytes_le(&o(100), &rig, &frame),
        &got,
        1,
        512,
    );
    let s = c.stats();
    println!(
        "{backend:?} drag: requests=100 shader={} raw={} last=100 reservation={}B",
        s.draws, s.uploads, s.gpu_reserved
    );
    assert!(s.draws <= 100 && s.uploads == 1);
    drop((view, front));
    c.shutdown(T).unwrap();
    assert_eq!(c.stats().gpu_reserved, 0);
    rig.renderer.clear_luts();
    assert_eq!(rig.manager.snapshot().reserved.as_bytes(), ram);
}

/// Opening check (four pipelines) and checked background selection; times are written separately.
fn startup(backend: Backend) {
    let rig = Rig::new("gw-start");
    let ram = rig.manager.snapshot().reserved.as_bytes();
    let gpu = connect(backend, &ConnectOptions::default()).expect("hardware adapter");
    let start = Instant::now();
    assert_eq!(self_test(&gpu, &rig.manager, T), Ok(()));
    let tested = start.elapsed();
    assert_eq!(gpu.take_stray_error(), None);
    drop(gpu);
    for choice in [BackendChoice::Only(backend), BackendChoice::Auto] {
        let open = |q| {
            connect_in_background(choice, ConnectOptions::default(), rig.manager.clone(), q)
                .wait(T)
                .unwrap()
        };
        let start = Instant::now();
        let s = open(Quarantine::default());
        let elapsed = start.elapsed();
        let (got, _) = s.device.as_ref().expect("cihaz");
        // On this machine, Auto selects the first backend in order (DX12).
        let want = match choice {
            BackendChoice::Only(b) => b,
            _ => Backend::Dx12,
        };
        assert_eq!(*got, want);
        println!(
            "{choice:?}: {:?} self-test={tested:?} selection+opening={elapsed:?} attempts={:?}",
            s.adapter, s.attempts
        );
        // A pair that is counted as faulty is not reopened in this session.
        let mut q = Quarantine::default();
        let id = s.adapter.clone().expect("anahtar");
        assert!(q.record(&id, &GpuError::DeviceLost));
        let again = open(q);
        assert_ne!(again.adapter, s.adapter);
        assert!(
            again
                .attempts
                .iter()
                .any(|a| a.error == Some(GpuError::Quarantined))
        );
    }
    assert_eq!(rig.manager.snapshot().reserved.as_bytes(), ram);
}

/// Tight budget on a real device: forced GPU gives an explicit error; Auto gives the real CPU
/// output; the device is not quarantined.
fn narrow_budget(backend: Backend) {
    let rig = Rig::new("gw-budget");
    let spec = Spec::new(64, 64, 16, 12, true);
    let values: Vec<i32> = (0..64 * 64).map(|i| i % 4096 - 2048).collect();
    let frame = rig.decode("b.dcm", &spec.build(&values));
    let gpu = connect(backend, &ConnectOptions::default()).expect("hardware adapter");
    let c = GpuCache::new(
        gpu,
        rig.manager.clone(),
        CacheConfig {
            gpu_budget: 1024,
            ..CacheConfig::default()
        },
    );
    let o = opts(manual(0.0, 500.0), Curve::Linear, OutputFormat::Gray8);
    let cancel = RenderCancellation::new();
    let mut view = View::default();
    let mut once = |choice| {
        render_once(
            choice,
            Some(&c),
            &mut view,
            &rig.renderer,
            &frame,
            &o,
            &cancel,
            T,
        )
    };
    assert!(matches!(
        once(RenderChoice::Gpu),
        Err(RenderFailure::Gpu(GpuError::GpuBudget { .. }))
    ));
    match once(RenderChoice::Auto) {
        Ok(Produced::Cpu {
            frame: out,
            reason: Some(reason),
        }) => {
            assert!(!reason.is_device_fault(), "{reason:?}");
            same(
                "tight budget",
                &bytes_le(&o, &rig, &frame),
                out.as_gray8().unwrap(),
                1,
                64,
            );
        }
        _ => panic!("CPU fallback was expected"),
    }
    c.shutdown(T).unwrap();
    assert_eq!(c.stats().gpu_reserved, 0);
}

macro_rules! both {
    ($($name:ident => $dx:ident, $vk:ident;)*) => {$(
        #[test]
        #[ignore = "real GPU"]
        fn $dx() {
            $name(Backend::Dx12)
        }
        #[test]
        #[ignore = "real GPU"]
        fn $vk() {
            $name(Backend::Vulkan)
        }
    )*};
}

both! {
    all_codes => dx12_window_all_codes, vulkan_window_all_codes;
    shapes_and_presentation => dx12_window_shapes, vulkan_window_shapes;
    phantom_set => dx12_window_phantoms, vulkan_window_phantoms;
    hundred_windows => dx12_window_hundred, vulkan_window_hundred;
    fast_drag => dx12_window_fast_drag, vulkan_window_fast_drag;
    startup => dx12_window_startup, vulkan_window_startup;
    narrow_budget => dx12_window_narrow_budget, vulkan_window_narrow_budget;
}
