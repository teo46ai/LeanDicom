//! Valid synthetic scenarios (20 + more).
mod support;

use lean_dicom::*;
use lean_geometry::{PixelPoint, Vec3};
use support::*;

fn px16(vals: &[u16]) -> Vec<u8> {
    vals.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn u16s(f: &DecodedFrame) -> Vec<i32> {
    (0..f.pixels.len())
        .map(|i| f.pixels.get(i).unwrap())
        .collect()
}

#[test]
fn s01_unsigned_16bit_ct() {
    let (m, f) = decode(&Synth::ct().build()).unwrap();
    assert_eq!(
        m.file.transfer_syntax,
        TransferSyntax::ExplicitVrLittleEndian
    );
    let d = m.image.unwrap();
    assert_eq!(
        (
            d.rows,
            d.columns,
            d.bits_allocated,
            d.bits_stored,
            d.high_bit
        ),
        (4, 3, 16, 16, 15)
    );
    assert!(!f.format.signed());
    assert!(matches!(f.pixels, PixelBuffer::U16(_)));
    let expect: Vec<i32> = (0..12).map(|i| i * 257 + 3).collect();
    assert_eq!(u16s(&f), expect);
    assert_eq!(m.general.modality.as_deref(), Some("CT"));
    assert_eq!(m.general.instance_number, Some(7));
}

#[test]
fn s02_signed_16bit_ct() {
    let mut s = Synth::ct();
    s.shape(2, 3, 16, 16, 1)
        .pixel_ow(px16(&[0x8000, 0xFFFF, 0, 1, 0x7FFF, 0x1234]));
    let (_, f) = decode(&s.build()).unwrap();
    assert!(matches!(f.pixels, PixelBuffer::I16(_)));
    assert_eq!(u16s(&f), [-32768, -1, 0, 1, 32767, 0x1234]);
}

#[test]
fn s03_12bit_unsigned_in_16() {
    let mut s = Synth::ct();
    s.shape(2, 2, 16, 12, 0)
        .pixel_ow(px16(&[0xF123, 0x0FFF, 0x0800, 0x0001]));
    let (m, f) = decode(&s.build()).unwrap();
    assert_eq!(m.image.unwrap().high_bit, 11);
    assert_eq!(u16s(&f), [291, 4095, 2048, 1]);
}

#[test]
fn s04_12bit_signed_in_16() {
    let mut s = Synth::ct();
    s.shape(2, 2, 16, 12, 1)
        .pixel_ow(px16(&[0xF123, 0x0800, 0x0FFF, 0x07FF]));
    let (_, f) = decode(&s.build()).unwrap();
    assert!(matches!(f.pixels, PixelBuffer::I16(_)));
    assert_eq!(u16s(&f), [291, -2048, -1, 2047]);
}

#[test]
fn s05_8bit_unsigned() {
    let mut s = Synth::ct();
    s.shape(2, 3, 8, 8, 0)
        .pixel_ob(vec![0, 1, 127, 128, 200, 255]);
    let (_, f) = decode(&s.build()).unwrap();
    assert!(matches!(f.pixels, PixelBuffer::U8(_)));
    assert_eq!(f.pixels.byte_len(), 6);
    assert_eq!(u16s(&f), [0, 1, 127, 128, 200, 255]);
}

#[test]
fn s06_8bit_signed() {
    let mut s = Synth::ct();
    s.shape(2, 2, 8, 8, 1)
        .pixel_ob(vec![0x80, 0xFF, 0x7F, 0x00]);
    let (_, f) = decode(&s.build()).unwrap();
    assert!(matches!(f.pixels, PixelBuffer::I8(_)));
    assert_eq!(u16s(&f), [-128, -1, 127, 0]);
}

#[test]
fn s07_odd_length_8bit_with_even_padding() {
    let mut s = Synth::ct();
    s.shape(3, 3, 8, 8, 0).pixel_ob((1..=9).collect());
    let bytes = s.build();
    let (m, f) = decode(&bytes).unwrap();
    // PixelData length in the file is even (10); pixel count is 9.
    assert_eq!(m.file.pixel_data.unwrap().length, Some(10));
    assert_eq!(u16s(&f), (1..=9).collect::<Vec<i32>>());
    // The padding byte is not a pixel and is not the padding value.
    assert_eq!(f.pixels.len(), 9);
}

#[test]
fn s08_anisotropic_spacing_and_dicom_order() {
    let mut s = Synth::ct();
    s.ds(0x0028, 0x0030, "0.5\\2.0"); // [0]=row spacing, [1]=column spacing
    let m = read(&s.build()).unwrap();
    let plane = image_plane(&m).unwrap();
    assert_eq!((plane.spacing().row, plane.spacing().column), (0.5, 2.0));
    let p = plane.pixel_to_patient(PixelPoint::new(1.0, 1.0));
    // origin (-100.5, 20, 30) + x*2.0 (column) + y*0.5 (row)
    assert!((p.0 - Vec3::new(-98.5, 20.5, 30.0)).length() < 1e-12);
}

#[test]
fn s09_oblique_orientation() {
    let r = std::f64::consts::FRAC_1_SQRT_2;
    let mut s = Synth::ct();
    s.ds(0x0020, 0x0037, &format!("1\\0\\0\\0\\{r:.16}\\{r:.16}"));
    let plane = image_plane(&read(&s.build()).unwrap()).unwrap();
    assert!((plane.normal() - Vec3::new(0.0, -r, r)).length() < 1e-9);
}

#[test]
fn s10_non_zero_position() {
    let plane = image_plane(&read(&Synth::ct().build()).unwrap()).unwrap();
    assert_eq!(plane.origin().0, Vec3::new(-100.5, 20.0, 30.0));
    assert_eq!((plane.rows(), plane.columns()), (4, 3));
}

#[test]
fn s11_fractional_slope_and_s12_negative_intercept() {
    let mut s = Synth::ct();
    s.ds(0x0028, 0x1053, "0.25").ds(0x0028, 0x1052, "-10.5");
    let r = read(&s.build())
        .unwrap()
        .calibration
        .rescale()
        .unwrap()
        .unwrap();
    assert_eq!(r.apply(0), -10.5);
    assert_eq!(r.apply(42), 0.0);
    assert_eq!(r.apply(-2), -11.0);

    // CT table: slope 1, intercept -1024.
    let r = read(&Synth::ct().build())
        .unwrap()
        .calibration
        .rescale()
        .unwrap()
        .unwrap();
    for (stored, hu) in [
        (0, -1024.0),
        (24, -1000.0),
        (1024, 0.0),
        (1064, 40.0),
        (2024, 1000.0),
        (4095, 3071.0),
    ] {
        assert_eq!(r.apply(stored), hu);
    }
}

#[test]
fn rescale_edge_cases() {
    let rescale = |slope: Option<&str>, intercept: Option<&str>| {
        let mut s = Synth::ct();
        s.remove(0x0028, 0x1053).remove(0x0028, 0x1052);
        if let Some(v) = slope {
            s.ds(0x0028, 0x1053, v);
        }
        if let Some(v) = intercept {
            s.ds(0x0028, 0x1052, v);
        }
        read(&s.build()).unwrap().calibration.rescale()
    };
    let issue = |i| Err(DicomError::InvalidCalibration(i));
    assert_eq!(
        rescale(None, None),
        Ok(None),
        "a missing calibration is NOT the identity"
    );
    assert_eq!(
        rescale(Some("-2"), Some("100")).unwrap().unwrap().apply(10),
        80.0,
        "a negative slope is valid"
    );
    assert_eq!(
        rescale(Some("0"), Some("0")),
        issue(CalibrationIssue::ZeroSlope)
    );
    assert_eq!(
        rescale(Some("NaN"), Some("0")),
        issue(CalibrationIssue::NonFinite)
    );
    assert_eq!(
        rescale(Some("1"), Some("inf")),
        issue(CalibrationIssue::NonFinite)
    );
    assert_eq!(
        rescale(Some("abc"), Some("0")),
        issue(CalibrationIssue::NonFinite)
    );
    assert_eq!(rescale(Some("1"), None), issue(CalibrationIssue::Partial));
    assert_eq!(
        rescale(None, Some("-1024")),
        issue(CalibrationIssue::Partial)
    );
    // Modality LUT Sequence: not interpreted like slope/intercept.
    let mut s = Synth::ct();
    s.raw(
        0x0028,
        0x3000,
        "SQ",
        vec![0xFE, 0xFF, 0x00, 0xE0, 0, 0, 0, 0],
    );
    let m = read(&s.build()).unwrap();
    assert!(m.calibration.has_modality_lut_sequence());
    assert_eq!(
        m.calibration.rescale(),
        issue(CalibrationIssue::ModalityLutSequence)
    );
}

#[test]
fn s13_s14_pixel_padding() {
    let fmt = |bytes: &[u8]| decode(bytes).unwrap();
    // Single value, unsigned 16-bit.
    let mut s = Synth::ct();
    s.us(0x0028, 0x0120, 0);
    let (m, f) = fmt(&s.build());
    let pad = m.calibration.padding(&f.format).unwrap().unwrap();
    assert_eq!(
        (pad.classify(0), pad.classify(1)),
        (PixelState::Padding, PixelState::Image)
    );

    // Range: [100, 200]; the limit is sorted even if it is written before the value.
    for (v, l) in [(100u16, 200u16), (200, 100)] {
        let mut s = Synth::ct();
        s.us(0x0028, 0x0120, v).us(0x0028, 0x0121, l);
        let (m, f) = fmt(&s.build());
        let pad = m.calibration.padding(&f.format).unwrap().unwrap();
        assert_eq!((pad.low(), pad.high()), (100, 200));
        assert_eq!(pad.classify(99), PixelState::Image);
        assert_eq!(pad.classify(100), PixelState::Padding);
        assert_eq!(pad.classify(150), PixelState::Padding);
        assert_eq!(pad.classify(200), PixelState::Padding);
        assert_eq!(pad.classify(201), PixelState::Image);
    }

    // Signed: the padding is in the stored (sign-extended) value field, not in the modality.
    let mut s = Synth::ct();
    s.shape(2, 2, 16, 12, 1)
        .pixel_ow(px16(&[0x0800, 0x0801, 0x0000, 0xFFFF]))
        .ss(0x0028, 0x0120, -2048);
    let (m, f) = fmt(&s.build());
    let pad = m.calibration.padding(&f.format).unwrap().unwrap();
    let states: Vec<_> = (0..4)
        .map(|i| pad.classify(f.pixels.get(i).unwrap()))
        .collect();
    assert_eq!(
        states,
        [
            PixelState::Padding,
            PixelState::Image,
            PixelState::Image,
            PixelState::Image
        ]
    );

    // Limit out of range or with no value: error.
    let mut s = Synth::ct();
    s.shape(2, 2, 8, 8, 0)
        .pixel_ob(vec![0; 4])
        .us(0x0028, 0x0120, 300);
    let (m, f) = fmt(&s.build());
    assert_eq!(
        m.calibration.padding(&f.format),
        Err(DicomError::InvalidCalibration(CalibrationIssue::Padding))
    );
    let mut s = Synth::ct();
    s.us(0x0028, 0x0121, 5);
    let (m, f) = fmt(&s.build());
    assert!(m.calibration.padding(&f.format).is_err());
    // No tag, no padding.
    let (m, f) = fmt(&Synth::ct().build());
    assert_eq!(m.calibration.padding(&f.format), Ok(None));
}

#[test]
fn s15_multiple_window_presets() {
    let mut s = Synth::ct();
    s.ds(0x0028, 0x1050, "40\\-600\\300")
        .ds(0x0028, 0x1051, "400\\1500\\2000")
        .lo(0x0028, 0x1055, "Soft\\Lung\\Bone")
        .cs(0x0028, 0x1056, "SIGMOID")
        .cs(0x2050, 0x0020, "INVERSE");
    let m = read(&s.build()).unwrap();
    let w: Vec<(f64, f64)> = m
        .display
        .windows
        .iter()
        .map(|p| (p.center, p.width))
        .collect();
    assert_eq!(w, [(40.0, 400.0), (-600.0, 1500.0), (300.0, 2000.0)]);
    let names: Vec<_> = m
        .display
        .window_explanations
        .iter()
        .map(|n| n.as_ref().map(|t| t.as_str()))
        .collect();
    assert_eq!(names, [Some("Soft"), Some("Lung"), Some("Bone")]);
    assert_eq!(m.display.voi_lut_function, Some(VoiLutFunction::Sigmoid));
    assert_eq!(
        m.display.presentation_lut_shape,
        Some(PresentationLutShape::Inverse)
    );
    assert!(!m.display.window_malformed);

    // The numbers are inconsistent: the first value is not taken silently; it is flagged.
    let mut s = Synth::ct();
    s.ds(0x0028, 0x1050, "40\\50").ds(0x0028, 0x1051, "400");
    let m = read(&s.build()).unwrap();
    assert!(m.display.window_malformed && m.display.windows.is_empty());
}

#[test]
fn s16_missing_optional_metadata() {
    let mut s = Synth::ct();
    for (g, e) in [
        (0x0008, 0x0060),
        (0x0020, 0x0013),
        (0x0020, 0x0052),
        (0x0028, 0x1052),
        (0x0028, 0x1053),
    ] {
        s.remove(g, e);
    }
    let m = read(&s.build()).unwrap();
    assert_eq!(m.general.modality, None);
    assert_eq!(
        m.general.instance_number, None,
        "not confused with a missing 0"
    );
    assert!(m.identity.frame_of_reference_uid.is_none());
    assert_eq!(m.calibration.rescale(), Ok(None));
    assert!(m.display.windows.is_empty());
    assert_eq!(m.display.voi_lut_function, None);
}

#[test]
fn s17_missing_geometry_is_not_filled_in() {
    let mut s = Synth::ct();
    s.remove(0x0020, 0x0032)
        .remove(0x0020, 0x0037)
        .remove(0x0028, 0x0030);
    let bytes = s.build();
    let m = read(&bytes).unwrap();
    assert_eq!(
        image_plane(&m),
        Err(DicomError::InvalidGeometry(
            GeometryProblem::MissingPosition
        ))
    );
    let caps = m.capabilities(&ReadLimits::default());
    assert!(
        caps.metadata_readable
            && caps.pixel_displayable
            && !caps.measurable
            && !caps.volume_candidate
    );
    assert!(
        decode(&bytes).is_ok(),
        "pixels are still read when geometry is missing"
    );
}

#[test]
fn s18_utf8_series_description() {
    let text = "Çalışma Göğüs 胸部";
    let mut s = Synth::ct();
    s.cs(0x0008, 0x0005, "ISO_IR 192").raw(
        0x0008,
        0x103E,
        "LO",
        pad(text.as_bytes().to_vec(), b' '),
    );
    let m = read(&s.build()).unwrap();
    assert_eq!(
        m.general.series_description.as_ref().unwrap().as_str(),
        text
    );
    assert_eq!(
        m.general
            .specific_character_set
            .iter()
            .map(|c| &**c)
            .collect::<Vec<_>>(),
        ["ISO_IR 192"]
    );
    // Debug output does not show the raw value.
    let dbg = format!("{m:?}");
    assert!(!dbg.contains("Chest") && !dbg.contains("1.2.826.0.1.3680043.10.999"));
}

#[test]
fn s19_synthetic_mr() {
    let mut s = Synth::ct();
    s.ui(0x0008, 0x0016, MR_SOP_CLASS)
        .cs(0x0008, 0x0060, "MR")
        .remove(0x0028, 0x1052)
        .remove(0x0028, 0x1053)
        .ds(0x0018, 0x0081, "12.5")
        .ds(0x0018, 0x0080, "500")
        .is(0x0018, 0x0086, "2")
        .is(0x0020, 0x0100, "3")
        .ds(0x0018, 0x1060, "100.5")
        .raw(0x0018, 0x9087, "FD", 800f64.to_le_bytes().to_vec());
    let m = read(&s.build()).unwrap();
    assert_eq!(m.general.modality.as_deref(), Some("MR"));
    let mr = &m.mr;
    assert_eq!(
        (
            mr.echo_time,
            mr.repetition_time,
            mr.echo_numbers,
            mr.temporal_position_identifier,
            mr.trigger_time,
            mr.diffusion_b_value
        ),
        (
            Some(12.5),
            Some(500.0),
            Some(2),
            Some(3),
            Some(100.5),
            Some(800.0)
        )
    );
    assert_eq!(
        m.calibration.rescale(),
        Ok(None),
        "MR: no calibration, no HU claim"
    );
}

#[test]
fn s20_monochrome1_is_not_inverted() {
    let mut s = Synth::ct();
    s.cs(0x0028, 0x0004, "MONOCHROME1");
    let (_, f) = decode(&s.build()).unwrap();
    assert!(f.format.needs_inversion());
    assert_eq!(f.pixels.get(1), Some(260), "raw values are kept");
}

#[test]
fn implicit_vr_little_endian() {
    let mut s = Synth::ct();
    s.transfer_syntax(IMPLICIT_LE);
    let (m, f) = decode(&s.build()).unwrap();
    assert_eq!(
        m.file.transfer_syntax,
        TransferSyntax::ImplicitVrLittleEndian
    );
    assert_eq!(f.pixels.get(11), Some(11 * 257 + 3));
    assert_eq!(m.image.unwrap().rows, 4);
    assert!(image_plane(&m).is_ok());
}

#[test]
fn metadata_vs_pixel_validity_are_separate() {
    // Metadata is read even if the pixel data is truncated; invalidity is reported only at decode.
    let mut bytes = Synth::ct().build();
    bytes.truncate(bytes.len() - 4);
    assert!(read(&bytes).is_ok());
    let r = DicomReader::default();
    let (m, _) = r
        .read_metadata_from(std::io::Cursor::new(bytes.clone()), bytes.len() as u64)
        .unwrap();
    assert_eq!(
        r.decode_frame_from(std::io::Cursor::new(bytes.clone()), bytes.len() as u64, &m),
        Err(DicomError::TruncatedData)
    );
}

#[test]
fn geometry_integration_builds_a_volume() {
    let planes: Vec<_> = [2.0, 0.0, 1.0]
        .iter()
        .map(|z| {
            let mut s = Synth::ct();
            s.ds(0x0020, 0x0032, &format!("-100.5\\20\\{}", 30.0 + 2.5 * z));
            image_plane(&read(&s.build()).unwrap()).unwrap()
        })
        .collect();
    let a = lean_geometry::analyze_stack(&planes).unwrap();
    assert_eq!(a.order, [1, 2, 0]);
    assert!((a.geometry.normal_spacing() - 2.5).abs() < 1e-12);
    assert_eq!(
        (a.geometry.column_spacing(), a.geometry.row_spacing()),
        (0.9, 0.7)
    );
}

#[test]
fn non_biped_orientation_is_flagged() {
    let mut s = Synth::ct();
    s.cs(0x0010, 0x2210, "QUADRUPED");
    let m = read(&s.build()).unwrap();
    assert_eq!(
        image_plane(&m),
        Err(DicomError::InvalidGeometry(GeometryProblem::NonBiped))
    );
    let mut s = Synth::ct();
    s.cs(0x0010, 0x2210, "BIPED");
    assert!(image_plane(&read(&s.build()).unwrap()).is_ok());
}

/// C++ `AcquisitionInfo` and the patient/study fields shown on screen (synthetic values).
#[test]
fn acquisition_and_demographics_follow_the_cpp_fields() {
    let mut s = Synth::ct();
    s.ds(0x0018, 0x0050, "1.25")
        .is(0x0018, 0x1151, "250")
        .ds(0x0018, 0x0060, "120")
        .is(0x0018, 0x1153, "180000")
        .ds(0x0018, 0x0080, "1.5\\2.5")
        .lo(0x0010, 0x0010, "ORNEK^FANTOM")
        .lo(0x0010, 0x0020, "ORNEK-001")
        .cs(0x0010, 0x0040, "F")
        .lo(0x0008, 0x1030, "Synthetic study")
        .cs(0x0018, 0x0015, "CHEST");
    let (m, _) = decode(&s.build()).unwrap();
    let a = m.general.acquisition;
    assert_eq!(a.get(Acquisition::THICKNESS), Some(1.25));
    assert_eq!(a.get(Acquisition::CURRENT_MA), Some(250.0));
    assert_eq!(a.get(Acquisition::KVP), Some(120.0));
    // Exposure yok: ExposureInuAs / 1000.
    assert_eq!(a.get(Acquisition::EXPOSURE_MAS), Some(180.0));
    // TR with VM = 2 is not counted (C++ getVM() == 1).
    assert_eq!(a.get(Acquisition::TR), None);
    assert_eq!(
        a.text(),
        "Thickness: 1.25 mm\nCurrent: 250 mA\nkVp: 120\nExposure: 180 mAs"
    );
    let p = &m.general.demographics;
    assert_eq!(
        p.patient_name.as_ref().map(|v| v.as_str()),
        Some("ORNEK^FANTOM")
    );
    assert_eq!(p.patient_id.as_ref().map(|v| v.as_str()), Some("ORNEK-001"));
    assert_eq!(p.sex.as_ref().map(|v| v.as_str()), Some("F"));
    assert_eq!(
        p.study_description.as_ref().map(|v| v.as_str()),
        Some("Synthetic study")
    );
    assert_eq!(p.body_part.as_ref().map(|v| v.as_str()), Some("CHEST"));
    assert_eq!(p.institution, None);
}

#[test]
fn g6_matches_qt_number_g_6() {
    assert_eq!(g6(1.25), "1.25");
    assert_eq!(g6(120.0), "120");
    assert_eq!(g6(0.1f32 as f64), "0.1");
    assert_eq!(g6(3.0), "3");
    assert_eq!(g6(123456.7), "123457");
    assert_eq!(g6(1234567.0), "1.23457e+06");
    assert_eq!(g6(0.000012345), "1.2345e-05");
    assert_eq!(g6(-2.5), "-2.5");
}

/// Patient name is decoded with Specific Character Set (Turkish Latin-5 and UTF-8); it is not
/// forced to ASCII.
#[test]
fn patient_name_follows_specific_character_set() {
    let name = "ÖZTÜRK^ŞEYMA İĞNECİ^ışğ";
    for (charset, bytes) in [
        ("ISO_IR 148", latin5(name)),
        ("ISO_IR 192", name.as_bytes().to_vec()),
    ] {
        let mut s = Synth::ct();
        let mut v = bytes;
        if v.len() % 2 == 1 {
            v.push(b' ');
        }
        s.cs(0x0008, 0x0005, charset).raw(0x0010, 0x0010, "PN", v);
        let (m, _) = decode(&s.build()).unwrap();
        assert_eq!(
            m.general
                .demographics
                .patient_name
                .as_ref()
                .map(|v| v.as_str()),
            Some(name),
            "{charset}"
        );
    }
}

/// ISO-8859-9 encoder for the synthetic test (only the letters of this test).
fn latin5(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| match c {
            'Ö' => 0xD6,
            'Ü' => 0xDC,
            'Ş' => 0xDE,
            'İ' => 0xDD,
            'Ğ' => 0xD0,
            'ı' => 0xFD,
            'ş' => 0xFE,
            'ğ' => 0xF0,
            c if c.is_ascii() => c as u8,
            c => panic!("{c}"),
        })
        .collect()
}
