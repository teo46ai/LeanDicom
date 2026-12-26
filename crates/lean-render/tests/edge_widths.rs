//! Edge widths: row-end and single-row edges, guard values and an independent reference. All paths
//! (scalar, LUT, Auto, surface).
mod common;
use common::*;
use lean_pixel::Curve;

const WIDTHS: [u16; 12] = [7, 8, 9, 15, 16, 17, 31, 32, 33, 511, 512, 513];

fn reference(x: f64, curve: Curve, c: f64, w: f64, inv: bool) -> u32 {
    let y = match curve {
        Curve::Linear => {
            if w == 1.0 {
                if x <= c - 0.5 { 0.0 } else { 1.0 }
            } else {
                (x - (c - 0.5)) / (w - 1.0) + 0.5
            }
        }
        Curve::LinearExact => (x - c) / w + 0.5,
        Curve::Sigmoid => 1.0 / (1.0 + (-4.0 * (x - c) / w).exp()),
    }
    .clamp(0.0, 1.0);
    ((if inv { 1.0 - y } else { y }) * 65535.0).floor() as u32
}

#[test]
fn row_edges_guards_and_all_paths_match_independent_reference() {
    let rig = Rig::new("edge");
    let cancel = RenderCancellation::new();
    let mut combos = 0u64;
    let mut pixels = 0u64;
    for (alloc, bits, signed) in [
        (8u16, 8u16, false),
        (16, 12, true),
        (16, 16, false),
        (16, 16, true),
    ] {
        let n = 1i64 << bits;
        let lo = if signed { -(n / 2) } else { 0 };
        for &cols in &WIDTHS {
            for rows in [1u16, 3] {
                let count = usize::from(cols) * usize::from(rows);
                let vals: Vec<i32> = (0..count)
                    .map(|i| (lo + (i as i64 * 7919) % n) as i32)
                    .collect();
                let (slope, icpt) = if signed { (-0.75, 100.5) } else { (1.0, -3.0) };
                let mut sp = Spec::new(rows, cols, alloc, bits, signed);
                sp.slope = Some(slope);
                sp.intercept = Some(icpt);
                let pad = vals[count / 2];
                sp.padding = Some((pad, Some(pad)));
                let f = rig.decode(
                    &format!("e{bits}{signed}{cols}x{rows}.dcm"),
                    &sp.build(&vals),
                );
                for curve in [Curve::Linear, Curve::LinearExact, Curve::Sigmoid] {
                    for (inv, out, mode) in [
                        (false, OutputFormat::Gray8, RenderMode::Scalar),
                        (true, OutputFormat::Gray16, RenderMode::Lut),
                        (false, OutputFormat::Gray16, RenderMode::Auto),
                        (true, OutputFormat::Gray8, RenderMode::Lut),
                    ] {
                        let (c, w) = (
                            icpt + slope * (lo as f64 + n as f64 / 2.0),
                            (n as f64 * slope.abs()) / 2.0 + 1.0,
                        );
                        let o = RenderOptions {
                            window: WindowSource::Manual {
                                center: c,
                                width: w,
                            },
                            curve: Some(curve),
                            user_invert: inv,
                            output: out,
                            mode,
                            ..Default::default()
                        };
                        // buffer with guard values
                        let want_guard = 0x5Au16;
                        let mut b8 = vec![want_guard as u8; count + 16];
                        let mut b16 = vec![want_guard; count + 16];
                        match out {
                            OutputFormat::Gray8 => rig
                                .renderer
                                .render_into(
                                    &f,
                                    &o,
                                    &mut RenderTarget::Gray8(&mut b8[8..8 + count]),
                                    &cancel,
                                )
                                .unwrap(),
                            OutputFormat::Gray16 => rig
                                .renderer
                                .render_into(
                                    &f,
                                    &o,
                                    &mut RenderTarget::Gray16(&mut b16[8..8 + count]),
                                    &cancel,
                                )
                                .unwrap(),
                        };
                        let got: Vec<u32> = match out {
                            OutputFormat::Gray8 => {
                                assert!(
                                    b8[..8]
                                        .iter()
                                        .chain(&b8[8 + count..])
                                        .all(|&g| u16::from(g) == want_guard),
                                    "edge protection broken {cols}x{rows}"
                                );
                                b8[8..8 + count].iter().map(|&v| u32::from(v)).collect()
                            }
                            OutputFormat::Gray16 => {
                                assert!(
                                    b16[..8]
                                        .iter()
                                        .chain(&b16[8 + count..])
                                        .all(|&g| g == want_guard),
                                    "edge protection broken {cols}x{rows}"
                                );
                                b16[8..8 + count].iter().map(|&v| u32::from(v)).collect()
                            }
                        };
                        for (i, &v) in vals.iter().enumerate() {
                            let want = if v == pad {
                                0
                            } else {
                                let l = reference(f64::from(v) * slope + icpt, curve, c, w, inv);
                                if out == OutputFormat::Gray8 {
                                    l >> 8
                                } else {
                                    l
                                }
                            };
                            assert_eq!(
                                got[i], want,
                                "{bits}b signed={signed} {cols}x{rows} {curve:?} inv={inv} {out:?} {mode:?} idx {i}"
                            );
                        }
                        combos += 1;
                        pixels += count as u64;
                    }
                }
            }
        }
    }
    println!("EDGE combos={combos} pixels={pixels}");
}

#[test]
fn uniform_and_all_padding_images_through_surface_and_every_mode() {
    let rig = Rig::new("edge-uni");
    let c = RenderCancellation::new();
    let mut s = RenderSurface::new();
    for (vals, padding, expect_const) in [
        (vec![77i32; 33 * 3], None, Some(32767u16)),
        (vec![9i32; 33 * 3], Some((9, None)), Some(0u16)),
    ] {
        let mut sp = Spec::new(3, 33, 16, 16, false);
        sp.slope = Some(1.0);
        sp.intercept = Some(0.0);
        sp.padding = padding;
        let f = rig.decode(&format!("u{}.dcm", vals[0]), &sp.build(&vals));
        for mode in [RenderMode::Scalar, RenderMode::Lut, RenderMode::Auto] {
            let o = RenderOptions {
                window: WindowSource::AutoMinMax,
                curve: Some(Curve::LinearExact),
                output: OutputFormat::Gray16,
                mode,
                ..Default::default()
            };
            let (r, _) = s.render(&rig.renderer, &f, &o, &c).unwrap();
            assert!(
                r.as_gray16()
                    .unwrap()
                    .iter()
                    .all(|&v| Some(v) == expect_const),
                "{mode:?} {vals:?}"
            );
        }
    }
}
