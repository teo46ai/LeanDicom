//! The external plan is bound to the frame; a mismatched frame does not change the buffer.
mod common;
use common::*;
use lean_pixel::Curve;

fn spec(rows: u16, cols: u16) -> Spec {
    let mut s = Spec::new(rows, cols, 16, 16, false);
    s.slope = Some(1.0);
    s.intercept = Some(0.0);
    s
}

fn o(out: OutputFormat) -> RenderOptions {
    RenderOptions {
        window: WindowSource::Manual {
            center: 100.0,
            width: 200.0,
        },
        curve: Some(Curve::LinearExact),
        output: out,
        ..Default::default()
    }
}

fn vals(n: usize) -> Vec<i32> {
    (0..n as i32).collect()
}

#[test]
fn plan_from_one_frame_is_rejected_for_other_shapes_and_calibrations() {
    let rig = Rig::new("bind");
    let c = RenderCancellation::new();
    let a = rig.decode("a.dcm", &spec(256, 512).build(&vals(256 * 512)));
    let (plan, _) = rig.renderer.plan(&a, &o(OutputFormat::Gray8), &c).unwrap();
    let n = 256 * 512;
    let mut cases: Vec<(&str, FrameHandle)> = Vec::new();
    cases.push((
        "512x256",
        rig.decode("b.dcm", &spec(512, 256).build(&vals(n))),
    ));
    let mut sl = spec(256, 512);
    sl.slope = Some(2.0);
    cases.push(("slope", rig.decode("c.dcm", &sl.build(&vals(n)))));
    let mut ic = spec(256, 512);
    ic.intercept = Some(-5.0);
    cases.push(("intercept", rig.decode("d.dcm", &ic.build(&vals(n)))));
    let mut sg = Spec::new(256, 512, 16, 16, true);
    sg.slope = Some(1.0);
    sg.intercept = Some(0.0);
    cases.push(("signed", rig.decode("e.dcm", &sg.build(&vals(n)))));
    let mut bits = Spec::new(256, 512, 16, 12, false);
    bits.slope = Some(1.0);
    bits.intercept = Some(0.0);
    cases.push((
        "bits",
        rig.decode(
            "f.dcm",
            &bits.build(&vals(n).iter().map(|v| v % 4096).collect::<Vec<_>>()),
        ),
    ));
    let mut pd = spec(256, 512);
    pd.padding = Some((7, None));
    cases.push(("padding", rig.decode("g.dcm", &pd.build(&vals(n)))));
    let mut m1 = spec(256, 512);
    m1.mono1 = true;
    cases.push(("polarity", rig.decode("h.dcm", &m1.build(&vals(n)))));
    for (name, other) in &cases {
        let mut buf = vec![0xAAu8; n];
        let r =
            rig.renderer
                .render_scalar_into(other, &plan, &mut RenderTarget::Gray8(&mut buf), &c);
        assert_eq!(r.err(), Some(RenderError::PlanMismatch), "scalar {name}");
        assert!(
            buf.iter().all(|&b| b == 0xAA),
            "scalar {name}: buffer changed"
        );
        let lut = rig
            .renderer
            .build_lut(&plan, lean_resources::ResourcePriority::Interactive, &c)
            .unwrap();
        let r = rig.renderer.render_with_lut_into(
            other,
            &plan,
            &lut,
            &mut RenderTarget::Gray8(&mut buf),
            &c,
        );
        assert_eq!(r.err(), Some(RenderError::PlanMismatch), "lut {name}");
        assert!(buf.iter().all(|&b| b == 0xAA), "lut {name}: buffer changed");
    }
    // Works with the same frame.
    let mut buf = vec![0u8; n];
    rig.renderer
        .render_scalar_into(&a, &plan, &mut RenderTarget::Gray8(&mut buf), &c)
        .unwrap();
}

#[test]
fn equivalent_transform_on_different_frames_still_shares_one_lut() {
    let rig = Rig::new("bind-share");
    let c = RenderCancellation::new();
    let a = rig.decode("a.dcm", &spec(16, 16).build(&vals(256)));
    let b = rig.decode(
        "b.dcm",
        &spec(16, 16).build(&vals(256).iter().rev().copied().collect::<Vec<_>>()),
    );
    let opts = RenderOptions {
        mode: RenderMode::Lut,
        ..o(OutputFormat::Gray8)
    };
    let (_, s1) = rig.renderer.render(&a, &opts, &c).unwrap();
    let (_, s2) = rig.renderer.render(&b, &opts, &c).unwrap();
    assert!(!s1.lut_cache_hit && s2.lut_cache_hit);
    assert_eq!(rig.renderer.lut_metrics().entries, 1);
}

/// Fields can no longer be changed from outside: `bits_stored = 200` on `RenderPlan` does not
/// compile. The BitsStored table length from a valid frame always stays in the 2..=65536 range.
#[test]
fn table_length_is_always_within_bounds() {
    let rig = Rig::new("bind-bits");
    let c = RenderCancellation::new();
    for (alloc, stored) in [(8u16, 1u16), (8, 8), (16, 12), (16, 16)] {
        let mut s = Spec::new(2, 2, alloc, stored, false);
        s.slope = Some(1.0);
        s.intercept = Some(0.0);
        let f = rig.decode(&format!("t{stored}.dcm"), &s.build(&[0, 1, 0, 1]));
        let (p, _) = rig.renderer.plan(&f, &o(OutputFormat::Gray8), &c).unwrap();
        let l = rig
            .renderer
            .build_lut(&p, lean_resources::ResourcePriority::Interactive, &c)
            .unwrap();
        assert_eq!(l.len(), 1usize << stored);
    }
}
