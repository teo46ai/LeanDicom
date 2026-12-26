//! Pre-scan (scan) and backend interpretation agreement: ambiguous structures are refused in a
//! controlled way; source limits are applied BEFORE the backend.
mod support;

use lean_dicom::*;
use support::*;

const IMPLICIT_LE: &str = "1.2.840.10008.1.2";

fn limits_with(f: impl Fn(&mut ReadLimits)) -> ReadLimits {
    let mut l = ReadLimits::default();
    f(&mut l);
    l
}

fn read_with(bytes: &[u8], l: ReadLimits) -> Result<DicomMetadata> {
    DicomReader::new(l)
        .read_metadata_from(std::io::Cursor::new(bytes.to_vec()), bytes.len() as u64)
        .map(|(m, _)| m)
}

#[test]
fn unknown_vr_is_rejected_before_backend() {
    // "XX" unrecognized VR: length width is ambiguous; the stream could shift.
    let mut s = Synth::ct();
    s.raw(0x0009, 0x1001, "XX", vec![0; 4]);
    assert_eq!(
        read(&s.build()).unwrap_err(),
        DicomError::InvalidDicom(InvalidReason::MalformedElement)
    );
}

#[test]
fn element_count_is_limited() {
    let mut s = Synth::ct();
    for i in 0..300u16 {
        s.raw(0x0009, 0x1000 + i, "US", vec![1, 0]);
    }
    let bytes = s.build();
    let l = limits_with(|l| l.max_data_elements = 100);
    assert!(matches!(
        read_with(&bytes, l),
        Err(DicomError::ResourceLimitExceeded {
            limit: LimitKind::DataElements,
            ..
        })
    ));
    assert!(read(&bytes).is_ok());
}

#[test]
fn last_element_cannot_exceed_metadata_budget_without_pixel_data() {
    // No PixelData; the last element exceeds the budget. The budget must also be applied at end of
    // file.
    let mut s = Synth::ct();
    s.no_pixel().raw(0x0009, 0x1001, "OB", vec![7; 4096]);
    let bytes = s.build();
    let l = limits_with(|l| l.max_metadata_bytes = 1024);
    assert!(matches!(
        read_with(&bytes, l),
        Err(DicomError::ResourceLimitExceeded {
            limit: LimitKind::MetadataBytes,
            ..
        })
    ));
}

#[test]
fn implicit_undefined_length_on_primitive_vr_is_rejected() {
    // (0008,0018) UI, Implicit VR, undefined length: it cannot be a sequence.
    let mut s = Synth::ct();
    s.transfer_syntax(IMPLICIT_LE);
    s.raw(0x0008, 0x0018, "UI", Vec::new());
    let mut bytes = s.build();
    // Find the element header and set the length to 0xFFFFFFFF.
    let needle = [0x08, 0x00, 0x18, 0x00, 0, 0, 0, 0];
    let at = bytes.windows(8).position(|w| w == needle).expect("title");
    bytes[at + 4..at + 8].copy_from_slice(&[0xFF; 4]);
    assert!(read(&bytes).is_err());
}

#[test]
fn nested_encapsulated_fragments_are_walked_with_bounds() {
    // Icon-like nested OB of undefined length: Item parts + sequence delimiter.
    let mut frag = Vec::new();
    frag.extend_from_slice(&[0xFE, 0xFF, 0x00, 0xE0, 4, 0, 0, 0, 1, 2, 3, 4]);
    frag.extend_from_slice(&[0xFE, 0xFF, 0xDD, 0xE0, 0, 0, 0, 0]);
    let mut item = Vec::new();
    item.extend_from_slice(&[
        0xE0, 0x7F, 0x10, 0x00, b'O', b'B', 0, 0, 0xFF, 0xFF, 0xFF, 0xFF,
    ]);
    item.extend_from_slice(&frag);
    let mut seq = vec![0xFE, 0xFF, 0x00, 0xE0];
    seq.extend_from_slice(&(item.len() as u32).to_le_bytes());
    seq.extend_from_slice(&item);
    let mut s = Synth::ct();
    s.raw(0x0088, 0x0200, "SQ", seq.clone());
    let m = read(&s.build()).expect("nested encapsulated pixels are a valid structure");
    assert!(m.file.pixel_data.is_some());

    // If a part's length exceeds its container, a controlled error.
    let mut bad = seq.clone();
    let n = bad.len();
    bad[n - 8 - 8 - 4..n - 8 - 8].copy_from_slice(&1000u32.to_le_bytes());
    let mut s = Synth::ct();
    s.raw(0x0088, 0x0200, "SQ", bad);
    assert!(read(&s.build()).is_err());
}

#[test]
fn private_implicit_element_that_looks_like_a_sequence_is_validated_not_trusted() {
    // Implicit VR, private tag, first 4 bytes an Item tag: the pre-scan counts the sequence and
    // validates the inner structure; if invalid (here: item length exceeds its container) it
    // refuses.
    let mut body = vec![0xFE, 0xFF, 0x00, 0xE0, 200, 0, 0, 0];
    body.extend_from_slice(&[0; 8]);
    let mut s = Synth::ct();
    s.transfer_syntax(IMPLICIT_LE);
    s.raw(0x0009, 0x1001, "OB", body);
    assert_eq!(
        read(&s.build()).unwrap_err(),
        DicomError::InvalidDicom(InvalidReason::MalformedElement)
    );
}
