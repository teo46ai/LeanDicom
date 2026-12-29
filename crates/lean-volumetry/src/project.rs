//! The project file (`.ldseg`): everything needed to go on with a segmentation later.
//!
//! `LDSEG`, a version, then blocks of a four-letter name, a length, the content and its checksum.
//! Masks are stored as the lengths of their runs. The file says for which images it was made (by
//! their DICOM identifiers) and where each slice lies; names or numbers of a patient are not in
//! it.

use std::collections::BTreeMap;

use lean_geometry::Vec3;

use crate::doc::{Document, Mark, Origin, Outline, Segment};
use crate::grid::Grid;
use crate::mask::{Edit, Mask};
use lean_deflate::crc32;

const MAGIC: &[u8; 5] = b"LDSEG";
pub const VERSION: u16 = 1;

/// Which images a segmentation belongs to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Key {
    pub study: String,
    pub series: String,
    pub frame_of_reference: String,
    /// Image and frame of every slice.
    pub images: Vec<(String, u32)>,
    /// Voxels across and down, then the steps between them.
    pub n: [usize; 2],
    pub x: [f64; 3],
    pub y: [f64; 3],
    /// First voxel of every slice.
    pub at: Vec<[f64; 3]>,
}

/// Why a project does not belong to the open study. The most telling reason only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Foreign {
    Study,
    Series,
    Size,
    /// So many of its slices are other images than those that are open.
    Images(usize),
    Place,
}

impl Key {
    pub fn new(g: &Grid) -> Self {
        let v = |p: Vec3| [p.x, p.y, p.z];
        let n = g.n();
        Self {
            n: [n[0], n[1]],
            x: v(g.step(0)),
            y: v(g.step(1)),
            at: (0..n[2])
                .map(|z| v(g.world([0.0, 0.0, z as f64])))
                .collect(),
            ..Self::default()
        }
    }

    pub fn check(&self, open: &Self) -> Result<(), Foreign> {
        if self.study != open.study {
            return Err(Foreign::Study);
        }
        if self.series != open.series {
            return Err(Foreign::Series);
        }
        if self.n != open.n || self.at.len() != open.at.len() {
            return Err(Foreign::Size);
        }
        let other = self
            .images
            .iter()
            .zip(&open.images)
            .filter(|(a, b)| a != b)
            .count()
            + self.images.len().abs_diff(open.images.len());
        if other > 0 {
            return Err(Foreign::Images(other));
        }
        let near = |a: &[f64; 3], b: &[f64; 3], mm: f64| (0..3).all(|k| (a[k] - b[k]).abs() <= mm);
        let same = near(&self.x, &open.x, 1e-5)
            && near(&self.y, &open.y, 1e-5)
            && self.at.iter().zip(&open.at).all(|(a, b)| near(a, b, 0.01));
        if same { Ok(()) } else { Err(Foreign::Place) }
    }
}

pub struct Project {
    pub key: Key,
    pub document: Document,
    /// Names and values: program version, tools and their settings.
    pub notes: BTreeMap<String, String>,
}

#[derive(Default)]
struct Out(Vec<u8>);

impl Out {
    fn n(&mut self, mut v: u64) {
        while v >= 128 {
            self.0.push(v as u8 | 128);
            v >>= 7;
        }
        self.0.push(v as u8);
    }
    fn s(&mut self, s: &str) {
        self.n(s.len() as u64);
        self.0.extend(s.as_bytes());
    }
    fn f(&mut self, v: f64) {
        self.0.extend(v.to_le_bytes());
    }
    fn fs(&mut self, v: &[f64]) {
        v.iter().for_each(|v| self.f(*v));
    }
    /// Unset and set voxels in turn, rows following each other.
    fn mask(&mut self, m: &Mask) {
        let n = m.n();
        let (mut at, mut from) = (0u64, 0u64);
        let (mut open, mut runs) = (false, 0u64);
        let mut body = Self::default();
        for z in 0..n[2] {
            for y in 0..n[1] {
                let row = ((z * n[1] + y) * n[0]) as u64;
                m.runs(y, z, |a, e| {
                    let (a, e) = (row + a as u64, row + e as u64);
                    if open && a == at {
                        at = e;
                        return;
                    }
                    if open {
                        body.n(at - from);
                        runs += 1;
                    }
                    body.n(a - at);
                    (from, at, open) = (a, e, true);
                });
            }
        }
        if open {
            body.n(at - from);
            runs += 1;
        }
        self.n(runs);
        self.0.extend(body.0);
    }
    fn block(&mut self, name: &[u8; 4], content: Self) {
        self.0.extend(name);
        self.0.extend((content.0.len() as u64).to_le_bytes());
        self.0.extend(&content.0);
        self.0.extend(crc32(&content.0).to_le_bytes());
    }
}

pub fn write(key: &Key, doc: &Document, notes: &BTreeMap<String, String>) -> Vec<u8> {
    let mut out = Out(MAGIC.to_vec());
    out.0.extend(VERSION.to_le_bytes());
    let mut k = Out::default();
    k.s(&key.study);
    k.s(&key.series);
    k.s(&key.frame_of_reference);
    k.n(key.n[0] as u64);
    k.n(key.n[1] as u64);
    k.fs(&key.x);
    k.fs(&key.y);
    k.n(key.at.len() as u64);
    key.at.iter().for_each(|p| k.fs(p));
    k.n(key.images.len() as u64);
    for (i, f) in &key.images {
        k.s(i);
        k.n(u64::from(*f));
    }
    out.block(b"KEY ", k);
    let mut t = Out::default();
    t.n(notes.len() as u64);
    for (a, b) in notes {
        t.s(a);
        t.s(b);
    }
    t.n(u64::from(doc.active.unwrap_or(0)));
    out.block(b"NOTE", t);
    for s in &doc.segments {
        let mut b = Out::default();
        b.n(u64::from(s.id));
        b.s(&s.name);
        b.s(&s.group);
        b.0.extend(s.color);
        b.f(f64::from(s.opacity));
        b.0.push(u8::from(s.visible) | u8::from(s.locked) << 1);
        b.mask(&s.mask);
        b.mask(&s.keep);
        b.mask(&s.veto);
        b.n(s.marks.len() as u64);
        for ((axis, at), m) in &s.marks {
            b.0.push(*axis);
            b.n(u64::from(*at));
            b.0.push(m.origin as u8 | u8::from(m.accepted) << 7);
        }
        b.n(s.outlines.len() as u64);
        for ((axis, at), lines) in &s.outlines {
            b.0.push(*axis);
            b.n(u64::from(*at));
            b.n(lines.len() as u64);
            for l in lines {
                b.0.push(u8::from(l.curved));
                b.n(l.points.len() as u64);
                l.points.iter().for_each(|p| b.fs(p));
            }
        }
        out.block(b"SEGM", b);
    }
    // Without this block at its end the file is cut off.
    out.block(b"END ", Out::default());
    out.0
}

struct In<'a>(&'a [u8]);

impl<'a> In<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
    fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn n(&mut self) -> Option<u64> {
        let mut v = 0u64;
        for k in 0..10 {
            let b = self.byte()?;
            v |= u64::from(b & 127).checked_shl(7 * k)?;
            if b < 128 {
                return Some(v);
            }
        }
        None
    }
    /// A number of things that take at least `each` bytes of what is left.
    fn count(&mut self, each: usize) -> Option<usize> {
        let n = self.n()? as usize;
        (n.checked_mul(each)? <= self.0.len()).then_some(n)
    }
    fn s(&mut self) -> Option<String> {
        let n = self.count(1)?;
        String::from_utf8(self.take(n)?.to_vec()).ok()
    }
    fn f(&mut self) -> Option<f64> {
        let v = f64::from_le_bytes(self.take(8)?.try_into().ok()?);
        v.is_finite().then_some(v)
    }
    fn fs<const N: usize>(&mut self) -> Option<[f64; N]> {
        let mut v = [0.0; N];
        for v in &mut v {
            *v = self.f()?;
        }
        Some(v)
    }
    fn mask(&mut self, n: [usize; 3]) -> Option<Mask> {
        let runs = self.count(2)?;
        let mut e = Edit::new(&Mask::new(n));
        let all = (n[0] * n[1] * n[2]) as u64;
        let mut at = 0u64;
        for _ in 0..runs {
            let a = at.checked_add(self.n()?)?;
            let end = a.checked_add(self.n()?)?;
            if end > all || end == a {
                return None;
            }
            let mut p = a as usize;
            while p < end as usize {
                let (x, row) = (p % n[0], p / n[0]);
                let stop = (n[0]).min(x + end as usize - p);
                e.span(x, stop, row % n[1], row / n[1], true);
                p += stop - x;
            }
            at = end;
        }
        Some(e.finish())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    NotAProject,
    Newer,
    Damaged,
}

pub fn read(file: &[u8], most: usize) -> Result<Project, Fault> {
    let mut d = In(file);
    if d.take(5) != Some(MAGIC) {
        return Err(Fault::NotAProject);
    }
    let version = d.take(2).ok_or(Fault::Damaged)?;
    if u16::from_le_bytes([version[0], version[1]]) > VERSION {
        return Err(Fault::Newer);
    }
    parse(&mut d, most).ok_or(Fault::Damaged)
}

fn parse(d: &mut In<'_>, most: usize) -> Option<Project> {
    let mut key: Option<Key> = None;
    let mut notes = BTreeMap::new();
    let mut active = 0;
    let mut segments = Vec::new();
    loop {
        let name = d.take(4)?;
        let len = u64::from_le_bytes(d.take(8)?.try_into().ok()?);
        let content = d.take(usize::try_from(len).ok()?)?;
        if crc32(content).to_le_bytes() != d.take(4)? {
            return None;
        }
        let mut b = In(content);
        match name {
            b"KEY " => {
                let mut k = Key {
                    study: b.s()?,
                    series: b.s()?,
                    frame_of_reference: b.s()?,
                    n: [b.n()? as usize, b.n()? as usize],
                    x: b.fs()?,
                    y: b.fs()?,
                    ..Key::default()
                };
                let planes = b.count(24)?;
                let voxels = k.n[0].checked_mul(k.n[1])?.checked_mul(planes)?;
                if voxels == 0 || voxels > most {
                    return None;
                }
                for _ in 0..planes {
                    k.at.push(b.fs()?);
                }
                for _ in 0..b.count(2)? {
                    k.images.push((b.s()?, b.n()? as u32));
                }
                key = Some(k);
            }
            b"NOTE" => {
                for _ in 0..b.count(2)? {
                    notes.insert(b.s()?, b.s()?);
                }
                active = b.n()? as u32;
            }
            b"SEGM" => {
                let k = key.as_ref()?;
                segments.push(segment(&mut b, [k.n[0], k.n[1], k.at.len()])?);
            }
            b"END " => break,
            // Something a later version added that this one can do without.
            _ => {}
        }
    }
    let key = key?;
    let mut document = Document::with([key.n[0], key.n[1], key.at.len()], segments);
    if document.get(active).is_some() {
        document.active = Some(active);
    }
    Some(Project {
        key,
        document,
        notes,
    })
}

fn segment(b: &mut In<'_>, n: [usize; 3]) -> Option<Segment> {
    let id = u32::try_from(b.n()?).ok()?;
    let (name, group) = (b.s()?, b.s()?);
    let color = b.take(3)?.try_into().ok()?;
    let opacity = b.f()?.clamp(0.0, 1.0) as f32;
    let flags = b.byte()?;
    let (mask, keep, veto) = (b.mask(n)?, b.mask(n)?, b.mask(n)?);
    let mut marks = BTreeMap::new();
    for _ in 0..b.count(3)? {
        let (axis, at, m) = (b.byte()?, b.n()?, b.byte()?);
        if axis > 2 || at >= n[usize::from(axis)] as u64 {
            return None;
        }
        let origin = match m & 127 {
            0 => Origin::Manual,
            1 => Origin::Interpolated,
            2 => Origin::Automatic,
            3 => Origin::Imported,
            _ => return None,
        };
        let accepted = m & 128 != 0;
        marks.insert((axis, at as u32), Mark { origin, accepted });
    }
    let mut outlines = BTreeMap::new();
    for _ in 0..b.count(3)? {
        let (axis, at) = (b.byte()?, b.n()?);
        if axis > 2 || at >= n[usize::from(axis)] as u64 {
            return None;
        }
        let mut lines = Vec::new();
        for _ in 0..b.count(2)? {
            let curved = b.byte()? != 0;
            let count = b.count(16)?;
            let mut points = Vec::with_capacity(count);
            for _ in 0..count {
                points.push(b.fs()?);
            }
            lines.push(Outline { points, curved });
        }
        outlines.insert((axis, at as u32), lines);
    }
    Some(Segment {
        id,
        name,
        group,
        color,
        opacity,
        visible: flags & 1 != 0,
        locked: flags & 2 != 0,
        mask,
        keep,
        veto,
        marks,
        outlines,
    })
}
