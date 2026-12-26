//! //! Behavior tests: cancellation, LUT cache, presets, automatic window, resource ownership,
//! quantization.
mod common;
use common::*;
use lean_pixel::Curve;

fn manual(c: f64, w: f64, mode: RenderMode) -> RenderOptions {
    RenderOptions {
        window: WindowSource::Manual {
            center: c,
            width: w,
        },
        curve: Some(Curve::LinearExact),
        output: OutputFormat::Gray8,
        mode,
        ..Default::default()
    }
}

fn frame(rig: &Rig, name: &str, mutate: impl FnOnce(&mut Spec), vals: &[i32]) -> FrameHandle {
    let mut sp = Spec::new(2, (vals.len() / 2) as u16, 16, 16, false);
    mutate(&mut sp);
    rig.decode(name, &sp.build(vals))
}

#[test]
fn sixteen_to_eight_conversion_is_independent_and_exact() {
    assert_eq!(level16_to_8(0), 0);
    assert_eq!(level16_to_8(255), 0);
    assert_eq!(level16_to_8(256), 1);
    assert_eq!(level16_to_8(32767), 127);
    assert_eq!(level16_to_8(65535), 255);
    for v in 0..=65535u32 {
        assert_eq!(u32::from(level16_to_8(v as u16)), v / 256);
    }
    assert_eq!(quantize16(0.0), 0);
    assert_eq!(quantize16(0.5), 32767);
    assert_eq!(quantize16(1.0), 65535);
    // truncation (not rounding): 0.99999 -> 65534
    assert_eq!(quantize16(0.99999), 65534);
}

#[test]
fn cancelled_render_never_delivers_and_releases_everything() {
    let rig = Rig::new("cancel");
    let f = frame(&rig, "c.dcm", |_| {}, &[1, 2, 3, 4]);
    let before = rig.manager.snapshot().reserved.as_bytes();
    let c = RenderCancellation::new();
    c.cancel();
    for mode in [RenderMode::Scalar, RenderMode::Lut] {
        let r = rig.renderer.render(&f, &manual(2.0, 4.0, mode), &c);
        assert_eq!(r.err(), Some(RenderError::Cancelled));
    }
    let mut buf = [9u8; 4];
    assert_eq!(
        rig.renderer
            .render_into(
                &f,
                &manual(2.0, 4.0, RenderMode::Scalar),
                &mut RenderTarget::Gray8(&mut buf),
                &c
            )
            .err(),
        Some(RenderError::Cancelled)
    );
    // a cancelled LUT does not enter the cache
    assert_eq!(rig.renderer.lut_metrics().entries, 0);
    rig.renderer.clear_luts();
    assert_eq!(rig.manager.snapshot().reserved.as_bytes(), before);
}

#[test]
fn lut_cache_shares_same_transform_but_never_across_calibrations() {
    let rig = Rig::new("cache");
    let a = frame(&rig, "a.dcm", |_| {}, &[1, 2, 3, 4]);
    let b = frame(&rig, "b.dcm", |_| {}, &[10, 20, 30, 40]); // different slice, same transform
    let c = RenderCancellation::new();
    let o = manual(100.0, 200.0, RenderMode::Lut);
    let (_, s1) = rig.renderer.render(&a, &o, &c).unwrap();
    let (_, s2) = rig.renderer.render(&b, &o, &c).unwrap();
    assert!(!s1.lut_cache_hit);
    assert!(s2.lut_cache_hit, "different slices share the same LUT");
    assert_eq!(rig.renderer.lut_metrics().entries, 1);
    // different calibration: separate LUT
    let d = frame(
        &rig,
        "d.dcm",
        |s| s.intercept = Some(-1024.0),
        &[1, 2, 3, 4],
    );
    let (_, s3) = rig.renderer.render(&d, &o, &c).unwrap();
    assert!(!s3.lut_cache_hit);
    // result with different calibration is really different
    let (ra, _) = rig.renderer.render(&a, &o, &c).unwrap();
    let (rd, _) = rig.renderer.render(&d, &o, &c).unwrap();
    assert_ne!(ra.as_gray8(), rd.as_gray8());
    // uncalibrated ≠ identity calibration (separate in the key)
    let n = frame(
        &rig,
        "n.dcm",
        |s| {
            s.slope = None;
            s.intercept = None;
        },
        &[1, 2, 3, 4],
    );
    let (_, s4) = rig.renderer.render(&n, &o, &c).unwrap();
    assert!(!s4.lut_cache_hit);
    assert!(!s4.calibrated);
    assert_eq!(rig.renderer.lut_metrics().entries, 3);
    // -0.0 and 0.0 are the same key
    let (p0, _) = rig
        .renderer
        .plan(&a, &manual(0.0, 200.0, RenderMode::Lut), &c)
        .unwrap();
    let (pn, _) = rig
        .renderer
        .plan(&a, &manual(-0.0, 200.0, RenderMode::Lut), &c)
        .unwrap();
    assert_eq!(p0.lut_key(), pn.lut_key());
    // invalid parameter does not enter the cache
    let before = rig.renderer.lut_metrics();
    assert!(
        rig.renderer
            .render(&a, &manual(f64::NAN, 200.0, RenderMode::Lut), &c)
            .is_err()
    );
    assert!(
        rig.renderer
            .render(&a, &manual(0.0, 0.0, RenderMode::Lut), &c)
            .is_err()
    );
    let after = rig.renderer.lut_metrics();
    assert_eq!(
        (before.entries, before.misses),
        (after.entries, after.misses)
    );
    // different output format / inversion / padding are separate
    let g16 = RenderOptions {
        output: OutputFormat::Gray16,
        ..o
    };
    let inv = RenderOptions {
        user_invert: true,
        ..o
    };
    assert!(!rig.renderer.render(&a, &g16, &c).unwrap().1.lut_cache_hit);
    assert!(!rig.renderer.render(&a, &inv, &c).unwrap().1.lut_cache_hit);
}

#[test]
fn lut_cache_stays_bounded_and_returns_memory() {
    let rig = Rig::new("bound");
    let f = frame(&rig, "f.dcm", |_| {}, &[1, 2, 3, 4]);
    let c = RenderCancellation::new();
    let base = rig.manager.snapshot().reserved.as_bytes();
    for i in 0..50 {
        rig.renderer
            .render(&f, &manual(f64::from(i), 100.0, RenderMode::Lut), &c)
            .unwrap();
        assert!(rig.renderer.lut_metrics().entries <= 8);
    }
    let m = rig.renderer.lut_metrics();
    assert_eq!((m.entries, m.evictions), (8, 42));
    assert!(m.bytes > 0);
    assert!(rig.manager.snapshot().reserved.as_bytes() >= base + m.bytes);
    rig.renderer.clear_luts();
    assert_eq!(rig.manager.snapshot().reserved.as_bytes(), base);
}

#[test]
fn dicom_presets_are_kept_selected_and_reported() {
    let rig = Rig::new("presets");
    let c = RenderCancellation::new();
    let f = frame(
        &rig,
        "p.dcm",
        |s| {
            s.windows = vec![(40.0, 400.0), (-600.0, 1500.0)];
            s.voi_func = Some("LINEAR_EXACT");
        },
        &[0, 100, 200, 300],
    );
    let first = RenderOptions {
        window: WindowSource::DicomFirst,
        curve: None,
        ..Default::default()
    };
    let (p, _) = rig.renderer.plan(&f, &first, &c).unwrap();
    assert_eq!(
        (p.window().curve, p.window().center, p.window().width),
        (Curve::LinearExact, 40.0, 400.0)
    );
    let second = RenderOptions {
        window: WindowSource::DicomPreset(1),
        ..first
    };
    let (p, _) = rig.renderer.plan(&f, &second, &c).unwrap();
    assert_eq!((p.window().center, p.window().width), (-600.0, 1500.0));
    assert_eq!(dicom_presets(f.display()).unwrap().len(), 2);
    // VOI LUT Function SIGMOID is recognized; explicit override takes effect
    let s = frame(
        &rig,
        "s.dcm",
        |s| {
            s.windows = vec![(100.0, 200.0)];
            s.voi_func = Some("SIGMOID");
        },
        &[0, 100, 200, 300],
    );
    assert_eq!(
        rig.renderer.plan(&s, &first, &c).unwrap().0.window().curve,
        Curve::Sigmoid
    );
    let ov = RenderOptions {
        curve: Some(Curve::Linear),
        ..first
    };
    assert_eq!(
        rig.renderer.plan(&s, &ov, &c).unwrap().0.window().curve,
        Curve::Linear
    );
    // invalid preset (LINEAR w<1) is not silently corrected
    let bad = frame(
        &rig,
        "bad.dcm",
        |s| s.windows = vec![(10.0, 0.5)],
        &[0, 1, 2, 3],
    );
    assert!(matches!(
        rig.renderer.plan(
            &bad,
            &RenderOptions {
                window: WindowSource::DicomFirst,
                ..Default::default()
            },
            &c
        ),
        Err(RenderError::InvalidWindow(_))
    ));
    // no preset
    let none = frame(&rig, "none.dcm", |_| {}, &[0, 1, 2, 3]);
    assert_eq!(
        rig.renderer.plan(&none, &first, &c).err(),
        Some(RenderError::NoWindowAvailable)
    );
}

#[test]
fn automatic_window_cases() {
    let rig = Rig::new("auto");
    let c = RenderCancellation::new();
    let auto = |curve, out| RenderOptions {
        window: WindowSource::AutoMinMax,
        curve: Some(curve),
        output: out,
        mode: RenderMode::Scalar,
        ..Default::default()
    };
    // min -> black, max -> white, LINEAR/LINEAR_EXACT
    for curve in [Curve::Linear, Curve::LinearExact] {
        let f = frame(
            &rig,
            &format!("m{curve:?}.dcm"),
            |s| {
                s.slope = Some(0.5);
                s.intercept = Some(-1024.25);
            },
            &[100, 200, 300, 400],
        );
        let (r, _) = rig
            .renderer
            .render(&f, &auto(curve, OutputFormat::Gray16), &c)
            .unwrap();
        let g = r.as_gray16().unwrap();
        assert_eq!((g[0], g[3]), (0, 65535), "{curve:?}");
    }
    // negative slope: stored min is the highest modality
    let f = frame(
        &rig,
        "neg.dcm",
        |s| {
            s.slope = Some(-1.5);
            s.intercept = Some(500.0);
        },
        &[10, 20, 30, 40],
    );
    let g = rig
        .renderer
        .render(&f, &auto(Curve::LinearExact, OutputFormat::Gray16), &c)
        .unwrap()
        .0
        .as_gray16()
        .unwrap()
        .to_vec();
    assert_eq!((g[0], g[3]), (65535, 0));
    // constant image: mid gray, flag
    let k = frame(&rig, "const.dcm", |_| {}, &[77, 77, 77, 77]);
    let (r, s) = rig
        .renderer
        .render(&k, &auto(Curve::Linear, OutputFormat::Gray16), &c)
        .unwrap();
    assert!(s.auto_constant);
    assert!(r.as_gray16().unwrap().iter().all(|&v| v == 32767));
    // narrow range (2 values)
    let n = frame(&rig, "narrow.dcm", |_| {}, &[5, 6, 5, 6]);
    let g = rig
        .renderer
        .render(&n, &auto(Curve::Linear, OutputFormat::Gray16), &c)
        .unwrap()
        .0
        .as_gray16()
        .unwrap()
        .to_vec();
    assert_eq!((g[0], g[1]), (0, 65535));
    // statistics cache: the second automatic render does not rescan; a window change does not
    // trigger a scan
    let (_, s1) = rig
        .renderer
        .render(&n, &auto(Curve::Linear, OutputFormat::Gray8), &c)
        .unwrap();
    assert!(!s1.auto_scan_performed);
    let m = frame(&rig, "fresh.dcm", |_| {}, &[1, 9, 3, 4]);
    assert!(
        rig.renderer
            .render(&m, &auto(Curve::Linear, OutputFormat::Gray8), &c)
            .unwrap()
            .1
            .auto_scan_performed
    );
    assert!(
        !rig.renderer
            .render(&m, &auto(Curve::Linear, OutputFormat::Gray16), &c)
            .unwrap()
            .1
            .auto_scan_performed
    );
}

#[test]
fn unsupported_inputs_are_reported_not_ignored() {
    let rig = Rig::new("unsup");
    let c = RenderCancellation::new();
    let f = frame(&rig, "u.dcm", |s| s.shape = Some("WEIRD"), &[1, 2, 3, 4]);
    assert_eq!(
        rig.renderer
            .render(&f, &manual(2.0, 4.0, RenderMode::Scalar), &c)
            .err(),
        Some(RenderError::UnsupportedPresentationShape)
    );
    let q = frame(&rig, "q.dcm", |s| s.presentation_seq = true, &[1, 2, 3, 4]);
    assert_eq!(
        rig.renderer
            .render(&q, &manual(2.0, 4.0, RenderMode::Scalar), &c)
            .err(),
        Some(RenderError::UnsupportedPresentationLutSequence)
    );
    let g = frame(&rig, "v.dcm", |s| s.voi_func = Some("WEIRD"), &[1, 2, 3, 4]);
    let o = RenderOptions {
        window: WindowSource::Manual {
            center: 2.0,
            width: 4.0,
        },
        curve: None,
        ..Default::default()
    };
    assert_eq!(
        rig.renderer.render(&g, &o, &c).err(),
        Some(RenderError::UnsupportedVoiLutFunction)
    );
}

#[test]
fn output_ownership_and_reservation_return_to_zero() {
    let rig = Rig::new("own");
    let f = frame(&rig, "o.dcm", |_| {}, &[1, 2, 3, 4]);
    let c = RenderCancellation::new();
    let base = rig.manager.snapshot().reserved.as_bytes();
    let (out, _) = rig
        .renderer
        .render(&f, &manual(2.0, 4.0, RenderMode::Scalar), &c)
        .unwrap();
    assert!(rig.manager.snapshot().reserved.as_bytes() > base);
    drop(out);
    assert_eq!(rig.manager.snapshot().reserved.as_bytes(), base);
    assert_eq!(pixel_count_check(65535, 65535), 65535u64 * 65535);
    // source frame did not change
    assert_eq!(f.pixels().len(), 4);
}

fn pixel_count_check(r: u32, c: u32) -> u64 {
    lean_render::output::pixel_count(r, c).unwrap() as u64
}

#[test]
fn successful_render_never_depends_on_previous_partial_buffer_contents() {
    let rig = Rig::new("abort-buf");
    let f = frame(&rig, "ab.dcm", |_| {}, &[1, 2, 3, 4]);
    let live = RenderCancellation::new();
    for mode in [RenderMode::Scalar, RenderMode::Lut] {
        let o = manual(2.0, 4.0, mode);
        let mut clean = [0u8; 4];
        rig.renderer
            .render_into(&f, &o, &mut RenderTarget::Gray8(&mut clean), &live)
            .unwrap();
        let mut dirty = [0xEEu8; 4];
        let dead = RenderCancellation::new();
        dead.cancel();
        // Treats a cancelled call's target as unusable; its content is undefined and must not be
        // shown.
        assert_eq!(
            rig.renderer
                .render_into(&f, &o, &mut RenderTarget::Gray8(&mut dirty), &dead)
                .err(),
            Some(RenderError::Cancelled)
        );
        rig.renderer
            .render_into(&f, &o, &mut RenderTarget::Gray8(&mut dirty), &live)
            .unwrap();
        assert_eq!(
            dirty, clean,
            "{mode:?}: result depends on old buffer content"
        );
    }
}

#[test]
fn auto_uses_a_ready_lut_below_the_threshold_but_never_builds_one() {
    let rig = Rig::new("auto-hot");
    let f = frame(&rig, "ah.dcm", |_| {}, &[1, 2, 3, 4]); // well below the threshold
    let c = RenderCancellation::new();
    let auto = RenderOptions {
        mode: RenderMode::Auto,
        ..manual(2.0, 4.0, RenderMode::Auto)
    };
    let (r0, s0) = rig.renderer.render(&f, &auto, &c).unwrap();
    assert_eq!(s0.path, RenderPath::Scalar, "no ready LUT: not built");
    assert_eq!(rig.renderer.lut_metrics().entries, 0);
    rig.renderer
        .render(&f, &manual(2.0, 4.0, RenderMode::Lut), &c)
        .unwrap();
    let (r1, s1) = rig.renderer.render(&f, &auto, &c).unwrap();
    assert_eq!(s1.path, RenderPath::Lut);
    assert!(s1.lut_cache_hit);
    assert_eq!(r0.as_gray8(), r1.as_gray8(), "both paths same output");
}

#[test]
fn auto_cold_threshold_follows_table_size() {
    // Threshold: pixel ≥ 2 × table entries (measurement: docs/RENDER_BENCHMARK_06B.md).
    let rig = Rig::new("auto-thr");
    let c = RenderCancellation::new();
    for (alloc, bits, side, want) in [
        (8u16, 8u16, 32u16, RenderPath::Lut), // 1024 ≥ 512
        (8, 8, 16, RenderPath::Scalar),       // 256 < 512
        (16, 12, 128, RenderPath::Lut),       // 16384 ≥ 8192
        (16, 12, 64, RenderPath::Scalar),     // 4096 < 8192
        (16, 16, 256, RenderPath::Scalar),    // 65536 < 131072
        (16, 16, 512, RenderPath::Lut),       // 262144 ≥ 131072
    ] {
        let mut sp = Spec::new(side, side, alloc, bits, false);
        sp.slope = Some(1.0);
        sp.intercept = Some(0.0);
        let n = usize::from(side) * usize::from(side);
        let v: Vec<i32> = (0..n).map(|i| (i % (1usize << bits)) as i32).collect();
        let f = rig.decode(&format!("t{bits}_{side}.dcm"), &sp.build(&v));
        rig.renderer.clear_luts();
        let o = RenderOptions {
            mode: RenderMode::Auto,
            ..manual(
                f64::from(1u32 << (bits - 1)),
                f64::from(1u32 << (bits - 1)),
                RenderMode::Auto,
            )
        };
        let (_, s) = rig.renderer.render(&f, &o, &c).unwrap();
        assert_eq!(s.path, want, "{bits} bit {side}²");
    }
}
