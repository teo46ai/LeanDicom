//! Marker segments (T.87 Annex C) and the order of the scans.

use crate::bits::Bits;
use crate::scan::{Coding, Preset, Target, decode_scan};
use crate::{Reject, Result};
use Reject::{Corrupt, Unsupported};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interleave {
    None,
    Line,
    Sample,
}

/// What the frame header and the first scan header state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    pub width: u32,
    pub height: u32,
    pub precision: u8,
    pub components: u8,
    /// Largest error of a sample; 0 is lossless. The largest value over all scans once decoded.
    pub near: u16,
    pub interleave: Interleave,
}

const MAX_COMPONENTS: usize = 4;

struct Frame {
    width: u32,
    height: u32,
    precision: u8,
    ids: [u8; MAX_COMPONENTS],
    components: usize,
}

struct ScanHeader {
    ids: [u8; MAX_COMPONENTS],
    count: usize,
    near: u16,
    interleave: Interleave,
}

enum Event<'a> {
    Scan(ScanHeader),
    End(&'a [u8]),
}

struct Parser<'a> {
    rest: &'a [u8],
    frame: Option<Frame>,
    preset: Preset,
}

impl<'a> Parser<'a> {
    fn new(data: &'a [u8]) -> Result<Self> {
        match data {
            [0xFF, 0xD8, rest @ ..] => Ok(Self {
                rest,
                frame: None,
                preset: Preset::default(),
            }),
            _ => Err(Corrupt("soi")),
        }
    }

    fn segment(&mut self) -> Result<&'a [u8]> {
        let [a, b, rest @ ..] = self.rest else {
            return Err(Corrupt("segment"));
        };
        let n = usize::from(u16::from_be_bytes([*a, *b]));
        let body = n
            .checked_sub(2)
            .and_then(|n| rest.get(..n))
            .ok_or(Corrupt("segment"))?;
        self.rest = &rest[body.len()..];
        Ok(body)
    }

    /// Reads segments up to the next scan header or the end of the image.
    fn next(&mut self) -> Result<Event<'a>> {
        loop {
            let [0xFF, marker, rest @ ..] = self.rest else {
                return Err(Corrupt("isaretci"));
            };
            let marker = *marker;
            if marker == 0xFF {
                // Fill byte before a marker.
                self.rest = &self.rest[1..];
                continue;
            }
            self.rest = rest;
            match marker {
                0xD9 => return Ok(Event::End(self.rest)),
                0xF7 => {
                    let body = self.segment()?;
                    if self.frame.is_some() {
                        return Err(Corrupt("ikinci-kare"));
                    }
                    self.frame = Some(frame(body)?);
                }
                0xF8 => {
                    let body = self.segment()?;
                    self.lse(body)?;
                }
                0xDA => {
                    let body = self.segment()?;
                    return Ok(Event::Scan(scan_header(body)?));
                }
                0xDD => {
                    if self.segment()?.iter().any(|b| *b != 0) {
                        return Err(Unsupported("yeniden-baslatma"));
                    }
                }
                0xE8 => {
                    let body = self.segment()?;
                    if body.starts_with(b"mrfx") && body.get(4).is_some_and(|t| *t != 0) {
                        return Err(Unsupported("renk-donusumu"));
                    }
                }
                0xE0..=0xEF | 0xFE => {
                    self.segment()?;
                }
                0xC0..=0xCF => return Err(Unsupported("jpeg-ls-degil")),
                _ => return Err(Corrupt("isaretci")),
            }
        }
    }

    fn lse(&mut self, body: &[u8]) -> Result<()> {
        match body {
            [1, rest @ ..] => {
                let words = rest.as_chunks::<2>();
                if words.0.len() != 5 || !words.1.is_empty() {
                    return Err(Corrupt("lse"));
                }
                let v = |i: usize| i32::from(u16::from_be_bytes(words.0[i]));
                self.preset = Preset {
                    maxval: v(0),
                    t1: v(1),
                    t2: v(2),
                    t3: v(3),
                    reset: v(4),
                };
                Ok(())
            }
            [2 | 3, ..] => Err(Unsupported("esleme-tablosu")),
            [4, ..] => Err(Unsupported("buyuk-boyut")),
            _ => Err(Corrupt("lse")),
        }
    }
}

fn frame(body: &[u8]) -> Result<Frame> {
    let [precision, h1, h0, w1, w0, n, rest @ ..] = body else {
        return Err(Corrupt("sof"));
    };
    let components = usize::from(*n);
    let (width, height) = (
        u32::from(u16::from_be_bytes([*w1, *w0])),
        u32::from(u16::from_be_bytes([*h1, *h0])),
    );
    if !(2..=16).contains(precision) || components == 0 || rest.len() != components * 3 {
        return Err(Corrupt("sof"));
    }
    if width == 0 || height == 0 {
        return Err(Unsupported("boyut-sonra"));
    }
    if components > MAX_COMPONENTS {
        return Err(Unsupported("bilesen-sayisi"));
    }
    let mut ids = [0; MAX_COMPONENTS];
    for (i, c) in rest.as_chunks::<3>().0.iter().enumerate() {
        if ids[..i].contains(&c[0]) {
            return Err(Corrupt("bilesen"));
        }
        if c[1] != 0x11 {
            return Err(Unsupported("alt-ornekleme"));
        }
        ids[i] = c[0];
    }
    Ok(Frame {
        width,
        height,
        precision: *precision,
        ids,
        components,
    })
}

fn scan_header(body: &[u8]) -> Result<ScanHeader> {
    let [n, rest @ ..] = body else {
        return Err(Corrupt("sos"));
    };
    let count = usize::from(*n);
    if count == 0 || count > MAX_COMPONENTS || rest.len() != count * 2 + 3 {
        return Err(Corrupt("sos"));
    }
    let mut ids = [0; MAX_COMPONENTS];
    for (id, c) in ids.iter_mut().zip(rest[..count * 2].as_chunks::<2>().0) {
        if c[1] != 0 {
            return Err(Unsupported("esleme-tablosu"));
        }
        *id = c[0];
    }
    let tail = &rest[count * 2..];
    if tail[2] != 0 {
        return Err(Unsupported("nokta-donusumu"));
    }
    let interleave = match (tail[1], count) {
        (0, 1) => Interleave::None,
        (0, _) => return Err(Corrupt("sos")),
        // With one component the interleave mode has no meaning.
        (1 | 2, 1) => Interleave::None,
        (1, _) => Interleave::Line,
        (2, _) => Interleave::Sample,
        _ => return Err(Corrupt("sos")),
    };
    Ok(ScanHeader {
        ids,
        count,
        near: u16::from(tail[0]),
        interleave,
    })
}

/// Reads the headers up to the first scan; decodes nothing.
pub fn info(data: &[u8]) -> Result<Info> {
    let mut p = Parser::new(data)?;
    let Event::Scan(scan) = p.next()? else {
        return Err(Corrupt("tarama-yok"));
    };
    let f = p.frame.as_ref().ok_or(Corrupt("sof-yok"))?;
    Ok(Info {
        width: f.width,
        height: f.height,
        precision: f.precision,
        components: f.components as u8,
        near: scan.near,
        interleave: scan.interleave,
    })
}

pub(crate) fn decode(data: &[u8], out: &mut [u16], cancelled: &dyn Fn() -> bool) -> Result<Info> {
    let mut first = info(data)?;
    let samples = u64::from(first.width) * u64::from(first.height) * u64::from(first.components);
    if out.len() as u64 != samples {
        return Err(Corrupt("boyut"));
    }
    let mut p = Parser::new(data)?;
    let mut seen = [false; MAX_COMPONENTS];
    loop {
        let scan = match p.next()? {
            Event::Scan(s) => s,
            Event::End(rest) => {
                if !rest.is_empty() {
                    return Err(Corrupt("eoi-sonrasi"));
                }
                break;
            }
        };
        let f = p.frame.as_ref().ok_or(Corrupt("sof-yok"))?;
        let mut slots = [0; MAX_COMPONENTS];
        for (slot, id) in slots.iter_mut().zip(&scan.ids[..scan.count]) {
            let i = f.ids[..f.components]
                .iter()
                .position(|x| x == id)
                .ok_or(Corrupt("bilesen"))?;
            if std::mem::replace(&mut seen[i], true) {
                return Err(Corrupt("bilesen"));
            }
            *slot = i;
        }
        let coding = Coding::new(f.precision, scan.near, p.preset)?;
        first.near = first.near.max(scan.near);
        // The entropy-coded data ends at the first `FF` followed by a byte with its top bit set.
        let end = p
            .rest
            .windows(2)
            .position(|w| w[0] == 0xFF && w[1] >= 0x80)
            .ok_or(Corrupt("eoi-yok"))?;
        let mut bits = Bits::new(&p.rest[..end]);
        decode_scan(
            &mut bits,
            &coding,
            &mut Target {
                out,
                width: f.width as usize,
                height: f.height as usize,
                stride: f.components,
                slots: &slots[..scan.count],
            },
            scan.interleave,
            cancelled,
        )?;
        bits.finish()?;
        p.rest = &p.rest[end..];
    }
    if seen[..usize::from(first.components)].iter().any(|s| !s) {
        return Err(Corrupt("eksik-bilesen"));
    }
    Ok(first)
}
