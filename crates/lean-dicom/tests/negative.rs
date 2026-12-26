//! Negative tests: small, deterministic, no huge allocation.
mod support;

use lean_dicom::*;
use std::io::Cursor;
use support::*;

fn px16(vals: &[u16]) -> Vec<u8> {
    vals.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn read_with(bytes: &[u8], limits: ReadLimits) -> Result<DicomMetadata> {
    DicomReader::new(limits)
        .read_metadata_from(Cursor::new(bytes.to_vec()), bytes.len() as u64)
        .map(|(m, _)| m)
}

fn decode_err(bytes: &[u8]) -> DicomError {
    decode(bytes).unwrap_err()
}

#[test]
fn empty_and_non_part10() {
    assert_eq!(
        read(&[]).unwrap_err(),
        DicomError::InvalidDicom(InvalidReason::EmptyFile)
    );
    assert_eq!(
        read(&[1, 2, 3]).unwrap_err(),
        DicomError::InvalidDicom(InvalidReason::NotPart10)
    );
    // No preamble, raw data set.
    let raw = Synth::ct().dataset_bytes();
    assert!(raw.len() > 132);
    assert_eq!(
        read(&raw).unwrap_err(),
        DicomError::InvalidDicom(InvalidReason::NotPart10)
    );
}

#[test]
fn every_truncation_is_controlled() {
    let bytes = Synth::ct().build();
    let value_start = bytes.len() - 24; // Where the PixelData value starts (12-byte header)
    let mut ok_cuts = 0;
    for cut in 0..bytes.len() {
        match read(&bytes[..cut]) {
            Err(_) => {}
            // The only states that can count as valid: truncated at an element boundary (no
            // PixelData), or only the pixel VALUE is truncated (metadata is valid; decode refuses
            // separately).
            Ok(m) => {
                assert!(
                    m.file.pixel_data.is_none() || cut >= value_start,
                    "cut={cut}"
                );
                ok_cuts += 1;
            }
        }
    }
    assert!(ok_cuts > 0);
    // Meta truncated in the middle of the header.
    assert!(read(&bytes[..140]).is_err());
}

#[test]
fn missing_and_truncated_pixel_data() {
    let mut s = Synth::ct();
    s.no_pixel();
    let bytes = s.build();
    assert!(read(&bytes).unwrap().file.pixel_data.is_none());
    assert_eq!(
        decode_err(&bytes),
        DicomError::UnsupportedPixelFormat(PixelFormatIssue::NoPixelData)
    );

    let mut bytes = Synth::ct().build();
    bytes.truncate(bytes.len() - 2);
    let m = read(&bytes).unwrap();
    let r = DicomReader::default();
    assert_eq!(
        r.decode_frame_from(Cursor::new(bytes.clone()), bytes.len() as u64, &m),
        Err(DicomError::TruncatedData)
    );
}

#[test]
fn pixel_length_mismatch() {
    // Expected 24 bytes, 26 bytes declared (extra data), and 22 (missing).
    for n in [13usize, 11] {
        let mut s = Synth::ct();
        s.pixel_ow(px16(&vec![1u16; n]));
        assert_eq!(
            decode_err(&s.build()),
            DicomError::InvalidPixelLength {
                expected: 24,
                found: (n * 2) as u64
            }
        );
    }
}

#[test]
fn invalid_pixel_module_values() {
    use PixelFormatIssue as I;
    let case = |f: &dyn Fn(&mut Synth), issue: I| {
        let mut s = Synth::ct();
        f(&mut s);
        assert_eq!(
            decode_err(&s.build()),
            DicomError::UnsupportedPixelFormat(issue)
        );
    };
    case(
        &|s| {
            s.us(0x0028, 0x0101, 0).us(0x0028, 0x0102, 0xFFFF);
        },
        I::BitsStoredZero,
    );
    case(
        &|s| {
            s.us(0x0028, 0x0101, 17).us(0x0028, 0x0102, 16);
        },
        I::BitsStoredExceedsAllocated,
    );
    case(
        &|s| {
            s.us(0x0028, 0x0102, 11);
        },
        I::HighBit,
    );
    case(
        &|s| {
            s.shape(4, 3, 16, 12, 0).us(0x0028, 0x0102, 15);
        },
        I::HighBit,
    ); // legacy shifted HighBit is refused
    case(
        &|s| {
            s.us(0x0028, 0x0010, 0);
        },
        I::ZeroDimension,
    );
    case(
        &|s| {
            s.us(0x0028, 0x0011, 0);
        },
        I::ZeroDimension,
    );
    case(
        &|s| {
            s.us(0x0028, 0x0103, 2);
        },
        I::PixelRepresentation(2),
    );
    case(
        &|s| {
            s.us(0x0028, 0x0100, 32)
                .us(0x0028, 0x0101, 32)
                .us(0x0028, 0x0102, 31);
        },
        I::BitsAllocated(32),
    );
    case(
        &|s| {
            s.us(0x0028, 0x0002, 3);
        },
        I::SamplesPerPixel(3),
    );

    case(
        &|s| {
            s.cs(0x0028, 0x0004, "PALETTE COLOR");
        },
        I::Photometric,
    );
    // Color photometric falls under the narrow color profile; 16-bit CT color is out of scope
    // (previously: `UnsupportedPixelFormat(Photometric)`).
    for p in ["RGB", "YBR_FULL_422"] {
        let mut s = Synth::ct();
        s.cs(0x0028, 0x0004, p).us(0x0028, 0x0002, 3);
        assert_eq!(
            decode_err(&s.build()),
            DicomError::UnsupportedColorProfile("16-bit-renk"),
            "{p}"
        );
    }
    // No required tag.
    let mut s = Synth::ct();
    s.remove(0x0028, 0x0101);
    assert_eq!(
        read(&s.build()).unwrap_err(),
        DicomError::MissingRequiredTag(TagId(0x0028, 0x0101))
    );
    // Value out of range.
    let mut s = Synth::ct();
    s.raw(0x0028, 0x0010, "UL", 70000u32.to_le_bytes().to_vec());
    assert_eq!(
        read(&s.build()).unwrap_err(),
        DicomError::InvalidTagValue(TagId(0x0028, 0x0010))
    );
}

#[test]
fn invalid_pixel_spacing_and_geometry() {
    let plane = |v: &str| {
        let mut s = Synth::ct();
        s.ds(0x0028, 0x0030, v);
        image_plane(&read(&s.build()).unwrap())
    };
    use lean_geometry::PlaneError;
    let bad = |p| Err(DicomError::InvalidGeometry(p));
    assert_eq!(
        plane("0\\1"),
        bad(GeometryProblem::Plane(PlaneError::InvalidSpacing))
    );
    assert_eq!(
        plane("1\\-1"),
        bad(GeometryProblem::Plane(PlaneError::InvalidSpacing))
    );
    assert_eq!(plane("abc"), bad(GeometryProblem::Malformed));
    assert_eq!(plane("1"), bad(GeometryProblem::Malformed));
    assert_eq!(plane("1\\2\\3"), bad(GeometryProblem::Malformed));
    assert_eq!(plane("NaN\\1"), bad(GeometryProblem::Malformed));
    let mut s = Synth::ct();
    s.ds(0x0020, 0x0037, "1\\0\\0\\1\\0\\0");
    assert_eq!(
        image_plane(&read(&s.build()).unwrap()),
        bad(GeometryProblem::Plane(PlaneError::NonOrthogonalDirections))
    );
    let mut s = Synth::ct();
    s.ds(0x0020, 0x0032, "1\\2");
    assert_eq!(
        image_plane(&read(&s.build()).unwrap()),
        bad(GeometryProblem::Malformed)
    );
}

#[test]
fn excessive_dimensions_and_decoded_size() {
    // 65535 x 65535: refused before attempting allocation.
    let mut s = Synth::ct();
    s.us(0x0028, 0x0010, 65535).us(0x0028, 0x0011, 65535);
    assert_eq!(
        decode_err(&s.build()),
        DicomError::ResourceLimitExceeded {
            limit: LimitKind::Rows,
            value: 65535,
            max: 16384
        }
    );
    // Special limits.
    let bytes = Synth::ct().build();
    let tight = |f: &dyn Fn(&mut ReadLimits)| {
        let mut l = ReadLimits::default();
        f(&mut l);
        let r = DicomReader::new(l);
        let (m, _) = r.read_metadata_from(Cursor::new(bytes.clone()), bytes.len() as u64)?;
        r.decode_frame_from(Cursor::new(bytes.clone()), bytes.len() as u64, &m)
    };
    assert!(matches!(
        tight(&|l| l.max_rows = 3),
        Err(DicomError::ResourceLimitExceeded {
            limit: LimitKind::Rows,
            ..
        })
    ));
    assert!(matches!(
        tight(&|l| l.max_columns = 2),
        Err(DicomError::ResourceLimitExceeded {
            limit: LimitKind::Columns,
            ..
        })
    ));
    assert!(matches!(
        tight(&|l| l.max_decoded_pixel_bytes = 23),
        Err(DicomError::ResourceLimitExceeded {
            limit: LimitKind::DecodedPixelBytes,
            value: 24,
            max: 23
        })
    ));
    assert!(tight(&|l| l.max_decoded_pixel_bytes = 24).is_ok());
}

#[test]
fn oversized_file_is_rejected_before_parsing() {
    let bytes = Synth::ct().build();
    let limits = ReadLimits {
        max_file_bytes: bytes.len() as u64 - 1,
        ..ReadLimits::default()
    };
    assert_eq!(
        read_with(&bytes, limits).unwrap_err(),
        DicomError::ResourceLimitExceeded {
            limit: LimitKind::FileBytes,
            value: bytes.len() as u64,
            max: bytes.len() as u64 - 1
        }
    );
    // File path: the limit is checked WITHOUT opening the file and without reading its content (the
    // same error even if the content is garbage).
    let junk = TempFile::new(&vec![0xAB; 4096]);
    let r = DicomReader::new(ReadLimits {
        max_file_bytes: 1024,
        ..ReadLimits::default()
    });
    assert!(matches!(
        r.read_metadata(&junk.path),
        Err(DicomError::ResourceLimitExceeded {
            limit: LimitKind::FileBytes,
            ..
        })
    ));
    assert!(matches!(
        DicomReader::default().read_metadata(&junk.path),
        Err(DicomError::InvalidDicom(_))
    ));
}

#[test]
fn missing_file_is_io_error_without_path() {
    let e = DicomReader::default()
        .read_metadata(std::path::Path::new("Z:\\yok\\bu-dosya-yok.dcm"))
        .unwrap_err();
    assert!(matches!(e, DicomError::Io(_)));
    assert!(!format!("{e} {e:?}").contains("bu-dosya"));
}

#[test]
fn compressed_and_unsupported_transfer_syntaxes() {
    // Encapsulated JPEG: metadata is read, pixels are not decoded.
    let mut s = Synth::ct();
    s.transfer_syntax("1.2.840.10008.1.2.4.50")
        .pixel_encapsulated(vec![1, 2, 3, 4]);
    let bytes = s.build();
    let m = read(&bytes).unwrap();
    assert_eq!(m.file.transfer_syntax, TransferSyntax::JpegBaseline);
    assert_eq!(m.file.pixel_data.unwrap().length, None);
    assert!(!m.capabilities(&ReadLimits::default()).pixel_displayable);
    // `.50` is the narrow profile recognized in a `jpeg-baseline` build; this 16-bit file is
    // outside the profile (that mode is tested in detail in `tests/jpeg_baseline.rs`). The refusal
    // value in the default build did not change.
    assert_eq!(
        decode_err(&bytes),
        if cfg!(feature = "jpeg-baseline") {
            DicomError::UnsupportedJpegBaseline("8-bit-disi")
        } else {
            DicomError::UnsupportedTransferSyntax(TransferSyntax::JpegBaseline)
        }
    );
    for (uid, ts) in [
        ("1.2.840.10008.1.2.4.57", TransferSyntax::JpegLossless),
        ("1.2.840.10008.1.2.4.70", TransferSyntax::JpegLosslessSv1),
        ("1.2.840.10008.1.2.4.80", TransferSyntax::JpegLsLossless),
        ("1.2.840.10008.1.2.4.81", TransferSyntax::JpegLsNear),
        ("1.2.840.10008.1.2.4.90", TransferSyntax::Jpeg2000Lossless),
        ("1.2.840.10008.1.2.4.91", TransferSyntax::Jpeg2000),
    ] {
        let mut s = Synth::ct();
        s.transfer_syntax(uid).pixel_encapsulated(vec![9; 8]);
        assert_eq!(read(&s.build()).unwrap().file.transfer_syntax, ts);
        // `.70` and `.57` are decoded only with the `jpeg-lossless` feature (that mode is tested in
        // `tests/jpeg_lossless.rs`); there, a part without SOI is not unsupported but corrupt.
        if cfg!(feature = "jpeg-lossless")
            && matches!(
                ts,
                TransferSyntax::JpegLosslessSv1 | TransferSyntax::JpegLossless
            )
        {
            assert_eq!(
                decode_err(&s.build()),
                DicomError::InvalidJpegLossless("soi")
            );
            continue;
        }
        // The same for the codecs of `tests/codestream.rs`.
        let marker = match ts {
            TransferSyntax::JpegLsLossless | TransferSyntax::JpegLsNear => {
                cfg!(feature = "jpeg-ls").then_some("soi")
            }
            TransferSyntax::Jpeg2000Lossless | TransferSyntax::Jpeg2000 => {
                cfg!(feature = "jpeg-2000").then_some("soc")
            }
            _ => None,
        };
        if let Some(reason) = marker {
            assert_eq!(
                decode_err(&s.build()),
                DicomError::InvalidCodestream(reason)
            );
            continue;
        }
        assert_eq!(
            decode_err(&s.build()),
            DicomError::UnsupportedTransferSyntax(ts)
        );
    }
    // RLE is now decoded; an arbitrary part is a classified RLE error.
    let mut s = Synth::ct();
    s.transfer_syntax("1.2.840.10008.1.2.5")
        .pixel_encapsulated(vec![9; 8]);
    assert_eq!(
        decode_err(&s.build()),
        DicomError::InvalidRle(RleDefect::Header)
    );
    // Deflated and Big Endian: the structure cannot be traversed; metadata is also refused (no
    // silent misreading).
    for (uid, ts) in [
        (
            "1.2.840.10008.1.2.1.99",
            TransferSyntax::DeflatedExplicitVrLittleEndian,
        ),
        ("1.2.840.10008.1.2.2", TransferSyntax::ExplicitVrBigEndian),
        ("1.2.3.4.5", TransferSyntax::Unknown),
    ] {
        let mut s = Synth::ct();
        s.transfer_syntax(uid);
        assert_eq!(
            read(&s.build()).unwrap_err(),
            DicomError::UnsupportedTransferSyntax(ts)
        );
    }
    // No transfer syntax element at all / invalid UID bytes.
    let mut s = Synth::ct();
    s.omit_ts = true;
    assert_eq!(read(&s.build()).unwrap_err(), DicomError::InvalidMetaHeader);
}

#[test]
fn multiframe_float_and_rgb_are_detected_not_decoded() {
    let mut s = Synth::ct();
    s.is(0x0028, 0x0008, "3").pixel_ow(px16(&[0; 36]));
    let bytes = s.build();
    let m = read(&bytes).unwrap();
    assert_eq!(m.image.unwrap().number_of_frames, 3);
    assert_eq!(
        decode_err(&bytes),
        DicomError::UnsupportedMultiframe { frames: 3 }
    );

    let mut s = Synth::ct();
    s.is(0x0028, 0x0008, "0");
    assert_eq!(
        read(&s.build()).unwrap_err(),
        DicomError::InvalidTagValue(TagId(0x0028, 0x0008)),
        "no fix for old '0 frames'"
    );
    let mut s = Synth::ct();
    s.is(0x0028, 0x0008, "10001");
    assert!(matches!(
        read(&s.build()),
        Err(DicomError::ResourceLimitExceeded {
            limit: LimitKind::Frames,
            ..
        })
    ));

    let mut s = Synth::ct();
    s.no_pixel().raw(0x7FE0, 0x0008, "OF", vec![0; 48]);
    let bytes = s.build();
    assert_eq!(
        read(&bytes).unwrap().file.pixel_data.unwrap().tag,
        TagId(0x7FE0, 0x0008)
    );
    assert_eq!(
        decode_err(&bytes),
        DicomError::UnsupportedPixelFormat(PixelFormatIssue::FloatPixelData)
    );
    let mut s = Synth::ct();
    s.no_pixel().raw(0x7FE0, 0x0009, "OD", vec![0; 96]);
    assert_eq!(
        decode_err(&s.build()),
        DicomError::UnsupportedPixelFormat(PixelFormatIssue::DoubleFloatPixelData)
    );

    let mut s = Synth::ct();
    s.cs(0x0028, 0x0004, "RGB")
        .us(0x0028, 0x0002, 3)
        .us(0x0028, 0x0006, 0)
        .pixel_ow(px16(&[0; 18]));
    let bytes = s.build();
    assert_eq!(
        read(&bytes).unwrap().image.unwrap().photometric,
        Photometric::Rgb
    );
    // CT 16-bit color is out of scope (previously `UnsupportedPixelFormat(Photometric)`).
    assert_eq!(
        decode_err(&bytes),
        DicomError::UnsupportedColorProfile("16-bit-renk")
    );
}

#[test]
fn nonfinite_calibration_is_reported() {
    for v in ["NaN", "inf", "-inf"] {
        let mut s = Synth::ct();
        s.ds(0x0028, 0x1053, v);
        let m = read(&s.build()).unwrap();
        assert_eq!(
            m.calibration.rescale(),
            Err(DicomError::InvalidCalibration(CalibrationIssue::NonFinite)),
            "{v}"
        );
    }
}

#[test]
fn huge_declared_lengths_never_reach_the_backend() {
    // Top-level element: 4 GiB declared, only a few bytes in reality. TruncatedData before it
    // reaches the backend.
    let mut bytes = Synth::ct().build();
    // Add (0008,103E) LO with long-form header: use UT so the length is 4 bytes.
    let hdr = [
        0x08, 0x00, 0x3E, 0x10, b'U', b'T', 0, 0, 0xF0, 0xFF, 0xFF, 0xFF, 1, 2, 3, 4,
    ];
    let at = bytes.len() - (12 + 24); // Before the PixelData header
    bytes.splice(at..at, hdr);
    assert_eq!(read(&bytes).unwrap_err(), DicomError::TruncatedData);

    // Inner element that stays inside the file but exceeds its container (inside a sequence item).
    let mut s = Synth::ct();
    let mut item = vec![0xFE, 0xFF, 0x00, 0xE0, 16, 0, 0, 0];
    // inner element: (0008,1140) LO length 200 > 8 remaining in the item
    item.extend_from_slice(&[
        0x08, 0x00, 0x40, 0x11, b'L', b'O', 200, 0, 1, 2, 3, 4, 5, 6, 7, 8,
    ]);
    item.extend_from_slice(&[0; 400]);
    s.raw(0x0008, 0x1140, "SQ", item);
    assert_eq!(
        read(&s.build()).unwrap_err(),
        DicomError::InvalidDicom(InvalidReason::MalformedElement)
    );

    // Large declared length for PixelData: no allocation, length error.
    let mut bytes = Synth::ct().build();
    let n = bytes.len();
    bytes[n - 24 - 4..n - 24].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
    let m = read(&bytes).unwrap();
    assert_eq!(m.file.pixel_data.unwrap().length, Some(0xFFFF_FFF0));
    assert_eq!(
        decode_err(&bytes),
        DicomError::InvalidPixelLength {
            expected: 24,
            found: 0xFFFF_FFF0
        }
    );
}

#[test]
fn sequence_depth_and_metadata_budget() {
    // Nested sequences of undefined length (explicit VR): 40 levels.
    let mut body = Vec::new();
    for _ in 0..40 {
        body.extend_from_slice(&[
            0x08, 0x00, 0x40, 0x11, b'S', b'Q', 0, 0, 0xFF, 0xFF, 0xFF, 0xFF,
        ]);
        body.extend_from_slice(&[0xFE, 0xFF, 0x00, 0xE0, 0xFF, 0xFF, 0xFF, 0xFF]);
    }
    for _ in 0..40 {
        body.extend_from_slice(&[0xFE, 0xFF, 0x0D, 0xE0, 0, 0, 0, 0]);
        body.extend_from_slice(&[0xFE, 0xFF, 0xDD, 0xE0, 0, 0, 0, 0]);
    }
    let bytes = {
        let mut b = Synth::ct().build();
        let at = b.len() - (12 + 24);
        b.splice(at..at, body);
        b
    };
    assert!(matches!(
        read(&bytes),
        Err(DicomError::ResourceLimitExceeded {
            limit: LimitKind::SequenceDepth,
            ..
        })
    ));
    // With enough depth, once the limit is removed, the structure is valid (nested structure is
    // traversed correctly).
    let deep = ReadLimits {
        max_sequence_depth: 64,
        ..ReadLimits::default()
    };
    assert!(read_with(&bytes, deep).is_ok());

    // Metadata budget: 2 KiB of elements before PixelData, 1 KiB limit.
    let mut s = Synth::ct();
    s.raw(0x0009, 0x1001, "OB", vec![7; 2048]);
    let bytes = s.build();
    let small = ReadLimits {
        max_metadata_bytes: 1024,
        ..ReadLimits::default()
    };
    assert!(matches!(
        read_with(&bytes, small),
        Err(DicomError::ResourceLimitExceeded {
            limit: LimitKind::MetadataBytes,
            ..
        })
    ));
    assert!(read(&bytes).is_ok());
}

#[test]
fn errors_leak_no_identifiers() {
    let mut s = Synth::ct();
    s.us(0x0028, 0x0103, 2);
    let text = format!("{0} {0:?}", decode_err(&s.build()));
    assert!(!text.contains("1.2.826") && !text.contains(".dcm"));
}
