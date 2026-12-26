//! Independent cross-check.
//!
//! 1. Hand-made byte array (independent of the Synth writer and of the dicom-rs writer).
//! 2. pydicom (only if installed on the machine; during the test `py -3.12 -I`). If not, the test
//!    writes "SKIPPED" and is reported as NOT PASSED; with LEAN_DICOM_REQUIRE_PYDICOM=1 it becomes
//!    mandatory. No package is installed into Python.
mod support;

use lean_dicom::*;
use std::process::Command;
use support::*;

#[test]
fn hand_assembled_explicit_vr_little_endian() {
    let mut f = vec![0u8; 128];
    f.extend_from_slice(b"DICM");
    // Meta: (0002,0000) UL 4 = 28; (0002,0010) UI "1.2.840.10008.1.2.1\0" (20) -> 8+20 = 28
    f.extend_from_slice(&[0x02, 0x00, 0x00, 0x00, b'U', b'L', 4, 0, 28, 0, 0, 0]);
    f.extend_from_slice(&[0x02, 0x00, 0x10, 0x00, b'U', b'I', 20, 0]);
    f.extend_from_slice(b"1.2.840.10008.1.2.1\0");
    // Photometric "MONOCHROME2" (11 -> 12 bytes, space padding)
    f.extend_from_slice(&[0x28, 0x00, 0x04, 0x00, b'C', b'S', 12, 0]);
    f.extend_from_slice(b"MONOCHROME2 ");
    for (e, v) in [
        (0x0002u16, 1u16),
        (0x0010, 2),
        (0x0011, 3),
        (0x0100, 16),
        (0x0101, 12),
        (0x0102, 11),
        (0x0103, 1),
    ] {
        f.extend_from_slice(&[0x28, 0x00]);
        f.extend_from_slice(&e.to_le_bytes());
        f.extend_from_slice(&[b'U', b'S', 2, 0]);
        f.extend_from_slice(&v.to_le_bytes());
    }
    // Pixel: 2x3 12-bit signed, raw codes.
    f.extend_from_slice(&[0xE0, 0x7F, 0x10, 0x00, b'O', b'W', 0, 0, 12, 0, 0, 0]);
    for raw in [0x0000u16, 0x07FF, 0x0800, 0x0FFF, 0xF800, 0xFFFF] {
        f.extend_from_slice(&raw.to_le_bytes());
    }
    let (m, frame) = decode(&f).unwrap();
    assert_eq!(
        m.file.transfer_syntax,
        TransferSyntax::ExplicitVrLittleEndian
    );
    assert_eq!(m.file.pixel_data.unwrap().value_offset, f.len() as u64 - 12);
    let got: Vec<i32> = (0..6).map(|i| frame.pixels.get(i).unwrap()).collect();
    assert_eq!(got, [0, 2047, -2048, -1, -2048, -1]);
}

fn python_dump(path: &std::path::Path) -> Option<std::collections::HashMap<String, String>> {
    let script =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/pydicom_dump.py");
    let out = Command::new("py")
        .args(["-3.12", "-I"])
        .arg(&script)
        .arg(path)
        .output()
        .ok()?;
    if !out.status.success() {
        eprintln!(
            "pydicom did not run: {}",
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .last()
                .unwrap_or("")
        );
        return None;
    }
    Some(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.split_once('=').map(|(k, v)| (k.to_owned(), v.to_owned())))
            .collect(),
    )
}

fn floats(s: &str) -> Vec<f64> {
    s.split(',')
        .filter(|x| !x.is_empty())
        .map(|x| x.parse().unwrap())
        .collect()
}

fn px16(vals: &[u16]) -> Vec<u8> {
    vals.iter().flat_map(|v| v.to_le_bytes()).collect()
}

#[test]
fn compare_with_pydicom() {
    let mut cases: Vec<(&str, Synth)> = Vec::new();
    cases.push(("u16", Synth::ct()));
    let mut s = Synth::ct();
    s.shape(2, 3, 16, 16, 1)
        .pixel_ow(px16(&[0x8000, 0xFFFF, 0, 1, 0x7FFF, 0x1234]));
    cases.push(("i16", s));
    let mut s = Synth::ct();
    s.shape(2, 2, 16, 12, 0)
        .pixel_ow(px16(&[0x0123, 0x0FFF, 0x0800, 0x0001]));
    cases.push(("u12", s));
    let mut s = Synth::ct();
    s.shape(2, 2, 16, 12, 1)
        .pixel_ow(px16(&[0xF123u16 | 0xF000, 0xF800, 0xFFFF, 0x07FF])); // clean sign-extended codes
    cases.push(("i12-clean", s));
    let mut s = Synth::ct();
    s.shape(2, 3, 8, 8, 0)
        .pixel_ob(vec![0, 1, 127, 128, 200, 255]);
    cases.push(("u8", s));
    let mut s = Synth::ct();
    s.shape(2, 2, 8, 8, 1).pixel_ob(vec![0x80, 0xFF, 0x7F, 0]);
    cases.push(("i8", s));
    let mut s = Synth::ct();
    s.transfer_syntax(IMPLICIT_LE);
    cases.push(("implicit", s));
    let mut s = Synth::ct();
    s.cs(0x0028, 0x0004, "MONOCHROME1")
        .ds(0x0028, 0x0030, "0.5\\2.0")
        .ds(0x0028, 0x1053, "0.25")
        .ds(0x0028, 0x1052, "-10.5");
    s.ds(0x0020, 0x0037, "0\\1\\0\\0\\0\\-1");
    cases.push(("mono1-oblique", s));

    let mut compared = 0;
    for (name, synth) in &cases {
        let t = synth.write_temp();
        let Some(py) = python_dump(&t.path) else {
            assert!(
                std::env::var("LEAN_DICOM_REQUIRE_PYDICOM").is_err(),
                "pydicom required but not installed"
            );
            eprintln!("SKIPPED: pydicom cross-check could not be run (NOT counted as a pass)");
            return;
        };
        let r = DicomReader::default();
        let (m, f) = r.read_frame(&t.path).unwrap();
        let d = m.image.unwrap();
        let int = |k: &str| py[k].parse::<u32>().unwrap();
        assert_eq!(
            (u32::from(d.rows), u32::from(d.columns)),
            (int("rows"), int("columns")),
            "{name}"
        );
        assert_eq!(u32::from(d.bits_allocated), int("bits_allocated"), "{name}");
        assert_eq!(u32::from(d.bits_stored), int("bits_stored"), "{name}");
        assert_eq!(
            u32::from(d.pixel_representation),
            int("pixel_representation"),
            "{name}"
        );
        assert_eq!(
            py["photometric"],
            if f.format.needs_inversion() {
                "MONOCHROME1"
            } else {
                "MONOCHROME2"
            },
            "{name}"
        );
        let ts = match m.file.transfer_syntax {
            TransferSyntax::ExplicitVrLittleEndian => "1.2.840.10008.1.2.1",
            TransferSyntax::ImplicitVrLittleEndian => "1.2.840.10008.1.2",
            _ => unreachable!(),
        };
        assert_eq!(py["transfer_syntax"], ts, "{name}");
        let r = m.calibration.rescale().unwrap().unwrap();
        assert_eq!(
            (r.slope, r.intercept),
            (
                py["slope"].parse().unwrap(),
                py["intercept"].parse().unwrap()
            ),
            "{name}"
        );
        let g = &m.geometry;
        assert_eq!(
            floats(&py["pixel_spacing"]),
            g.pixel_spacing.unwrap(),
            "{name}"
        );
        assert_eq!(
            floats(&py["iop"]),
            g.image_orientation_patient.unwrap(),
            "{name}"
        );
        assert_eq!(
            floats(&py["ipp"]),
            g.image_position_patient.unwrap(),
            "{name}"
        );
        let ours: Vec<String> = (0..f.pixels.len())
            .map(|i| f.pixels.get(i).unwrap().to_string())
            .collect();
        assert_eq!(py["pixels"], ours.join(","), "{name}: stored pixels");
        compared += 1;
    }
    eprintln!("number of fixtures compared with pydicom: {compared}");
}
