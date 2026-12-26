//! Phantoms are generated as real binary DICOM and pass through the DICOM reader, the decode engine
//! and the render pipeline.
mod common;
use common::phantoms::{self, N, png_gray, read_png_gray};
use common::*;
use lean_pixel::Curve;

fn render(rig: &Rig, p: &phantoms::Phantom, o: RenderOptions) -> Vec<u16> {
    let f = rig.decode(&format!("{}.dcm", p.name), &p.dicom());
    let (r, _) = rig
        .renderer
        .render(&f, &o, &RenderCancellation::new())
        .unwrap();
    match o.output {
        OutputFormat::Gray8 => r
            .as_gray8()
            .unwrap()
            .iter()
            .map(|&v| u16::from(v))
            .collect(),
        OutputFormat::Gray16 => r.as_gray16().unwrap().to_vec(),
    }
}

fn win(c: f64, w: f64, curve: Curve) -> RenderOptions {
    RenderOptions {
        window: WindowSource::Manual {
            center: c,
            width: w,
        },
        curve: Some(curve),
        output: OutputFormat::Gray8,
        ..Default::default()
    }
}

#[test]
fn ct_bands_land_on_hand_computed_levels() {
    let rig = Rig::new("ph-ct");
    let img = render(
        &rig,
        &phantoms::ct_calibration(),
        win(40.0, 400.0, Curve::Linear),
    );
    let band = N / 11 + 1;
    let hu = [
        -1000.0, -800.0, -100.0, 0.0, 40.0, 80.0, 150.0, 300.0, 700.0, 1000.0, 1500.0,
    ];
    for (i, h) in hu.iter().enumerate() {
        let y = ((h - 39.5) / 399.0 + 0.5f64).clamp(0.0, 1.0);
        assert_eq!(
            u32::from(img[i * band + 2]),
            ((y * 65535.0) as u32) >> 8,
            "HU {h}"
        );
    }
    // no symmetry: HU -100 and HU 150 are different grays
    assert_ne!(img[2 * band + 2], img[6 * band + 2]);
}

#[test]
fn geometric_phantom_is_asymmetric_so_orientation_errors_show() {
    let rig = Rig::new("ph-geo");
    let o = RenderOptions {
        window: WindowSource::AutoMinMax,
        curve: Some(Curve::Linear),
        output: OutputFormat::Gray8,
        ..Default::default()
    };
    let img = render(&rig, &phantoms::geometric(), o);
    let at = |x: usize, y: usize| img[y * N + x];
    assert_ne!(at(70, 70), at(70, N - 70), "top-left ≠ bottom-left");
    assert_ne!(at(70, 70), at(N - 70, 70));
    assert_ne!(at(400, 90), at(400, 410));
    let flipped_h: Vec<u16> = (0..N * N)
        .map(|i| img[(i / N) * N + (N - 1 - i % N)])
        .collect();
    let flipped_v: Vec<u16> = (0..N * N)
        .map(|i| img[(N - 1 - i / N) * N + i % N])
        .collect();
    assert_ne!(img, flipped_h);
    assert_ne!(img, flipped_v);
}

#[test]
fn padding_phantom_keeps_padding_black_but_real_dark_pixels_distinct() {
    let rig = Rig::new("ph-pad");
    let o = RenderOptions {
        window: WindowSource::AutoMinMax,
        curve: Some(Curve::Linear),
        output: OutputFormat::Gray16,
        ..Default::default()
    };
    let p = phantoms::padding();
    let img = render(&rig, &p, o);
    assert_eq!(img[0], 0); // background padding
    // real dark pixel (stored 1) maps to the window minimum → 0, but it is NOT padding
    assert_eq!(img[256 * N + 256], 0);
    let with_white = render(
        &rig,
        &p,
        RenderOptions {
            padding: PaddingPolicy::BackgroundWhite,
            ..o
        },
    );
    assert_eq!(with_white[0], 65535);
    assert_eq!(
        with_white[256 * N + 256],
        0,
        "real dark pixel is not affected by the white background"
    );
}

#[test]
fn png_writer_roundtrips_both_depths_and_is_big_endian_for_16_bit() {
    for depth in [8u8, 16] {
        let s: Vec<u16> = (0..64 * 64)
            .map(|i| {
                if depth == 8 {
                    (i % 256) as u16
                } else {
                    (i * 16 + 1) as u16
                }
            })
            .collect();
        let png = png_gray(64, 64, depth, &s);
        let (w, h, d, back) = read_png_gray(&png);
        assert_eq!((w, h, d), (64, 64, depth));
        assert_eq!(back, s);
    }
    let png = png_gray(1, 1, 16, &[0x1234]);
    assert!(png.windows(2).any(|p| p == [0x12, 0x34]));
}

#[test]
fn gray16_ramp_equals_source_through_png_reader() {
    let rig = Rig::new("ph-g16");
    let p = phantoms::full_range_ramp();
    let o = RenderOptions {
        window: WindowSource::AutoMinMax,
        curve: Some(Curve::LinearExact),
        output: OutputFormat::Gray16,
        ..Default::default()
    };
    let img = render(&rig, &p, o);
    let png = png_gray(N, N, 16, &img);
    let (_, _, d, back) = read_png_gray(&png);
    assert_eq!(d, 16);
    let src: Vec<u16> = p.values.iter().map(|&v| v as u16).collect();
    assert_eq!(back, src, "PNG must match the source values exactly");
    let uniq: std::collections::BTreeSet<u16> = back.iter().copied().collect();
    assert_eq!(uniq.len(), 65536);
    assert_eq!((back[0], back[N * N - 1]), (0, 65535));
}

#[test]
fn sigmoid_span_is_monotonic_symmetric_and_matches_independent_samples() {
    let rig = Rig::new("ph-sig");
    let o = win(2048.0, 1024.0, Curve::Sigmoid);
    let img = render(&rig, &phantoms::sigmoid_span(), o);
    let row = &img[..N];
    assert!(row.windows(2).all(|w| w[0] <= w[1]), "not monotonic");
    assert!(row[0] < 5 && row[N - 1] > 250, "ends must saturate");
    let p = phantoms::sigmoid_span();
    for x in (0..N).step_by(7) {
        let v = f64::from(p.values[x]);
        let y = 1.0 / (1.0 + (-4.0 * (v - 2048.0) / 1024.0).exp());
        assert_eq!(u32::from(row[x]), ((y * 65535.0) as u32) >> 8, "x={x}");
    }
    // The two sides of the center are approximately symmetric: columns x and N-1-x (values sum to
    // 4095 ≈ 2·2048); total ≈ 255.
    for x in [20usize, 100, 180, 240] {
        let sum = i32::from(row[x]) + i32::from(row[N - 1 - x]);
        assert!((sum - 255).abs() <= 3, "x={x}: {sum}");
    }
    // Midpoint
    let mid = p.values.iter().position(|&q| q >= 2048).unwrap();
    assert!((126..=129).contains(&row[mid]), "midpoint {}", row[mid]);
}

#[test]
fn linear_and_linear_exact_differ_for_the_same_narrow_numeric_window() {
    let rig = Rig::new("ph-lvx");
    let c = RenderCancellation::new();
    let mut sp = Spec::new(1, 21, 16, 16, false);
    sp.slope = Some(1.0);
    sp.intercept = Some(0.0);
    let vals: Vec<i32> = (90..111).collect();
    let f = rig.decode("lvx.dcm", &sp.build(&vals));
    let run = |curve| {
        let o = RenderOptions {
            window: WindowSource::Manual {
                center: 100.0,
                width: 4.0,
            },
            curve: Some(curve),
            output: OutputFormat::Gray16,
            mode: RenderMode::Scalar,
            ..Default::default()
        };
        rig.renderer
            .render(&f, &o, &c)
            .unwrap()
            .0
            .as_gray16()
            .unwrap()
            .to_vec()
    };
    let (lin, ex) = (run(Curve::Linear), run(Curve::LinearExact));
    assert_ne!(lin, ex);
    // x = 100: LINEAR (100-99.5)/3+.5 = 2/3 ; LINEAR_EXACT 0.5
    assert_eq!(lin[10], ((2.0f64 / 3.0) * 65535.0) as u16);
    assert_eq!(ex[10], 32767);
    // Regions: LINEAR is steep between [98, 101], EXACT between [98,102]
    assert_eq!((lin[8], ex[8]), (0, 0)); // x=98: lin (98-99.5)/3+.5=0 ; ex (98-100)/4+.5=0
    assert_eq!(lin[11], 65535); // x=101: lin 1.0
    assert!(ex[11] < 65535); // x=101: ex 0.75
}
