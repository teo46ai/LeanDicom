//! Scalar path ↔ merged LUT ↔ INDEPENDENT in-test formula: all 65536 inputs for 16 bit, many
//! combinations.
mod common;
use common::*;
use lean_pixel::Curve;

#[derive(Clone, Copy)]
struct Combo {
    cal: Option<(f64, f64)>,
    pad: Option<(i32, Option<i32>)>,
    curve: Curve,
    c: f64,
    w: f64,
    invert: bool,
    policy: PaddingPolicy,
}

/// Independent reference: direct writing of the standard formulas (does not call lean-pixel or
/// lean-render).
fn reference(stored: i32, k: &Combo) -> u32 {
    let range = k.pad.map(|(v, l)| match l {
        Some(l) => (v.min(l), v.max(l)),
        None => (v, v),
    });
    if let Some((lo, hi)) = range
        && stored >= lo
        && stored <= hi
        && k.policy != PaddingPolicy::WindowAsPixel
    {
        return if k.policy == PaddingPolicy::BackgroundWhite {
            65535
        } else {
            0
        };
    }
    let x = match k.cal {
        Some((s, i)) => f64::from(stored) * s + i,
        None => f64::from(stored),
    };
    let (c, w) = (k.c, k.w);
    let mut y = match k.curve {
        Curve::Linear => {
            if w == 1.0 {
                if x <= c - 0.5 { 0.0 } else { 1.0 }
            } else {
                ((x - (c - 0.5)) / (w - 1.0)) + 0.5
            }
        }
        Curve::LinearExact => ((x - c) / w) + 0.5,
        Curve::Sigmoid => 1.0 / (1.0 + (-4.0 * (x - c) / w).exp()),
    };
    y = y.clamp(0.0, 1.0);
    if k.invert {
        y = 1.0 - y;
    }
    (y * 65535.0).floor() as u32
}

fn level_to_out(l: u32, out: OutputFormat) -> u32 {
    match out {
        OutputFormat::Gray16 => l,
        OutputFormat::Gray8 => l >> 8,
    }
}

#[test]
fn exhaustive_16_bit_scalar_lut_and_independent_reference_agree() {
    let rig = Rig::new("parity");
    let cancel = RenderCancellation::new();
    let cals = [
        None,
        Some((1.0, 0.0)),
        Some((1.0, -1024.0)),
        Some((0.5, -1024.0)),
        Some((-2.0, 1000.0)),
        Some((1.5, 0.25)),
    ];
    let windows = [(1000.0, 4000.0), (-500.25, 777.5), (0.0, 1.0)];
    let (mut compared, mut scalar_vs_ref, mut lut_vs_scalar, mut combos) = (0u64, 0u64, 0u64, 0u64);
    let mut first_diff: Option<String> = None;
    for signed in [false, true] {
        let values: Vec<i32> = (0..65536u32)
            .map(|i| {
                if signed {
                    i32::from(i as u16 as i16)
                } else {
                    i as i32
                }
            })
            .collect();
        for cal in cals {
            for pad in [
                None,
                Some(if signed {
                    (-100, Some(-50))
                } else {
                    (100, Some(200))
                }),
                Some(if signed { (-1, None) } else { (0, None) }),
            ] {
                let mut sp = Spec::new(256, 256, 16, 16, signed);
                match cal {
                    Some((s, i)) => {
                        sp.slope = Some(s);
                        sp.intercept = Some(i);
                    }
                    None => {
                        sp.slope = None;
                        sp.intercept = None;
                    }
                }
                sp.padding = pad;
                let frame = rig.decode(&format!("p{combos}.dcm"), &sp.build(&values));
                for curve in [Curve::Linear, Curve::LinearExact, Curve::Sigmoid] {
                    for &(c, w) in &windows {
                        if curve == Curve::Linear && w < 1.0 {
                            continue;
                        }
                        for invert in [false, true] {
                            for out in [OutputFormat::Gray8, OutputFormat::Gray16] {
                                for policy in [
                                    PaddingPolicy::BackgroundBlack,
                                    PaddingPolicy::BackgroundWhite,
                                    PaddingPolicy::WindowAsPixel,
                                ] {
                                    if pad.is_none() && policy != PaddingPolicy::BackgroundBlack {
                                        continue;
                                    }
                                    let k = Combo {
                                        cal,
                                        pad,
                                        curve,
                                        c,
                                        w,
                                        invert,
                                        policy,
                                    };
                                    let o = |mode| RenderOptions {
                                        window: WindowSource::Manual {
                                            center: c,
                                            width: w,
                                        },
                                        curve: Some(curve),
                                        user_invert: invert,
                                        padding: policy,
                                        output: out,
                                        mode,
                                        ..Default::default()
                                    };
                                    let s = rig
                                        .renderer
                                        .render(&frame, &o(RenderMode::Scalar), &cancel)
                                        .unwrap();
                                    let l = rig
                                        .renderer
                                        .render(&frame, &o(RenderMode::Lut), &cancel)
                                        .unwrap();
                                    assert_eq!(l.1.path, RenderPath::Lut);
                                    let (sv, lv): (Vec<u32>, Vec<u32>) = match out {
                                        OutputFormat::Gray8 => (
                                            gray8(&s).iter().map(|&v| u32::from(v)).collect(),
                                            gray8(&l).iter().map(|&v| u32::from(v)).collect(),
                                        ),
                                        OutputFormat::Gray16 => (
                                            gray16(&s).iter().map(|&v| u32::from(v)).collect(),
                                            gray16(&l).iter().map(|&v| u32::from(v)).collect(),
                                        ),
                                    };
                                    for (i, &st) in values.iter().enumerate() {
                                        let want = level_to_out(reference(st, &k), out);
                                        if sv[i] != want {
                                            scalar_vs_ref += 1;
                                            first_diff.get_or_insert_with(|| format!("stored {st} signed={signed} cal={cal:?} {curve:?} c={c} w={w} inv={invert} {out:?} {policy:?}: scalar {} ref {want}", sv[i]));
                                        }
                                        if lv[i] != sv[i] {
                                            lut_vs_scalar += 1;
                                        }
                                    }
                                    compared += values.len() as u64;
                                    combos += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    println!(
        "PARITY combos={combos} pixels_compared={compared} lut_vs_scalar_diff={lut_vs_scalar} scalar_vs_independent_ref_diff={scalar_vs_ref}"
    );
    assert_eq!(lut_vs_scalar, 0, "LUT and scalar must match exactly");
    assert_eq!(scalar_vs_ref, 0, "first difference: {first_diff:?}");
}

#[test]
fn lut_sizes_follow_bits_stored_and_signed_indices_are_never_negative() {
    let rig = Rig::new("lutsize");
    let cancel = RenderCancellation::new();
    for (alloc, stored, signed, want) in [
        (8u16, 8u16, false, 256usize),
        (8, 8, true, 256),
        (16, 12, false, 4096),
        (16, 12, true, 4096),
        (16, 16, true, 65536),
    ] {
        let n = 1usize << stored;
        let values: Vec<i32> = (0..n as i32)
            .map(|i| if signed { i - (n as i32 / 2) } else { i })
            .collect();
        let side = (n as f64).sqrt() as u16;
        let mut sp = Spec::new(side, side, alloc, stored, signed);
        sp.slope = Some(1.0);
        sp.intercept = Some(0.0);
        let f = rig.decode(&format!("s{alloc}{stored}{signed}.dcm"), &sp.build(&values));
        let o = RenderOptions {
            window: WindowSource::AutoMinMax,
            curve: Some(Curve::LinearExact),
            output: OutputFormat::Gray16,
            mode: RenderMode::Lut,
            ..Default::default()
        };
        let (plan, _) = rig.renderer.plan(&f, &o, &cancel).unwrap();
        let lut = rig
            .renderer
            .build_lut(
                &plan,
                lean_resources::ResourcePriority::Interactive,
                &cancel,
            )
            .unwrap();
        assert_eq!(lut.len(), want, "{alloc}/{stored}/{signed}");
        let (sc, lt) = (
            rig.renderer
                .render(
                    &f,
                    &RenderOptions {
                        mode: RenderMode::Scalar,
                        ..o
                    },
                    &cancel,
                )
                .unwrap(),
            rig.renderer.render(&f, &o, &cancel).unwrap(),
        );
        assert_eq!(gray16(&sc), gray16(&lt));
        // min black, max white (automatic window).
        assert_eq!(gray16(&lt)[0], 0);
        assert_eq!(*gray16(&lt).last().unwrap(), 65535);
    }
}
