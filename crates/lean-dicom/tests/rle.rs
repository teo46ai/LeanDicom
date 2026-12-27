//! RLE Lossless acceptance rules, at full reader level (Part 10 → metadata → pixels). Streams are
//! built by hand; expected values are written independently of the decoder.
mod support;

use lean_dicom::*;
use std::cell::Cell;
use std::io::Cursor;
use support::*;

const RLE: &str = "1.2.840.10008.1.2.5";
const END: [u8; 8] = [0xFE, 0xFF, 0xDD, 0xE0, 0, 0, 0, 0];

fn item(body: &[u8]) -> Vec<u8> {
    let mut v = vec![0xFE, 0xFF, 0x00, 0xE0];
    v.extend_from_slice(&(body.len() as u32).to_le_bytes());
    v.extend_from_slice(body);
    v
}

/// 64-byte header + segments (as given).
fn fragment(segments: &[&[u8]]) -> Vec<u8> {
    let mut words = [0u32; 16];
    words[0] = segments.len() as u32;
    let mut at = 64u32;
    for (i, s) in segments.iter().enumerate() {
        words[i + 1] = at;
        at += s.len() as u32;
    }
    let mut v: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    segments.iter().for_each(|s| v.extend_from_slice(s));
    v
}

fn synth(rows: u16, columns: u16, allocated: u16, stored: u16, signed: u16) -> Synth {
    let mut s = Synth::ct();
    s.transfer_syntax(RLE)
        .shape(rows, columns, allocated, stored, signed)
        .remove(0x0028, 0x0030)
        .no_pixel();
    s
}

/// Writes the Pixel Data value (from BOT to the end of the delimiter) with the given bytes.
fn file_with(s: &Synth, value: &[u8]) -> Vec<u8> {
    let mut v = s.build();
    v.extend_from_slice(&[
        0xE0, 0x7F, 0x10, 0x00, b'O', b'B', 0, 0, 0xFF, 0xFF, 0xFF, 0xFF,
    ]);
    v.extend_from_slice(value);
    v
}

fn value(bot: &[u8], fragments: &[&[u8]]) -> Vec<u8> {
    let mut v = item(bot);
    fragments.iter().for_each(|f| v.extend(item(f)));
    v.extend_from_slice(&END);
    v
}

fn file(rows: u16, columns: u16, allocated: u16, segments: &[&[u8]]) -> Vec<u8> {
    let s = synth(rows, columns, allocated, allocated, 0);
    file_with(&s, &value(&[], &[&fragment(segments)]))
}

fn run(bytes: &[u8], cancelled: &dyn Fn() -> bool) -> Result<(DecodedFrame, u64)> {
    let reader = DicomReader::default();
    let len = bytes.len() as u64;
    let (meta, _) = reader.read_metadata_from(Cursor::new(bytes), len)?;
    reader.decode_frame_cancellable(Cursor::new(bytes), len, &meta, cancelled)
}

fn pixels(bytes: &[u8]) -> Result<PixelBuffer> {
    run(bytes, &|| false).map(|(f, _)| f.pixels)
}

fn defect(bytes: &[u8]) -> RleDefect {
    match pixels(bytes) {
        Err(DicomError::InvalidRle(d)) => d,
        other => panic!("RLE refusal was expected: {:?}", other.map(|p| p.len())),
    }
}

#[test]
fn eight_and_sixteen_bit_signed_and_unsigned() {
    // Row 1: three literals; row 2: repeat. Command sequence 6 bytes: no padding.
    let seg: &[u8] = &[2, 1, 2, 0xFF, 254, 0x80];
    assert_eq!(
        pixels(&file(2, 3, 8, &[seg])).unwrap(),
        PixelBuffer::U8(vec![1, 2, 255, 128, 128, 128])
    );
    let s = synth(2, 3, 8, 8, 1);
    let bytes = file_with(&s, &value(&[0, 0, 0, 0], &[&fragment(&[seg])]));
    assert_eq!(
        pixels(&bytes).unwrap(),
        PixelBuffer::I8(vec![1, 2, -1, -128, -128, -128])
    );
    // Segment 0 high byte. 12-bit signed: 0xF800 -> -2048, 0x07FF -> 2047.
    let (hi, lo): (&[u8], &[u8]) = (&[1, 0xF8, 0x07], &[1, 0x00, 0xFF]);
    let pad = |s: &[u8]| {
        let mut v = s.to_vec();
        v.resize(s.len() + s.len() % 2, 0);
        v
    };
    for (signed, expected) in [
        (1, PixelBuffer::I16(vec![-2048, 2047])),
        (0, PixelBuffer::U16(vec![2048, 2047])),
    ] {
        let s = synth(1, 2, 16, 12, signed);
        let f = fragment(&[&pad(hi), &pad(lo)]);
        assert_eq!(
            pixels(&file_with(&s, &value(&[], &[&f]))).unwrap(),
            expected
        );
    }
}

#[test]
fn literal_and_repeat_boundaries_and_noop() {
    for width in [127usize, 128, 129, 511, 512, 513] {
        let mut seg = Vec::new();
        let mut left = width;
        while left > 0 {
            let n = left.min(128);
            seg.push(128); // -128: empty command
            if n == 1 {
                seg.extend([0, 7]);
            } else {
                seg.extend([(257 - n) as u8, 7]);
            }
            left -= n;
        }
        if seg.len() % 2 == 1 {
            seg.push(0);
        }
        let got = pixels(&file(1, width as u16, 8, &[&seg])).unwrap();
        assert_eq!(got, PixelBuffer::U8(vec![7; width]), "{width}");
    }
}

#[test]
fn large_segment_crosses_read_chunks() {
    // Literal stream larger than the 64 KiB read chunk (shifted with no-ops).
    let (rows, columns) = (600usize, 129usize);
    let raw: Vec<u8> = (0..rows * columns)
        .map(|i| (i * 31 + i / 7) as u8)
        .collect();
    let mut seg = Vec::new();
    for row in raw.chunks(columns) {
        for chunk in row.chunks(128) {
            seg.push(chunk.len() as u8 - 1);
            seg.extend_from_slice(chunk);
        }
        seg.push(128);
    }
    seg.pop(); // after the last row, an empty command is extra data
    if seg.len() % 2 == 1 {
        seg.push(0);
    }
    assert!(seg.len() > 64 * 1024);
    let got = pixels(&file(rows as u16, columns as u16, 8, &[&seg])).unwrap();
    assert_eq!(got, PixelBuffer::U8(raw));
}

/// GDCM does not pad the segments of a 16-bit frame to an even length (14C.1).
#[test]
fn an_unpadded_odd_segment_is_read_when_it_is_used_up() {
    let (high, low): (&[u8], &[u8]) = (&[1, 0x12, 0x34], &[1, 0x56, 0x78]);
    let want = PixelBuffer::U16(vec![0x1256, 0x3478]);
    assert_eq!(pixels(&file(1, 2, 16, &[high, low])).unwrap(), want);
    // The same with the padding.
    let (high0, low0): (&[u8], &[u8]) = (&[1, 0x12, 0x34, 0], &[1, 0x56, 0x78, 0]);
    assert_eq!(pixels(&file(1, 2, 16, &[high0, low0])).unwrap(), want);
    // An odd first segment and an even second one: the `00` at the end belongs to the fragment.
    let even: &[u8] = &[255, 0x56];
    let padded: &[u8] = &[255, 0x56, 0];
    assert_eq!(
        pixels(&file(1, 2, 16, &[high, padded])).unwrap(),
        PixelBuffer::U16(vec![0x1256, 0x3456])
    );
    // Not in another place, not another value.
    assert_eq!(
        defect(&file(1, 2, 16, &[padded, high])),
        RleDefect::TrailingData
    );
    assert_eq!(
        defect(&file(1, 2, 16, &[high, &[255, 0x56, 1]])),
        RleDefect::TrailingData
    );
    assert_eq!(
        defect(&file(1, 2, 16, &[high, even])),
        RleDefect::FragmentLength
    );
    // The fragment as a whole keeps its even length.
    assert_eq!(
        defect(&file(1, 2, 16, &[high, low0])),
        RleDefect::FragmentLength
    );
    // A byte short of the frame is still refused.
    let short: &[u8] = &[0, 0x12, 128];
    assert_eq!(
        defect(&file(1, 2, 16, &[short, low])),
        RleDefect::OutputShort
    );
}

#[test]
fn strict_stream_rules() {
    use RleDefect::*;
    let one = |seg: &[u8]| defect(&file(2, 2, 8, &[seg]));
    let ok: &[u8] = &[255, 5, 255, 6];
    assert_eq!(
        pixels(&file(2, 2, 8, &[ok])).unwrap(),
        PixelBuffer::U8(vec![5, 5, 6, 6])
    );
    // At 8 bits, if one segment has a single length, the fragment is single too.
    assert_eq!(one(&[255, 5, 255]), FragmentLength);
    // An odd segment must be used up: here a byte is left that is no padding of an odd stream.
    let odd: &[u8] = &[255, 5, 0];
    assert_eq!(defect(&file(1, 2, 16, &[odd, odd])), TrailingData);
    // A no-op after the frame is filled is NOT padding.
    assert_eq!(one(&[255, 5, 255, 6, 128, 128]), TrailingData);
    assert_eq!(one(&[253, 5]), RowCrossing);
    assert_eq!(one(&[2, 1, 2, 3]), RowCrossing);
    assert_eq!(one(&[255, 5, 254, 6]), OutputExcess);
    assert_eq!(one(&[255, 5]), OutputShort);
    assert_eq!(one(&[1, 1, 2, 1]), LiteralTruncated);
    assert_eq!(one(&[255, 5, 128, 255]), RepeatTruncated);
    // Extra even-length data after an even number of consumptions; non-zero padding in the
    // single-consumption case.
    assert_eq!(one(&[255, 5, 255, 6, 0, 0]), TrailingData);
    assert_eq!(one(&[255, 5, 1, 6, 7, 1]), TrailingData);
    assert_eq!(one(&[255, 5, 1, 6, 7, 0, 0, 0]), TrailingData);
    // Odd number of consumptions: exactly one 00 padding is valid.
    assert_eq!(
        pixels(&file(2, 2, 8, &[&[255, 5, 1, 6, 7, 0]])).unwrap(),
        PixelBuffer::U8(vec![5, 5, 6, 7])
    );
}

#[test]
fn header_rules() {
    use RleDefect::*;
    let seg: &[u8] = &[255, 5];
    let s = synth(1, 2, 8, 8, 0);
    let good = fragment(&[seg]);
    let with = |index: usize, word: u32| {
        let mut f = good.clone();
        f[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
        defect(&file_with(&s, &value(&[], &[&f])))
    };
    assert_eq!(with(0, 0), SegmentCount);
    assert_eq!(with(0, 2), SegmentCount);
    assert_eq!(with(0, u32::MAX), SegmentCount);
    assert_eq!(with(1, 63), SegmentOffset);
    assert_eq!(with(1, 66), SegmentOffset);
    assert_eq!(with(2, 66), Header);
    assert_eq!(with(15, 1), Header);
    let short = vec![0u8; 62];
    assert_eq!(defect(&file_with(&s, &value(&[], &[&short]))), Header);
    // 16-bit needs two segments; offsets must be increasing.
    let s16 = synth(1, 2, 16, 16, 0);
    let two = fragment(&[seg, seg]);
    for bad in [64u32, 63, 68, u32::MAX] {
        let mut f = two.clone();
        f[8..12].copy_from_slice(&bad.to_le_bytes());
        assert_eq!(defect(&file_with(&s16, &value(&[], &[&f]))), SegmentOffset);
    }
    assert_eq!(
        defect(&file_with(&s16, &value(&[], &[&good]))),
        SegmentCount
    );
}

#[test]
fn encapsulation_rules() {
    use RleDefect::*;
    let s = synth(1, 2, 8, 8, 0);
    let f = fragment(&[&[255, 5]]);
    let d = |v: &[u8]| defect(&file_with(&s, v));

    assert_eq!(d(&value(&[0, 0], &[&f])), OffsetTable);
    assert_eq!(d(&value(&[1, 0, 0, 0], &[&f])), OffsetTable);
    assert_eq!(d(&value(&[0; 8], &[&f])), OffsetTable);
    assert_eq!(d(&value(&[], &[])), FragmentCount);
    assert_eq!(d(&value(&[], &[&f, &f])), FragmentCount);
    let mut odd = f.clone();
    odd.push(0);
    assert_eq!(d(&value(&[], &[&odd])), FragmentLength);
    let mut broken = value(&[], &[&f]);
    let n = broken.len();
    broken[n - 6] = 0x0D; // delimiter tag
    assert_eq!(d(&broken), ItemStructure);

    // Declared length is larger than the file: no allocation.
    let mut liar = item(&[]);
    liar.extend_from_slice(&[0xFE, 0xFF, 0x00, 0xE0, 0xF0, 0xFF, 0xFF, 0xFF]);
    assert_eq!(d(&liar), Truncated);

    // Present in the file, but an excessively large fragment for the dimensions.
    let big = vec![0u8; 4096];
    assert!(matches!(
        pixels(&file_with(&s, &value(&[], &[&big]))),
        Err(DicomError::ResourceLimitExceeded {
            limit: LimitKind::CompressedPixelBytes,
            ..
        })
    ));

    // A legitimate element after the delimiter (Data Set Trailing Padding) does not mix into the
    // pixels.
    let mut tail = value(&[], &[&f]);
    tail.extend_from_slice(&[0xFC, 0xFF, 0xFC, 0xFF, b'O', b'B', 0, 0, 2, 0, 0, 0, 9, 9]);
    assert_eq!(
        pixels(&file_with(&s, &tail)).unwrap(),
        PixelBuffer::U8(vec![5, 5])
    );
}

#[test]
fn every_cut_point_is_an_error_without_panic() {
    let bytes = file(2, 2, 16, &[&[255, 0, 255, 0], &[1, 1, 2, 255, 9, 0]]);
    assert!(pixels(&bytes).is_ok());
    for cut in 0..bytes.len() {
        assert!(pixels(&bytes[..cut]).is_err(), "{cut}");
    }
}

#[test]
fn pixel_element_and_offset_table_combinations() {
    let f = fragment(&[&[255, 5]]);
    // OW encapsulation is not accepted.
    let s = synth(1, 2, 8, 8, 0);
    let mut bytes = file_with(&s, &value(&[], &[&f]));
    let at = bytes.len() - value(&[], &[&f]).len() - 12;
    bytes[at + 5] = b'W';
    assert_eq!(defect(&bytes), RleDefect::ElementHeader);
    // Defined length in RLE syntax.
    let mut s = synth(1, 2, 8, 8, 0);
    s.pixel_ob(vec![1, 2]);
    assert_eq!(defect(&s.build()), RleDefect::NotEncapsulated);
    assert!(
        !read(&s.build())
            .unwrap()
            .capabilities(&ReadLimits::default())
            .pixel_displayable
    );
    // Extended Offset Table: the two together are "not supported", one alone is "corrupt".
    let s = synth(1, 2, 8, 8, 0);
    let element = |tag: u8, body: u64| {
        let mut v = vec![0xE0, 0x7F, tag, 0x00, b'O', b'V', 0, 0, 8, 0, 0, 0];
        v.extend_from_slice(&body.to_le_bytes());
        v
    };
    let build = |tables: &[Vec<u8>]| {
        let mut bytes = s.build();
        tables.iter().for_each(|t| bytes.extend_from_slice(t));
        bytes.extend_from_slice(&[0xE0, 0x7F, 0x10, 0, b'O', b'B', 0, 0, 255, 255, 255, 255]);
        bytes.extend(value(&[], &[&f]));
        bytes
    };
    let both = build(&[element(1, 0), element(2, f.len() as u64)]);
    assert_eq!(
        pixels(&both).unwrap_err(),
        DicomError::UnsupportedPixelFormat(PixelFormatIssue::ExtendedOffsetTable)
    );
    assert!(
        !read(&both)
            .unwrap()
            .capabilities(&ReadLimits::default())
            .pixel_displayable
    );
    for one in [element(1, 0), element(2, f.len() as u64)] {
        assert_eq!(defect(&build(&[one])), RleDefect::OffsetTableConflict);
    }
}

#[test]
fn valid_but_out_of_scope_formats_stay_unsupported() {
    let f = fragment(&[&[255, 5]]);
    let mut s = synth(1, 2, 8, 8, 0);
    s.is(0x0028, 0x0008, "2");
    let bytes = file_with(&s, &value(&[], &[&f]));
    assert_eq!(
        pixels(&bytes).unwrap_err(),
        DicomError::UnsupportedMultiframe { frames: 2 }
    );
    let mut s = synth(1, 2, 8, 8, 0);
    s.us(0x0028, 0x0002, 3)
        .us(0x0028, 0x0006, 0)
        .cs(0x0028, 0x0004, "RGB");
    let bytes = file_with(&s, &value(&[], &[&f]));
    // Color RLE is in scope for ultrasound and secondary capture, not for CT.
    assert_eq!(
        pixels(&bytes),
        Err(DicomError::UnsupportedColorProfile("sop-sinifi-renk"))
    );
}

#[test]
fn metadata_and_capability_do_not_touch_pixel_data() {
    // Metadata is read even if the pixel payload is corrupt; "supported" does not mean decoded.
    let s = synth(2, 2, 8, 8, 0);
    let bytes = file_with(&s, &[1, 2, 3]);
    let (meta, stats) = DicomReader::default()
        .read_metadata_from(Cursor::new(&bytes), bytes.len() as u64)
        .unwrap();
    assert!(meta.capabilities(&ReadLimits::default()).pixel_displayable);
    assert_eq!(stats.metadata_region, s.build().len() as u64);
    assert!(pixels(&bytes).is_err());
}

#[test]
fn cancellation_inside_a_noop_stream_and_parsed_byte_count() {
    let bytes = file(1, 2, 8, &[&[255, 5]]);
    let (_, parsed) = run(&bytes, &|| false).unwrap();
    // Header 12 + BOT 8 + Item 8 + fragment 66 + delimiter 8.
    assert_eq!(parsed, 102);

    // A flood of no-ops that stays within the fragment budget (2 × frame + 80).
    let mut seg = vec![128u8; 6000];
    for _ in 0..32 {
        seg.extend([129, 5]);
    }
    let bytes = file(1, 4096, 8, &[&seg]);
    let calls = Cell::new(0);
    let r = run(&bytes, &|| {
        calls.set(calls.get() + 1);
        calls.get() == 3
    });
    assert_eq!(r.unwrap_err(), DicomError::Cancelled);
    assert_eq!(calls.get(), 3);
    assert!(run(&bytes, &|| false).is_ok());
}

#[test]
fn errors_carry_no_bytes_or_identity() {
    let e = pixels(&file(2, 2, 8, &[&[253, 5]])).unwrap_err();
    assert_eq!(e.to_string(), "invalid RLE data (RowCrossing)");
}
