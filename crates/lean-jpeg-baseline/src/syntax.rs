//! Header and entropy syntax, moved from the checker. The tables, the bit reader and the block syntax
//! are shared with `color`; the frame and scan rules here are those of the gray profile.
//!
//! Scope: SOF0, P=8, single component, 1×1 sampling, single sequential scan, Huffman, no restart.
//! Works on an immutable byte slice; repairs nothing and invents no missing bits. The same block
//! walk carries both the check (`STORE = false`) and coefficient extraction (`STORE = true`); there
//! is no intermediate buffer.

use std::fmt;

/// Same edge limit as the earlier check.
pub const MAX_SIDE: u16 = 8192;
/// Same compressed-size limit as the earlier check.
pub const MAX_COMPRESSED: usize = 256 << 20;
/// Representable limit of the DC value for 8-bit baseline (F.1.2.1, category ≤ 11). The true range
/// of the forward DCT (±1024) is narrower; here the widest value the table allows is used.
pub const DC_LIMIT: i32 = 2047;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    /// Recognized profile that may be valid but is outside scope.
    Unsupported(&'static str),
    /// Syntax or completeness violation.
    Corrupt(&'static str),
    /// Source limit, or a mismatch with the buffer the caller provided.
    Limit(&'static str),
    Cancelled,
}

impl fmt::Display for Reject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(w) => write!(f, "kapsam-disi:{w}"),
            Self::Corrupt(w) => write!(f, "bozuk:{w}"),
            Self::Limit(w) => write!(f, "limit:{w}"),
            Self::Cancelled => f.write_str("iptal"),
        }
    }
}

use Reject::{Corrupt, Limit, Unsupported};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    pub width: u16,
    pub height: u16,
    pub blocks: u64,
    /// Bytes after the SOS header (including EOI).
    pub entropy_bytes: usize,
}

/// Canonical Huffman table (T.81 Annex C, F.2.2.3): 8-bit fast lookup plus maxcode for long codes.
pub(crate) struct Huffman {
    /// (length, value); length 0: no code of 8 bits or fewer starts with these 8 bits.
    fast: [(u8, u8); 256],
    /// `maxcode[l]`: the largest code of length `l`; -1 if none.
    maxcode: [i32; 17],
    /// `values[valptr[l] + kod]`.
    valptr: [i32; 17],
    values: [u8; 256],
    count: usize,
}

impl Huffman {
    fn build(counts: &[u8; 16], values: &[u8]) -> Result<Box<Self>, Reject> {
        let mut h = Box::new(Self {
            fast: [(0, 0); 256],
            maxcode: [-1; 17],
            valptr: [0; 17],
            values: [0; 256],
            count: values.len(),
        });
        h.values[..values.len()].copy_from_slice(values);
        let (mut code, mut k) = (0u32, 0usize);
        for l in 1..=16usize {
            let n = u32::from(counts[l - 1]);
            if n > 0 {
                // C: codes must fit in l bits; the all-ones l-bit code is reserved for longer
                // codes.
                if code + n > 1 << l {
                    return Err(Corrupt("huffman-agaci"));
                }
                if code + n == 1 << l {
                    return Err(Corrupt("huffman-tum-bir"));
                }
                h.valptr[l] = k as i32 - code as i32;
                for i in 0..n {
                    let c = code + i;
                    if l <= 8 {
                        let free = 8 - l;
                        for j in 0..1u32 << free {
                            h.fast[((c << free) | j) as usize] = (l as u8, values[k + i as usize]);
                        }
                    }
                }
                h.maxcode[l] = (code + n - 1) as i32;
                code += n;
                k += n as usize;
            }
            code <<= 1;
        }
        Ok(h)
    }

    /// Whether the table holds any code.
    pub(crate) fn usable(&self) -> bool {
        self.count > 0
    }

    fn decode(&self, bits: &mut Bits<'_>) -> Result<u8, Reject> {
        let (peek, avail) = bits.peek16()?;
        let (mut len, mut value) = self.fast[(peek >> 8) as usize];
        if len == 0 {
            let found = (9..=16).find(|&l| (peek >> (16 - l)) as i32 <= self.maxcode[l]);
            let Some(l) = found else {
                return Err(Corrupt("gecersiz-kod"));
            };
            len = l as u8;
            value = self.values[(self.valptr[l] + (peek >> (16 - l)) as i32) as usize];
        }
        // Zero-padded lookahead: if the code is not completed by real bits, the data is incomplete.
        if u32::from(len) > avail {
            return Err(bits.short());
        }
        bits.skip(u32::from(len));
        Ok(value)
    }
}

/// Entropy bit reader: FF00 is removed, stops at a marker; no missing bit is invented.
pub(crate) struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    /// Valid bits, left-aligned.
    acc: u64,
    n: u32,
    /// (next position after the marker code, code).
    marker: Option<(usize, u8)>,
}

impl<'a> Bits<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            acc: 0,
            n: 0,
            marker: None,
        }
    }

    fn fill(&mut self) -> Result<(), Reject> {
        while self.n <= 56 && self.marker.is_none() {
            let Some(&b) = self.data.get(self.pos) else {
                return Ok(());
            };
            if b != 0xFF {
                self.acc |= u64::from(b) << (56 - self.n);
                self.n += 8;
                self.pos += 1;
                continue;
            }
            match self.data.get(self.pos + 1) {
                None => return Ok(()),
                Some(0) => {
                    self.acc |= 0xFF << (56 - self.n);
                    self.n += 8;
                    self.pos += 2;
                    continue;
                }
                Some(_) => {}
            }
            // B.1.1.2: FF fill bytes before a marker; a 00 following them is not data, it is a
            // violation.
            let mut q = self.pos + 1;
            while self.data.get(q) == Some(&0xFF) {
                q += 1;
            }
            match self.data.get(q) {
                None => return Ok(()),
                Some(0) => return Err(Corrupt("ff-dolgu-veride")),
                Some(&c) => self.marker = Some((q + 1, c)),
            }
        }
        Ok(())
    }

    /// Reason when the required bits are missing.
    fn short(&self) -> Reject {
        match self.marker {
            Some((_, 0xD9)) => Corrupt("eksik-veri"),
            Some((_, 0xD0..=0xD7)) => Corrupt("beklenmeyen-rst"),
            Some(_) => Corrupt("erken-marker"),
            None => Corrupt("eoi-yok"),
        }
    }

    fn peek16(&mut self) -> Result<(u32, u32), Reject> {
        if self.n < 16 {
            self.fill()?;
        }
        Ok(((self.acc >> 48) as u32, self.n))
    }

    fn skip(&mut self, k: u32) {
        self.acc <<= k;
        self.n -= k;
    }

    fn take(&mut self, k: u32) -> Result<u32, Reject> {
        if k == 0 {
            return Ok(0);
        }
        if self.n < k {
            self.fill()?;
            if self.n < k {
                return Err(self.short());
            }
        }
        let v = (self.acc >> (64 - k)) as u32;
        self.skip(k);
        Ok(v)
    }

    /// The rest of a partial byte is 1 bits, and no whole byte follows before the next marker.
    fn align(&mut self) -> Result<(), Reject> {
        let pad = self.n % 8;
        if pad > 0 && self.take(pad)? != (1 << pad) - 1 {
            return Err(Corrupt("dolgu"));
        }
        self.fill()?;
        if self.n > 0 {
            return Err(Corrupt("fazla-veri"));
        }
        Ok(())
    }

    /// Passes the restart marker RST`m`; any other marker, or none, is an error.
    pub(crate) fn restart(&mut self, m: u8) -> Result<(), Reject> {
        self.align()?;
        match self.marker {
            Some((end, c)) if c == 0xD0 + m => {
                (self.pos, self.marker, self.acc) = (end, None, 0);
                Ok(())
            }
            Some((_, 0xD0..=0xD7)) => Err(Corrupt("rst-sirasi")),
            Some(_) => Err(Corrupt("rst-yok")),
            None => Err(Corrupt("eoi-yok")),
        }
    }

    /// Ends the scan; the position of the marker that follows it.
    pub(crate) fn end_of_scan(&mut self) -> Result<usize, Reject> {
        self.align()?;
        match self.marker {
            None => Err(Corrupt("eoi-yok")),
            Some((_, 0xD0..=0xD7)) => Err(Corrupt("beklenmeyen-rst")),
            Some((_, 0xDC)) => Err(Unsupported("dnl")),
            Some((end, _)) => Ok(end - 2),
        }
    }
}

/// F.2.2.1 EXTEND: a `size`-bit magnitude → signed value.
fn extend(v: u32, size: u32) -> i32 {
    if size == 0 {
        0
    } else if v < 1 << (size - 1) {
        v as i32 - (1 << size) + 1
    } else {
        v as i32
    }
}

/// F.2.2: syntax of one 8×8 block. If `STORE`, coefficients are written into `coef` in zigzag order
/// (`coef` must be zeroed by the caller). The DC difference accumulates and is bounded in both
/// modes.
pub(crate) fn block<const STORE: bool>(
    bits: &mut Bits<'_>,
    dc: &Huffman,
    ac: &Huffman,
    pred: &mut i32,
    coef: &mut [i32; 64],
) -> Result<(), Reject> {
    let size = u32::from(dc.decode(bits)?); // ≤ 11: checked in the table definition
    let diff = extend(bits.take(size)?, size); // |diff| ≤ 2047
    *pred += diff; // |pred| ≤ DC_LIMIT was ensured in the previous step: no overflow
    if !(-DC_LIMIT..=DC_LIMIT).contains(pred) {
        return Err(Corrupt("dc-aralik"));
    }
    if STORE {
        coef[0] = *pred;
    }
    let mut k = 1u32;
    while k < 64 {
        let rs = ac.decode(bits)?;
        let (run, size) = (u32::from(rs >> 4), u32::from(rs & 15));
        if size == 0 {
            if run == 0 {
                return Ok(()); // EOB
            }
            // ZRL (other run values were rejected in the table definition): a coefficient must
            // follow in this block, i.e. at least one position must remain after 16 zeros.
            k += 16;
            if k > 63 {
                return Err(Corrupt("zrl-tasma"));
            }
            continue;
        }
        k += run;
        if k > 63 {
            return Err(Corrupt("ac-tasma"));
        }
        let raw = bits.take(size)?; // size ≤ 10: |value| ≤ 1023
        if STORE && let Some(c) = coef.get_mut(k as usize) {
            *c = extend(raw, size);
        }
        k += 1;
    }
    Ok(()) // last coefficient at position 63: no EOB needed
}

/// After the last block: the rest of the partial byte is 1 padding, no extra full byte, a real EOI,
/// nothing after it.
fn finish(bits: &mut Bits<'_>) -> Result<(), Reject> {
    bits.align()?;
    match bits.marker {
        None => Err(Corrupt("eoi-yok")),
        Some((end, 0xD9)) if end == bits.data.len() => Ok(()),
        Some((_, 0xD9)) => Err(Corrupt("eoi-sonrasi")),
        Some((_, 0xD0..=0xD7)) => Err(Corrupt("beklenmeyen-rst")),
        Some((_, 0xDC)) => Err(Unsupported("dnl")),
        Some((_, 0xDA)) => Err(Corrupt("ikinci-tarama")),
        Some(_) => Err(Corrupt("tarama-sonrasi-marker")),
    }
}

#[derive(Clone, Copy)]
struct Frame {
    x: u16,
    y: u16,
    id: u8,
    tq: u8,
}

pub(crate) fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

fn sof0(b: &[u8]) -> Result<Frame, Reject> {
    if b.len() < 6 || b.len() != 6 + 3 * usize::from(b[5]) {
        return Err(Corrupt("sof-boyu"));
    }
    let (p, y, x, nf) = (b[0], be16(&b[1..]), be16(&b[3..]), b[5]);
    if p != 8 {
        return Err(Corrupt("sof0-hassasiyet"));
    }
    if nf == 0 {
        return Err(Corrupt("sof-bilesen"));
    }
    if nf != 1 {
        return Err(Unsupported("renk-cok-bilesen"));
    }
    let (id, h, v, tq) = (b[6], b[7] >> 4, b[7] & 15, b[8]);
    if !(1..=4).contains(&h) || !(1..=4).contains(&v) || tq > 3 {
        return Err(Corrupt("sof-bilesen"));
    }
    if (h, v) != (1, 1) {
        return Err(Unsupported("ornekleme"));
    }
    if y == 0 {
        return Err(Unsupported("dnl"));
    }
    if x == 0 {
        return Err(Corrupt("boyut"));
    }
    if x > MAX_SIDE || y > MAX_SIDE {
        return Err(Limit("boyut-tavani"));
    }
    Ok(Frame { x, y, id, tq })
}

/// Defined quantization table: (Pq, values in zigzag order).
pub(crate) type Quant = Option<(u8, [u16; 64])>;

/// B.2.4.1.
pub(crate) fn dqt(mut b: &[u8], q: &mut [Quant; 4]) -> Result<(), Reject> {
    if b.is_empty() {
        return Err(Corrupt("dqt"));
    }
    while let Some((&pt, rest)) = b.split_first() {
        let (pq, tq) = (pt >> 4, pt & 15);
        if pq > 1 || tq > 3 {
            return Err(Corrupt("dqt"));
        }
        let size = 64 * (usize::from(pq) + 1);
        let Some(raw) = rest.get(..size) else {
            return Err(Corrupt("dqt-boyu"));
        };
        let mut values = [0u16; 64];
        for (k, v) in values.iter_mut().enumerate() {
            *v = if pq == 0 {
                u16::from(raw[k])
            } else {
                be16(&raw[2 * k..])
            };
        }
        if values.contains(&0) {
            return Err(Corrupt("dqt-sifir"));
        }
        q[usize::from(tq)] = Some((pq, values));
        b = &rest[size..];
    }
    Ok(())
}

pub(crate) type Tables = [[Option<Box<Huffman>>; 4]; 2];

/// B.2.4.2 and F.1.2: for 8-bit baseline the DC category is ≤ 11, AC size 1–10 or EOB/ZRL.
pub(crate) fn dht(mut b: &[u8], t: &mut Tables) -> Result<(), Reject> {
    if b.is_empty() {
        return Err(Corrupt("dht"));
    }
    while let Some((&tcth, rest)) = b.split_first() {
        let (tc, th) = (tcth >> 4, tcth & 15);
        if tc > 1 || th > 3 {
            return Err(Corrupt("dht"));
        }
        let Some(counts) = rest.get(..16) else {
            return Err(Corrupt("dht-boyu"));
        };
        let counts: [u8; 16] = counts.try_into().expect("16");
        let total: usize = counts.iter().map(|&c| usize::from(c)).sum();
        if total > 256 {
            return Err(Corrupt("dht"));
        }
        let Some(values) = rest.get(16..16 + total) else {
            return Err(Corrupt("dht-boyu"));
        };
        for &v in values {
            let (run, size) = (v >> 4, v & 15);
            let ok = if tc == 0 {
                v <= 11
            } else {
                (1..=10).contains(&size) || (size == 0 && (run == 0 || run == 15))
            };
            if !ok {
                return Err(Corrupt(if tc == 0 { "dc-simge" } else { "ac-simge" }));
            }
        }
        t[usize::from(tc)][usize::from(th)] = Some(Huffman::build(&counts, values)?);
        b = &rest[16 + total..];
    }
    Ok(())
}

/// Header verified up to SOS: selected tables and entropy segment.
pub(crate) struct Parsed<'a> {
    frame: Frame,
    dc: Box<Huffman>,
    ac: Box<Huffman>,
    /// The component's quantization table, in zigzag order (Pq = 0).
    pub(crate) quant: [u16; 64],
    entropy: &'a [u8],
}

impl Parsed<'_> {
    pub(crate) fn info(&self) -> Info {
        Info {
            width: self.frame.x,
            height: self.frame.y,
            blocks: u64::from(self.frame.x.div_ceil(8)) * u64::from(self.frame.y.div_ceil(8)),
            entropy_bytes: self.entropy.len(),
        }
    }
}

/// The next marker at `pos` with the body of its segment; `pos` moves behind it. EOI has no body.
pub(crate) fn segment<'a>(data: &'a [u8], pos: &mut usize) -> Result<(u8, &'a [u8]), Reject> {
    if data.get(*pos) != Some(&0xFF) {
        return Err(Corrupt(if *pos >= data.len() {
            "baslik-kesik"
        } else {
            "marker-bekleniyor"
        }));
    }
    while data.get(*pos + 1) == Some(&0xFF) {
        *pos += 1;
    }
    let Some(&code) = data.get(*pos + 1) else {
        return Err(Corrupt("baslik-kesik"));
    };
    *pos += 2;
    match code {
        0xD8 => return Err(Corrupt("ikinci-soi")),
        0xD9 => return Ok((code, &[])),
        0x00 | 0x01 | 0xD0..=0xD7 => return Err(Corrupt("beklenmeyen-marker")),
        _ => {}
    }
    let Some(len) = data.get(*pos..*pos + 2).map(be16) else {
        return Err(Corrupt("baslik-kesik"));
    };
    if len < 2 {
        return Err(Corrupt("segment-boyu"));
    }
    let end = *pos + usize::from(len);
    let Some(body) = data.get(*pos + 2..end) else {
        return Err(Corrupt("baslik-kesik"));
    };
    *pos = end;
    Ok((code, body))
}

/// Verifies the headers including SOS. `cancel` is asked in every segment. Allocation: tables (at
/// most 8 live Huffman tables); input is not copied.
pub(crate) fn parse<'a>(data: &'a [u8], cancel: &dyn Fn() -> bool) -> Result<Parsed<'a>, Reject> {
    if data.len() > MAX_COMPRESSED {
        return Err(Limit("sikistirilmis-tavan"));
    }
    if !data.starts_with(&[0xFF, 0xD8]) {
        return Err(Corrupt("soi"));
    }
    let mut pos = 2;
    let mut tables: Tables = Default::default();
    let mut quant: [Quant; 4] = [None; 4];
    let mut frame: Option<Frame> = None;
    loop {
        if cancel() {
            return Err(Reject::Cancelled);
        }
        let (code, body) = segment(data, &mut pos)?;
        if code == 0xD9 {
            return Err(Corrupt("tarama-yok"));
        }
        let sof = matches!(code, 0xC0..=0xCF if code != 0xC4 && code != 0xC8 && code != 0xCC);
        if sof && frame.is_some() {
            return Err(Corrupt("ikinci-sof"));
        }
        match code {
            0xE0..=0xEF | 0xFE => {}
            0xDB => dqt(body, &mut quant)?,
            0xC4 => dht(body, &mut tables)?,
            0xDD => {
                if body.len() != 2 {
                    return Err(Corrupt("dri"));
                }
                if be16(body) != 0 {
                    return Err(Unsupported("restart"));
                }
            }
            0xC0 => frame = Some(sof0(body)?),
            0xC1 => return Err(Unsupported("genisletilmis-sof1")),
            0xC2 => return Err(Unsupported("progresif")),
            0xC3 => return Err(Unsupported("kayipsiz")),
            0xC5..=0xC7 | 0xDE | 0xDF => return Err(Unsupported("hiyerarsik")),
            0xC9..=0xCF => return Err(Unsupported("aritmetik")), // including DAC (CC)
            0xF7 | 0xF8 => return Err(Unsupported("jpeg-ls")),
            0xDA => {
                let f = frame.ok_or(Corrupt("sof-yok"))?;
                return scan_header(&data[pos..], body, f, &mut tables, &quant);
            }
            0xDC => return Err(Corrupt("dnl-yeri")),
            _ => return Err(Corrupt("bilinmeyen-marker")),
        }
    }
}

fn scan_header<'a>(
    entropy: &'a [u8],
    sos: &[u8],
    f: Frame,
    tables: &mut Tables,
    quant: &[Quant; 4],
) -> Result<Parsed<'a>, Reject> {
    if sos.is_empty() || sos.len() != 4 + 2 * usize::from(sos[0]) {
        return Err(Corrupt("sos-boyu"));
    }
    if sos[0] != 1 || sos[1] != f.id {
        return Err(Corrupt("sos-bilesen"));
    }
    let (td, ta) = (usize::from(sos[2] >> 4), usize::from(sos[2] & 15));
    if td > 1 || ta > 1 {
        return Err(Corrupt("sos-tablo"));
    }
    if (sos[3], sos[4], sos[5]) != (0, 63, 0) {
        return Err(Corrupt("sos-spektral"));
    }
    let usable = |t: Option<Box<Huffman>>| t.filter(|h| h.usable());
    let (Some(dc), Some(ac)) = (usable(tables[0][td].take()), usable(tables[1][ta].take())) else {
        return Err(Corrupt("tablo-yok"));
    };
    let quant = match quant[usize::from(f.tq)] {
        None => return Err(Corrupt("dqt-yok")),
        Some((1, _)) => return Err(Corrupt("dqt-hassasiyet")),
        Some((_, values)) => values,
    };
    Ok(Parsed {
        frame: f,
        dc,
        ac,
        quant,
        entropy,
    })
}

/// Walks all blocks in a single pass, then the fill and EOI check. `visit(block, zigzag
/// coefficients)` is called only in `STORE` mode and only for blocks with valid syntax. `cancel` is
/// asked in every block row.
pub(crate) fn walk<const STORE: bool>(
    p: &Parsed<'_>,
    cancel: &dyn Fn() -> bool,
    mut visit: impl FnMut(u64, &[i32; 64]),
) -> Result<(), Reject> {
    let per_row = u64::from(p.frame.x.div_ceil(8));
    let blocks = p.info().blocks;
    let mut bits = Bits::new(p.entropy);
    let mut pred = 0i32;
    let mut coef = [0i32; 64];
    for i in 0..blocks {
        if i % per_row == 0 && cancel() {
            return Err(Reject::Cancelled);
        }
        if STORE {
            coef = [0; 64];
        }
        block::<STORE>(&mut bits, &p.dc, &p.ac, &mut pred, &mut coef)?;
        if STORE {
            visit(i, &coef);
        }
    }
    finish(&mut bits)
}
