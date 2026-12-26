//! Required numeric tests (A–K). Each expected value was calculated independently by hand.
mod common;
use common::*;
use lean_pixel::Curve;

fn opts(window: WindowSource, curve: Curve, out: OutputFormat) -> RenderOptions {
    RenderOptions {
        window,
        curve: Some(curve),
        output: out,
        mode: RenderMode::Scalar,
        ..Default::default()
    }
}

fn render16(rig: &Rig, f: &FrameHandle, o: &RenderOptions) -> Vec<u16> {
    let r = rig
        .renderer
        .render(f, o, &RenderCancellation::new())
        .unwrap();
    gray16(&r)
}

fn one_row(rig: &Rig, name: &str, spec: &Spec, values: &[i32]) -> FrameHandle {
    let mut s = Spec {
        ..Spec::new(1, values.len() as u16, spec.alloc, spec.stored, spec.signed)
    };
    s.slope = spec.slope;
    s.intercept = spec.intercept;
    s.padding = spec.padding;
    s.mono1 = spec.mono1;
    s.windows = spec.windows.clone();
    s.voi_func = spec.voi_func;
    s.shape = spec.shape;
    s.presentation_seq = spec.presentation_seq;
    rig.decode(name, &s.build(values))
}

#[test]
fn a_linear_c40_w400() {
    let rig = Rig::new("a");
    let mut sp = Spec::new(1, 1, 16, 16, true);
    sp.slope = Some(1.0);
    sp.intercept = Some(0.0);
    let vals = [-160, 239, 40, -161, 240, 0, -100];
    let f = one_row(&rig, "a.dcm", &sp, &vals);
    let o = opts(
        WindowSource::Manual {
            center: 40.0,
            width: 400.0,
        },
        Curve::Linear,
        OutputFormat::Gray16,
    );
    let out = render16(&rig, &f, &o);
    assert_eq!(out[0], 0);
    assert_eq!(out[1], 65535);
    assert_eq!(out[3], 0);
    assert_eq!(out[4], 65535);
    // intermediate values from an independent formula: ((x-(c-0.5))/(w-1)+0.5) * 65535, truncation
    for (i, &x) in vals.iter().enumerate() {
        let y = ((f64::from(x) - 39.5) / 399.0 + 0.5).clamp(0.0, 1.0);
        assert_eq!(out[i], (y * 65535.0) as u16, "x={x}");
    }
}

#[test]
fn b_linear_width_one_threshold() {
    let rig = Rig::new("b");
    let mut sp = Spec::new(1, 1, 16, 16, false);
    sp.slope = Some(0.5);
    sp.intercept = Some(0.0); // stored 198 -> 99, 199 -> 99.5, 200 -> 100
    let f = one_row(&rig, "b.dcm", &sp, &[198, 199, 200]);
    let o = opts(
        WindowSource::Manual {
            center: 100.0,
            width: 1.0,
        },
        Curve::Linear,
        OutputFormat::Gray16,
    );
    assert_eq!(render16(&rig, &f, &o), [0, 0, 65535]);
}

#[test]
fn c_linear_exact() {
    let rig = Rig::new("c");
    let mut sp = Spec::new(1, 1, 16, 16, false);
    sp.slope = Some(1.0);
    sp.intercept = Some(0.0);
    let f = one_row(&rig, "c.dcm", &sp, &[0, 100, 200]);
    let o = opts(
        WindowSource::Manual {
            center: 100.0,
            width: 200.0,
        },
        Curve::LinearExact,
        OutputFormat::Gray16,
    );
    assert_eq!(render16(&rig, &f, &o), [0, 32767, 65535]);
}

#[test]
fn d_sigmoid_center_and_extremes_are_finite() {
    let rig = Rig::new("d");
    let mut sp = Spec::new(1, 1, 16, 16, true);
    sp.slope = Some(1000000.0);
    sp.intercept = Some(0.0);
    let f = one_row(&rig, "d.dcm", &sp, &[0, 32767, -32768]);
    let o = opts(
        WindowSource::Manual {
            center: 0.0,
            width: 200.0,
        },
        Curve::Sigmoid,
        OutputFormat::Gray16,
    );
    let out = render16(&rig, &f, &o);
    assert_eq!(out[0], 32767); // y = 0.5
    assert_eq!(out[1], 65535); // +3.3e10: no exponential overflow
    assert_eq!(out[2], 0); // -3.3e10: no underflow, no NaN
    // center 100, width 200, x=100 -> 32767
    let mut sp2 = Spec::new(1, 1, 16, 16, false);
    sp2.slope = Some(1.0);
    sp2.intercept = Some(0.0);
    let f2 = one_row(&rig, "d2.dcm", &sp2, &[100]);
    let o2 = opts(
        WindowSource::Manual {
            center: 100.0,
            width: 200.0,
        },
        Curve::Sigmoid,
        OutputFormat::Gray16,
    );
    assert_eq!(render16(&rig, &f2, &o2), [32767]);
}

#[test]
fn e_ct_calibration() {
    let rig = Rig::new("e");
    let mut sp = Spec::new(1, 1, 16, 16, false);
    sp.slope = Some(1.0);
    sp.intercept = Some(-1024.0);
    let f = one_row(&rig, "e.dcm", &sp, &[0, 1024, 1064, 2024]);
    // modality: -1024, 0, 40, 1000. Window LINEAR_EXACT c=0, w=2048 -> y = x/2048 + .5
    let o = opts(
        WindowSource::Manual {
            center: 0.0,
            width: 2048.0,
        },
        Curve::LinearExact,
        OutputFormat::Gray16,
    );
    let out = render16(&rig, &f, &o);
    let want = |x: f64| ((x / 2048.0 + 0.5).clamp(0.0, 1.0) * 65535.0) as u16;
    assert_eq!(out, [want(-1024.0), want(0.0), want(40.0), want(1000.0)]);
    assert_eq!(out[0], 0);
    // Window W=40 c=40 LINEAR_EXACT: modality 0 -> 0; 40 -> 0.5; 1000 -> 1
    let o2 = opts(
        WindowSource::Manual {
            center: 40.0,
            width: 80.0,
        },
        Curve::LinearExact,
        OutputFormat::Gray16,
    );
    let out2 = render16(&rig, &f, &o2);
    assert_eq!(out2[1], 0);
    assert_eq!(out2[2], 32767);
    assert_eq!(out2[3], 65535);
}

#[test]
fn f_fractional_calibration_keeps_the_half() {
    // stored 2049, slope 0.5, intercept -1024 -> modality 0.5. LINEAR_EXACT c=0 w=2 -> y = .25+.5 = 0.75
    let rig = Rig::new("f");
    let mut sp = Spec::new(1, 1, 16, 16, false);
    sp.slope = Some(0.5);
    sp.intercept = Some(-1024.0);
    let f = one_row(&rig, "f.dcm", &sp, &[2049, 2048, 2050]);
    let o = opts(
        WindowSource::Manual {
            center: 0.0,
            width: 2.0,
        },
        Curve::LinearExact,
        OutputFormat::Gray16,
    );
    let out = render16(&rig, &f, &o);
    // 0.5 -> 0.75; 0 -> 0.5; 1 -> 1.0 (0.5/2*... (1-0)/2+.5 = 1.0)
    assert_eq!(out, [(0.75f64 * 65535.0) as u16, 32767, 65535]);
    // Rounding to 0 or 1 would have produced 32767/65535:
    assert_ne!(out[0], 32767);
    assert_ne!(out[0], 65535);
}

#[test]
fn g_negative_slope_and_large_modality_not_clipped() {
    let rig = Rig::new("g");
    let mut sp = Spec::new(1, 1, 16, 16, false);
    sp.slope = Some(-2.0);
    sp.intercept = Some(1000.0);
    let f = one_row(&rig, "g.dcm", &sp, &[100, 0, 60000]);
    // 100 -> 800; 0 -> 1000; 60000 -> -119000
    let o = opts(
        WindowSource::Manual {
            center: 800.0,
            width: 2.0,
        },
        Curve::LinearExact,
        OutputFormat::Gray16,
    );
    let out = render16(&rig, &f, &o);
    assert_eq!(out[0], 32767);
    assert_eq!(out[1], 65535);
    assert_eq!(out[2], 0);
    // 60000 * 2 + 10000 = 130000 : no early clipping at the 16 bit limit
    let mut sp2 = Spec::new(1, 1, 16, 16, false);
    sp2.slope = Some(2.0);
    sp2.intercept = Some(10000.0);
    let f2 = one_row(&rig, "g2.dcm", &sp2, &[60000, 59999]);
    let o2 = opts(
        WindowSource::Manual {
            center: 130000.0,
            width: 4.0,
        },
        Curve::LinearExact,
        OutputFormat::Gray16,
    );
    let out2 = render16(&rig, &f2, &o2);
    assert_eq!(out2[0], 32767); // exact center: 130000
    assert_eq!(
        out2[1],
        (((129998.0 - 130000.0) / 4.0 + 0.5) * 65535.0) as u16
    );
}

#[test]
fn h_signedness_and_bit_widths_cover_extremes() {
    let rig = Rig::new("h");
    for (alloc, stored, signed) in [
        (8u16, 8u16, false),
        (8, 8, true),
        (16, 12, false),
        (16, 12, true),
        (16, 16, false),
        (16, 16, true),
    ] {
        let (lo, hi) = if signed {
            (-(1i32 << (stored - 1)), (1i32 << (stored - 1)) - 1)
        } else {
            (0, (1i32 << stored) - 1)
        };
        let mut sp = Spec::new(1, 1, alloc, stored, signed);
        sp.slope = Some(1.0);
        sp.intercept = Some(0.0);
        let f = one_row(
            &rig,
            &format!("h{alloc}{stored}{signed}.dcm"),
            &sp,
            &[lo, hi, 0.max(lo)],
        );
        let o = opts(
            WindowSource::Manual {
                center: f64::from(lo + hi) / 2.0,
                width: f64::from(hi - lo),
            },
            Curve::LinearExact,
            OutputFormat::Gray16,
        );
        let out = render16(&rig, &f, &o);
        assert_eq!(out[0], 0, "{alloc}/{stored}/{signed} min");
        assert_eq!(out[1], 65535, "{alloc}/{stored}/{signed} max");
    }
}

#[test]
fn i_padding_single_range_signed_all_inversion_auto() {
    let rig = Rig::new("i");
    // single value, signed: -2000 padding
    let mut sp = Spec::new(1, 1, 16, 16, true);
    sp.padding = Some((-2000, None));
    sp.slope = Some(1.0);
    sp.intercept = Some(0.0);
    let vals = [-2000, -1999, 0, 100];
    let f = one_row(&rig, "i1.dcm", &sp, &vals);
    let o = RenderOptions {
        window: WindowSource::Manual {
            center: -1999.0,
            width: 2.0,
        },
        curve: Some(Curve::LinearExact),
        output: OutputFormat::Gray16,
        mode: RenderMode::Scalar,
        ..Default::default()
    };
    let out = render16(&rig, &f, &o);
    assert_eq!(
        out[0], 0,
        "padding is black (the window would not map -2000 to white, but 0 is expected)"
    );
    assert_eq!(out[1], 32767);
    // inversion does not affect padding (BackgroundBlack)
    let oi = RenderOptions {
        user_invert: true,
        ..o
    };
    let outi = render16(&rig, &f, &oi);
    assert_eq!(outi[0], 0);
    assert_eq!(outi[1], 32767);
    // white background
    let ow = RenderOptions {
        padding: PaddingPolicy::BackgroundWhite,
        ..o
    };
    assert_eq!(render16(&rig, &f, &ow)[0], 65535);
    // WindowAsPixel: padding is a normal pixel (it passes through the window): -2000 -> y =
    // (−2000+1999)/2+.5 = 0
    let ow = RenderOptions {
        padding: PaddingPolicy::WindowAsPixel,
        window: WindowSource::Manual {
            center: -2000.0,
            width: 2.0,
        },
        ..o
    };
    assert_eq!(render16(&rig, &f, &ow)[0], 32767);
    // range (inclusive): 10..=20 padding
    let mut sp2 = Spec::new(1, 1, 16, 16, false);
    sp2.padding = Some((10, Some(20)));
    let f2 = one_row(&rig, "i2.dcm", &sp2, &[9, 10, 15, 20, 21]);
    let oa = opts(
        WindowSource::Manual {
            center: 15.0,
            width: 30.0,
        },
        Curve::LinearExact,
        OutputFormat::Gray16,
    );
    let o2 = render16(&rig, &f2, &oa);
    assert_ne!(o2[0], 0);
    assert_eq!(&o2[1..4], &[0, 0, 0]);
    assert_ne!(o2[4], 0);
    // all padding + automatic window: deterministic, no error
    let f3 = one_row(&rig, "i3.dcm", &sp2, &[12, 12, 12]);
    let (_, st) = rig
        .renderer
        .render(
            &f3,
            &RenderOptions {
                output: OutputFormat::Gray16,
                ..Default::default()
            },
            &RenderCancellation::new(),
        )
        .unwrap();
    assert!(st.auto_all_padding);
    // padding does not enter the automatic window statistics: a value outside 0xFFFF in padding
    // must not skew min/max
    let mut sp4 = Spec::new(1, 1, 16, 16, false);
    sp4.padding = Some((0, None));
    let f4 = one_row(&rig, "i4.dcm", &sp4, &[0, 100, 200, 0]);
    let r4 = rig
        .renderer
        .render(
            &f4,
            &RenderOptions {
                output: OutputFormat::Gray16,
                window: WindowSource::AutoMinMax,
                curve: Some(Curve::LinearExact),
                ..Default::default()
            },
            &RenderCancellation::new(),
        )
        .unwrap();
    let o4 = gray16(&r4);
    assert_eq!(o4, [0, 0, 65535, 0]); // 100 (min) black, 200 (max) white; padding black
}

#[test]
fn j_photometric_and_user_invert_matrix() {
    let rig = Rig::new("j");
    for (mono1, user, inverted) in [
        (false, false, false),
        (false, true, true),
        (true, false, true),
        (true, true, false),
    ] {
        let mut sp = Spec::new(1, 1, 16, 16, false);
        sp.mono1 = mono1;
        let f = one_row(&rig, &format!("j{mono1}{user}.dcm"), &sp, &[0, 1000]);
        let o = RenderOptions {
            window: WindowSource::Manual {
                center: 500.0,
                width: 1000.0,
            },
            curve: Some(Curve::LinearExact),
            output: OutputFormat::Gray16,
            user_invert: user,
            mode: RenderMode::Scalar,
            ..Default::default()
        };
        let out = render16(&rig, &f, &o);
        let want = if inverted { [65535, 0] } else { [0, 65535] };
        assert_eq!(out, want, "mono1={mono1} user={user}");
    }
    // Explicit Presentation LUT Shape
    let mut sp = Spec::new(1, 1, 16, 16, false);
    sp.shape = Some("INVERSE");
    let f = one_row(&rig, "j-inv.dcm", &sp, &[0, 1000]);
    let o = RenderOptions {
        window: WindowSource::Manual {
            center: 500.0,
            width: 1000.0,
        },
        curve: Some(Curve::LinearExact),
        output: OutputFormat::Gray16,
        mode: RenderMode::Scalar,
        ..Default::default()
    };
    assert_eq!(render16(&rig, &f, &o), [65535, 0]);
    // MONOCHROME1 + explicit shape: no double inversion, no silent approximate result -> controlled
    // error
    let mut sp = Spec::new(1, 1, 16, 16, false);
    sp.mono1 = true;
    sp.shape = Some("IDENTITY");
    let f = one_row(&rig, "j-conf.dcm", &sp, &[0, 1000]);
    assert!(matches!(
        rig.renderer.render(&f, &o, &RenderCancellation::new()),
        Err(RenderError::AmbiguousPresentation(_))
    ));
    let o_auth = RenderOptions {
        presentation: PresentationPolicy::ShapeAuthoritative,
        ..o
    };
    assert_eq!(render16(&rig, &f, &o_auth), [0, 65535]);
}

#[test]
fn k_invalid_inputs_are_controlled_errors() {
    let rig = Rig::new("k");
    let sp = Spec::new(2, 2, 16, 16, false);
    let f = rig.decode("k.dcm", &sp.build(&[1, 2, 3, 4]));
    let c = RenderCancellation::new();
    let bad = |center: f64, width: f64, curve: Curve| {
        let o = RenderOptions {
            window: WindowSource::Manual { center, width },
            curve: Some(curve),
            ..Default::default()
        };
        rig.renderer.render(&f, &o, &c).err()
    };
    for (cc, w, cv) in [
        (f64::NAN, 10.0, Curve::Linear),
        (0.0, f64::INFINITY, Curve::LinearExact),
        (0.0, -5.0, Curve::Sigmoid),
        (0.0, 0.0, Curve::LinearExact),
        (0.0, 0.5, Curve::Linear),
        (f64::NEG_INFINITY, 10.0, Curve::Linear),
    ] {
        assert!(
            matches!(bad(cc, w, cv), Some(RenderError::InvalidWindow(_))),
            "{cc} {w}"
        );
    }
    // invalid preset
    let o = RenderOptions {
        window: WindowSource::DicomPreset(3),
        ..Default::default()
    };
    assert_eq!(
        rig.renderer.render(&f, &o, &c).err(),
        Some(RenderError::NoWindowAvailable)
    );
    let mut sp2 = Spec::new(2, 2, 16, 16, false);
    sp2.windows = vec![(40.0, 400.0), (100.0, 200.0)];
    let f2 = rig.decode("k2.dcm", &sp2.build(&[1, 2, 3, 4]));
    let o = RenderOptions {
        window: WindowSource::DicomPreset(2),
        ..Default::default()
    };
    assert_eq!(
        rig.renderer.render(&f2, &o, &c).err(),
        Some(RenderError::InvalidPreset { index: 2, count: 2 })
    );
    // wrong output buffer
    let o = RenderOptions {
        window: WindowSource::Manual {
            center: 2.0,
            width: 4.0,
        },
        output: OutputFormat::Gray8,
        ..Default::default()
    };
    let mut small = [0u8; 3];
    assert_eq!(
        rig.renderer
            .render_into(&f, &o, &mut RenderTarget::Gray8(&mut small), &c)
            .err(),
        Some(RenderError::BufferSize {
            expected: 4,
            got: 3
        })
    );
    let mut wrong = [0u16; 4];
    assert_eq!(
        rig.renderer
            .render_into(&f, &o, &mut RenderTarget::Gray16(&mut wrong), &c)
            .err(),
        Some(RenderError::FormatMismatch)
    );
    // zero slope / partial / overflow
    let mut z = Spec::new(2, 2, 16, 16, false);
    z.slope = Some(0.0);
    let fz = rig.decode("kz.dcm", &z.build(&[1, 2, 3, 4]));
    assert!(matches!(
        rig.renderer.render(&fz, &RenderOptions::default(), &c),
        Err(RenderError::Calibration(_))
    ));
    let mut p = Spec::new(2, 2, 16, 16, false);
    p.intercept = None;
    let fp = rig.decode("kp.dcm", &p.build(&[1, 2, 3, 4]));
    assert!(matches!(
        rig.renderer.render(&fp, &RenderOptions::default(), &c),
        Err(RenderError::Calibration(_))
    ));
    let mut ov = Spec::new(2, 2, 16, 16, false);
    ov.slope = Some(1.0e308);
    ov.intercept = Some(1.0e308);
    let fo = rig.decode("ko.dcm", &ov.build(&[1, 2, 3, 65535]));
    assert!(matches!(
        rig.renderer.render(&fo, &RenderOptions::default(), &c),
        Err(RenderError::Calibration(_))
    ));
}
