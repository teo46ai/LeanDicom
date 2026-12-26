use super::*;

/// The worked example of T.87 Annex H.3: 4 × 4 samples of 8 bits, lossless.
const EXAMPLE: [u8; 62] = [
    0xFF, 0xD8, 0xFF, 0xF7, 0, 0x0B, 8, 0, 4, 0, 4, 1, 1, 0x11, 0, 0xFF, 0xDA, 0, 8, 1, 1, 0, 0, 0,
    0, 0xC0, 0, 0, 0x6C, 0x80, 0x20, 0x8E, 1, 0xC0, 0, 0, 0x57, 0x40, 0, 0, 0x6E, 0xE6, 0, 0, 1,
    0xBC, 0x18, 0, 0, 5, 0xD8, 0, 0, 0x91, 0x60, 0xFF, 0xD9, 0, 0, 0, 0, 0,
];
const PIXELS: [u16; 16] = [
    0, 0, 90, 74, 68, 50, 43, 205, 64, 145, 145, 145, 100, 145, 145, 145,
];

fn stream() -> Vec<u8> {
    EXAMPLE[..57].to_vec()
}

fn run(data: &[u8]) -> Result<Vec<u16>> {
    let mut out = vec![0; 16];
    decode(data, &mut out, &|| false).map(|_| out)
}

#[test]
fn the_example_of_the_recommendation_decodes_to_its_samples() {
    assert_eq!(run(&stream()).unwrap(), PIXELS);
    let i = info(&stream()).unwrap();
    assert_eq!((i.width, i.height, i.precision, i.near), (4, 4, 8, 0));
}

#[test]
fn every_truncation_and_every_extra_byte_is_an_error() {
    let s = stream();
    for n in 0..s.len() {
        assert!(run(&s[..n]).is_err(), "{n}");
    }
    let mut long = s.clone();
    long.push(0);
    assert_eq!(run(&long), Err(Reject::Corrupt("eoi-sonrasi")));
    let mut inside = s;
    inside.splice(55..55, [0, 0]);
    assert_eq!(run(&inside), Err(Reject::Corrupt("artik-veri")));
}

#[test]
fn damaged_bytes_end_in_an_error_or_in_samples_within_range() {
    let s = stream();
    for at in 0..s.len() {
        for v in 0..=255 {
            let mut d = s.clone();
            d[at] = v;
            let Ok(i) = info(&d) else { continue };
            let n = u64::from(i.width) * u64::from(i.height) * u64::from(i.components);
            if n > 1 << 16 {
                continue;
            }
            let mut out = vec![0; n as usize];
            if decode(&d, &mut out, &|| false).is_ok() {
                let top = (1u32 << i.precision) - 1;
                assert!(out.iter().all(|v| u32::from(*v) <= top));
            }
        }
    }
}

#[test]
fn what_is_not_supported_is_named() {
    let with = |at: usize, v: u8| {
        let mut d = stream();
        d[at] = v;
        info(&d)
    };
    let no = |r| Err(Reject::Unsupported(r));
    assert_eq!(with(13, 0x21), no("alt-ornekleme"));
    assert_eq!(with(24, 1), no("nokta-donusumu"));
    assert_eq!(with(21, 1), no("esleme-tablosu"));
    assert_eq!(with(3, 0xC3), no("jpeg-ls-degil"));
    let insert = |segment: &[u8]| {
        let mut d = stream();
        d.splice(2..2, segment.iter().copied());
        info(&d)
    };
    assert_eq!(insert(&[0xFF, 0xDD, 0, 4, 0, 1]), no("yeniden-baslatma"));
    assert_eq!(
        insert(&[0xFF, 0xE8, 0, 7, b'm', b'r', b'f', b'x', 1]),
        no("renk-donusumu")
    );
    assert_eq!(insert(&[0xFF, 0xF8, 0, 3, 4]), no("buyuk-boyut"));
}

#[test]
fn cancellation_ends_the_decoding() {
    let mut out = vec![0; 16];
    let e = decode(&stream(), &mut out, &|| true);
    assert_eq!(e, Err(Reject::Cancelled));
}
