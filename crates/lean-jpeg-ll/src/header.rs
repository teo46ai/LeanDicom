//! The rules of the header check, from SOI to the end of SOS; every access is bounds-checked.

use crate::{Control, Error, Params, Point, Syntax};
use Error::{Corrupt, Unsupported};

const MAX_SEGMENTS: usize = 256;

#[derive(Clone, Copy)]
pub struct Table {
    /// Number of codes for length 1..=16.
    pub counts: [u8; 16],
    /// Symbols in code order (categories 0..=16).
    pub symbols: [u8; 17],
}

pub struct Header {
    pub entropy: usize,
    /// SOS Ss, checked by `Params::syntax` (1..=7).
    pub predictor: u8,
    pub table: Table,
}

/// DHT body. The tree must not overflow, and no code consisting entirely of ones may be used at any
/// length.
fn huffman(mut body: &[u8], tables: &mut [Option<Table>; 4]) -> Result<(), Error> {
    if body.is_empty() {
        return Err(Corrupt("dht-bos"));
    }
    while !body.is_empty() {
        let Some((head, rest)) = body.split_first_chunk::<17>() else {
            return Err(Corrupt("dht-uzunluk"));
        };
        let (class, id) = (head[0] >> 4, usize::from(head[0] & 15));
        let slot = tables.get_mut(id).filter(|_| class == 0);
        let slot = slot.ok_or(Corrupt("dht-sinif-hedef"))?;
        let mut t = Table {
            counts: [0; 16],
            symbols: [0; 17],
        };
        t.counts.copy_from_slice(&head[1..]);
        let total: usize = t.counts.iter().map(|&c| usize::from(c)).sum();
        if total == 0 || total > 17 {
            return Err(Corrupt("dht-sayi"));
        }
        let (values, rest) = rest.split_at_checked(total).ok_or(Corrupt("dht-uzunluk"))?;
        let mut seen = 0u32;
        for (to, &v) in t.symbols.iter_mut().zip(values) {
            if v > 16 || seen & (1 << v) != 0 {
                return Err(Corrupt("dht-simge"));
            }
            seen |= 1 << v;
            *to = v;
        }
        let mut code = 0u32;
        for (i, &count) in t.counts.iter().enumerate() {
            code += u32::from(count);
            if count != 0 && code >= 1 << (i + 1) {
                return Err(Corrupt("dht-agac"));
            }
            code <<= 1;
        }
        *slot = Some(t);
        body = rest;
    }
    Ok(())
}

pub fn parse(data: &[u8], p: &Params, control: &mut Control<'_>) -> Result<Header, Error> {
    if !data.starts_with(&[0xFF, 0xD8]) {
        return Err(Corrupt("soi"));
    }
    let mut at = 2;
    let mut tables: [Option<Table>; 4] = [None; 4];
    let mut component = None;
    for segment in 0..MAX_SEGMENTS {
        control.check(Point::Segment(segment))?;
        if data.get(at) != Some(&0xFF) {
            return Err(Corrupt("marker"));
        }
        while data.get(at) == Some(&0xFF) {
            at += 1;
        }
        let m = *data.get(at).ok_or(Corrupt("kesik-baslik"))?;
        if matches!(m, 0x00 | 0x01 | 0xD0..=0xD9) {
            return Err(Corrupt("beklenmeyen-marker"));
        }
        let Some([high, low]) = data.get(at + 1..at + 3) else {
            return Err(Corrupt("kesik-baslik"));
        };
        let size = usize::from(u16::from_be_bytes([*high, *low]));
        if size < 2 {
            return Err(Corrupt("segment-uzunlugu"));
        }
        let body = data
            .get(at + 3..at + 1 + size)
            .ok_or(Corrupt("kesik-baslik"))?;
        at += 1 + size;
        match m {
            0xC3 => {
                if component.is_some() {
                    return Err(Corrupt("sof"));
                }
                let [precision, h1, h0, w1, w0, count, ref rest @ ..] = *body else {
                    return Err(Corrupt("sof"));
                };
                if count == 0 || rest.len() != 3 * usize::from(count) {
                    return Err(Corrupt("sof"));
                }
                let [id, sampling, quantization] = *rest else {
                    return Err(Unsupported("bilesen"));
                };
                if !(2..=16).contains(&precision) {
                    return Err(Corrupt("hassasiyet"));
                }
                if quantization != 0 {
                    return Err(Corrupt("sof-tq"));
                }
                if sampling != 0x11 {
                    return Err(Unsupported("ornekleme"));
                }
                if precision < 8 {
                    return Err(Unsupported("hassasiyet-8-alti"));
                }
                let height = u32::from(u16::from_be_bytes([h1, h0]));
                let width = u32::from(u16::from_be_bytes([w1, w0]));
                if height == 0 {
                    return Err(Unsupported("dnl"));
                }
                if (width, height) != (p.columns, p.rows) {
                    return Err(Corrupt("boyut-celiskisi"));
                }
                if u16::from(precision) != p.bits_stored {
                    return Err(Unsupported("hassasiyet-bitsstored"));
                }
                component = Some(id);
            }
            0xC4 => huffman(body, &mut tables)?,
            0xDD => match body {
                [0, 0] => {}
                [_, _] => return Err(Unsupported("restart")),
                _ => return Err(Corrupt("dri")),
            },
            0xE0..=0xEF | 0xFE => {}
            0xC8 => return Err(Corrupt("ayrilmis-marker")),
            0xC0..=0xCF => return Err(Unsupported("sof")),
            0xDA => {
                let id = component.ok_or(Corrupt("sos-sof-yok"))?;
                let [1, selector, choice, predictor, last, approximation] = *body else {
                    return Err(match body.first() {
                        Some(2..=4) => Unsupported("tarama-bileseni"),
                        _ => Corrupt("sos"),
                    });
                };
                if selector != id || choice >> 4 > 3 || choice & 15 != 0 {
                    return Err(Corrupt("sos-secici"));
                }
                // UID together with SOS: `.70` only 1; `.57` 1–7 (0 only in hierarchical mode, 8+
                // undefined).
                match (p.syntax, predictor) {
                    (Syntax::Sv1, 1) | (Syntax::Process14, 1..=7) => {}
                    (Syntax::Sv1, _) => return Err(Corrupt("70-predictor")),
                    (Syntax::Process14, _) => return Err(Corrupt("predictor")),
                }
                if last != 0 || approximation >> 4 != 0 {
                    return Err(Corrupt("sos-parametre"));
                }
                if approximation != 0 {
                    return Err(Unsupported("point-transform"));
                }
                let table = tables.get(usize::from(choice >> 4)).copied().flatten();
                return Ok(Header {
                    entropy: at,
                    predictor,
                    table: table.ok_or(Corrupt("dht-eksik"))?,
                });
            }
            _ => return Err(Unsupported("marker")),
        }
    }
    Err(Corrupt("segment-sayisi"))
}
