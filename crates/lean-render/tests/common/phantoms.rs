#![allow(dead_code)]
//! Deterministic 512×512 TECHNICAL test phantoms (NO imitation of clinical anatomy) and a minimal
//! PNG writer/reader (uncompressed deflate, lossless; not a product dependency, only a test/example
//! tool).

use super::Spec;

pub const N: usize = 512;

pub struct Phantom {
    pub name: &'static str,
    pub spec: Spec,
    pub values: Vec<i32>,
}

impl Phantom {
    pub fn dicom(&self) -> Vec<u8> {
        self.spec.build(&self.values)
    }
}

fn grid(f: impl Fn(usize, usize) -> i32) -> Vec<i32> {
    let mut v = Vec::with_capacity(N * N);
    for y in 0..N {
        for x in 0..N {
            v.push(f(x, y));
        }
    }
    v
}

fn ct_spec(signed: bool) -> Spec {
    let mut s = Spec::new(N as u16, N as u16, 16, 16, signed);
    s.slope = Some(1.0);
    s.intercept = Some(-1024.0);
    s
}

/// A: 11 vertical bands, HU = -1000,-800,-100,0,40,80,150,300,700,1000,1500 (stored = HU + 1024).
pub fn ct_calibration() -> Phantom {
    const HU: [i32; 11] = [-1000, -800, -100, 0, 40, 80, 150, 300, 700, 1000, 1500];
    let band = N / HU.len() + 1;
    Phantom {
        name: "ct_calibration",
        spec: ct_spec(false),
        values: grid(|x, _| HU[(x / band).min(10)] + 1024),
    }
}

/// B: soft gray gradient (horizontal + slight vertical), 16 bit unsigned, calibration identity.
pub fn smooth_gradient() -> Phantom {
    let mut s = Spec::new(N as u16, N as u16, 16, 16, false);
    s.slope = Some(1.0);
    s.intercept = Some(0.0);
    Phantom {
        name: "smooth_gradient",
        spec: s,
        values: grid(|x, y| (x * 64 + y / 8) as i32),
    }
}

/// 15: the two sides of SIGMOID. 12 bit, 0..4095 horizontal ramp (below the center 2048, the
/// center, and above).
pub fn sigmoid_span() -> Phantom {
    let mut s = Spec::new(N as u16, N as u16, 16, 12, false);
    s.slope = Some(1.0);
    s.intercept = Some(0.0);
    Phantom {
        name: "sigmoid_span",
        spec: s,
        values: grid(|x, _| (x * 4095 / (N - 1)) as i32),
    }
}

/// C: full-range ramp 0..=65535.
pub fn full_range_ramp() -> Phantom {
    let mut s = Spec::new(N as u16, N as u16, 16, 16, false);
    s.slope = Some(1.0);
    s.intercept = Some(0.0);
    Phantom {
        name: "full_range_ramp",
        spec: s,
        values: grid(|x, y| (((y * N + x) as u64 * 65535) / (N * N - 1) as u64) as i32),
    }
}

/// D: signed pixels: -2000..2000 horizontal ramp, with -32768/32767 extreme value stripes in the
/// lower half.
pub fn signed_pixels() -> Phantom {
    let mut s = Spec::new(N as u16, N as u16, 16, 16, true);
    s.slope = Some(1.0);
    s.intercept = Some(0.0);
    Phantom {
        name: "signed_pixels",
        spec: s,
        values: grid(|x, y| match y {
            0..=383 => -2000 + (x as i32 * 4000) / (N as i32 - 1),
            384..=447 => {
                if x < 256 {
                    -32768
                } else {
                    32767
                }
            }
            _ => 0,
        }),
    }
}

/// E: fractional rescale (12 bit, slope 0.25, intercept -100.5): modality values are fractional.
pub fn fractional_rescale() -> Phantom {
    let mut s = Spec::new(N as u16, N as u16, 16, 12, false);
    s.slope = Some(0.25);
    s.intercept = Some(-100.5);
    Phantom {
        name: "fractional_rescale",
        spec: s,
        values: grid(|x, y| ((x * 8 + y / 64) % 4096) as i32),
    }
}

/// F: pixel padding. Background = padding value 0; disk 2000..3000 gradient; inside the disk stored
/// 1 (NOT padding, a real dark pixel).
pub fn padding() -> Phantom {
    let mut s = ct_spec(false);
    s.padding = Some((0, None));
    let (cx, cy, r) = (256i64, 256i64, 200i64);
    Phantom {
        name: "padding",
        spec: s,
        values: grid(|x, y| {
            let (dx, dy) = (x as i64 - cx, y as i64 - cy);
            if dx.abs() < 40 && dy.abs() < 40 {
                1
            } else if dx * dx + dy * dy <= r * r {
                2000 + (x as i32 - 56) * 1000 / 400
            } else {
                0
            }
        }),
    }
}

/// G: MONOCHROME1 (same geometric content, stored values with "dark = high" semantics).
pub fn monochrome1() -> Phantom {
    let mut p = geometric();
    p.name = "monochrome1";
    p.spec.mono1 = true;
    p
}

/// H: asymmetric geometric phantom.
pub fn geometric() -> Phantom {
    let mut s = Spec::new(N as u16, N as u16, 16, 12, false);
    s.slope = Some(1.0);
    s.intercept = Some(-1024.0);
    let mut v = vec![1024i32; N * N]; // HU 0 background
    let mut set = |x: usize, y: usize, val: i32| v[y * N + x] = val;
    // upper-left small square (HU 300)
    for y in 40..100 {
        for x in 40..100 {
            set(x, y, 1324);
        }
    }
    // upper-right circle (HU 700)
    for y in 0..N {
        for x in 0..N {
            let (dx, dy) = (x as i64 - 400, y as i64 - 90);
            if x > 256 && y < 256 && dx * dx + dy * dy <= 60 * 60 {
                set(x, y, 1724);
            }
        }
    }
    // lower-left triangle (HU -500): corners (60,460),(60,300),(220,460)
    for y in 300..461usize {
        for x in 60..221usize {
            if (x - 60) * 160 <= (y - 300) * 160 && (x - 60) + (460 - y) <= 160 {
                set(x, y, 524);
            }
        }
    }
    // lower-right rectangle (HU 1200)
    for y in 330..470 {
        for x in 340..470 {
            set(x, y, 2224);
        }
    }
    // central concentric rings (alternating HU -200 / 200)
    for y in 0..N {
        for x in 0..N {
            let (dx, dy) = (x as i64 - 256, y as i64 - 256);
            let d2 = dx * dx + dy * dy;
            for (k, r) in [60i64, 48, 36, 24, 12].iter().enumerate() {
                if d2 <= r * r {
                    set(x, y, if k % 2 == 0 { 824 } else { 1224 });
                }
            }
        }
    }
    // pairs of thin lines (1 px line + 2 px gap) lower middle, horizontal and vertical
    for i in 0..10 {
        for x in 236..300 {
            set(x, 480 + i * 3 % 30, 3024);
        }
    }
    for i in 0..10 {
        for y in 20..60 {
            set(180 + i * 3, y, 3024);
        }
    }
    Phantom {
        name: "geometric",
        spec: s,
        values: v,
    }
}

// ---------------------------------------------------------------------------------------- PNG
fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (n, t) in table.iter_mut().enumerate() {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *t = c;
    }
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c = table[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + u32::from(x)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut body = kind.to_vec();
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32(&body).to_be_bytes());
}

/// Gray-scale PNG. `samples`: row-major; for 16 bit, the samples are written BIG-endian in the PNG.
pub fn png_gray(width: usize, height: usize, depth: u8, samples: &[u16]) -> Vec<u8> {
    assert_eq!(samples.len(), width * height);
    let bps = usize::from(depth / 8);
    let mut raw = Vec::with_capacity(height * (1 + width * bps));
    for row in samples.chunks(width) {
        raw.push(0); // filtre: yok
        for &s in row {
            if depth == 8 {
                raw.push(s as u8);
            } else {
                raw.extend_from_slice(&s.to_be_bytes());
            }
        }
    }
    let mut z = vec![0x78, 0x01];
    let mut chunks = raw.chunks(65535).peekable();
    while let Some(c) = chunks.next() {
        z.push(u8::from(chunks.peek().is_none()));
        z.extend_from_slice(&(c.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(c.len() as u16)).to_le_bytes());
        z.extend_from_slice(c);
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(height as u32).to_be_bytes());
    ihdr.extend_from_slice(&[depth, 0, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Reads the PNG produced by this writer (only stored deflate blocks) and verifies the CRC/Adler.
/// Returns: (width, height, bit depth, samples).
pub fn read_png_gray(png: &[u8]) -> (usize, usize, u8, Vec<u16>) {
    assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let (mut p, mut w, mut h, mut depth, mut idat) = (8usize, 0usize, 0usize, 0u8, Vec::new());
    while p < png.len() {
        let len = u32::from_be_bytes(png[p..p + 4].try_into().unwrap()) as usize;
        let kind: [u8; 4] = png[p + 4..p + 8].try_into().unwrap();
        let data = &png[p + 8..p + 8 + len];
        let crc = u32::from_be_bytes(png[p + 8 + len..p + 12 + len].try_into().unwrap());
        assert_eq!(crc, crc32(&png[p + 4..p + 8 + len]), "CRC");
        match &kind {
            b"IHDR" => {
                w = u32::from_be_bytes(data[0..4].try_into().unwrap()) as usize;
                h = u32::from_be_bytes(data[4..8].try_into().unwrap()) as usize;
                depth = data[8];
                assert_eq!(data[9], 0, "grayscale");
            }
            b"IDAT" => idat.extend_from_slice(data),
            _ => {}
        }
        p += 12 + len;
    }
    let mut raw = Vec::new();
    let mut q = 2usize;
    loop {
        let fin = idat[q] & 1;
        let l = u16::from_le_bytes([idat[q + 1], idat[q + 2]]) as usize;
        raw.extend_from_slice(&idat[q + 5..q + 5 + l]);
        q += 5 + l;
        if fin == 1 {
            break;
        }
    }
    assert_eq!(
        u32::from_be_bytes(idat[q..q + 4].try_into().unwrap()),
        adler32(&raw),
        "Adler"
    );
    let bps = usize::from(depth / 8);
    let mut out = Vec::with_capacity(w * h);
    for row in raw.chunks(1 + w * bps) {
        assert_eq!(row[0], 0);
        for px in row[1..].chunks(bps) {
            out.push(if bps == 1 {
                u16::from(px[0])
            } else {
                u16::from_be_bytes([px[0], px[1]])
            });
        }
    }
    (w, h, depth, out)
}

pub fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}
