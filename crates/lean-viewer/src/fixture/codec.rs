//! Compressed color fixtures: one invented Doppler scene, stored Native, as RLE Lossless and as JPEG
//! Baseline. Every frame carries its own number in large digits, saturated bars, a gray ramp, a small
//! moving flow window and hard edges in both directions. The expected pixels of the JPEG series come
//! from the f64 reference of the encoder, never from the product decoder.

use super::{COLOR_CARD, color_ids, color_tags, rgb_of_ybr, ybr_of};
use crate::demo::DemoDir;
use crate::demo::support::Synth;
use crate::demo::support::jpeg_color::{Layout, encode, fine, reference};

const SC: &str = "1.2.840.10008.5.1.4.1.1.7";
const US_MF: &str = "1.2.840.10008.5.1.4.1.1.3.1";
const TC_MF: &str = "1.2.840.10008.5.1.4.1.1.7.4";

/// Clip size and frames; the single images have an odd size.
pub const CLIP: (usize, usize, u32) = (160, 120, 12);
pub const SINGLE: (usize, usize) = (61, 45);
/// Frame of the damaged clip that cannot be decoded.
pub const BROKEN: usize = 5;

/// Stack order in the catalog.
pub mod stack {
    pub const NATIVE: usize = 0;
    pub const RLE_RGB: usize = 1;
    pub const RLE_YBR: usize = 2;
    pub const J422: usize = 3;
    pub const J420: usize = 4;
    pub const J444: usize = 5;
    pub const SC_RLE: usize = 6;
    pub const SC_420: usize = 7;
    pub const SC_RGB: usize = 8;
    pub const DAMAGED: usize = 9;
    /// RGB in the data set, nothing in the stream that confirms it.
    pub const UNCLEAR: usize = 10;
    /// JPEG with an RGB tag on an ultrasound object (not allowed there).
    pub const US_RGB: usize = 11;
    pub const COUNT: usize = 12;
}

/// Rows of a 3 × 5 digit, most significant bit left.
const DIGITS: [[u8; 5]; 10] = [
    [7, 5, 5, 5, 7],
    [2, 6, 2, 2, 7],
    [7, 1, 7, 4, 7],
    [7, 1, 7, 1, 7],
    [5, 5, 7, 1, 1],
    [7, 4, 7, 1, 7],
    [7, 4, 7, 5, 7],
    [7, 1, 2, 2, 2],
    [7, 5, 7, 5, 7],
    [7, 5, 7, 1, 7],
];

/// The scene. `f` counts from 0; the digits show `f + 1`, like the viewer.
pub fn scene(f: u32, x: usize, y: usize, w: usize, h: usize) -> [u8; 3] {
    let cell = (h / 24).max(1);
    let (f, bar) = (f as usize, h / 10);
    if y < bar {
        return COLOR_CARD[x * 12 / w];
    }
    if y < 2 * bar {
        return [(x * 255 / (w - 1).max(1)) as u8; 3];
    }
    // Frame number, bottom left: three digits, each 4 × 7 cells with its margin.
    let top = h.saturating_sub(7 * cell);
    if y >= top && x < 13 * cell {
        let (cx, cy) = (x / cell, (y - top) / cell);
        let digit = (f + 1) / [100, 10, 1][(cx.saturating_sub(1) / 4).min(2)] % 10;
        let on = cx >= 1
            && (cx - 1) % 4 < 3
            && (1..6).contains(&cy)
            && DIGITS[digit][cy - 1] >> (2 - (cx - 1) % 4) & 1 == 1;
        return if on { [255; 3] } else { [0; 3] };
    }
    // Doppler trace with a moving sweep line, bottom right.
    if y >= h - h / 4 {
        let sweep = (f * w / 40 + w / 3) % w;
        if x.abs_diff(sweep) < cell {
            return [0, 255, 0];
        }
        let wave = h / 5 * (30 - (x * 60 / w + f).abs_diff(30).min(30)) / 30;
        return if h - y <= wave {
            [230, 230, 210]
        } else {
            [10, 10, 30]
        };
    }
    // Tissue with a small flow window: red towards, blue away; the border moves with the frame.
    let (l, r) = (w * 2 / 5, w * 3 / 5);
    let (t, b) = (h * 3 / 10, h * 6 / 10);
    if (l..r).contains(&x) && (t..b).contains(&y) {
        let split = l + (f * 3 + y / 3) % (r - l).max(1);
        let speed = (40 + (x + 2 * y + 5 * f) * 3 % 200) as u8;
        return if x < split {
            [255, speed, 0]
        } else {
            [0, speed / 2, 255]
        };
    }
    let g = ((x * 7 + y * 13 + (x / 6) * (y / 5) + f * 2) % 97 + 20) as u8;
    [g; 3]
}

pub fn pixels(f: u32, w: usize, h: usize) -> Vec<u8> {
    (0..h)
        .flat_map(|y| (0..w).flat_map(move |x| scene(f, x, y, w, h)))
        .collect()
}

fn to_ybr(px: &[u8]) -> Vec<u8> {
    px.as_chunks::<3>()
        .0
        .iter()
        .flat_map(|p| ybr_of(*p))
        .collect()
}

fn layout(series: usize) -> Layout {
    let mut l = match series {
        stack::J420 | stack::SC_420 => Layout::new(2, 2),
        stack::J444 | stack::SC_RGB | stack::UNCLEAR | stack::US_RGB => Layout::new(1, 1),
        _ => Layout::new(2, 1),
    };
    match series {
        stack::J422 => l.jfif = true,
        stack::J420 => l.restart = 5,
        stack::J444 => l.separate = true,
        stack::SC_RGB | stack::US_RGB => l.adobe = Some(0),
        _ => {}
    }
    l
}

/// Expected screen color of every pixel of a frame; the second value is the largest difference that
/// rounding can explain.
pub fn expected(series: usize, f: u32) -> (Vec<[f64; 3]>, f64) {
    let (w, h) = size(series);
    let px = pixels(f, w, h);
    let exact = |v: &[u8]| {
        v.as_chunks::<3>()
            .0
            .iter()
            .map(|p| p.map(f64::from))
            .collect()
    };
    match series {
        stack::NATIVE | stack::RLE_RGB | stack::SC_RLE => (exact(&px), 0.0),
        stack::RLE_YBR => {
            let back: Vec<u8> = to_ybr(&px)
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|p| rgb_of_ybr(*p))
                .collect();
            (exact(&back), 1.0)
        }
        stack::SC_RGB => (reference(&px, w, h, &fine(), &layout(series)), 0.51),
        // Half a step in each component, times 1 + 1.772, and half a step in the result.
        _ => {
            let ycc = reference(&to_ybr(&px), w, h, &fine(), &layout(series));
            let rgb = ycc.iter().map(|p| {
                let (cb, cr) = (p[1] - 128.0, p[2] - 128.0);
                [
                    p[0] + 1.402 * cr,
                    p[0] - 0.344136 * cb - 0.714136 * cr,
                    p[0] + 1.772 * cb,
                ]
                .map(|v| v.clamp(0.0, 255.0))
            });
            (rgb.collect(), 1.9)
        }
    }
}

pub fn size(series: usize) -> (usize, usize) {
    match series {
        stack::SC_RLE | stack::SC_420 | stack::SC_RGB | stack::UNCLEAR => SINGLE,
        _ => (CLIP.0, CLIP.1),
    }
}

fn clip_tags(s: &mut Synth, frames: u32, ms: &str) {
    s.is(0x0028, 0x0008, &frames.to_string())
        .raw(0x0028, 0x0009, "AT", vec![0x18, 0x00, 0x63, 0x10])
        .ds(0x0018, 0x1063, ms);
}

/// All twelve series of `stack`, one study.
pub fn codec() -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    for series in 0..stack::COUNT {
        let (w, h) = size(series);
        let clip = (w, h) != SINGLE;
        let (sop, photo) = match series {
            stack::NATIVE | stack::RLE_RGB => (TC_MF, "RGB"),
            stack::RLE_YBR => (US_MF, "YBR_FULL"),
            stack::SC_RLE | stack::SC_RGB | stack::UNCLEAR => (SC, "RGB"),
            stack::US_RGB => (US_MF, "RGB"),
            stack::SC_420 => (SC, "YBR_FULL_422"),
            _ => (US_MF, "YBR_FULL_422"),
        };
        let mut s = Synth::ct();
        color_ids(&mut s, series as u32 + 1, 1);
        color_tags(
            &mut s,
            sop,
            (w, h),
            photo,
            u16::from(series == stack::RLE_YBR),
        );
        let frames = if clip { CLIP.2 } else { 1 };
        if clip {
            clip_tags(&mut s, frames, "40");
        }
        if sop == US_MF {
            s.cs(0x0008, 0x0060, "US");
        }
        let px: Vec<Vec<u8>> = (0..frames)
            .map(|f| {
                let px = pixels(f, w, h);
                if photo == "RGB" { px } else { to_ybr(&px) }
            })
            .collect();
        match series {
            stack::NATIVE => s.pixel_ob(px.concat()),
            stack::RLE_RGB | stack::SC_RLE => s.rle_color(&px, true),
            stack::RLE_YBR => s.rle_color(&px, false),
            _ => {
                let l = layout(series);
                let mut data: Vec<_> = px.iter().map(|p| encode(p, w, h, &fine(), &l)).collect();
                if series == stack::DAMAGED {
                    // The entropy data ends in the middle; SOI and EOI stay.
                    let d = &mut data[BROKEN];
                    let (half, end) = (d.len() / 2, d.len() - 2);
                    d.drain(half..end);
                }
                // 420: no table, three fragments per frame.
                let parts = if series == stack::J420 { 3 } else { 1 };
                s.jpeg_color(&data, parts, series != stack::J420)
                    .cs(0x0028, 0x2110, "01")
            }
        };
        dir.add(&format!("{series:02}.dcm"), &s.build())?;
    }
    Ok(dir)
}

/// How the measurement clip is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    Native,
    Rle,
    Jpeg422,
}

/// Measurement clip. `None` size limits are those of the reader. The frames are encoded on all
/// cores: writing the clip is not what is measured.
pub fn bench(codec: Codec, (w, h): (usize, usize), frames: u32) -> std::io::Result<DemoDir> {
    let make = |f: u32| {
        let px = pixels(f, w, h);
        match codec {
            Codec::Jpeg422 => {
                // A usual quality: fine steps for low frequencies, coarse ones for high.
                let q = std::array::from_fn(|k| 3 + (k / 3) as u8);
                encode(&to_ybr(&px), w, h, &q, &Layout::new(2, 1))
            }
            _ => px,
        }
    };
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get().min(12)) as u32;
    let mut all: Vec<Vec<u8>> = vec![Vec::new(); frames as usize];
    std::thread::scope(|scope| {
        for (k, part) in all.chunks_mut(frames.div_ceil(cores) as usize).enumerate() {
            let first = k as u32 * frames.div_ceil(cores);
            scope.spawn(move || {
                for (i, slot) in part.iter_mut().enumerate() {
                    *slot = make(first + i as u32);
                }
            });
        }
    });
    let mut s = Synth::ct();
    color_ids(&mut s, 1, 1);
    let (sop, photo) = match codec {
        Codec::Jpeg422 => (US_MF, "YBR_FULL_422"),
        _ => (TC_MF, "RGB"),
    };
    color_tags(&mut s, sop, (w, h), photo, 0);
    clip_tags(&mut s, frames, "33.33");
    match codec {
        Codec::Native => s.pixel_ob(all.concat()),
        Codec::Rle => s.rle_color(&all, true),
        Codec::Jpeg422 => s.jpeg_color(&all, 1, true),
    };
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    dir.add("bench.dcm", &s.build())?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The catalog, the thumbnails and the audit all use the support decision tested here.
    #[test]
    fn the_catalog_offers_exactly_what_this_build_decodes() {
        let dir = codec().expect("fixture");
        let token = lean_index::CancellationToken::new();
        let catalog = crate::open::scan(dir.path(), false, true, &token, None, |_, _| {})
            .expect("scan")
            .expect("not cancelled");
        let stacks = &catalog.studies[0].stacks;
        assert_eq!(stacks.len(), stack::COUNT);
        let jpeg = cfg!(feature = "jpeg-color");
        for (i, s) in stacks.iter().enumerate() {
            let want = match i {
                stack::NATIVE | stack::RLE_RGB | stack::RLE_YBR | stack::SC_RLE => true,
                stack::US_RGB => false,
                _ => jpeg,
            };
            assert_eq!(s.displayable, want, "{i}");
            let hint = s.notes.contains(&"needs a build with jpeg-color");
            assert_eq!(hint, !jpeg && i >= stack::J422 && i != stack::SC_RLE, "{i}");
            if want && i != stack::UNCLEAR {
                let got = super::super::tests::decode_rgb(&s.slices[0].key.path, 0);
                let (want, most) = expected(i, 0);
                let d = got
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .zip(&want)
                    .flat_map(|(g, w)| (0..3).map(move |c| (f64::from(g[c]) - w[c]).abs()))
                    .fold(0.0, f64::max);
                assert!(d <= most, "{i}: {d}");
            }
        }
    }

    #[test]
    fn every_frame_of_the_scene_differs_and_shows_its_number() {
        let (w, h, n) = CLIP;
        let all: Vec<_> = (0..n).map(|f| pixels(f, w, h)).collect();
        for a in 0..all.len() {
            for b in 0..a {
                let digits = |v: &[u8]| v[(h - 1 - 7 * (h / 24)) * w * 3..].to_vec();
                assert_ne!(digits(&all[a]), digits(&all[b]), "{a} {b}");
            }
        }
    }
}
