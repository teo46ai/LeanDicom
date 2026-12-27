//! Synthetic Enhanced CT/MR writer (Part 10, Little Endian). It shares no code with the reader and
//! has no dependency: other crates include this file by path. No patient data.
//!
//! Pixels carry their own identity: `mark` writes the frame's tags into the image, so a test can
//! read from the decoded pixels which frame it really got.
#![allow(dead_code)]

use std::collections::BTreeMap;

pub const ENHANCED_CT: &str = "1.2.840.10008.5.1.4.1.1.2.1";
pub const ENHANCED_MR: &str = "1.2.840.10008.5.1.4.1.1.4.1";
pub const EXPLICIT: &str = "1.2.840.10008.1.2.1";
pub const IMPLICIT: &str = "1.2.840.10008.1.2";
pub const ROOT: &str = "1.2.826.0.1.3680043.10.999.14";

pub type Tag = (u16, u16);

#[derive(Clone, Debug)]
pub enum Val {
    Bytes(&'static str, Vec<u8>),
    Seq(Vec<Item>),
}
pub type Item = BTreeMap<Tag, Val>;

pub fn text(vr: &'static str, s: impl AsRef<str>) -> Val {
    let mut v = s.as_ref().as_bytes().to_vec();
    if v.len() % 2 == 1 {
        v.push(if vr == "UI" { 0 } else { b' ' });
    }
    Val::Bytes(vr, v)
}
pub fn ds(v: &[f64]) -> Val {
    let all: Vec<String> = v.iter().map(|v| format!("{v}")).collect();
    text("DS", all.join("\\"))
}
pub fn fd(v: &[f64]) -> Val {
    Val::Bytes("FD", v.iter().flat_map(|v| v.to_le_bytes()).collect())
}
pub fn ul(v: &[u32]) -> Val {
    Val::Bytes("UL", v.iter().flat_map(|v| v.to_le_bytes()).collect())
}
pub fn us(v: u16) -> Val {
    Val::Bytes("US", v.to_le_bytes().to_vec())
}
pub fn at(t: Tag) -> Val {
    Val::Bytes("AT", [t.0.to_le_bytes(), t.1.to_le_bytes()].concat())
}
pub fn item<const N: usize>(v: [(Tag, Val); N]) -> Item {
    v.into_iter().collect()
}
pub fn one<const N: usize>(v: [(Tag, Val); N]) -> Val {
    Val::Seq(vec![item(v)])
}

#[derive(Clone, Copy, PartialEq)]
pub struct Encoding {
    pub implicit: bool,
    /// Sequences and Items of undefined length, closed by delimiters.
    pub open: bool,
}

pub fn write(out: &mut Vec<u8>, (g, e): Tag, val: &Val, enc: Encoding) {
    out.extend(g.to_le_bytes());
    out.extend(e.to_le_bytes());
    let (vr, body) = match val {
        Val::Bytes(vr, b) => (*vr, b.clone()),
        Val::Seq(items) => {
            let mut b = Vec::new();
            for i in items {
                let mut one = Vec::new();
                i.iter().for_each(|(t, v)| write(&mut one, *t, v, enc));
                b.extend([0xFE, 0xFF, 0x00, 0xE0]);
                if enc.open {
                    b.extend(u32::MAX.to_le_bytes());
                    b.extend(one);
                    b.extend([0xFE, 0xFF, 0x0D, 0xE0, 0, 0, 0, 0]);
                } else {
                    b.extend((one.len() as u32).to_le_bytes());
                    b.extend(one);
                }
            }
            if enc.open {
                b.extend([0xFE, 0xFF, 0xDD, 0xE0, 0, 0, 0, 0]);
            }
            ("SQ", b)
        }
    };
    let open = enc.open && matches!(val, Val::Seq(_));
    let length = if open { u32::MAX } else { body.len() as u32 };
    if enc.implicit {
        out.extend(length.to_le_bytes());
    } else {
        out.extend(vr.as_bytes());
        if matches!(vr, "SQ" | "OB" | "OW" | "UN" | "UT" | "OF" | "OD" | "OV") {
            out.extend([0, 0]);
            out.extend(length.to_le_bytes());
        } else {
            out.extend((length as u16).to_le_bytes());
        }
    }
    out.extend(body);
}

/// One frame: its functional group Item and its stored values.
#[derive(Clone, Debug)]
pub struct Frame {
    pub groups: Item,
    pub pixels: Vec<u16>,
}

impl Frame {
    pub fn with(mut self, t: Tag, v: Val) -> Self {
        self.groups.insert(t, v);
        self
    }
    /// Adds an attribute to the first Item of macro `t`, creating it when absent.
    pub fn add(mut self, t: Tag, attribute: Tag, v: Val) -> Self {
        let m = self
            .groups
            .entry(t)
            .or_insert_with(|| Val::Seq(vec![Item::new()]));
        if let Val::Seq(items) = m {
            items[0].insert(attribute, v);
        }
        self
    }
    pub fn without(mut self, t: Tag) -> Self {
        self.groups.remove(&t);
        self
    }
    pub fn at(self, p: [f64; 3]) -> Self {
        self.with(POSITION, one([((0x20, 0x32), ds(&p))]))
    }
    pub fn turned(self, o: [f64; 6]) -> Self {
        self.with(ORIENTATION, one([((0x20, 0x37), ds(&o))]))
    }
    pub fn rescale(self, slope: f64, intercept: f64, kind: &str) -> Self {
        self.with(TRANSFORM, transform(slope, intercept, kind))
    }
    pub fn window(self, c: f64, w: f64) -> Self {
        self.with(
            VOI,
            one([((0x28, 0x1050), ds(&[c])), ((0x28, 0x1051), ds(&[w]))]),
        )
    }
    pub fn index(self, v: &[u32]) -> Self {
        self.add(CONTENT, (0x20, 0x9157), ul(v))
    }
    pub fn stack(self, id: &str, place: u32) -> Self {
        self.add(CONTENT, (0x20, 0x9056), text("SH", id))
            .add(CONTENT, (0x20, 0x9057), ul(&[place]))
    }
    pub fn phase(self, n: u32) -> Self {
        self.add(CONTENT, (0x20, 0x9128), ul(&[n]))
    }
    pub fn acquired(self, dt: &str) -> Self {
        self.add(CONTENT, (0x18, 0x9074), text("DT", dt))
    }
    pub fn trigger(self, ms: f64) -> Self {
        self.with((0x18, 0x9118), one([((0x20, 0x9153), fd(&[ms]))]))
    }
    pub fn echo(self, ms: f64) -> Self {
        self.with((0x18, 0x9114), one([((0x18, 0x9082), fd(&[ms]))]))
    }
    pub fn diffusion(self, b: f64, kind: &str, direction: Option<[f64; 3]>) -> Self {
        let mut i = item([
            ((0x18, 0x9087), fd(&[b])),
            ((0x18, 0x9075), text("CS", kind)),
        ]);
        if let Some(d) = direction {
            i.insert((0x18, 0x9076), one([((0x18, 0x9089), fd(&d))]));
        }
        self.with((0x18, 0x9117), Val::Seq(vec![i]))
    }
    pub fn kind(self, mr: bool, v: &str) -> Self {
        let t = if mr { (0x18, 0x9226) } else { (0x18, 0x9329) };
        self.with(t, one([((0x08, 0x9007), text("CS", v))]))
    }
}

pub const POSITION: Tag = (0x20, 0x9113);
pub const ORIENTATION: Tag = (0x20, 0x9116);
pub const MEASURES: Tag = (0x28, 0x9110);
pub const TRANSFORM: Tag = (0x28, 0x9145);
pub const VOI: Tag = (0x28, 0x9132);
pub const CONTENT: Tag = (0x20, 0x9111);

pub fn transform(slope: f64, intercept: f64, kind: &str) -> Val {
    one([
        ((0x28, 0x1052), ds(&[intercept])),
        ((0x28, 0x1053), ds(&[slope])),
        ((0x28, 0x1054), text("LO", kind)),
    ])
}
pub fn measures(spacing: [f64; 2], thickness: f64) -> Val {
    one([
        ((0x18, 0x50), ds(&[thickness])),
        ((0x28, 0x30), ds(&spacing)),
    ])
}

#[derive(Clone, Debug)]
pub struct Object {
    pub transfer_syntax: String,
    pub open: bool,
    pub rows: u16,
    pub columns: u16,
    pub signed: bool,
    pub bits_stored: u16,
    /// Top-level attributes (the file is written in ascending order).
    pub top: Item,
    pub shared: Vec<Item>,
    pub frames: Vec<Frame>,
    /// Number of Frames as written; normally the number of frames.
    pub stated_frames: Option<u32>,
    /// Encapsulated Pixel Data (offset table, Items, delimiter), written as is.
    pub encapsulated: Option<Vec<u8>>,
}

impl Object {
    fn new(class: &str, modality: &str, n: u32, frames: Vec<Frame>, size: u16) -> Self {
        let mut top = item([
            ((0x08, 0x16), text("UI", class)),
            ((0x08, 0x18), text("UI", format!("{ROOT}.{n}"))),
            ((0x08, 0x60), text("CS", modality)),
            ((0x20, 0x0D), text("UI", format!("{ROOT}.9001"))),
            ((0x20, 0x0E), text("UI", format!("{ROOT}.9002"))),
            ((0x20, 0x52), text("UI", format!("{ROOT}.9003"))),
            ((0x20, 0x11), text("IS", "3")),
            ((0x20, 0x13), text("IS", format!("{n}"))),
        ]);
        top.insert((0x08, 0x08), text("CS", "ORIGINAL\\PRIMARY\\VOLUME\\NONE"));
        Self {
            transfer_syntax: EXPLICIT.into(),
            open: false,
            rows: size,
            columns: size,
            signed: false,
            bits_stored: 16,
            top,
            shared: vec![item([
                (MEASURES, measures([0.5, 0.5], 1.0)),
                (
                    ORIENTATION,
                    one([((0x20, 0x37), ds(&[1.0, 0.0, 0.0, 0.0, 1.0, 0.0]))]),
                ),
            ])],
            frames,
            stated_frames: None,
            encapsulated: None,
        }
    }
    pub fn ct(n: u32, frames: Vec<Frame>, size: u16) -> Self {
        let mut o = Self::new(ENHANCED_CT, "CT", n, frames, size);
        o.shared[0].insert(TRANSFORM, transform(1.0, -1024.0, "HU"));
        o
    }
    pub fn mr(n: u32, frames: Vec<Frame>, size: u16) -> Self {
        let mut o = Self::new(ENHANCED_MR, "MR", n, frames, size);
        o.shared[0].insert(TRANSFORM, transform(1.0, 0.0, "US"));
        o
    }
    pub fn set(mut self, t: Tag, v: Val) -> Self {
        self.top.insert(t, v);
        self
    }
    /// Dimension Index Sequence: (index pointer, functional group pointer).
    pub fn dimensions(self, all: &[(Tag, Tag)]) -> Self {
        let items = all.iter().map(|(p, g)| {
            item([
                ((0x20, 0x9164), text("UI", format!("{ROOT}.9004"))),
                ((0x20, 0x9165), at(*p)),
                ((0x20, 0x9167), at(*g)),
            ])
        });
        let items = items.collect();
        self.set((0x20, 0x9222), Val::Seq(items))
    }
    pub fn concatenation(self, uid: u32, number: u16, parts: u16, first: u32, total: u32) -> Self {
        self.set((0x20, 0x9161), text("UI", format!("{ROOT}.{uid}")))
            .set((0x20, 0x9162), us(number))
            .set((0x20, 0x9163), us(parts))
            .set((0x20, 0x9228), ul(&[first]))
            .set((0x20, 0x9168), ul(&[total]))
            .set((0x20, 0x0242), text("UI", format!("{ROOT}.{uid}.1")))
    }

    pub fn build(&self) -> Vec<u8> {
        let enc = Encoding {
            implicit: self.transfer_syntax == IMPLICIT,
            open: self.open,
        };
        let mut top = self.top.clone();
        let n = self.stated_frames.unwrap_or(self.frames.len() as u32);
        top.extend([
            ((0x28, 0x02), us(1)),
            ((0x28, 0x04), text("CS", "MONOCHROME2")),
            ((0x28, 0x08), text("IS", format!("{n}"))),
            ((0x28, 0x10), us(self.rows)),
            ((0x28, 0x11), us(self.columns)),
            ((0x28, 0x0100), us(16)),
            ((0x28, 0x0101), us(self.bits_stored)),
            ((0x28, 0x0102), us(self.bits_stored - 1)),
            ((0x28, 0x0103), us(self.signed.into())),
        ]);
        // Values given by the test win over the ones above.
        top.extend(self.top.clone());
        if !self.shared.is_empty() {
            top.insert((0x5200, 0x9229), Val::Seq(self.shared.clone()));
        }
        if self.frames.iter().any(|f| !f.groups.is_empty()) {
            let all = self.frames.iter().map(|f| f.groups.clone()).collect();
            top.insert((0x5200, 0x9230), Val::Seq(all));
        }
        let explicit = Encoding {
            implicit: false,
            open: false,
        };
        let mut meta = Vec::new();
        write(&mut meta, (2, 1), &Val::Bytes("OB", vec![0, 1]), explicit);
        for (t, v) in [
            ((2, 2), text("UI", ENHANCED_CT)),
            ((2, 3), text("UI", format!("{ROOT}.1"))),
            ((2, 0x10), text("UI", &self.transfer_syntax)),
            ((2, 0x12), text("UI", format!("{ROOT}.0"))),
        ] {
            write(&mut meta, t, &v, explicit);
        }
        let mut out = vec![0u8; 128];
        out.extend(b"DICM");
        write(&mut out, (2, 0), &ul(&[meta.len() as u32]), explicit);
        out.extend(meta);
        top.iter().for_each(|(t, v)| write(&mut out, *t, v, enc));
        if let Some(raw) = &self.encapsulated {
            out.extend([
                0xE0, 0x7F, 0x10, 0, b'O', b'B', 0, 0, 0xFF, 0xFF, 0xFF, 0xFF,
            ]);
            out.extend(raw);
        } else {
            let px = self.frames.iter().flat_map(|f| &f.pixels);
            let px: Vec<u8> = px.flat_map(|v| v.to_le_bytes()).collect();
            write(&mut out, (0x7FE0, 0x10), &Val::Bytes("OW", px), enc);
        }
        out
    }
}

/// Stored values with the identity of the frame: pixel 0 holds `slice`, pixel 1 `group`, the rest a
/// pattern that differs in every row, column, slice and group.
pub fn mark(size: u16, slice: u16, group: u16) -> Vec<u16> {
    let n = usize::from(size) * usize::from(size);
    let mut v: Vec<u16> = (0..n)
        .map(|i| {
            let (x, y) = (
                (i % usize::from(size)) as u16,
                (i / usize::from(size)) as u16,
            );
            1000 + (x * 7 + y * 13 + slice * 31 + group * 211) % 900
        })
        .collect();
    v[0] = slice;
    v[1] = group;
    v
}

/// A frame at `z`, marked with (slice, group).
pub fn frame(size: u16, slice: u16, group: u16, z: f64) -> Frame {
    Frame {
        groups: Item::new(),
        pixels: mark(size, slice, group),
    }
    .at([-10.0, -20.0, z])
}

/// Deterministic shuffle.
pub fn shuffle<T>(v: &mut [T], mut seed: u64) {
    for i in (1..v.len()).rev() {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        v.swap(i, (seed >> 33) as usize % (i + 1));
    }
}

/// `slices` × `phases` with a trigger delay, a temporal index and matching dimension indices, in
/// file order "all phases of one slice", then shuffled when `seed` is not 0.
pub fn dynamic(size: u16, slices: u16, phases: u16, seed: u64) -> Vec<Frame> {
    let mut v: Vec<Frame> = (0..slices)
        .flat_map(|s| (0..phases).map(move |p| (s, p)))
        .map(|(s, p)| {
            frame(size, s, p, f64::from(s) * 2.0)
                .stack("1", u32::from(s) + 1)
                .phase(u32::from(p) + 1)
                .index(&[1, u32::from(s) + 1, u32::from(p) + 1])
                .acquired(&format!("20260101120{p}00.000"))
        })
        .collect();
    if seed != 0 {
        shuffle(&mut v, seed);
    }
    v
}

pub const DYNAMIC_DIMENSIONS: [(Tag, Tag); 3] = [
    ((0x20, 0x9056), CONTENT),
    ((0x20, 0x9057), CONTENT),
    ((0x20, 0x9128), CONTENT),
];
