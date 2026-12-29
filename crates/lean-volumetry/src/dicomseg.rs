//! DICOM Segmentation objects: writing binary ones, reading binary, fractional and label maps.
//!
//! Written files are Explicit VR Little Endian, one bit per voxel, only slices that hold
//! something, every frame with its place in the patient and the image it was drawn on (for
//! multi-frame images also the frame number). Reading understands uncompressed files of either
//! little endian syntax, as other programs write them.

use std::io::{self, Write};

use lean_geometry::Vec3;

use crate::grid::Grid;
use crate::mask::Mask;
use crate::place::{Plane, Planes};

const SEG: &str = "1.2.840.10008.5.1.4.1.1.66.4";
const LABELS: &str = "1.2.840.10008.5.1.4.1.1.66.7";
const EXPLICIT: &str = "1.2.840.10008.1.2.1";
const IMPLICIT: &str = "1.2.840.10008.1.2";

/// What a segmentation says about the images it belongs to.
#[derive(Clone, Debug, Default)]
pub struct Source {
    pub class: String,
    pub study: String,
    pub series: String,
    pub frame_of_reference: String,
    pub patient_name: String,
    pub patient_id: String,
    pub patient_birth: String,
    pub patient_sex: String,
    pub study_date: String,
    pub study_time: String,
    pub study_description: String,
    pub accession: String,
    /// For every slice of the grid the image and, in a multi-frame image, the frame from 1 on.
    pub images: Vec<(String, Option<u32>)>,
    pub thickness_mm: Option<f64>,
}

pub struct Part<'a> {
    pub name: &'a str,
    pub color: [u8; 3],
    pub mask: &'a Mask,
    /// Made without a tool that decides on its own.
    pub by_hand: bool,
}

/// Date, time and fresh numbers for the new object.
pub struct Stamp {
    pub date: String,
    pub time: String,
    pub uids: [String; 3],
    pub version: String,
}

/// A UID from a random number (ITU-T X.667).
pub fn uid(random: u128) -> String {
    // Version 4, variant 1: what makes the number a UUID.
    let v = random & !(0xF << 76) & !(0b11 << 62) | 4 << 76 | 0b10 << 62;
    format!("2.25.{v}")
}

#[derive(Default)]
struct Set(Vec<(u32, [u8; 2], Value)>);

enum Value {
    Bytes(Vec<u8>),
    Items(Vec<Set>),
}

impl Set {
    fn text(mut self, tag: u32, vr: &[u8; 2], s: &str) -> Self {
        let mut b = s.as_bytes().to_vec();
        if b.len() % 2 == 1 {
            b.push(if vr == b"UI" { 0 } else { b' ' });
        }
        self.0.push((tag, *vr, Value::Bytes(b)));
        self
    }
    fn short(mut self, tag: u32, v: usize) -> Self {
        let b = (v as u16).to_le_bytes().to_vec();
        self.0.push((tag, *b"US", Value::Bytes(b)));
        self
    }
    fn longs(mut self, tag: u32, v: &[u32]) -> Self {
        let b = v.iter().flat_map(|v| v.to_le_bytes()).collect();
        self.0.push((tag, *b"UL", Value::Bytes(b)));
        self
    }
    fn numbers(self, tag: u32, v: &[f64]) -> Self {
        let s: Vec<String> = v.iter().map(|v| decimal(*v)).collect();
        self.text(tag, b"DS", &s.join("\\"))
    }
    fn items(mut self, tag: u32, v: Vec<Self>) -> Self {
        self.0.push((tag, *b"SQ", Value::Items(v)));
        self
    }
    fn code(self, tag: u32, value: &str, scheme: &str, meaning: &str) -> Self {
        self.items(
            tag,
            vec![
                Self::default()
                    .text(0x0008_0100, b"SH", value)
                    .text(0x0008_0102, b"SH", scheme)
                    .text(0x0008_0104, b"LO", meaning),
            ],
        )
    }
    fn encode(mut self, out: &mut Vec<u8>) {
        self.0.sort_by_key(|e| e.0);
        for (tag, vr, value) in self.0 {
            let bytes = match value {
                Value::Bytes(b) => b,
                Value::Items(items) => {
                    let mut all = Vec::new();
                    for i in items {
                        let mut one = Vec::new();
                        i.encode(&mut one);
                        all.extend(tag_bytes(0xFFFE_E000));
                        all.extend((one.len() as u32).to_le_bytes());
                        all.extend(one);
                    }
                    all
                }
            };
            head(out, tag, vr, bytes.len());
            out.extend(bytes);
        }
    }
}

fn tag_bytes(tag: u32) -> [u8; 4] {
    let (g, e) = ((tag >> 16) as u16, tag as u16);
    let (g, e) = (g.to_le_bytes(), e.to_le_bytes());
    [g[0], g[1], e[0], e[1]]
}

fn head(out: &mut Vec<u8>, tag: u32, vr: [u8; 2], len: usize) {
    out.extend(tag_bytes(tag));
    out.extend(vr);
    if long_form(vr) {
        out.extend([0, 0]);
        out.extend((len as u32).to_le_bytes());
    } else {
        out.extend((len as u16).to_le_bytes());
    }
}

fn long_form(vr: [u8; 2]) -> bool {
    matches!(
        &vr,
        b"OB"
            | b"OW"
            | b"OF"
            | b"OD"
            | b"OL"
            | b"OV"
            | b"SQ"
            | b"UN"
            | b"UC"
            | b"UR"
            | b"UT"
            | b"SV"
            | b"UV"
    )
}

/// The most exact number that fits into the 16 characters of a DS.
fn decimal(v: f64) -> String {
    let v = if v == 0.0 { 0.0 } else { v };
    let mut s = format!("{v}");
    let mut digits = 15;
    while s.len() > 16 && digits > 0 {
        digits -= 1;
        s = format!("{v:.digits$}");
        if s.contains('.') {
            s = s.trim_end_matches('0').trim_end_matches('.').to_owned();
        }
        if v != 0.0 && v.abs() < 1e-4 {
            s = format!("{v:.8e}");
            break;
        }
    }
    s
}

/// No text of a study may break the structure of the file.
fn clean(s: &str, most: usize) -> String {
    s.chars()
        .filter(|c| !c.is_control() && *c != '\\')
        .take(most)
        .collect()
}

/// Segments in their order. Empty ones are left out; gives how many were written, or an error
/// when nothing is left.
#[allow(clippy::too_many_lines)]
pub fn write<W: Write>(
    mut to: W,
    parts: &[Part<'_>],
    g: &Grid,
    s: &Source,
    stamp: &Stamp,
    mut goes_on: impl FnMut(f32) -> bool,
) -> io::Result<usize> {
    let n = g.n();
    let bad = |m| io::Error::new(io::ErrorKind::InvalidInput, m);
    if s.images.len() != n[2] || n[0] > 65535 || n[1] > 65535 {
        return Err(bad("the images do not match the volume"));
    }
    let parts: Vec<&Part<'_>> = parts.iter().filter(|p| !p.mask.is_empty()).collect();
    if parts.is_empty() {
        return Err(bad("no segment holds anything"));
    }
    let frames: Vec<(usize, usize)> = parts
        .iter()
        .enumerate()
        .flat_map(|(k, p)| {
            p.mask
                .slice_counts()
                .into_iter()
                .enumerate()
                .filter(|(_, c)| *c > 0)
                .map(move |(z, _)| (k, z))
                .collect::<Vec<_>>()
        })
        .collect();
    let bits = frames.len() as u64 * (n[0] * n[1]) as u64;
    let length = bits.div_ceil(8).next_multiple_of(2);
    if length > u64::from(u32::MAX - 1) {
        return Err(bad("the segmentation is too large for one DICOM file"));
    }
    let unit = |v: Vec3| v * (1.0 / v.length());
    let (x, y) = (unit(g.step(0)), unit(g.step(1)));
    let normal = x.cross(y);
    let gap = |z: usize| {
        (g.offset([0.0, 0.0, z as f64 + 1.0]) - g.offset([0.0, 0.0, z as f64]))
            .dot(normal)
            .abs()
    };
    let spacing = if n[2] > 1 && g.is_even() {
        Some(gap(0))
    } else {
        None
    };
    let [series, instance, organization] = &stamp.uids;
    let new = Set::default;
    let mut measures = new()
        .numbers(0x0028_0030, &[g.step(1).length(), g.step(0).length()])
        .numbers(0x0018_0050, &[s.thickness_mm.or(spacing).unwrap_or(1.0)]);
    if let Some(d) = spacing {
        measures = measures.numbers(0x0018_0088, &[d]);
    }
    let shared = new().items(0x0028_9110, vec![measures]).items(
        0x0020_9116,
        vec![new().numbers(0x0020_0037, &[x.x, x.y, x.z, y.x, y.y, y.z])],
    );
    // Positions count from the first slice that holds anything.
    let mut used: Vec<usize> = frames.iter().map(|f| f.1).collect();
    used.sort_unstable();
    used.dedup();
    let per_frame: Vec<Set> = frames
        .iter()
        .map(|&(k, z)| {
            let at = g.world([0.0, 0.0, z as f64]);
            let place = used.binary_search(&z).unwrap_or(0) as u32 + 1;
            let (image, frame) = &s.images[z];
            let mut source = new()
                .text(0x0008_1150, b"UI", &s.class)
                .text(0x0008_1155, b"UI", image)
                .code(
                    0x0040_A170,
                    "121322",
                    "DCM",
                    "Source image for image processing operation",
                );
            if let Some(f) = frame {
                source = source.text(0x0008_1160, b"IS", &f.to_string());
            }
            new()
                .items(
                    0x0020_9111,
                    vec![new().longs(0x0020_9157, &[k as u32 + 1, place])],
                )
                .items(
                    0x0020_9113,
                    vec![new().numbers(0x0020_0032, &[at.x, at.y, at.z])],
                )
                .items(0x0062_000A, vec![new().short(0x0062_000B, k + 1)])
                .items(
                    0x0008_9124,
                    vec![
                        new()
                            .code(0x0008_9215, "113076", "DCM", "Segmentation")
                            .items(0x0008_2112, vec![source]),
                    ],
                )
        })
        .collect();
    let described: Vec<Set> = parts
        .iter()
        .enumerate()
        .map(|(k, p)| {
            let name = clean(p.name, 64);
            let name = if name.trim().is_empty() {
                format!("Segment {}", k + 1)
            } else {
                name
            };
            let lab = to_lab(p.color)
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect();
            let mut d = new()
                .short(0x0062_0004, k + 1)
                .text(0x0062_0005, b"LO", &name)
                .code(0x0062_0003, "85756007", "SCT", "Tissue")
                .code(0x0062_000F, "85756007", "SCT", "Tissue");
            d.0.push((0x0062_000D, *b"US", Value::Bytes(lab)));
            if p.by_hand {
                d.text(0x0062_0008, b"CS", "MANUAL")
            } else {
                d.text(0x0062_0008, b"CS", "SEMIAUTOMATIC")
                    .text(0x0062_0009, b"LO", "LeanDicom")
            }
        })
        .collect();
    // Each image once, in the order of the slices.
    let mut listed: Vec<&str> = Vec::new();
    for z in &used {
        if listed.last().is_none_or(|l| *l != s.images[*z].0) {
            listed.push(&s.images[*z].0);
        }
    }
    let referenced = listed
        .iter()
        .map(|i| {
            new()
                .text(0x0008_1150, b"UI", &s.class)
                .text(0x0008_1155, b"UI", i)
        })
        .collect();
    let index = |tag: u32, group: u32, label: &str| {
        let pointer = |t: u32| Value::Bytes(tag_bytes(t).to_vec());
        let mut i = new()
            .text(0x0020_9164, b"UI", organization)
            .text(0x0020_9421, b"LO", label);
        i.0.push((0x0020_9165, *b"AT", pointer(tag)));
        i.0.push((0x0020_9167, *b"AT", pointer(group)));
        i
    };
    let set = new()
        .text(0x0008_0005, b"CS", "ISO_IR 192")
        .text(0x0008_0008, b"CS", "DERIVED\\PRIMARY")
        .text(0x0008_0016, b"UI", SEG)
        .text(0x0008_0018, b"UI", instance)
        .text(0x0008_0020, b"DA", &clean(&s.study_date, 8))
        .text(0x0008_0021, b"DA", &stamp.date)
        .text(0x0008_0023, b"DA", &stamp.date)
        .text(0x0008_0030, b"TM", &clean(&s.study_time, 14))
        .text(0x0008_0031, b"TM", &stamp.time)
        .text(0x0008_0033, b"TM", &stamp.time)
        .text(0x0008_0050, b"SH", &clean(&s.accession, 16))
        .text(0x0008_0060, b"CS", "SEG")
        .text(0x0008_0070, b"LO", "LeanDicom")
        .text(0x0008_0090, b"PN", "")
        .text(0x0008_1030, b"LO", &clean(&s.study_description, 64))
        .text(0x0008_103E, b"LO", "Segmentation")
        .items(
            0x0008_1115,
            vec![
                new()
                    .text(0x0020_000E, b"UI", &s.series)
                    .items(0x0008_114A, referenced),
            ],
        )
        .text(0x0008_1090, b"LO", "LeanDicom")
        .text(0x0010_0010, b"PN", &clean(&s.patient_name, 324))
        .text(0x0010_0020, b"LO", &clean(&s.patient_id, 64))
        .text(0x0010_0030, b"DA", &clean(&s.patient_birth, 8))
        .text(0x0010_0040, b"CS", &clean(&s.patient_sex, 16))
        .text(0x0018_1000, b"LO", "1")
        .text(0x0018_1020, b"LO", &stamp.version)
        .text(0x0020_000D, b"UI", &s.study)
        .text(0x0020_000E, b"UI", series)
        .text(0x0020_0010, b"SH", "")
        .text(0x0020_0011, b"IS", "9001")
        .text(0x0020_0013, b"IS", "1")
        .text(0x0020_0052, b"UI", &s.frame_of_reference)
        .text(0x0020_1040, b"LO", "")
        .items(
            0x0020_9221,
            vec![new().text(0x0020_9164, b"UI", organization)],
        )
        .items(
            0x0020_9222,
            vec![
                index(0x0062_000B, 0x0062_000A, "ReferencedSegmentNumber"),
                index(0x0020_0032, 0x0020_9113, "ImagePositionPatient"),
            ],
        )
        .short(0x0028_0002, 1)
        .text(0x0028_0004, b"CS", "MONOCHROME2")
        .text(0x0028_0008, b"IS", &frames.len().to_string())
        .short(0x0028_0010, n[1])
        .short(0x0028_0011, n[0])
        .short(0x0028_0100, 1)
        .short(0x0028_0101, 1)
        .short(0x0028_0102, 0)
        .short(0x0028_0103, 0)
        .text(0x0028_2110, b"CS", "00")
        .text(0x0062_0001, b"CS", "BINARY")
        .items(0x0062_0002, described)
        .text(0x0070_0080, b"CS", "SEGMENTATION")
        .text(0x0070_0081, b"LO", "")
        .text(0x0070_0084, b"PN", "")
        .items(0x5200_9229, vec![shared])
        .items(0x5200_9230, per_frame);
    let mut meta = Vec::new();
    new()
        .text(0x0002_0002, b"UI", SEG)
        .text(0x0002_0003, b"UI", instance)
        .text(0x0002_0010, b"UI", EXPLICIT)
        .text(
            0x0002_0012,
            b"UI",
            "2.25.180634822547938461027394011253086571",
        )
        .text(0x0002_0013, b"SH", "LEANDICOM")
        .encode(&mut meta);
    let mut out = vec![0u8; 128];
    out.extend(b"DICM");
    // The version of this header is a number in two bytes of its own kind.
    let version = [2, 0, 1, 0, b'O', b'B', 0, 0, 2, 0, 0, 0, 0, 1];
    head(&mut out, 0x0002_0000, *b"UL", 4);
    out.extend(((meta.len() + version.len()) as u32).to_le_bytes());
    out.extend(version);
    out.extend(meta);
    set.encode(&mut out);
    head(&mut out, 0x7FE0_0010, *b"OB", length as usize);
    to.write_all(&out)?;
    // Voxels as one stream of bits: frames follow each other without a gap.
    let (mut held, mut count) = (0u128, 0u32);
    let mut packed = Vec::with_capacity(n[0] * n[1] / 8 + 16);
    let mut written = 0u64;
    for (i, &(k, z)) in frames.iter().enumerate() {
        packed.clear();
        for y in 0..n[1] {
            for w in 0..n[0].div_ceil(64) {
                held |= u128::from(parts[k].mask.word(w, y, z)) << count;
                count += (n[0] - w * 64).min(64) as u32;
                while count >= 8 {
                    packed.push(held as u8);
                    held >>= 8;
                    count -= 8;
                }
            }
        }
        written += packed.len() as u64;
        to.write_all(&packed)?;
        if !goes_on((i + 1) as f32 / frames.len() as f32) {
            return Err(io::ErrorKind::Interrupted.into());
        }
    }
    while written < length {
        to.write_all(&[held as u8])?;
        held = 0;
        written += 1;
    }
    to.flush()?;
    Ok(parts.len())
}

/// CIELab as DICOM stores it (D50, 16 bits).
fn to_lab(c: [u8; 3]) -> [u16; 3] {
    let l = c.map(|v| {
        let v = f64::from(v) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    let xyz: [f64; 3] =
        std::array::from_fn(|i| (0..3).map(|k| TO_XYZ[i][k] * l[k]).sum::<f64>() / WHITE[i]);
    let f = xyz.map(|t| {
        if t > 0.008856 {
            t.cbrt()
        } else {
            7.787 * t + 16.0 / 116.0
        }
    });
    let (l, a, b) = (
        116.0 * f[1] - 16.0,
        500.0 * (f[0] - f[1]),
        200.0 * (f[1] - f[2]),
    );
    [
        (l / 100.0 * 65535.0).round() as u16,
        ((a + 128.0) / 255.0 * 65535.0).round() as u16,
        ((b + 128.0) / 255.0 * 65535.0).round() as u16,
    ]
}

const WHITE: [f64; 3] = [0.9642, 1.0, 0.8249];
/// Linear sRGB to XYZ under D50 (Bradford).
const TO_XYZ: [[f64; 3]; 3] = [
    [0.436_074_7, 0.385_064_9, 0.143_080_4],
    [0.222_504_5, 0.716_878_6, 0.060_616_9],
    [0.013_932_2, 0.097_104_5, 0.714_173_3],
];
const FROM_XYZ: [[f64; 3]; 3] = [
    [3.133_856_1, -1.616_866_7, -0.490_614_6],
    [-0.978_768_4, 1.916_141_5, 0.033_454],
    [0.071_945_3, -0.228_991_4, 1.405_242_7],
];

fn from_lab(v: [u16; 3]) -> [u8; 3] {
    let l = f64::from(v[0]) / 65535.0 * 100.0;
    let a = f64::from(v[1]) / 65535.0 * 255.0 - 128.0;
    let b = f64::from(v[2]) / 65535.0 * 255.0 - 128.0;
    let y = (l + 16.0) / 116.0;
    let f = [y + a / 500.0, y, y - b / 200.0];
    let xyz: [f64; 3] = std::array::from_fn(|i| {
        let t = f[i];
        WHITE[i]
            * if t > 0.206_893 {
                t.powi(3)
            } else {
                (t - 16.0 / 116.0) / 7.787
            }
    });
    std::array::from_fn(|i| {
        let v: f64 = (0..3).map(|k| FROM_XYZ[i][k] * xyz[k]).sum();
        let v = v.clamp(0.0, 1.0);
        let v = if v <= 0.003_130_8 {
            v * 12.92
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        };
        (v * 255.0).round() as u8
    })
}

pub struct Found {
    pub name: String,
    pub color: Option<[u8; 3]>,
    pub planes: Planes,
}

/// What a file holds and which images it was made for.
pub struct Read {
    pub segments: Vec<Found>,
    pub study: String,
    pub series: Vec<String>,
    pub images: Vec<String>,
    pub frame_of_reference: String,
    /// Shares of a voxel were cut at one half.
    pub fractional: bool,
}

/// One element of a parsed file: its bytes, or its items.
struct Element<'a> {
    tag: u32,
    bytes: &'a [u8],
    items: Vec<Vec<Element<'a>>>,
}

type List<'a> = [Element<'a>];

/// Sequences that a file without value representations has to be known by.
const SEQUENCES: [u32; 24] = [
    0x0008_1115,
    0x0008_114A,
    0x0008_1140,
    0x0008_1199,
    0x0008_1200,
    0x0008_2112,
    0x0008_9124,
    0x0008_9215,
    0x0020_9111,
    0x0020_9113,
    0x0020_9116,
    0x0020_9221,
    0x0020_9222,
    0x0028_9110,
    0x0040_A170,
    0x0040_0555,
    0x0062_0002,
    0x0062_0003,
    0x0062_000A,
    0x0062_000F,
    0x0062_0011,
    0x5200_9229,
    0x5200_9230,
    0x0008_2218,
];

struct Parser<'a> {
    d: &'a [u8],
    at: usize,
    explicit: bool,
}

impl<'a> Parser<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let b = self.d.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(b)
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn tag(&mut self) -> Option<u32> {
        Some(u32::from(self.u16()?) << 16 | u32::from(self.u16()?))
    }

    /// Elements until `end`, or until the delimiter of an item of unknown length.
    fn list(&mut self, end: Option<usize>, deep: u32) -> Option<Vec<Element<'a>>> {
        let mut out = Vec::new();
        while self.at < end.unwrap_or(self.d.len()) {
            let tag = self.tag()?;
            if tag == 0xFFFE_E00D {
                self.u32()?;
                return end.is_none().then_some(out);
            }
            let (vr, len) = if self.explicit {
                let vr = self.take(2)?;
                let vr = [vr[0], vr[1]];
                if long_form(vr) {
                    self.take(2)?;
                    (vr, self.u32()?)
                } else {
                    (vr, u32::from(self.u16()?))
                }
            } else {
                let vr = if SEQUENCES.contains(&tag) {
                    *b"SQ"
                } else {
                    *b"UN"
                };
                (vr, self.u32()?)
            };
            let open = len == u32::MAX;
            let mut e = Element {
                tag,
                bytes: &[],
                items: Vec::new(),
            };
            if vr == *b"SQ" || (open && tag != 0x7FE0_0010) {
                if deep == 0 {
                    return None;
                }
                let stop = if open {
                    None
                } else {
                    Some(self.at.checked_add(len as usize)?)
                };
                // Content of unknown representation inside an explicit file is implicit.
                let was = self.explicit;
                self.explicit = was && vr != *b"UN";
                e.items = self.items(stop, deep - 1)?;
                self.explicit = was;
            } else if open {
                return None;
            } else {
                e.bytes = self.take(len as usize)?;
            }
            out.push(e);
        }
        (end.is_none_or(|e| e == self.at)).then_some(out)
    }

    fn items(&mut self, end: Option<usize>, deep: u32) -> Option<Vec<Vec<Element<'a>>>> {
        let mut out = Vec::new();
        while self.at < end.unwrap_or(self.d.len()) {
            let tag = self.tag()?;
            let len = self.u32()?;
            match tag {
                0xFFFE_E000 => {
                    let stop = if len == u32::MAX {
                        None
                    } else {
                        Some(self.at.checked_add(len as usize)?)
                    };
                    out.push(self.list(stop, deep)?);
                }
                0xFFFE_E0DD => return Some(out),
                _ => return None,
            }
        }
        (end == Some(self.at)).then_some(out)
    }
}

fn find<'a, 'b>(l: &'b List<'a>, tag: u32) -> Option<&'b Element<'a>> {
    l.iter().find(|e| e.tag == tag)
}
fn text(l: &List<'_>, tag: u32) -> String {
    find(l, tag).map_or_else(String::new, |e| {
        String::from_utf8_lossy(e.bytes)
            .trim_matches(['\0', ' '])
            .to_owned()
    })
}
fn number(l: &List<'_>, tag: u32) -> Option<usize> {
    let b = find(l, tag)?.bytes;
    Some(usize::from(u16::from_le_bytes([*b.first()?, *b.get(1)?])))
}
fn decimals(l: &List<'_>, tag: u32) -> Vec<f64> {
    text(l, tag)
        .split('\\')
        .filter_map(|v| v.trim().parse().ok())
        .filter(|v: &f64| v.is_finite())
        .collect()
}
fn first<'a, 'b>(l: &'b List<'a>, tag: u32) -> Option<&'b List<'a>> {
    find(l, tag)?.items.first().map(Vec::as_slice)
}

/// Reads a segmentation of at most `most` voxels over all frames.
#[allow(clippy::too_many_lines)]
pub fn read(file: &[u8], most: usize) -> Result<Read, &'static str> {
    const BROKEN: &str = "The file is damaged or not a DICOM segmentation.";
    if file.get(128..132) != Some(b"DICM") {
        return Err("This is not a DICOM file.");
    }
    let mut p = Parser {
        d: file,
        at: 132,
        explicit: true,
    };
    // The header names its own length first.
    let (tag, _, _) = (p.tag().ok_or(BROKEN)?, p.take(2), p.u16());
    if tag != 0x0002_0000 {
        return Err(BROKEN);
    }
    let length = p.u32().ok_or(BROKEN)? as usize;
    let end = p.at.checked_add(length).ok_or(BROKEN)?;
    let meta = p.list(Some(end), 2).ok_or(BROKEN)?;
    p.explicit = match text(&meta, 0x0002_0010).as_str() {
        EXPLICIT => true,
        IMPLICIT => false,
        _ => return Err("Compressed segmentations cannot be read."),
    };
    let d = p.list(Some(file.len()), 12).ok_or(BROKEN)?;
    let class = text(&d, 0x0008_0016);
    if class != SEG && class != LABELS {
        return Err("This DICOM file is not a segmentation.");
    }
    let kind = text(&d, 0x0062_0001);
    let (rows, columns) = (
        number(&d, 0x0028_0010).ok_or(BROKEN)?,
        number(&d, 0x0028_0011).ok_or(BROKEN)?,
    );
    let bits = number(&d, 0x0028_0100).unwrap_or(1);
    let frames: usize = text(&d, 0x0028_0008).parse().unwrap_or(1);
    let pixels = rows * columns;
    let total = pixels.checked_mul(frames).ok_or(BROKEN)?;
    if pixels == 0 || frames == 0 || total > most {
        return Err("The segmentation is empty or too large.");
    }
    let labelled = kind == "LABELMAP" || class == LABELS;
    let fractional = kind == "FRACTIONAL";
    if !matches!((bits, labelled || fractional), (1, false) | (8, true))
        && !(bits == 16 && labelled)
    {
        return Err("The voxels of this segmentation are stored in a way that cannot be read.");
    }
    let data = find(&d, 0x7FE0_0010).ok_or(BROKEN)?.bytes;
    if data.len() < (total * bits).div_ceil(8) {
        return Err(BROKEN);
    }
    let full = number(&d, 0x0062_000E).unwrap_or(255).max(1);
    let shared = first(&d, 0x5200_9229);
    let each = find(&d, 0x5200_9230).ok_or(BROKEN)?;
    if each.items.len() != frames {
        return Err(BROKEN);
    }
    // A group of a frame counts before the one all frames share.
    let group = |f: usize, tag: u32| -> Option<&List<'_>> {
        first(&each.items[f], tag).or_else(|| first(shared?, tag))
    };
    let triple = |v: &[f64]| Vec3::new(v[0], v[1], v[2]);
    let mut frame_of = Vec::new();
    for f in 0..frames {
        let o = group(f, 0x0020_9116)
            .map(|g| decimals(g, 0x0020_0037))
            .unwrap_or_default();
        let at = group(f, 0x0020_9113)
            .map(|g| decimals(g, 0x0020_0032))
            .unwrap_or_default();
        let m = group(f, 0x0028_9110);
        let mm = m.map(|g| decimals(g, 0x0028_0030)).unwrap_or_default();
        if o.len() != 6 || at.len() != 3 || mm.len() != 2 || mm.iter().any(|v| *v <= 0.0) {
            return Err("The segmentation does not say where its voxels are.");
        }
        let gap = m.and_then(|g| decimals(g, 0x0018_0088).first().copied());
        let number = group(f, 0x0062_000A).and_then(|g| number(g, 0x0062_000B));
        frame_of.push((
            triple(&at),
            triple(&o[..3]) * mm[1],
            triple(&o[3..]) * mm[0],
            gap.map(f64::abs),
            number,
        ));
    }
    let (x, y, gap) = (frame_of[0].1, frame_of[0].2, frame_of[0].3);
    if frame_of
        .iter()
        .any(|f| (f.1 - x).length() > 1e-4 || (f.2 - y).length() > 1e-4)
    {
        return Err("The slices of this segmentation have different directions.");
    }
    let value = |i: usize| -> usize {
        match bits {
            1 => usize::from(data[i / 8] >> (i % 8) & 1),
            8 => usize::from(data[i]),
            _ => usize::from(u16::from_le_bytes([data[2 * i], data[2 * i + 1]])),
        }
    };
    let mut segments = Vec::new();
    for s in &find(&d, 0x0062_0002).ok_or(BROKEN)?.items {
        let id = number(s, 0x0062_0004).ok_or(BROKEN)?;
        let mut planes: Vec<Plane> = Vec::new();
        for (f, frame) in frame_of.iter().enumerate() {
            if !labelled && frame.4 != Some(id) {
                continue;
            }
            let set: Vec<u8> = (f * pixels..(f + 1) * pixels)
                .map(|i| {
                    let v = value(i);
                    u8::from(if labelled {
                        v == id
                    } else if fractional {
                        v * 2 >= full
                    } else {
                        v != 0
                    })
                })
                .collect();
            if set.contains(&1) {
                planes.push(Plane { at: frame.0, set });
            }
        }
        let lab = find(s, 0x0062_000D)
            .map(|e| e.bytes)
            .filter(|b| b.len() == 6);
        // Background of a label map is not a segment.
        if labelled && id == 0 {
            continue;
        }
        segments.push(Found {
            name: clean(&text(s, 0x0062_0005), 64),
            color: lab.map(|b| from_lab([0, 2, 4].map(|k| u16::from_le_bytes([b[k], b[k + 1]])))),
            planes: Planes {
                n: [columns, rows],
                x,
                y,
                gap,
                planes,
            },
        });
    }
    let mut series = Vec::new();
    let mut images = Vec::new();
    if let Some(r) = find(&d, 0x0008_1115) {
        for s in &r.items {
            series.push(text(s, 0x0020_000E));
            if let Some(i) = find(s, 0x0008_114A) {
                images.extend(i.items.iter().map(|i| text(i, 0x0008_1155)));
            }
        }
    }
    if images.is_empty() {
        for f in 0..frames {
            if let Some(i) = group(f, 0x0008_9124).and_then(|g| find(g, 0x0008_2112)) {
                images.extend(i.items.iter().map(|i| text(i, 0x0008_1155)));
            }
        }
        images.sort_unstable();
        images.dedup();
    }
    Ok(Read {
        segments,
        study: text(&d, 0x0020_000D),
        series,
        images,
        frame_of_reference: text(&d, 0x0020_0052),
        fractional,
    })
}
