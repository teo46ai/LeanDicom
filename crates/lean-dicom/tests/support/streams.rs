//! JPEG-LS and JPEG 2000 streams made by CharLS and OpenJPEG (`tools/14b/vectors.py`), and the
//! pictures they were made from, computed again here by the same integer formula. Tests compare
//! with these pictures, never with the output of a decoder.

/// The text `tools/14b/vectors.py` writes.
const TEXT: &str = include_str!("streams.txt");

pub struct Stream {
    pub name: &'static str,
    pub width: usize,
    pub height: usize,
    pub components: usize,
    pub bits: u32,
    pub signed: bool,
    pub frame: usize,
    /// Largest difference from the picture; 0 is lossless.
    pub most: i32,
    pub data: Vec<u8>,
}

/// All streams with this name, in the order of their frames.
pub fn streams(name: &str) -> Vec<Stream> {
    let found: Vec<_> = TEXT
        .lines()
        .filter_map(|line| {
            let mut words = line.split(' ');
            let own = words.next()?;
            if own != name {
                return None;
            }
            let mut n = || words.next().unwrap().parse::<usize>().unwrap();
            let [width, height, components, bits, signed, frame, most] =
                std::array::from_fn(|_| n());
            let hex = words.next().unwrap().as_bytes();
            let digit = |c: u8| (c as char).to_digit(16).unwrap() as u8;
            Some(Stream {
                name: own,
                width,
                height,
                components,
                bits: bits as u32,
                signed: signed == 1,
                frame,
                most: most as i32,
                data: hex
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| digit(c[0]) << 4 | digit(c[1]))
                    .collect(),
            })
        })
        .collect();
    assert!(!found.is_empty(), "no stream {name}");
    found
}

/// The gray picture: ramps with fine steps, both ends of the range in two corners, a broken line of
/// the largest value and a bar that moves with the frame.
pub fn gray(w: usize, h: usize, bits: u32, signed: bool, f: usize) -> Vec<i32> {
    let full = 1usize << bits;
    let half = full / 2;
    let mut v = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let bar = f * 3 % w;
            let p = if (bar..bar + 2).contains(&x) {
                half
            } else if y == h / 2 && (x / 2).is_multiple_of(2) {
                full - 1
            } else if x >= w - 6 && y >= h - 5 {
                0
            } else if x < 6 && y < 5 {
                full - 1
            } else {
                let fine = (x / 5 * (y / 7) * 3 + f * 5) % 17;
                (x * full / w / 2 + y * full / h / 4 + fine + full / 8) % full
            };
            v.push(p as i32 - if signed { half as i32 } else { 0 });
        }
    }
    v
}

/// The color picture: the gray one, its mirror image and its inverse upside down.
pub fn color(w: usize, h: usize, f: usize) -> Vec<u8> {
    let g = gray(w, h, 8, false, f);
    (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            [
                g[y * w + x],
                g[y * w + w - 1 - x],
                255 - g[(h - 1 - y) * w + x],
            ]
        })
        .map(|v| v as u8)
        .collect()
}

pub const JLS: &str = "1.2.840.10008.1.2.4.80";
pub const JLS_NEAR: &str = "1.2.840.10008.1.2.4.81";
pub const J2K_LOSSLESS: &str = "1.2.840.10008.1.2.4.90";
pub const J2K: &str = "1.2.840.10008.1.2.4.91";
