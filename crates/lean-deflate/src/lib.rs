//! RFC 1951 and 1952 without a library: unpacking what others wrote, and packing masks, whose long
//! runs and repeating rows need no more than fixed codes and a short search.

fn u16_at(d: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_le_bytes(
        d.get(at..at + 2)?.try_into().ok()?,
    )))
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

/// Checksum of gzip and of the project file (CRC-32 of IEEE 802.3).
pub fn crc32(data: &[u8]) -> u32 {
    crc_on(0, data)
}

/// Goes on from the checksum of what came before.
fn crc_on(before: u32, data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut t = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 == 1 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
                k += 1;
            }
            t[i] = c;
            i += 1;
        }
        t
    };
    !data.iter().fold(!before, |c, b| {
        TABLE[((c ^ u32::from(*b)) & 255) as usize] ^ (c >> 8)
    })
}

/// Start of each length and distance code and its extra bits.
fn ranges(extra: impl Fn(usize) -> u32, codes: usize, first: usize) -> Vec<(usize, u32)> {
    let mut at = first;
    (0..codes)
        .map(|i| {
            let here = (at, extra(i));
            at += 1 << extra(i);
            here
        })
        .collect()
}

struct Writer {
    out: Vec<u8>,
    held: u64,
    count: u32,
}

impl Writer {
    fn put(&mut self, value: u32, bits: u32) {
        self.held |= u64::from(value) << self.count;
        self.count += bits;
        while self.count >= 8 {
            self.out.push(self.held as u8);
            self.held >>= 8;
            self.count -= 8;
        }
    }
    /// Codes go in from their highest bit.
    fn code(&mut self, value: u32, bits: u32) {
        self.put(value.reverse_bits() >> (32 - bits), bits);
    }
    fn symbol(&mut self, s: u32) {
        match s {
            0..=143 => self.code(0x30 + s, 8),
            144..=255 => self.code(0x190 + s - 144, 9),
            256..=279 => self.code(s - 256, 7),
            _ => self.code(0xC0 + s - 280, 8),
        }
    }
}

impl Writer {
    fn block(&mut self, data: &[u8], last: bool) {
        let lengths = ranges(|i| if i < 8 { 0 } else { i as u32 / 4 - 1 }, 28, 3);
        let distances = ranges(|i| if i < 4 { 0 } else { i as u32 / 2 - 1 }, 30, 1);
        self.put(0b010 | u32::from(last), 3);
        // The last place of every start of four bytes.
        let mut seen = vec![usize::MAX; 1 << 15];
        let hash = |i: usize| {
            let v = u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
            (v.wrapping_mul(0x9E37_79B1) >> 17) as usize
        };
        let mut i = 0;
        while i < data.len() {
            let mut best = (0, 0);
            if i + 4 <= data.len() {
                let h = hash(i);
                let most = (data.len() - i).min(258);
                for from in [i.wrapping_sub(1), seen[h]] {
                    if from < i && i - from <= 32768 {
                        let n = (0..most)
                            .take_while(|k| data[from + k] == data[i + k])
                            .count();
                        if n > best.0 {
                            best = (n, i - from);
                        }
                    }
                }
                seen[h] = i;
            }
            let (n, far) = best;
            if n < 4 {
                self.symbol(u32::from(data[i]));
                i += 1;
                continue;
            }
            if n == 258 {
                self.symbol(285);
            } else {
                let k = lengths.partition_point(|r| r.0 <= n) - 1;
                self.symbol(257 + k as u32);
                self.put((n - lengths[k].0) as u32, lengths[k].1);
            }
            let k = distances.partition_point(|r| r.0 <= far) - 1;
            self.code(k as u32, 5);
            self.put((far - distances[k].0) as u32, distances[k].1);
            i += n;
        }
        self.symbol(256);
        if last && self.count > 0 {
            self.put(0, 8 - self.count);
        }
    }
}

/// Everything as one block with the fixed codes.
pub fn deflate(data: &[u8]) -> Vec<u8> {
    let mut w = Writer {
        out: Vec::with_capacity(data.len() / 50 + 16),
        held: 0,
        count: 0,
    };
    w.block(data, true);
    w.out
}

/// Writes a gzip file piece by piece. Repeats are looked for within a piece only.
pub struct Gzip<W> {
    to: W,
    w: Writer,
    crc: u32,
    size: u32,
}

impl<W: std::io::Write> Gzip<W> {
    pub fn new(mut to: W) -> std::io::Result<Self> {
        to.write_all(&[0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 255])?;
        let w = Writer {
            out: Vec::new(),
            held: 0,
            count: 0,
        };
        Ok(Self {
            to,
            w,
            crc: 0,
            size: 0,
        })
    }

    pub fn push(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.w.block(data, false);
        self.crc = crc_on(self.crc, data);
        self.size = self.size.wrapping_add(data.len() as u32);
        self.to.write_all(&self.w.out)?;
        self.w.out.clear();
        Ok(())
    }

    pub fn finish(mut self) -> std::io::Result<W> {
        self.w.block(&[], true);
        self.w.out.extend(self.crc.to_le_bytes());
        self.w.out.extend(self.size.to_le_bytes());
        self.to.write_all(&self.w.out)?;
        Ok(self.to)
    }
}

/// The content of a file with one gzip member, never more than `most` bytes.
pub fn gunzip(file: &[u8], most: usize) -> Option<Vec<u8>> {
    if file.len() < 18 || file[..3] != [0x1F, 0x8B, 8] || file[3] & 0xE0 != 0 {
        return None;
    }
    let flags = file[3];
    let mut at = 10;
    if flags & 4 != 0 {
        at += 2 + u16_at(file, at)?;
    }
    for flag in [8, 16] {
        if flags & flag != 0 {
            at += file.get(at..)?.iter().position(|b| *b == 0)? + 1;
        }
    }
    if flags & 2 != 0 {
        at += 2;
    }
    let end = file.len() - 8;
    let tail = |k: usize| u32::from_le_bytes([0, 1, 2, 3].map(|i| file[end + k + i]));
    let size = tail(4) as usize;
    if size > most || at > end {
        return None;
    }
    let out = inflate(&file[at..end], size)?;
    (out.len() == size && crc32(&out) == tail(0)).then_some(out)
}
