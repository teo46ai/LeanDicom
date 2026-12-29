//! Three-component JPEG Baseline: SOF0, 8 bit, Huffman, interleaved or separate sequential scans,
//! restart intervals.
//!
//! The output holds the three components as they are in the stream, interleaved and at full size
//! (`c0 c1 c2` per pixel). No color conversion is made here: what the components mean is decided by
//! the caller, who gets every hint the stream carries (`ColorInfo`).
//!
//! A subsampled component is repeated over the pixels it covers (T.81 A.1.1 gives the sizes, not a
//! filter). Each block is therefore written straight to its place: no component plane and no second
//! frame is kept, for separate scans too.

use crate::idct;
use crate::syntax::{
    Bits, Huffman, MAX_COMPRESSED, MAX_SIDE, Quant, Reject, Tables, be16, block, dht, dqt, segment,
};
use Reject::{Corrupt, Limit, Unsupported};

/// What the headers up to the first scan say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorInfo {
    pub width: u16,
    pub height: u16,
    /// Component identifiers in frame order.
    pub ids: [u8; 3],
    /// (horizontal, vertical) sampling factors in frame order.
    pub sampling: [(u8, u8); 3],
    /// A JFIF APP0 segment: the components are Y Cb Cr.
    pub jfif: bool,
    /// The transform byte of an Adobe APP14 segment (0: none, 1: YCbCr).
    pub adobe: Option<u8>,
    /// An ICC profile in APP2.
    pub icc: bool,
}

#[derive(Clone, Copy)]
struct Component {
    id: u8,
    h: usize,
    v: usize,
    tq: usize,
    /// How many pixels one sample covers.
    fx: usize,
    fy: usize,
}

struct Frame {
    width: usize,
    height: usize,
    /// Largest sampling factors: an MCU of an interleaved scan covers `8·hmax × 8·vmax` pixels.
    hmax: usize,
    vmax: usize,
    parts: [Component; 3],
}

fn sof0(b: &[u8]) -> Result<Frame, Reject> {
    if b.len() < 6 || b.len() != 6 + 3 * usize::from(b[5]) {
        return Err(Corrupt("sof-boyu"));
    }
    let (height, width) = (be16(&b[1..]), be16(&b[3..]));
    if b[0] != 8 {
        return Err(Corrupt("sof0-hassasiyet"));
    }
    match b[5] {
        3 => {}
        0 => return Err(Corrupt("sof-bilesen")),
        _ => return Err(Unsupported("bilesen-sayisi")),
    }
    if height == 0 {
        return Err(Unsupported("dnl"));
    }
    if width == 0 {
        return Err(Corrupt("boyut"));
    }
    if width > MAX_SIDE || height > MAX_SIDE {
        return Err(Limit("boyut-tavani"));
    }
    let mut parts = [Component {
        id: 0,
        h: 1,
        v: 1,
        tq: 0,
        fx: 1,
        fy: 1,
    }; 3];
    for (p, raw) in parts.iter_mut().zip(b[6..].as_chunks::<3>().0) {
        let (h, v) = (usize::from(raw[1] >> 4), usize::from(raw[1] & 15));
        if !(1..=4).contains(&h) || !(1..=4).contains(&v) || raw[2] > 3 {
            return Err(Corrupt("sof-bilesen"));
        }
        (p.id, p.h, p.v, p.tq) = (raw[0], h, v, usize::from(raw[2]));
    }
    if parts[0].id == parts[1].id || parts[0].id == parts[2].id || parts[1].id == parts[2].id {
        return Err(Corrupt("sof-bilesen"));
    }
    let hmax = parts.iter().map(|p| p.h).max().unwrap_or(1);
    let vmax = parts.iter().map(|p| p.v).max().unwrap_or(1);
    // 4:4:4, 4:2:2, 4:4:0 and 4:2:0, however the factors are written: the first component has full
    // size and every other one covers one or two pixels in each direction.
    if hmax > 2 || vmax > 2 || (parts[0].h, parts[0].v) != (hmax, vmax) {
        return Err(Unsupported("ornekleme"));
    }
    for p in &mut parts {
        (p.fx, p.fy) = (hmax / p.h, vmax / p.v);
    }
    Ok(Frame {
        width: width.into(),
        height: height.into(),
        hmax,
        vmax,
        parts,
    })
}

#[derive(Default)]
struct Hints {
    jfif: bool,
    adobe: Option<u8>,
    icc: bool,
}

impl Hints {
    fn note(&mut self, code: u8, body: &[u8]) {
        match code {
            0xE0 if body.starts_with(b"JFIF\0") => self.jfif = true,
            0xE2 if body.starts_with(b"ICC_PROFILE\0") => self.icc = true,
            // "Adobe", version, two flag words, transform.
            0xEE if body.starts_with(b"Adobe") && body.len() >= 12 => self.adobe = Some(body[11]),
            _ => {}
        }
    }
}

/// Everything that may change between two scans.
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    tables: Tables,
    quant: [Quant; 4],
    restart: usize,
    frame: Option<Frame>,
    hints: Hints,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Result<Self, Reject> {
        if data.len() > MAX_COMPRESSED {
            return Err(Limit("sikistirilmis-tavan"));
        }
        if !data.starts_with(&[0xFF, 0xD8]) {
            return Err(Corrupt("soi"));
        }
        Ok(Self {
            data,
            pos: 2,
            tables: Tables::default(),
            quant: [None; 4],
            restart: 0,
            frame: None,
            hints: Hints::default(),
        })
    }

    /// Reads segments up to and including the next SOS; the body of that SOS. `None`: EOI.
    fn next_scan(&mut self, cancel: &dyn Fn() -> bool) -> Result<Option<&'a [u8]>, Reject> {
        loop {
            if cancel() {
                return Err(Reject::Cancelled);
            }
            let (code, body) = segment(self.data, &mut self.pos)?;
            match code {
                0xD9 => return Ok(None),
                0xE0..=0xEF => self.hints.note(code, body),
                0xFE => {}
                0xDB => dqt(body, &mut self.quant)?,
                0xC4 => dht(body, &mut self.tables)?,
                0xDD => {
                    if body.len() != 2 {
                        return Err(Corrupt("dri"));
                    }
                    self.restart = usize::from(be16(body));
                }
                0xC0 if self.frame.is_some() => return Err(Corrupt("ikinci-sof")),
                0xC0 => self.frame = Some(sof0(body)?),
                0xC1 => return Err(Unsupported("genisletilmis-sof1")),
                0xC2 => return Err(Unsupported("progresif")),
                0xC3 => return Err(Unsupported("kayipsiz")),
                0xC5..=0xC7 | 0xDE | 0xDF => return Err(Unsupported("hiyerarsik")),
                0xC9..=0xCF => return Err(Unsupported("aritmetik")),
                0xF7 | 0xF8 => return Err(Unsupported("jpeg-ls")),
                0xDA => {
                    if self.frame.is_none() {
                        return Err(Corrupt("sof-yok"));
                    }
                    return Ok(Some(body));
                }
                0xDC => return Err(Corrupt("dnl-yeri")),
                _ => return Err(Corrupt("bilinmeyen-marker")),
            }
        }
    }

    fn info(&self) -> Result<ColorInfo, Reject> {
        let f = self.frame.as_ref().ok_or(Corrupt("sof-yok"))?;
        Ok(ColorInfo {
            width: f.width as u16,
            height: f.height as u16,
            ids: f.parts.map(|p| p.id),
            sampling: f.parts.map(|p| (p.h as u8, p.v as u8)),
            jfif: self.hints.jfif,
            adobe: self.hints.adobe,
            icc: self.hints.icc,
        })
    }
}

/// Headers up to the first scan. Entropy is not checked.
pub fn color_header(data: &[u8], cancel: &dyn Fn() -> bool) -> Result<ColorInfo, Reject> {
    let mut r = Reader::new(data)?;
    r.next_scan(cancel)?.ok_or(Corrupt("tarama-yok"))?;
    r.info()
}

/// Checks and decodes the whole stream. `out.len()` must be `columns × rows × 3`; the size in the
/// header is compared with `(columns, rows)` before any entropy is decoded. On `Err`, `out` is
/// zeroed.
pub fn decode_color(
    data: &[u8],
    columns: u16,
    rows: u16,
    out: &mut [u8],
    cancel: &dyn Fn() -> bool,
) -> Result<ColorInfo, Reject> {
    let result = decode(data, columns, rows, out, cancel);
    if result.is_err() {
        out.fill(0);
    }
    result
}

fn decode(
    data: &[u8],
    columns: u16,
    rows: u16,
    out: &mut [u8],
    cancel: &dyn Fn() -> bool,
) -> Result<ColorInfo, Reject> {
    let mut r = Reader::new(data)?;
    let mut sos = r.next_scan(cancel)?.ok_or(Corrupt("tarama-yok"))?;
    let info = r.info()?;
    if (info.width, info.height) != (columns, rows) {
        return Err(Corrupt("boyut-celiskisi"));
    }
    if out.len() != usize::from(columns) * usize::from(rows) * 3 {
        return Err(Limit("cikti-boyu"));
    }
    let basis = idct::Basis::new();
    let mut seen = [false; 3];
    loop {
        r.pos = scan(&r, sos, &mut seen, &basis, out, cancel)?;
        match r.next_scan(cancel)? {
            Some(next) if seen != [true; 3] => sos = next,
            Some(_) => return Err(Corrupt("ikinci-tarama")),
            None if seen != [true; 3] => return Err(Corrupt("bilesen-eksik")),
            None if r.pos != data.len() => return Err(Corrupt("eoi-sonrasi")),
            None => return Ok(info),
        }
    }
}

/// One component of a scan with the tables it uses.
struct Channel<'a> {
    index: usize,
    part: Component,
    dc: &'a Huffman,
    ac: &'a Huffman,
    quant: [u16; 64],
    pred: i32,
}

fn channels<'a>(
    r: &'a Reader<'_>,
    sos: &[u8],
    seen: &mut [bool; 3],
) -> Result<Vec<Channel<'a>>, Reject> {
    let frame = r.frame.as_ref().ok_or(Corrupt("sof-yok"))?;
    let n = sos.first().map_or(0, |&n| usize::from(n));
    if !(1..=3).contains(&n) || sos.len() != 4 + 2 * n {
        return Err(Corrupt("sos-boyu"));
    }
    if sos[1 + 2 * n..] != [0, 63, 0] {
        return Err(Corrupt("sos-spektral"));
    }
    let mut out: Vec<Channel<'a>> = Vec::with_capacity(n);
    for c in sos[1..1 + 2 * n].as_chunks::<2>().0 {
        let index = frame.parts.iter().position(|p| p.id == c[0]);
        let index = index.ok_or(Corrupt("sos-bilesen"))?;
        // B.2.3: the order of the frame header, each component in one scan.
        if seen[index] || out.last().is_some_and(|l| l.index >= index) {
            return Err(Corrupt("sos-bilesen"));
        }
        seen[index] = true;
        let (td, ta) = (usize::from(c[1] >> 4), usize::from(c[1] & 15));
        if td > 1 || ta > 1 {
            return Err(Corrupt("sos-tablo"));
        }
        let table = |class: usize, slot: usize| {
            let t = r.tables[class][slot].as_deref();
            t.filter(|h| h.usable()).ok_or(Corrupt("tablo-yok"))
        };
        let part = frame.parts[index];
        out.push(Channel {
            index,
            part,
            dc: table(0, td)?,
            ac: table(1, ta)?,
            quant: match r.quant[part.tq] {
                None => return Err(Corrupt("dqt-yok")),
                Some((1, _)) => return Err(Corrupt("dqt-hassasiyet")),
                Some((_, q)) => q,
            },
            pred: 0,
        });
    }
    Ok(out)
}

/// Decodes one scan; the position of the marker after it.
fn scan(
    r: &Reader<'_>,
    sos: &[u8],
    seen: &mut [bool; 3],
    basis: &idct::Basis,
    out: &mut [u8],
    cancel: &dyn Fn() -> bool,
) -> Result<usize, Reject> {
    let frame = r.frame.as_ref().ok_or(Corrupt("sof-yok"))?;
    let mut parts = channels(r, sos, seen)?;
    let single = parts.len() == 1;
    // A.2.2/A.2.3: a scan of one component runs over that component's own blocks, without the
    // blocks that only fill up an MCU. Otherwise an MCU holds h × v blocks of each component.
    let (across, down) = if single {
        let p = parts[0].part;
        (
            frame.width.div_ceil(8 * p.fx),
            frame.height.div_ceil(8 * p.fy),
        )
    } else {
        (
            frame.width.div_ceil(8 * frame.hmax),
            frame.height.div_ceil(8 * frame.vmax),
        )
    };
    let mut bits = Bits::new(&r.data[r.pos..]);
    let mut coef = [0i32; 64];
    let (mut left, mut expected) = (r.restart, 0u8);
    for my in 0..down {
        if cancel() {
            return Err(Reject::Cancelled);
        }
        for mx in 0..across {
            if r.restart > 0 {
                if left == 0 {
                    bits.restart(expected)?;
                    expected = (expected + 1) & 7;
                    parts.iter_mut().for_each(|c| c.pred = 0);
                    left = r.restart;
                }
                left -= 1;
            }
            for c in &mut parts {
                let (h, v) = if single { (1, 1) } else { (c.part.h, c.part.v) };
                for by in 0..v {
                    for bx in 0..h {
                        coef.fill(0);
                        block::<true>(&mut bits, c.dc, c.ac, &mut c.pred, &mut coef)?;
                        let px = idct::samples(basis, &coef, &c.quant);
                        put(frame, c, mx * h + bx, my * v + by, &px, out);
                    }
                }
            }
        }
    }
    Ok(r.pos + bits.end_of_scan()?)
}

/// Writes block (`bx`, `by`) of a component over the pixels it covers; what lies outside the image
/// is dropped.
fn put(f: &Frame, c: &Channel<'_>, bx: usize, by: usize, px: &[u8; 64], out: &mut [u8]) {
    // The place in the pixel is fixed at compile time: this is the innermost loop of the decoder.
    match c.index {
        0 => put_at::<0>(f, c.part, bx, by, px, out),
        1 => put_at::<1>(f, c.part, bx, by, px, out),
        _ => put_at::<2>(f, c.part, bx, by, px, out),
    }
}

fn put_at<const I: usize>(
    f: &Frame,
    part: Component,
    bx: usize,
    by: usize,
    px: &[u8; 64],
    out: &mut [u8],
) {
    let (fx, fy) = (part.fx, part.fy);
    let (x0, y0) = (bx * 8 * fx, by * 8 * fy);
    if x0 >= f.width || y0 >= f.height {
        return;
    }
    let cols = (8 * fx).min(f.width - x0);
    for y in 0..(8 * fy).min(f.height - y0) {
        let from = &px[y / fy * 8..][..8];
        let start = ((y0 + y) * f.width + x0) * 3;
        let to = out[start..start + cols * 3].as_chunks_mut::<3>().0;
        if fx == 1 {
            for (t, &s) in to.iter_mut().zip(from) {
                t[I] = s;
            }
        } else if fx == 2 {
            let (pairs, rest) = to.as_chunks_mut::<2>();
            for (p, &s) in pairs.iter_mut().zip(from) {
                p[0][I] = s;
                p[1][I] = s;
            }
            // An odd width ends in the middle of a sample.
            if let (Some(t), Some(&s)) = (rest.first_mut(), from.get(pairs.len())) {
                t[I] = s;
            }
        } else {
            for (x, t) in to.iter_mut().enumerate() {
                t[I] = from[x / fx];
            }
        }
    }
}
