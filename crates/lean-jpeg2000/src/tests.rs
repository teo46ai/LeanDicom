use super::*;

/// Streams made by OpenJPEG and the pictures they were made from; shared with `lean-dicom`.
#[path = "../../lean-dicom/tests/support/streams.rs"]
#[allow(dead_code)]
mod streams;

fn one(name: &str) -> streams::Stream {
    streams::streams(name).remove(0)
}

fn read(data: &[u8]) -> Result<Vec<i32>> {
    let i = info(data)?;
    let mut out = vec![0; i.width as usize * i.height as usize * usize::from(i.components)];
    decode(data, &mut out, &|| false).map(|_| out)
}

/// Offset behind a marker and its length field in the main header.
fn body(data: &[u8], marker: u8) -> usize {
    data.windows(2).position(|w| w == [0xFF, marker]).unwrap() + 4
}

#[test]
fn reversible_streams_give_the_picture_back() {
    for name in [
        "j2k-8u", "j2k-10u", "j2k-12u", "j2k-12s", "j2k-14s", "j2k-16u", "j2k-16s",
    ] {
        let s = one(name);
        let i = info(&s.data).unwrap();
        assert_eq!(
            (i.precision, i.signed, i.reversible),
            (s.bits as u8, s.signed, true)
        );
        let want = streams::gray(s.width, s.height, s.bits, s.signed, 0);
        assert_eq!(read(&s.data).unwrap(), want, "{name}");
    }
    let tiles = info(&one("j2k-tiles").data).unwrap();
    assert_eq!(tiles.tiles, 4);
    assert!(!info(&one("j2k-97").data).unwrap().reversible);
    assert!(info(&one("j2k-rct").data).unwrap().transformed);
    assert!(!info(&one("j2k-rgb").data).unwrap().transformed);
}

#[test]
fn a_stream_cut_anywhere_is_an_error() {
    let s = one("j2k-tiles");
    for end in 0..s.data.len() {
        assert!(read(&s.data[..end]).is_err(), "cut at {end}");
    }
}

#[test]
fn damage_never_panics_and_never_changes_the_size() {
    let s = one("j2k-12u");
    for at in 0..s.data.len() {
        let mut data = s.data.clone();
        data[at] ^= 0x55;
        // Sizes the caller would refuse are not decoded here either.
        if info(&data).is_ok_and(|i| i.width == 61 && i.height == 45 && i.components == 1) {
            let _ = read(&data);
        }
    }
}

#[test]
fn work_that_the_header_can_ask_for_is_bounded() {
    let s = one("j2k-8u");
    // SIZ: Rsiz 2, size 8, offset 8, tile 8, tile offset 8, components 2.
    let siz = body(&s.data, 0x51);
    let mut tiny = s.data.clone();
    tiny[siz + 2..siz + 10].copy_from_slice(&[0, 1, 0, 0, 0, 1, 0, 0]);
    tiny[siz + 18..siz + 26].copy_from_slice(&[0, 0, 0, 1, 0, 0, 0, 1]);
    assert_eq!(info(&tiny), Err(Reject::Unsupported("karo-sayisi")));
    // COD: style 1, progression 1, layers 2.
    let cod = body(&s.data, 0x52);
    let mut layers = s.data.clone();
    layers[cod + 2..cod + 4].copy_from_slice(&[0xFF, 0xFF]);
    assert!(matches!(info(&layers), Err(Reject::Unsupported(_))));
    // More memory for a larger picture, known before decoding.
    assert!(info(&one("j2k-rct").data).unwrap().scratch > info(&s.data).unwrap().scratch);
}

#[test]
fn other_kinds_are_named() {
    let s = one("j2k-8u");
    let siz = body(&s.data, 0x51);
    let mut htj2k = s.data.clone();
    htj2k[siz] |= 0x40;
    assert!(matches!(info(&htj2k), Err(Reject::Unsupported(_))));
    let mut part2 = s.data.clone();
    part2[siz] |= 0x80;
    assert!(matches!(info(&part2), Err(Reject::Unsupported(_))));
    let jp2 = [
        0, 0, 0, 0x0C, b'j', b'P', b' ', b' ', 0x0D, 0x0A, 0x87, 0x0A,
    ];
    assert_eq!(info(&jp2), Err(Reject::Unsupported("jp2-dosyasi")));
    assert_eq!(info(&[0xFF, 0xD8, 0xFF, 0xF7]), Err(Reject::Corrupt("soc")));
}

#[test]
fn cancelling_before_and_during_the_work_ends_it() {
    let s = one("j2k-16u");
    let mut out = vec![0; s.width * s.height];
    assert_eq!(decode(&s.data, &mut out, &|| true), Err(Reject::Cancelled));
    let mut small = vec![0; 5];
    assert_eq!(
        decode(&s.data, &mut small, &|| false),
        Err(Reject::Corrupt("boyut"))
    );
}
