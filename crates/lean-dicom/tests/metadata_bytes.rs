//! Independence of metadata reading from the payload: measurement (not a benchmark). Measured: read
//! requests made to the source (the file stream), including the BufReader buffer. The OS cache and
//! physical disk reads are NOT INCLUDED in these numbers.
mod support;

use dicom_object::OpenFileOptions;
use lean_dicom::*;
use std::cell::Cell;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::rc::Rc;
use support::*;

fn file(side: u16) -> Vec<u8> {
    let mut s = Synth::ct();
    s.shape(side, side, 16, 16, 0);
    s.pixel_ow(vec![0x5A; usize::from(side) * usize::from(side) * 2]);
    s.build()
}

struct Counting<R>(R, Rc<Cell<u64>>);
impl<R: Read> Read for Counting<R> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.read(b)?;
        self.1.set(self.1.get() + n as u64);
        Ok(n)
    }
}

impl<R: Seek> Seek for Counting<R> {
    fn seek(&mut self, p: SeekFrom) -> std::io::Result<u64> {
        self.0.seek(p)
    }
}

#[test]
fn metadata_bytes_do_not_grow_with_payload() {
    let r = DicomReader::default();
    let mut rows = Vec::new();
    for side in [512u16, 2048] {
        let bytes = file(side);
        let t = TempFile::new(&bytes);
        let (m, st) = r.read_metadata_with_stats(&t.path).unwrap();
        let decode_cursor = Cursor::new(bytes.clone());
        let frame = r
            .decode_frame_from(decode_cursor, bytes.len() as u64, &m)
            .unwrap();
        eprintln!(
            "{side}x{side}: file={} B, metadata region={} B, pre-scan read={} B, backend read={} \
             B, decoded buffer={} B",
            st.file_size,
            st.metadata_region,
            st.scan_bytes,
            st.parse_bytes,
            frame.pixels.byte_len()
        );
        // The pixel payload is not materialized: the total read exceeds the metadata region by at
        // most the buffer share.
        assert!(st.scan_bytes + st.parse_bytes < st.metadata_region + 2 * 8192);
        assert_eq!(
            frame.pixels.byte_len() as u64,
            u64::from(side) * u64::from(side) * 2
        );
        rows.push((st, frame.pixels.byte_len()));
    }
    // Same metadata, 16 times larger payload: the bytes read do not change.
    assert_eq!(rows[0].0.scan_bytes, rows[1].0.scan_bytes);
    assert_eq!(rows[0].0.parse_bytes, rows[1].0.parse_bytes);
    assert_eq!(rows[0].0.metadata_region, rows[1].0.metadata_region);
    assert!(rows[1].0.file_size > 15 * rows[0].0.file_size / 2);
    assert_eq!(rows[1].1, 16 * rows[0].1);
}

#[test]
fn backend_alone_stops_at_pixel_data() {
    // The library's own read_until behavior (WITHOUT a limiting Take): it reads an extra buffer
    // share.
    for side in [512u16, 2048] {
        let bytes = file(side);
        let n = Rc::new(Cell::new(0));
        let rd = BufReader::new(Counting(Cursor::new(bytes.clone()), Rc::clone(&n)));
        let obj = OpenFileOptions::new()
            .read_until(dicom_object::Tag(0x7FE0, 0x0010))
            .from_reader(rd)
            .unwrap();
        assert!(
            obj.get(dicom_object::Tag(0x7FE0, 0x0010)).is_none(),
            "PixelData not materialized"
        );
        eprintln!(
            "dicom-rs read_until only: {side}x{side}: file={} B, read={} B",
            bytes.len(),
            n.get()
        );
        assert!(n.get() <= 8192 * 2, "{} bytes read", n.get());
    }
}

#[test]
fn decode_reads_payload_once_into_the_final_buffer() {
    let bytes = file(512);
    let n = Rc::new(Cell::new(0));
    let r = DicomReader::default();
    let (m, _) = r
        .read_metadata_from(Cursor::new(bytes.clone()), bytes.len() as u64)
        .unwrap();
    let frame = r
        .decode_frame_from(
            Counting(Cursor::new(bytes.clone()), Rc::clone(&n)),
            bytes.len() as u64,
            &m,
        )
        .unwrap();
    // Reads only as many bytes as the payload (the rest of the file is not touched), with a single
    // buffer: u16 × pixels.
    assert_eq!(n.get(), 512 * 512 * 2);
    match frame.pixels {
        PixelBuffer::U16(v) => {
            assert_eq!(v.len(), 512 * 512);
            eprintln!("U16 buffer: len={} capacity={}", v.len(), v.capacity());
            assert!(v.capacity() < 2 * v.len());
        }
        _ => panic!("U16 was expected"),
    }
}

#[test]
fn header_is_read_once_and_readahead_is_separate_from_materialization() {
    let r = DicomReader::default();
    for side in [64u16, 512, 2048] {
        let bytes = file(side);
        let (_, st) = r
            .read_metadata_from(Cursor::new(bytes.clone()), bytes.len() as u64)
            .unwrap();
        eprintln!(
            "{side}x{side}: file={} meta={} scan={} parse={} requested={} read_calls={} \
             high_water={} readahead_over={}",
            st.file_size,
            st.metadata_region,
            st.scan_bytes,
            st.parse_bytes,
            st.requested_bytes,
            st.source_reads,
            st.high_water,
            st.read_ahead_past_metadata
        );
        // The header is read once: the backend uses the pre-scan buffer and does not go back to the
        // source.
        assert_eq!(st.parse_bytes, 0, "{side}: header read a second time");
        assert_eq!(st.source_reads, 1, "{side}: a single buffer fill is enough");
        // Bytes returned <= requested; if the file is small, returned can be less than requested.
        assert!(st.scan_bytes <= st.requested_bytes);
        // Read-ahead is only one buffer share; the payload (materialized up to 8 MiB) is NEVER
        // read.
        assert!(st.high_water <= 8192.min(st.file_size));
        assert_eq!(
            st.read_ahead_past_metadata,
            st.high_water - st.metadata_region
        );
    }
}
