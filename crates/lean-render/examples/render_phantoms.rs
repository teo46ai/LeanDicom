//! One command: synthetic DICOM generation → real reader + decode → windowing → render → PNG →
//! verification.
//! `cargo run -p lean-render --release --example render_phantoms`
//! Output: artifacts/06A (outside git). No patient data is searched for and no folder is scanned.
#[path = "../tests/common/mod.rs"]
mod common;

use std::fmt::Write as _;

use common::phantoms::{self, Phantom, fnv1a, png_gray, read_png_gray};
use common::*;
use lean_pixel::Curve;

struct Job {
    file: &'static str,
    phantom: Phantom,
    opts: RenderOptions,
}

fn base(window: WindowSource, curve: Curve, out: OutputFormat) -> RenderOptions {
    RenderOptions {
        window,
        curve: Some(curve),
        output: out,
        ..Default::default()
    }
}

fn manual(c: f64, w: f64) -> WindowSource {
    WindowSource::Manual {
        center: c,
        width: w,
    }
}

/// /// Independent reference (does not call lean-render/lean-pixel).
struct Ref {
    slope: f64,
    icpt: f64,
    pad: Option<i32>,
    curve: Curve,
    c: f64,
    w: f64,
    inv: bool,
    out: OutputFormat,
    /// /// Lower bound for the full 16-bit range (signed: -32768) and validity.
    lo16: Option<i32>,
}

fn expected(stored: i32, r: &Ref) -> u32 {
    let Ref {
        slope,
        icpt,
        pad,
        curve,
        c,
        w,
        inv,
        out,
        lo16,
    } = *r;
    if pad == Some(stored) {
        return 0;
    }
    // 16-bit full-range identity window: the expectation is the source code itself.
    if let Some(lo) = lo16 {
        let lo_f = f64::from(lo);
        let full = match curve {
            Curve::LinearExact => c == lo_f + 32767.5 && w == 65535.0,
            Curve::Linear => c == lo_f + 32768.0 && w == 65536.0,
            Curve::Sigmoid => false,
        };
        if full {
            let code = (stored - lo) as u32;
            let l = if inv { 65535 - code } else { code };
            return if out == OutputFormat::Gray8 {
                l >> 8
            } else {
                l
            };
        }
    }
    let x = f64::from(stored) * slope + icpt;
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
    };
    let y = y.clamp(0.0, 1.0);
    let y = if inv { 1.0 - y } else { y };
    let l = (y * 65535.0).floor() as u32;
    if out == OutputFormat::Gray8 {
        l >> 8
    } else {
        l
    }
}

fn main() {
    let out_dir =
        std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../artifacts/06A"));
    std::fs::create_dir_all(out_dir.join("dicom")).unwrap();
    let st = |c, w| base(manual(c, w), Curve::Linear, OutputFormat::Gray8);
    let auto = |curve, out| base(WindowSource::AutoMinMax, curve, out);
    let inv = RenderOptions {
        user_invert: true,
        ..st(40.0, 400.0)
    };
    let jobs = vec![
        Job {
            file: "01_CT_SoftTissue_W400_L40.png",
            phantom: phantoms::ct_calibration(),
            opts: st(40.0, 400.0),
        },
        Job {
            file: "02_CT_Lung_W1500_L-600.png",
            phantom: phantoms::ct_calibration(),
            opts: st(-600.0, 1500.0),
        },
        Job {
            file: "03_CT_Bone_W2000_L500.png",
            phantom: phantoms::ct_calibration(),
            opts: st(500.0, 2000.0),
        },
        Job {
            file: "04_CT_Narrow_W80_L40.png",
            phantom: phantoms::ct_calibration(),
            opts: st(40.0, 80.0),
        },
        Job {
            file: "05_CT_Inverted.png",
            phantom: phantoms::ct_calibration(),
            opts: inv,
        },
        Job {
            file: "06_Linear_Gradient.png",
            phantom: phantoms::smooth_gradient(),
            opts: auto(Curve::Linear, OutputFormat::Gray8),
        },
        Job {
            file: "07_LinearExact_Gradient.png",
            phantom: phantoms::smooth_gradient(),
            opts: auto(Curve::LinearExact, OutputFormat::Gray8),
        },
        Job {
            file: "08_Sigmoid_Gradient.png",
            phantom: phantoms::smooth_gradient(),
            opts: base(
                manual(32768.0, 32768.0),
                Curve::Sigmoid,
                OutputFormat::Gray8,
            ),
        },
        Job {
            file: "09_Signed_Pixels.png",
            phantom: phantoms::signed_pixels(),
            opts: auto(Curve::Linear, OutputFormat::Gray8),
        },
        Job {
            file: "10_Fractional_Rescale.png",
            phantom: phantoms::fractional_rescale(),
            opts: auto(Curve::Linear, OutputFormat::Gray8),
        },
        Job {
            file: "11_Padding.png",
            phantom: phantoms::padding(),
            opts: auto(Curve::Linear, OutputFormat::Gray8),
        },
        Job {
            file: "12_Monochrome1.png",
            phantom: phantoms::monochrome1(),
            opts: auto(Curve::Linear, OutputFormat::Gray8),
        },
        Job {
            file: "13_Geometric_Phantom.png",
            phantom: phantoms::geometric(),
            opts: auto(Curve::Linear, OutputFormat::Gray8),
        },
        Job {
            file: "14_Gray16.png",
            phantom: phantoms::full_range_ramp(),
            opts: auto(Curve::LinearExact, OutputFormat::Gray16),
        },
        Job {
            file: "15_Sigmoid_Span.png",
            phantom: phantoms::sigmoid_span(),
            opts: base(manual(2048.0, 1024.0), Curve::Sigmoid, OutputFormat::Gray8),
        },
    ];

    let rig = Rig::new("phantoms");
    let cancel = RenderCancellation::new();
    let mut manifest =
        String::from("# file|dicom|curve|center|width|auto|invert|mono1|bits|checksum_fnv1a\n");
    let mut failures = 0;
    for (n, job) in jobs.iter().enumerate() {
        let dcm_name = format!("{}_{n:02}.dcm", job.phantom.name);
        let bytes = job.phantom.dicom();
        std::fs::write(out_dir.join("dicom").join(&dcm_name), &bytes).unwrap();
        let frame = rig.decode(&dcm_name, &bytes); // real DICOM reader + decode engine

        // Decoded stored values must match the phantom input exactly.
        let decoded: Vec<i32> = match &frame.pixels() {
            lean_decode::FramePixels::U16(b) => {
                b.as_slice().iter().map(|&v| i32::from(v)).collect()
            }
            lean_decode::FramePixels::I16(b) => {
                b.as_slice().iter().map(|&v| i32::from(v)).collect()
            }
            _ => panic!("unexpected pixel type"),
        };
        assert_eq!(
            decoded, job.phantom.values,
            "{}: decoded value = generated value",
            job.file
        );

        let scalar = RenderOptions {
            mode: RenderMode::Scalar,
            ..job.opts
        };
        let lut = RenderOptions {
            mode: RenderMode::Lut,
            ..job.opts
        };
        let (rs, stats) = rig.renderer.render(&frame, &scalar, &cancel).unwrap();
        let (rl, _) = rig.renderer.render(&frame, &lut, &cancel).unwrap();
        let (plan, _) = rig.renderer.plan(&frame, &job.opts, &cancel).unwrap();
        let (samples, depth): (Vec<u16>, u8) = match job.opts.output {
            OutputFormat::Gray8 => {
                assert_eq!(rs.as_gray8(), rl.as_gray8(), "{}: scalar = LUT", job.file);
                (
                    rs.as_gray8()
                        .unwrap()
                        .iter()
                        .map(|&v| u16::from(v))
                        .collect(),
                    8,
                )
            }
            OutputFormat::Gray16 => {
                assert_eq!(rs.as_gray16(), rl.as_gray16(), "{}: scalar = LUT", job.file);
                (rs.as_gray16().unwrap().to_vec(), 16)
            }
        };
        // Verification of all pixels with an independent formula
        let (slope, icpt) = match plan.calibration() {
            CalibrationPlan::Rescale { slope, intercept } => (slope, intercept),
            CalibrationPlan::Uncalibrated => (1.0, 0.0),
        };
        let pad = plan.padding().map(|p| p.low());
        let r = Ref {
            slope,
            icpt,
            pad,
            curve: plan.window().curve,
            c: plan.window().center,
            w: plan.window().width,
            inv: plan.invert(),
            out: job.opts.output,
            lo16: (job.phantom.spec.stored == 16 && slope == 1.0 && icpt == 0.0)
                .then_some(if job.phantom.spec.signed { -32768 } else { 0 }),
        };
        let mut bad = 0usize;
        for (i, &s) in job.phantom.values.iter().enumerate() {
            let e = expected(s, &r);
            if u32::from(samples[i]) != e {
                bad += 1;
            }
        }
        // Write PNG, read it back with an independent reader
        let png = png_gray(phantoms::N, phantoms::N, depth, &samples);
        std::fs::write(out_dir.join(job.file), &png).unwrap();
        let back = std::fs::read(out_dir.join(job.file)).unwrap();
        let (w, h, d, px) = read_png_gray(&back);
        let ok = bad == 0 && (w, h, d) == (512, 512, depth) && px == samples;
        if !ok {
            failures += 1;
        }
        let mut bytes_be = Vec::new();
        for s in &samples {
            if depth == 8 {
                bytes_be.push(*s as u8)
            } else {
                bytes_be.extend_from_slice(&s.to_be_bytes())
            }
        }
        let sum = fnv1a(&bytes_be);
        let (mn, mx) = (samples.iter().min().unwrap(), samples.iter().max().unwrap());
        println!(
            "{} {} {w}x{h} {d}bit path={:?} win={:?}/{}/{} invert={} min={mn} max={mx} fnv={sum:016x} ref_diff={bad}",
            if ok { "OK  " } else { "FAIL" },
            job.file,
            stats.path,
            plan.window().curve,
            plan.window().center,
            plan.window().width,
            plan.invert()
        );
        let curve = match plan.window().curve {
            Curve::Linear => "LINEAR",
            Curve::LinearExact => "LINEAR_EXACT",
            Curve::Sigmoid => "SIGMOID",
        };
        let is_auto = matches!(job.opts.window, WindowSource::AutoMinMax);
        writeln!(
            manifest,
            "{}|dicom/{}|{curve}|{}|{}|{}|{}|{}|{depth}|{sum:016x}",
            job.file,
            dcm_name,
            plan.window().center,
            plan.window().width,
            is_auto as u8,
            job.opts.user_invert as u8,
            job.phantom.spec.mono1 as u8
        )
        .unwrap();
    }
    std::fs::write(out_dir.join("manifest.txt"), manifest).unwrap();
    println!(
        "output folder: {}",
        out_dir.canonicalize().unwrap().display()
    );
    if failures > 0 {
        eprintln!("{failures} images could not be verified");
        std::process::exit(1);
    }
    println!("{} PNGs written and read back and verified", jobs.len());
}
