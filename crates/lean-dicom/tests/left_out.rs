//! Private elements and sequences nobody asks for are checked by the scanner and then left out of
//! what the back end parses. The metadata must not notice.

mod support;

use std::cell::RefCell;
use std::io::{Cursor, Read};

use lean_dicom::backend::{Backend, DicomRs};
use lean_dicom::{DicomMetadata, DicomReader, ReadLimits, Result};
use support::Synth;

/// Counts what the back end receives.
struct Counting<'a>(&'a RefCell<Vec<u8>>);

impl Backend for Counting<'_> {
    type Data = <DicomRs as Backend>::Data;

    fn read_header<R: Read>(&self, mut stream: R) -> Result<Self::Data> {
        let mut all = self.0.borrow_mut();
        all.clear();
        stream.read_to_end(&mut all)?;
        DicomRs.read_header(&all[..])
    }
}

fn read(s: &Synth) -> (Result<DicomMetadata>, Vec<u8>) {
    let bytes = s.build();
    let seen = RefCell::new(Vec::new());
    let reader = DicomReader::with_backend(Counting(&seen), ReadLimits::default());
    let got = reader.read_metadata_from(Cursor::new(&bytes), bytes.len() as u64);
    (got.map(|(m, _)| m), seen.into_inner())
}

/// One explicit VR item with one code, twice nested.
fn item(value: &[u8]) -> Vec<u8> {
    let mut code = vec![0x08, 0, 0, 1, b'S', b'H', value.len() as u8, 0];
    code.extend(value);
    let wrap = |inner: Vec<u8>| {
        let mut v = vec![0xFE, 0xFF, 0x00, 0xE0];
        v.extend((inner.len() as u32).to_le_bytes());
        v.extend(inner);
        v
    };
    let inner = wrap(code);
    let mut outer = vec![0x08, 0, 0x40, 0x11, b'S', b'Q', 0, 0];
    outer.extend((inner.len() as u32).to_le_bytes());
    outer.extend(inner);
    wrap(outer)
}

fn wide(s: &mut Synth) -> &mut Synth {
    s.raw(0x0008, 0x1032, "SQ", item(b"WASTE1"))
        .raw(0x0008, 0x1140, "SQ", item(b"WASTE2"))
        .raw(0x0009, 0x0010, "LO", b"SYNTHETIC ".to_vec())
        .raw(0x0009, 0x1001, "OB", vec![7; 5000])
        .raw(0x0009, 0x1002, "SQ", item(b"WASTE3"))
        .raw(0x0029, 0x0010, "LO", b"SYNTHETIC ".to_vec())
        .raw(0x0040, 0x0275, "SQ", item(b"WASTE4"))
}

#[test]
fn the_metadata_is_the_same_and_the_back_end_gets_less() {
    let mut plain = Synth::ct();
    plain
        .raw(0x0008, 0x0005, "CS", b"ISO_IR 148".to_vec())
        .raw(0x0010, 0x0010, "PN", b"\xDEIM\xDEEK^\xC7A\xD0RI ".to_vec())
        .raw(0x0028, 0x3010, "SQ", item(b"KEPT01"));
    let mut full = plain.clone();
    wide(&mut full);
    let ((a, seen_a), (b, seen_b)) = (read(&plain), read(&full));
    let (a, mut b) = (a.unwrap(), b.unwrap());
    assert!(b.file.file_size > a.file.file_size + 5000);
    b.file = a.file;
    assert_eq!(a, b);
    // The sequence that is asked for arrives, the rest does not, and nothing else is missing.
    assert_eq!(seen_a, seen_b);
    assert!(seen_b.windows(6).any(|w| w == b"KEPT01"));
    assert!(!seen_b.windows(5).any(|w| w == b"WASTE"));
}

#[test]
fn a_broken_element_that_is_left_out_is_still_refused() {
    let mut s = Synth::ct();
    let mut bad = item(b"WASTE1");
    bad.truncate(bad.len() - 3);
    s.raw(0x0008, 0x1032, "SQ", bad);
    assert!(read(&s).0.is_err());
}
