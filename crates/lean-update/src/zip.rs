//! Unpacks exactly the files a signed list names from a ZIP archive. The archive is already known
//! to be the signed one; still nothing in it chooses a path or a size: names, sizes and digests come
//! from the list, and any entry that is not in it is an error.

use crate::manifest::Entry;
use crate::{Error, Result};

fn u16_at(d: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_le_bytes(
        d.get(at..at + 2)?.try_into().ok()?,
    )))
}

fn u32_at(d: &[u8], at: usize) -> Option<usize> {
    usize::try_from(u32::from_le_bytes(d.get(at..at + 4)?.try_into().ok()?)).ok()
}

/// The raw data of every entry: (name, method, data).
fn entries(zip: &[u8]) -> Option<Vec<(&str, usize, &[u8])>> {
    // The end record with its comment of at most 65535 bytes.
    let from = zip.len().checked_sub(22)?;
    let end = (from.saturating_sub(65535)..=from)
        .rev()
        .find(|&i| zip[i..].starts_with(b"PK\x05\x06") && u16_at(zip, i + 20) == Some(from - i))?;
    // One disk only.
    if u32_at(zip, end + 4)? != 0 || u16_at(zip, end + 8)? != u16_at(zip, end + 10)? {
        return None;
    }
    let mut at = u32_at(zip, end + 16)?;
    let mut out = Vec::new();
    for _ in 0..u16_at(zip, end + 10)? {
        if !zip.get(at..end)?.starts_with(b"PK\x01\x02") {
            return None;
        }
        // Encrypted entries, or sizes behind the data, are not used by our own packer; bit 11 (UTF-8)
        // is harmless.
        if u16_at(zip, at + 8)? & !0x0800 != 0 {
            return None;
        }
        let (method, packed) = (u16_at(zip, at + 10)?, u32_at(zip, at + 20)?);
        let (name, extra, comment) = (
            u16_at(zip, at + 28)?,
            u16_at(zip, at + 30)?,
            u16_at(zip, at + 32)?,
        );
        let local = u32_at(zip, at + 42)?;
        let text = std::str::from_utf8(zip.get(at + 46..at + 46 + name)?).ok()?;
        if !zip.get(local..)?.starts_with(b"PK\x03\x04") {
            return None;
        }
        let data = local + 30 + u16_at(zip, local + 26)? + u16_at(zip, local + 28)?;
        out.push((text, method, zip.get(data..data.checked_add(packed)?)?));
        at += 46 + name + extra + comment;
    }
    Some(out)
}

/// Hands every file of `files` to `put` with its content. Size is checked here, the digest by the
/// caller.
pub fn unpack(
    zip: &[u8],
    files: &[Entry],
    put: &mut dyn FnMut(&Entry, &[u8]) -> Result<()>,
) -> Result<()> {
    let found = entries(zip).ok_or(Error::Form("archive"))?;
    if found.len() != files.len() {
        return Err(Error::Form("files in the archive"));
    }
    for file in files {
        let mut same = found.iter().filter(|e| e.0 == file.name);
        let (Some(entry), None) = (same.next(), same.next()) else {
            return Err(Error::Form("files in the archive"));
        };
        let size = usize::try_from(file.size).map_err(|_| Error::Form("size"))?;
        let unpacked;
        let content = match entry.1 {
            0 => entry.2,
            8 => {
                unpacked = inflate(entry.2, size).ok_or(Error::Form("compressed data"))?;
                &unpacked
            }
            _ => return Err(Error::Form("compression")),
        };
        if content.len() != size {
            return Err(Error::Mismatch("size"));
        }
        put(file, content)?;
    }
    Ok(())
}

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    held: u32,
    count: u32,
}

impl Bits<'_> {
    fn take(&mut self, n: u32) -> Option<u32> {
        while self.count < n {
            self.held |= u32::from(*self.data.get(self.at)?) << self.count;
            self.at += 1;
            self.count += 8;
        }
        let v = self.held & ((1 << n) - 1);
        self.held >>= n;
        self.count -= n;
        Some(v)
    }
}

/// A canonical Huffman code: how many codes each length has, and the symbols in code order.
struct Code {
    count: [u16; 16],
    symbols: Vec<u16>,
}

impl Code {
    /// `None` if the lengths ask for more codes than there are. An incomplete code is accepted; a
    /// bit pattern without a symbol then fails when it is read.
    fn new(lengths: &[u8]) -> Option<Self> {
        let mut count = [0u16; 16];
        lengths.iter().for_each(|&l| count[usize::from(l)] += 1);
        count[0] = 0;
        let mut left = 1i32;
        for &c in &count[1..] {
            left = left * 2 - i32::from(c);
            if left < 0 {
                return None;
            }
        }
        let mut symbols: Vec<u16> = (0..lengths.len() as u16)
            .filter(|&s| lengths[usize::from(s)] != 0)
            .collect();
        symbols.sort_by_key(|&s| lengths[usize::from(s)]);
        Some(Self { count, symbols })
    }

    fn read(&self, bits: &mut Bits<'_>) -> Option<usize> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for &c in &self.count[1..] {
            code |= bits.take(1)? as i32;
            let c = i32::from(c);
            if code - c < first {
                return Some(usize::from(self.symbols[(index + code - first) as usize]));
            }
            index += c;
            first = (first + c) << 1;
            code <<= 1;
        }
        None
    }
}

/// RFC 1951. The output never grows beyond `size`; the data must end with its last block.
pub fn inflate(data: &[u8], size: usize) -> Option<Vec<u8>> {
    const LENGTH: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const DISTANCE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let mut bits = Bits {
        data,
        at: 0,
        held: 0,
        count: 0,
    };
    let mut out: Vec<u8> = Vec::new();
    out.try_reserve_exact(size).ok()?;
    loop {
        let last = bits.take(1)? == 1;
        match bits.take(2)? {
            0 => {
                (bits.held, bits.count) = (0, 0);
                let n = u16_at(data, bits.at)?;
                if u16_at(data, bits.at + 2)? != n ^ 0xFFFF || out.len() + n > size {
                    return None;
                }
                out.extend_from_slice(data.get(bits.at + 4..bits.at + 4 + n)?);
                bits.at += 4 + n;
            }
            kind @ (1 | 2) => {
                let (literals, distances) = if kind == 1 {
                    let mut l = [8u8; 288];
                    l[144..256].fill(9);
                    l[256..280].fill(7);
                    (Code::new(&l)?, Code::new(&[5; 30])?)
                } else {
                    let (n, d, c) = (
                        bits.take(5)? as usize + 257,
                        bits.take(5)? as usize + 1,
                        bits.take(4)? as usize + 4,
                    );
                    let mut lengths = [0u8; 19];
                    for &i in &ORDER[..c] {
                        lengths[i] = bits.take(3)? as u8;
                    }
                    let code = Code::new(&lengths)?;
                    let mut all: Vec<u8> = Vec::with_capacity(n + d);
                    while all.len() < n + d {
                        let (value, times) = match code.read(&mut bits)? {
                            s @ 0..=15 => (s as u8, 1),
                            16 => (*all.last()?, bits.take(2)? as usize + 3),
                            17 => (0, bits.take(3)? as usize + 3),
                            _ => (0, bits.take(7)? as usize + 11),
                        };
                        all.resize(all.len() + times, value);
                    }
                    if all.len() != n + d || n > 286 || d > 30 {
                        return None;
                    }
                    (Code::new(&all[..n])?, Code::new(&all[n..])?)
                };
                loop {
                    match literals.read(&mut bits)? {
                        s @ 0..=255 => {
                            if out.len() == size {
                                return None;
                            }
                            out.push(s as u8);
                        }
                        256 => break,
                        s => {
                            let i = s - 257;
                            let extra = if (8..28).contains(&i) { i / 4 - 1 } else { 0 };
                            let n =
                                usize::from(*LENGTH.get(i)?) + bits.take(extra as u32)? as usize;
                            let i = distances.read(&mut bits)?;
                            let extra = (i / 2).saturating_sub(1);
                            let back =
                                usize::from(*DISTANCE.get(i)?) + bits.take(extra as u32)? as usize;
                            let from = out.len().checked_sub(back)?;
                            if out.len() + n > size {
                                return None;
                            }
                            for k in from..from + n {
                                out.push(out[k]);
                            }
                        }
                    }
                }
            }
            _ => return None,
        }
        if last {
            return (bits.at == data.len()).then_some(out);
        }
    }
}
