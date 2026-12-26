//! Bit store, three Huffman paths and end of stream. No path invents a missing bit: bits not in the
//! store look like zeros only in lookahead; consuming them is an error.

use crate::Error;
use crate::header::Table;
use Error::{Corrupt, Memory, Unsupported};

/// Entropy bits, MSB-aligned. Stops at a marker or at the end of the buffer.
pub struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    buffer: u64,
    have: u32,
    wide: bool,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8], at: usize, wide: bool) -> Self {
        Self {
            data,
            at,
            buffer: 0,
            have: 0,
            wide,
        }
    }

    /// Tries to keep at least 32 bits in the store (one symbol needs at most 16 + 15 bits).
    #[inline(always)]
    fn fill(&mut self) {
        if self.have >= 32 {
            return;
        }
        if self.wide {
            let next = self.data.get(self.at..).and_then(<[u8]>::first_chunk::<4>);
            if let Some(&chunk) = next {
                let v = u32::from_be_bytes(chunk);
                let inverted = !v;
                // Does `v` contain an FF byte?
                if inverted.wrapping_sub(0x0101_0101) & v & 0x8080_8080 == 0 {
                    self.buffer |= u64::from(v) << (32 - self.have);
                    self.have += 32;
                    self.at += 4;
                    return;
                }
            }
        }
        self.fill_bytes();
    }

    fn fill_bytes(&mut self) {
        while self.have <= 56 {
            let Some(&b) = self.data.get(self.at) else {
                return;
            };
            if b == 0xFF {
                if self.data.get(self.at + 1) != Some(&0) {
                    return;
                }
                self.at += 1;
            }
            self.at += 1;
            self.buffer |= u64::from(b) << (56 - self.have);
            self.have += 8;
        }
    }

    /// Consumes `n` bits; 0 ≤ n ≤ 31.
    #[inline(always)]
    fn consume(&mut self, n: u32) -> Result<(), Error> {
        if n > self.have {
            return Err(Corrupt("entropi-kesik"));
        }
        self.buffer <<= n;
        self.have -= n;
        Ok(())
    }

    #[inline(always)]
    fn peek16(&self) -> u32 {
        (self.buffer >> 48) as u32
    }

    /// Reads magnitude bits equal to the category and applies T.81 F.12 EXTEND; for 16 there are no
    /// bits (32768).
    #[inline(always)]
    fn extend(&mut self, category: u32) -> Result<u16, Error> {
        match category {
            0 => Ok(0),
            16 => Ok(0x8000),
            t => {
                if t > self.have {
                    return Err(Corrupt("entropi-kesik"));
                }
                let v = (self.buffer >> (64 - t)) as i32;
                self.consume(t)?;
                let value = if v < 1 << (t - 1) {
                    v - (1 << t) + 1
                } else {
                    v
                };
                Ok(value as u16)
            }
        }
    }
}

pub trait Difference {
    /// Difference of the next sample, mod 2^16.
    fn difference(&self, bits: &mut Bits<'_>) -> Result<u16, Error>;
}

/// Annex C: for each length, the smallest code, the count and the index of the first symbol.
pub struct Canonical {
    first: [u32; 16],
    count: [u32; 16],
    index: [u32; 16],
    symbols: [u8; 17],
}

impl Canonical {
    pub fn new(t: &Table) -> Self {
        let mut out = Self {
            first: [0; 16],
            count: [0; 16],
            index: [0; 16],
            symbols: t.symbols,
        };
        let (mut code, mut next) = (0, 0);
        for (i, &n) in t.counts.iter().enumerate() {
            (out.first[i], out.count[i], out.index[i]) = (code, n.into(), next);
            next += u32::from(n);
            code = (code + u32::from(n)) << 1;
        }
        out
    }

    /// Is the `length`-bit `code` defined at this length?
    #[inline(always)]
    fn at(&self, length: usize, code: u32) -> Option<u32> {
        let offset = code.checked_sub(*self.first.get(length - 1)?)?;
        if offset >= *self.count.get(length - 1)? {
            return None;
        }
        let symbol = self
            .symbols
            .get((*self.index.get(length - 1)? + offset) as usize)?;
        Some((*symbol).into())
    }
}

impl Difference for Canonical {
    /// F.2.2.3 DECODE: tries the lengths in order by adding bits.
    fn difference(&self, bits: &mut Bits<'_>) -> Result<u16, Error> {
        bits.fill();
        let mut code = 0;
        for length in 1..=16 {
            if bits.have == 0 {
                return Err(Corrupt("entropi-kesik"));
            }
            code = code << 1 | (bits.buffer >> 63) as u32;
            bits.consume(1)?;
            if let Some(category) = self.at(length, code) {
                bits.fill();
                return bits.extend(category);
            }
        }
        Err(Corrupt("gecersiz-kod"))
    }
}

/// `L`-bit prefix table. Entry: bits 0..8 are the bits to consume, 8..13 the category, 15
/// 'difference ready', 16..32 the difference. 0 = no code ends with this prefix.
pub struct Lookup<const L: u32, const DIFF: bool> {
    table: Vec<u32>,
    long: Canonical,
}

const READY: u32 = 1 << 15;

impl<const L: u32, const DIFF: bool> Lookup<L, DIFF> {
    pub fn new(t: &Table) -> Result<Self, Error> {
        if !(1..=16).contains(&L) {
            return Err(Unsupported("tablo-genisligi"));
        }
        let mut table = Vec::new();
        table.try_reserve_exact(1 << L).map_err(|_| Memory)?;
        table.resize(1usize << L, 0u32);
        let long = Canonical::new(t);
        for (prefix, entry) in table.iter_mut().enumerate() {
            let prefix = prefix as u32;
            for length in 1..=L {
                let Some(category) = long.at(length as usize, prefix >> (L - length)) else {
                    continue;
                };
                *entry = length | category << 8;
                let extra = if category == 16 { 0 } else { category };
                if DIFF && length + extra <= L {
                    let v = (prefix >> (L - length - extra) & ((1 << extra) - 1)) as i32;
                    let value = match category {
                        0 => 0,
                        16 => 32768,
                        _ if v < 1 << (category - 1) => v - (1 << category) + 1,
                        _ => v,
                    };
                    *entry = (length + extra) | READY | u32::from(value as u16) << 16;
                }
                break;
            }
        }
        Ok(Self { table, long })
    }

    /// Codes longer than `L`: same canonical bounds, on the 16-bit lookahead.
    #[cold]
    fn slow(&self, bits: &mut Bits<'_>) -> Result<u16, Error> {
        let peek = bits.peek16();
        for length in L + 1..=16 {
            if let Some(category) = self.long.at(length as usize, peek >> (16 - length)) {
                bits.consume(length)?;
                return bits.extend(category);
            }
        }
        Err(Corrupt(if bits.have < 16 {
            "entropi-kesik"
        } else {
            "gecersiz-kod"
        }))
    }
}

impl<const L: u32, const DIFF: bool> Difference for Lookup<L, DIFF> {
    #[inline(always)]
    fn difference(&self, bits: &mut Bits<'_>) -> Result<u16, Error> {
        bits.fill();
        let entry = self
            .table
            .get((bits.buffer >> (64 - L)) as usize)
            .copied()
            .unwrap_or(0);
        if entry == 0 {
            return self.slow(bits);
        }
        bits.consume(entry & 0xFF)?;
        if DIFF && entry & READY != 0 {
            return Ok((entry >> 16) as u16);
        }
        bits.extend(entry >> 8 & 0x1F)
    }
}

/// After the last sample: at most 7 one-bits, (`FF` fill) EOI, at most one DICOM `00` pad.
pub fn end(bits: &mut Bits<'_>) -> Result<(), Error> {
    bits.fill_bytes();
    if bits.have >= 8 {
        return Err(Corrupt("fazla-veri"));
    }
    if bits.have > 0 && bits.buffer >> (64 - bits.have) != (1 << bits.have) - 1 {
        return Err(Corrupt("bit-dolgusu"));
    }
    let data = bits.data;
    let mut at = bits.at;
    if data.get(at) != Some(&0xFF) {
        return Err(Corrupt("eoi-yok"));
    }
    while data.get(at) == Some(&0xFF) {
        at += 1;
    }
    match data.get(at) {
        Some(0xD9) => {}
        Some(0xD0..=0xD7) => return Err(Corrupt("restart-beklenmiyor")),
        Some(0xDA | 0xC4) => return Err(Unsupported("cok-tarama")),
        Some(0xDC) => return Err(Unsupported("dnl")),
        None => return Err(Corrupt("eoi-yok")),
        _ => return Err(Corrupt("marker")),
    }
    let odd = (at + 1) % 2 == 1;
    match data.get(at + 1..).unwrap_or_default() {
        [] => Ok(()),
        [0] if odd => Ok(()),
        [b] if odd && *b != 0 => Err(Unsupported("dolgu-bayti")),
        _ => Err(Corrupt("eoi-sonrasi")),
    }
}
