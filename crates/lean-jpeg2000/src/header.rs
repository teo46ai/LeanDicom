//! Reads the headers of a raw JPEG 2000 codestream (ITU-T T.800 | ISO/IEC 15444-1, Annex A) before
//! any decoder sees it. The decoder behind this crate has no limit for memory or work, so
//! everything that decides about them is bounded here.

use crate::{Reject, Result};
use Reject::{Corrupt, Unsupported};

/// What the codestream states about itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    pub width: u32,
    pub height: u32,
    pub components: u8,
    pub precision: u8,
    pub signed: bool,
    /// Reversible wavelet without quantization. A codestream cut short by its encoder says so too:
    /// this alone does not prove that nothing was lost.
    pub reversible: bool,
    /// The multiple component transformation (RCT or ICT) was applied; the decoder undoes it.
    pub transformed: bool,
    pub layers: u16,
    pub tiles: u32,
    /// Estimate of the working memory of the decoder in bytes.
    pub scratch: u64,
}

const MAX_TILES: u64 = 4096;
const MAX_LAYERS: u16 = 256;
/// Code blocks × layers and precincts are what small files can claim in absurd numbers.
const MAX_PARTS: u64 = 1 << 22;

fn be16(b: &[u8], at: usize) -> Result<u16> {
    match b.get(at..at + 2) {
        Some([a, b]) => Ok(u16::from_be_bytes([*a, *b])),
        _ => Err(Corrupt("segment")),
    }
}

fn be32(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from(be16(b, at)?) << 16 | u32::from(be16(b, at + 2)?))
}

struct Size {
    width: u32,
    height: u32,
    tile: (u32, u32),
    components: u8,
    precision: u8,
    signed: bool,
}

struct Style {
    layers: u16,
    transformed: bool,
    levels: u8,
    /// Code block size as powers of two.
    block: (u32, u32),
    reversible: bool,
    /// Smallest precinct as powers of two; 15 stands for "none".
    precinct: (u32, u32),
}

fn size(b: &[u8]) -> Result<Size> {
    let caps = be16(b, 0)?;
    if caps & 0xC000 != 0 {
        // Bit 15: extensions of Part 2, bit 14: extended capabilities (Part 15, HTJ2K).
        return Err(Unsupported("part-2-veya-htj2k"));
    }
    let v = |i: usize| be32(b, 2 + 4 * i);
    let (x1, y1, x0, y0) = (v(0)?, v(1)?, v(2)?, v(3)?);
    let (tw, th, tx, ty) = (v(4)?, v(5)?, v(6)?, v(7)?);
    let n = be16(b, 34)?;
    let parts = b.get(36..).unwrap_or(&[]);
    if n == 0 || parts.len() != usize::from(n) * 3 || tw == 0 || th == 0 || x1 == 0 || y1 == 0 {
        return Err(Corrupt("siz"));
    }
    if x0 != 0 || y0 != 0 || tx != 0 || ty != 0 {
        return Err(Unsupported("kaydirilmis-izgara"));
    }
    if n != 1 && n != 3 {
        return Err(Unsupported("bilesen-sayisi"));
    }
    let [depth, ..] = *parts else {
        return Err(Corrupt("siz"));
    };
    for c in parts.as_chunks::<3>().0 {
        if c[1] != 1 || c[2] != 1 {
            return Err(Unsupported("alt-ornekleme"));
        }
        if c[0] != depth {
            return Err(Unsupported("farkli-bilesenler"));
        }
    }
    let precision = (depth & 0x7F) + 1;
    if precision > 16 {
        return Err(Unsupported("hassasiyet"));
    }
    Ok(Size {
        width: x1,
        height: y1,
        tile: (tw.min(x1), th.min(y1)),
        components: n as u8,
        precision,
        signed: depth & 0x80 != 0,
    })
}

fn style(b: &[u8]) -> Result<Style> {
    let [
        s,
        order,
        l1,
        l0,
        mct,
        levels,
        w,
        h,
        passes,
        wavelet,
        precincts @ ..,
    ] = b
    else {
        return Err(Corrupt("cod"));
    };
    let layers = u16::from_be_bytes([*l1, *l0]);
    if *order > 4 || layers == 0 || *mct > 1 || *levels > 32 || *wavelet > 1 {
        return Err(Corrupt("cod"));
    }
    if passes & 0xC0 != 0 {
        return Err(Unsupported("part-2-veya-htj2k"));
    }
    let block = (u32::from(*w) + 2, u32::from(*h) + 2);
    if block.0 > 10 || block.1 > 10 || block.0 + block.1 > 12 {
        return Err(Corrupt("cod"));
    }
    if layers > MAX_LAYERS {
        return Err(Unsupported("katman-sayisi"));
    }
    let mut precinct = (15, 15);
    if s & 1 != 0 {
        if precincts.len() != usize::from(*levels) + 1 {
            return Err(Corrupt("cod"));
        }
        for p in precincts {
            precinct.0 = precinct.0.min(u32::from(p & 15));
            precinct.1 = precinct.1.min(u32::from(p >> 4));
        }
    } else if !precincts.is_empty() {
        return Err(Corrupt("cod"));
    }
    Ok(Style {
        layers,
        transformed: *mct == 1,
        levels: *levels,
        block,
        reversible: *wavelet == 1,
        precinct,
    })
}

/// Upper bound for the pieces a tile grid, the code blocks and the precincts cut the image into.
fn pieces(z: &Size, s: &Style) -> (u64, u64, u64) {
    let across = |full: u32, tile: u32| u64::from(full.div_ceil(tile));
    let tiles = across(z.width, z.tile.0) * across(z.height, z.tile.1);
    let levels = u64::from(s.levels) + 1;
    let per_tile = |a: u32, b: u32| {
        // One more on each side for a grid that does not start at the edge of the tile, on every
        // resolution level.
        (u64::from(z.tile.0 >> a.min(31)) + 2 * levels)
            * (u64::from(z.tile.1 >> b.min(31)) + 2 * levels)
    };
    let c = u64::from(z.components);
    (
        tiles,
        tiles
            .saturating_mul(per_tile(s.block.0, s.block.1))
            .saturating_mul(c),
        // The precinct is given on its own, reduced level; as if all lay on the full one.
        tiles
            .saturating_mul(per_tile(s.precinct.0, s.precinct.1))
            .saturating_mul(c),
    )
}

/// Checks the headers of the image and of every tile part.
pub(crate) fn info(data: &[u8]) -> Result<Info> {
    if data.starts_with(&[0, 0, 0, 0x0C, b'j', b'P', b' ', b' ']) {
        return Err(Unsupported("jp2-dosyasi"));
    }
    if !data.starts_with(&[0xFF, 0x4F, 0xFF, 0x51]) {
        return Err(Corrupt("soc"));
    }
    let segment = |at: usize| -> Result<(u8, &[u8], usize)> {
        let marker = be16(data, at)?;
        if marker < 0xFF01 {
            return Err(Corrupt("isaretci"));
        }
        let n = usize::from(be16(data, at + 2)?);
        let body = n
            .checked_sub(2)
            .and_then(|n| data.get(at + 4..at + 4 + n))
            .ok_or(Corrupt("segment"))?;
        Ok((marker as u8, body, at + 4 + body.len()))
    };
    let (mut at, mut siz, mut cod, mut quantized) = (2, None, None, None);
    // Main header.
    while be16(data, at)? != 0xFF90 {
        let (marker, body, next) = segment(at)?;
        at = next;
        match marker {
            0x51 if siz.is_none() => siz = Some(size(body)?),
            0x52 if cod.is_none() => cod = Some(style(body)?),
            0x5C if quantized.is_none() => {
                quantized = Some(body.first().ok_or(Corrupt("qcd"))? & 31 != 0);
            }
            0x51 | 0x52 | 0x5C => return Err(Corrupt("tekrar")),
            0x50 => return Err(Unsupported("part-2-veya-htj2k")),
            0x5F => return Err(Unsupported("ilerleme-degisimi")),
            0x5E => return Err(Unsupported("ilgi-bolgesi")),
            0x53 | 0x5D => return Err(Unsupported("bilesene-ozel-kodlama")),
            0x60 => return Err(Unsupported("paketlenmis-basliklar")),
            // TLM, PLM, CRG, COM: nothing that changes the decoding.
            0x55 | 0x57 | 0x63 | 0x64 => {}
            _ => return Err(Corrupt("isaretci")),
        }
    }
    let (z, s) = (siz.ok_or(Corrupt("siz"))?, cod.ok_or(Corrupt("cod"))?);
    let quantized = quantized.ok_or(Corrupt("qcd"))?;
    if s.transformed && z.components != 3 {
        return Err(Corrupt("bilesen-donusumu"));
    }
    if s.reversible && quantized {
        return Err(Corrupt("nicemleme"));
    }
    let (tiles, blocks, precincts) = pieces(&z, &s);
    if tiles > MAX_TILES {
        return Err(Unsupported("karo-sayisi"));
    }
    if blocks.saturating_mul(u64::from(s.layers)) > MAX_PARTS
        || precincts.saturating_mul(u64::from(s.layers)) > MAX_PARTS
    {
        return Err(Unsupported("parca-sayisi"));
    }
    // Tile parts: their headers may only hold what does not change the coding.
    let mut seen = vec![false; tiles as usize];
    loop {
        let start = at;
        match be16(data, at)? {
            0xFF90 => {}
            0xFFD9 if at + 2 == data.len() => break,
            0xFFD9 => return Err(Corrupt("eoc-sonrasi")),
            _ => return Err(Corrupt("isaretci")),
        }
        let (_, body, next) = segment(at)?;
        if body.len() != 8 {
            return Err(Corrupt("sot"));
        }
        let (tile, length) = (usize::from(be16(body, 0)?), be32(body, 2)? as usize);
        *seen.get_mut(tile).ok_or(Corrupt("sot"))? = true;
        at = next;
        while be16(data, at)? != 0xFF93 {
            let (marker, _, next) = segment(at)?;
            match marker {
                0x58 | 0x64 => at = next,
                0x52 | 0x53 | 0x5C | 0x5D | 0x5E | 0x5F | 0x61 => {
                    return Err(Unsupported("karoya-ozel-kodlama"));
                }
                _ => return Err(Corrupt("isaretci")),
            }
        }
        at += 2;
        let end = if length == 0 {
            // The last tile part may leave its length out; it ends at EOC.
            data.len() - 2
        } else {
            start.checked_add(length).ok_or(Corrupt("sot"))?
        };
        if end < at || end > data.len() {
            return Err(Corrupt("sot"));
        }
        at = end;
    }
    if seen.iter().any(|s| !s) {
        return Err(Corrupt("eksik-karo"));
    }
    let samples = u64::from(z.width) * u64::from(z.height) * u64::from(z.components);
    Ok(Info {
        width: z.width,
        height: z.height,
        components: z.components,
        precision: z.precision,
        signed: z.signed,
        reversible: s.reversible,
        transformed: s.transformed,
        layers: s.layers,
        tiles: tiles as u32,
        scratch: samples * 20
            + blocks * (256 + 32 * u64::from(s.layers))
            + precincts * 1024
            + (1 << 20),
    })
}
