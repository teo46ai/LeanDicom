//! 16 bit full-range window is an exact identity transform; the expected values are the DIRECT
//! source values (not a copy of the formula used in production).
mod common;
use common::*;
use lean_pixel::Curve;

fn frame(rig: &Rig, name: &str, signed: bool) -> (FrameHandle, Vec<i32>) {
    let vals: Vec<i32> = (0..65536u32)
        .map(|i| {
            if signed {
                i32::from(i as u16 as i16)
            } else {
                i as i32
            }
        })
        .collect();
    let mut sp = Spec::new(256, 256, 16, 16, signed);
    sp.slope = Some(1.0);
    sp.intercept = Some(0.0);
    (rig.decode(name, &sp.build(&vals)), vals)
}

fn opts(
    window: WindowSource,
    curve: Curve,
    out: OutputFormat,
    invert: bool,
    mode: RenderMode,
) -> RenderOptions {
    RenderOptions {
        window,
        curve: Some(curve),
        output: out,
        user_invert: invert,
        mode,
        ..Default::default()
    }
}

#[test]
fn gray16_full_range_is_exactly_the_source_code() {
    let rig = Rig::new("g16");
    let c = RenderCancellation::new();
    for signed in [false, true] {
        let (f, vals) = frame(&rig, &format!("g{signed}.dcm"), signed);
        let off = if signed { 32768 } else { 0 }; // source code → 0..65535 order
        let windows = [
            (
                Curve::LinearExact,
                if signed { -0.5 } else { 32767.5 },
                65535.0,
            ),
            (Curve::Linear, if signed { 0.0 } else { 32768.0 }, 65536.0),
        ];
        for (curve, center, width) in windows {
            for mode in [RenderMode::Scalar, RenderMode::Lut] {
                for invert in [false, true] {
                    let w = WindowSource::Manual { center, width };
                    let (r16, _) = rig
                        .renderer
                        .render(&f, &opts(w, curve, OutputFormat::Gray16, invert, mode), &c)
                        .unwrap();
                    let (r8, _) = rig
                        .renderer
                        .render(&f, &opts(w, curve, OutputFormat::Gray8, invert, mode), &c)
                        .unwrap();
                    let (g16, g8) = (r16.as_gray16().unwrap(), r8.as_gray8().unwrap());
                    let mut diff16 = 0;
                    let mut diff8 = 0;
                    for (i, &v) in vals.iter().enumerate() {
                        let code = (v + off) as u16;
                        let want16 = if invert { 65535 - code } else { code };
                        if g16[i] != want16 {
                            diff16 += 1;
                        }
                        if u16::from(g8[i]) != want16 >> 8 {
                            diff8 += 1;
                        }
                    }
                    assert_eq!(
                        (diff16, diff8),
                        (0, 0),
                        "signed={signed} {curve:?} {mode:?} invert={invert}"
                    );
                }
            }
        }
    }
}

#[test]
fn auto_window_on_full_range_16_bit_is_identity_too() {
    let rig = Rig::new("g16auto");
    let (f, vals) = frame(&rig, "auto.dcm", false);
    for curve in [Curve::Linear, Curve::LinearExact] {
        let o = opts(
            WindowSource::AutoMinMax,
            curve,
            OutputFormat::Gray16,
            false,
            RenderMode::Lut,
        );
        let (r, _) = rig
            .renderer
            .render(&f, &o, &RenderCancellation::new())
            .unwrap();
        assert!(
            r.as_gray16()
                .unwrap()
                .iter()
                .zip(&vals)
                .all(|(&a, &b)| i32::from(a) == b),
            "{curve:?}"
        );
    }
}

#[test]
fn non_identity_windows_keep_the_general_truncating_policy() {
    // No epsilon: the 12 bit full range and the 16 bit narrow window keep the same result as with
    // the old calculation.
    let rig = Rig::new("g16other");
    let c = RenderCancellation::new();
    let (f, vals) = frame(&rig, "o.dcm", false);
    let o = opts(
        WindowSource::Manual {
            center: 1000.0,
            width: 2000.0,
        },
        Curve::LinearExact,
        OutputFormat::Gray16,
        false,
        RenderMode::Scalar,
    );
    let (r, _) = rig.renderer.render(&f, &o, &c).unwrap();
    for (i, &v) in vals.iter().enumerate().step_by(97) {
        let y = ((f64::from(v) - 1000.0) / 2000.0 + 0.5).clamp(0.0, 1.0);
        assert_eq!(r.as_gray16().unwrap()[i], (y * 65535.0) as u16);
    }
}
