//! A set of voxels, one bit each.
//!
//! The grid is cut into tiles of 64 × 64 × 8 voxels (4 KB). An empty tile is not stored, and tiles
//! are shared between masks: a clone costs one pointer, and a changed mask only holds the tiles
//! that changed. That is what makes an undo step small and exact.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::grid::Block;

pub const TILE: [usize; 3] = [64, 64, 8];
const WORDS: usize = TILE[1] * TILE[2];
type Bits = [u64; WORDS];
/// Bytes of a stored tile.
pub const TILE_BYTES: usize = WORDS * 8;

#[derive(Clone)]
pub struct Tile {
    bits: Bits,
    count: u32,
}

impl Tile {
    /// 64 voxels of a row: bit `i` is the voxel `i` from the left border of the tile.
    pub fn row(&self, y: usize, z: usize) -> u64 {
        self.bits[z * TILE[1] + y]
    }
    pub fn count(&self) -> u32 {
        self.count
    }
}

/// The tiles of eight slices.
type Layer = Box<[Option<Arc<Tile>>]>;

#[derive(Clone)]
pub struct Mask {
    n: [usize; 3],
    layers: Arc<[Option<Arc<Layer>>]>,
}

impl std::fmt::Debug for Mask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Mask({:?}, {} voxels)", self.n, self.count())
    }
}

impl PartialEq for Mask {
    fn eq(&self, o: &Self) -> bool {
        self.n == o.n
            && (0..self.layers.len()).all(|l| {
                same(&self.layers[l], &o.layers[l])
                    || (0..self.per_layer()).all(|t| match (self.at(l, t), o.at(l, t)) {
                        (None, None) => true,
                        (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.bits == b.bits,
                        _ => false,
                    })
            })
    }
}

fn same<T>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

impl Mask {
    pub fn new(n: [usize; 3]) -> Self {
        Self {
            n,
            layers: vec![None; n[2].div_ceil(TILE[2])].into(),
        }
    }

    pub fn n(&self) -> [usize; 3] {
        self.n
    }

    fn across(&self) -> [usize; 2] {
        [self.n[0].div_ceil(TILE[0]), self.n[1].div_ceil(TILE[1])]
    }

    fn per_layer(&self) -> usize {
        let [x, y] = self.across();
        x * y
    }

    fn at(&self, layer: usize, tile: usize) -> Option<&Arc<Tile>> {
        self.layers[layer].as_ref()?[tile].as_ref()
    }

    /// Stored tiles with the place of their first voxel.
    pub fn tiles(&self) -> impl Iterator<Item = ([usize; 3], &Arc<Tile>)> {
        let across = self.across()[0];
        self.layers.iter().enumerate().flat_map(move |(l, layer)| {
            layer
                .iter()
                .flat_map(|t| t.iter().enumerate())
                .filter_map(move |(t, tile)| {
                    let at = [t % across * TILE[0], t / across * TILE[1], l * TILE[2]];
                    tile.as_ref().map(|tile| (at, tile))
                })
        })
    }

    pub fn is_empty(&self) -> bool {
        self.layers.iter().all(Option::is_none)
    }

    pub fn count(&self) -> u64 {
        self.tiles().map(|t| u64::from(t.1.count)).sum()
    }

    /// Voxels of every slice.
    pub fn slice_counts(&self) -> Vec<u64> {
        let mut out = vec![0; self.n[2]];
        for (at, t) in self.tiles() {
            for (z, rows) in t.bits.as_chunks::<{ TILE[1] }>().0.iter().enumerate() {
                let c: u32 = rows.iter().map(|w| w.count_ones()).sum();
                if c > 0 {
                    out[at[2] + z] += u64::from(c);
                }
            }
        }
        out
    }

    pub fn get(&self, p: [usize; 3]) -> bool {
        (0..3).all(|a| p[a] < self.n[a]) && self.word(p[0] / 64, p[1], p[2]) >> (p[0] % 64) & 1 == 1
    }

    /// The voxels `64 · x ..` of a row.
    pub fn word(&self, x: usize, y: usize, z: usize) -> u64 {
        let t = y / TILE[1] * self.across()[0] + x;
        self.at(z / TILE[2], t)
            .map_or(0, |t| t.row(y % TILE[1], z % TILE[2]))
    }

    /// The smallest box around the voxels.
    pub fn bounds(&self) -> Block {
        let (mut lo, mut hi) = ([usize::MAX; 3], [0; 3]);
        for (at, t) in self.tiles() {
            let mut any = 0u64;
            for z in 0..TILE[2] {
                for y in 0..TILE[1] {
                    let w = t.row(y, z);
                    if w != 0 {
                        any |= w;
                        lo[1] = lo[1].min(at[1] + y);
                        hi[1] = hi[1].max(at[1] + y);
                        lo[2] = lo[2].min(at[2] + z);
                        hi[2] = hi[2].max(at[2] + z);
                    }
                }
            }
            if any != 0 {
                lo[0] = lo[0].min(at[0] + any.trailing_zeros() as usize);
                hi[0] = hi[0].max(at[0] + 63 - any.leading_zeros() as usize);
            }
        }
        if lo[0] == usize::MAX {
            return Block::default();
        }
        Block {
            lo,
            n: std::array::from_fn(|a| hi[a] - lo[a] + 1),
        }
    }

    /// The runs of voxels of a row inside a block: first and one past the last.
    pub fn runs(&self, y: usize, z: usize, mut f: impl FnMut(usize, usize)) {
        let mut open: Option<usize> = None;
        for wx in 0..self.across()[0] {
            let w = self.word(wx, y, z);
            if w == 0 {
                if let Some(a) = open.take() {
                    f(a, wx * 64);
                }
                continue;
            }
            let mut at = 0;
            while at < 64 {
                let rest = w >> at;
                if open.is_some() {
                    let ones = (!rest).trailing_zeros() as usize;
                    if at + ones >= 64 {
                        break;
                    }
                    f(open.take().unwrap_or(0), wx * 64 + at + ones);
                    at += ones;
                } else {
                    if rest == 0 {
                        break;
                    }
                    at += rest.trailing_zeros() as usize;
                    open = Some(wx * 64 + at);
                }
            }
        }
        if let Some(a) = open {
            f(a, self.n[0]);
        }
    }

    /// One byte for each voxel of a block, 1 inside.
    pub fn read(&self, b: Block) -> Vec<u8> {
        let mut out = vec![0u8; b.len()];
        if b.is_empty() {
            return out;
        }
        for (r, row) in out.chunks_exact_mut(b.n[0]).enumerate() {
            let (y, z) = (b.lo[1] + r % b.n[1], b.lo[2] + r / b.n[1]);
            let mut x = 0;
            while x < b.n[0] {
                let at = b.lo[0] + x;
                let take = (64 - at % 64).min(b.n[0] - x);
                let mut w = self.word(at / 64, y, z) >> (at % 64);
                if take < 64 {
                    w &= (1 << take) - 1;
                }
                while w != 0 {
                    row[x + w.trailing_zeros() as usize] = 1;
                    w &= w - 1;
                }
                x += take;
            }
        }
        out
    }

    /// A mask of this size whose voxels inside a block are the non-zero bytes.
    pub fn from_bytes(n: [usize; 3], b: Block, bytes: &[u8]) -> Self {
        let mut e = Edit::new(&Self::new(n));
        e.write(b, bytes, |_, new| new);
        e.finish()
    }

    /// Word by word. `op` must leave two empty words empty.
    pub fn combine(&self, o: &Self, op: impl Fn(u64, u64) -> u64) -> Self {
        debug_assert_eq!(op(0, 0), 0);
        debug_assert_eq!(self.n, o.n);
        let empty: Bits = [0; WORDS];
        // The operation treats every bit alike, so three trials tell what becomes of a tile that
        // only one side has, or that both share. That spares all tiles that a change leaves alone.
        let one = [op(u64::MAX, 0), op(0, u64::MAX), op(u64::MAX, u64::MAX)].map(|w| w != 0);
        let layers = (0..self.layers.len())
            .map(|l| {
                match (&self.layers[l], &o.layers[l]) {
                    (None, None) => return None,
                    (Some(a), None) => return one[0].then(|| a.clone()),
                    (None, Some(b)) => return one[1].then(|| b.clone()),
                    (Some(a), Some(b)) if Arc::ptr_eq(a, b) => return one[2].then(|| a.clone()),
                    _ => {}
                }
                let tiles: Layer = (0..self.per_layer())
                    .map(|t| {
                        let (a, b) = (self.at(l, t), o.at(l, t));
                        match (a, b) {
                            (None, None) => return None,
                            (Some(a), None) => return one[0].then(|| a.clone()),
                            (None, Some(b)) => return one[1].then(|| b.clone()),
                            (Some(a), Some(b)) if Arc::ptr_eq(a, b) => {
                                return one[2].then(|| a.clone());
                            }
                            _ => {}
                        }
                        let x = a.map_or(&empty, |t| &t.bits);
                        let y = b.map_or(&empty, |t| &t.bits);
                        let bits: Bits = std::array::from_fn(|i| op(x[i], y[i]));
                        if a.is_some_and(|a| a.bits == bits) {
                            return a.cloned();
                        }
                        if b.is_some_and(|b| b.bits == bits) {
                            return b.cloned();
                        }
                        seal(bits)
                    })
                    .collect();
                keep(self.layers[l].as_ref(), tiles)
            })
            .collect();
        Self { n: self.n, layers }
    }

    pub fn or(&self, o: &Self) -> Self {
        self.combine(o, |a, b| a | b)
    }
    pub fn and(&self, o: &Self) -> Self {
        self.combine(o, |a, b| a & b)
    }
    pub fn minus(&self, o: &Self) -> Self {
        self.combine(o, |a, b| a & !b)
    }
    pub fn xor(&self, o: &Self) -> Self {
        self.combine(o, |a, b| a ^ b)
    }

    /// Only the voxels inside a block.
    pub fn within(&self, b: Block) -> Self {
        self.trim(b, true)
    }

    /// Only the voxels outside of a block.
    pub fn without(&self, b: Block) -> Self {
        self.trim(b, false)
    }

    /// Tiles that lie on one side of the border are taken over or left out as they are.
    fn trim(&self, b: Block, inside: bool) -> Self {
        let lo: [usize; 3] = std::array::from_fn(|a| b.lo[a].min(self.n[a]));
        let hi: [usize; 3] = std::array::from_fn(|a| (b.lo[a] + b.n[a]).min(self.n[a]));
        let across = self.across()[0];
        // The part of a tile along one axis that is in the block.
        let part = |a: usize, from: usize| {
            let end = (from + TILE[a]).min(self.n[a]);
            let (x, y) = (lo[a].clamp(from, end), hi[a].clamp(from, end));
            (x - from, y.max(x) - from, y.max(x) - x == end - from)
        };
        let layers = (0..self.layers.len())
            .map(|l| {
                let old = self.layers[l].as_ref()?;
                let z = part(2, l * TILE[2]);
                let tiles: Layer = (old.iter().enumerate())
                    .map(|(t, tile)| {
                        let tile = tile.as_ref()?;
                        let x = part(0, t % across * TILE[0]);
                        let y = part(1, t / across * TILE[1]);
                        if [x, y, z].iter().any(|p| p.0 == p.1) {
                            return (!inside).then(|| tile.clone());
                        }
                        if x.2 && y.2 && z.2 {
                            return inside.then(|| tile.clone());
                        }
                        let row = u64::MAX >> (64 - (x.1 - x.0)) << x.0;
                        let bits: Bits = std::array::from_fn(|i| {
                            let (v, w) = (i % TILE[1], i / TILE[1]);
                            let on = (y.0..y.1).contains(&v) && (z.0..z.1).contains(&w);
                            let mask = if on { row } else { 0 };
                            tile.bits[i] & if inside { mask } else { !mask }
                        });
                        if bits == tile.bits {
                            return Some(tile.clone());
                        }
                        seal(bits)
                    })
                    .collect();
                keep(Some(old), tiles)
            })
            .collect();
        Self { n: self.n, layers }
    }

    /// Every voxel of the grid. Tiles of the same shape are one tile in memory.
    pub fn full(n: [usize; 3]) -> Self {
        let empty = Self::new(n);
        let [across, down] = empty.across();
        let mut made: BTreeMap<[usize; 3], Option<Arc<Tile>>> = BTreeMap::new();
        let mut layer = |l: usize| {
            let tiles: Layer = (0..across * down)
                .map(|t| {
                    let from = [t % across * TILE[0], t / across * TILE[1], l * TILE[2]];
                    let size: [usize; 3] = std::array::from_fn(|a| TILE[a].min(n[a] - from[a]));
                    let new = || {
                        seal(std::array::from_fn(|i| {
                            let on = i % TILE[1] < size[1] && i / TILE[1] < size[2];
                            if on { u64::MAX >> (64 - size[0]) } else { 0 }
                        }))
                    };
                    made.entry(size).or_insert_with(new).clone()
                })
                .collect();
            keep(None, tiles)
        };
        let count = empty.layers.len();
        if count == 0 {
            return empty;
        }
        let (first, last) = (layer(0), layer(count - 1));
        let layers = (0..count)
            .map(|l| {
                if l + 1 == count {
                    last.clone()
                } else {
                    first.clone()
                }
            })
            .collect();
        Self { n, layers }
    }

    /// Everything that is not in the mask.
    pub fn inverted(&self) -> Self {
        Self::full(self.n).minus(self)
    }

    /// Bytes this mask holds that `other` does not share.
    pub fn own_bytes(&self, other: &Self) -> usize {
        let mut out = 0;
        for l in 0..self.layers.len() {
            if same(&self.layers[l], other.layers.get(l).unwrap_or(&None)) {
                continue;
            }
            let Some(layer) = &self.layers[l] else {
                continue;
            };
            out += layer.len() * 8;
            for (t, tile) in layer.iter().enumerate() {
                let Some(tile) = tile else { continue };
                let shared = other
                    .layers
                    .get(l)
                    .is_some_and(|_| other.at(l, t).is_some_and(|o| Arc::ptr_eq(o, tile)));
                if !shared {
                    out += TILE_BYTES;
                }
            }
        }
        out
    }

    pub fn bytes(&self) -> usize {
        self.own_bytes(&Self::new(self.n))
    }

    /// The box around everything that differs, in whole tiles.
    pub fn changed(&self, o: &Self) -> Block {
        let across = self.across()[0];
        let mut out = Block::default();
        for l in 0..self.layers.len() {
            if same(&self.layers[l], &o.layers[l]) {
                continue;
            }
            for t in 0..self.per_layer() {
                let equal = match (self.at(l, t), o.at(l, t)) {
                    (None, None) => true,
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.bits == b.bits,
                    _ => false,
                };
                if !equal {
                    let lo = [t % across * TILE[0], t / across * TILE[1], l * TILE[2]];
                    out = out.union(&Block {
                        lo,
                        n: std::array::from_fn(|a| TILE[a].min(self.n[a] - lo[a])),
                    });
                }
            }
        }
        out
    }
}

fn seal(bits: Bits) -> Option<Arc<Tile>> {
    let count: u32 = bits.iter().map(|w| w.count_ones()).sum();
    (count > 0).then(|| Arc::new(Tile { bits, count }))
}

/// The old layer when nothing in it changed; nothing at all when it is empty.
fn keep(old: Option<&Arc<Layer>>, tiles: Layer) -> Option<Arc<Layer>> {
    if tiles.iter().all(Option::is_none) {
        return None;
    }
    if let Some(old) = old
        && old.iter().zip(tiles.iter()).all(|(a, b)| same(a, b))
    {
        return Some(old.clone());
    }
    Some(Arc::new(tiles))
}

/// Changes to a mask. The mask it started from stays as it is until [`Edit::finish`] gives the
/// new one, so a computation that is called off leaves nothing half done.
pub struct Edit {
    base: Mask,
    open: BTreeMap<(usize, usize), Box<Bits>>,
}

impl Edit {
    pub fn new(base: &Mask) -> Self {
        Self {
            base: base.clone(),
            open: BTreeMap::new(),
        }
    }

    /// Changes the voxels `64 · x ..` of a row.
    pub fn change(&mut self, x: usize, y: usize, z: usize, f: impl FnOnce(u64) -> u64) {
        let old = self.word(x, y, z);
        let new = f(old);
        if new == old {
            return;
        }
        let key = (z / TILE[2], y / TILE[1] * self.base.across()[0] + x);
        let base = &self.base;
        let tile = self
            .open
            .entry(key)
            .or_insert_with(|| Box::new(base.at(key.0, key.1).map_or([0; WORDS], |t| t.bits)));
        tile[z % TILE[2] * TILE[1] + y % TILE[1]] = new;
    }

    pub fn word(&self, x: usize, y: usize, z: usize) -> u64 {
        let key = (z / TILE[2], y / TILE[1] * self.base.across()[0] + x);
        match self.open.get(&key) {
            Some(t) => t[z % TILE[2] * TILE[1] + y % TILE[1]],
            None => self.base.word(x, y, z),
        }
    }

    pub fn get(&self, p: [usize; 3]) -> bool {
        self.word(p[0] / 64, p[1], p[2]) >> (p[0] % 64) & 1 == 1
    }

    pub fn set(&mut self, p: [usize; 3], on: bool) {
        let bit = 1 << (p[0] % 64);
        self.change(
            p[0] / 64,
            p[1],
            p[2],
            |w| if on { w | bit } else { w & !bit },
        );
    }

    /// Voxels `a..b` of a row.
    pub fn span(&mut self, a: usize, b: usize, y: usize, z: usize, on: bool) {
        let b = b.min(self.base.n[0]);
        let mut x = a;
        while x < b {
            let end = ((x / 64 + 1) * 64).min(b);
            let all = u64::MAX >> (64 - (end - x)) << (x % 64);
            self.change(x / 64, y, z, |w| if on { w | all } else { w & !all });
            x = end;
        }
    }

    /// Mixes one byte for each voxel of a block into the mask: `op(old, new)` on whole words, of
    /// which only the bits inside the block are taken.
    pub fn write(&mut self, b: Block, bytes: &[u8], op: impl Fn(u64, u64) -> u64) {
        if b.is_empty() {
            return;
        }
        for (r, row) in bytes.chunks_exact(b.n[0]).enumerate() {
            let (y, z) = (b.lo[1] + r % b.n[1], b.lo[2] + r / b.n[1]);
            let mut x = 0;
            while x < b.n[0] {
                let at = b.lo[0] + x;
                let take = (64 - at % 64).min(b.n[0] - x);
                let mut new = 0u64;
                for (i, v) in row[x..x + take].iter().enumerate() {
                    new |= u64::from(*v != 0) << i;
                }
                let new = new << (at % 64);
                let part = u64::MAX >> (64 - take) << (at % 64);
                self.change(at / 64, y, z, |w| (w & !part) | (op(w, new) & part));
                x += take;
            }
        }
    }

    pub fn finish(self) -> Mask {
        if self.open.is_empty() {
            return self.base;
        }
        let mut layers = self.base.layers.to_vec();
        let per = self.base.per_layer();
        let mut open = self.open.into_iter().peekable();
        while let Some(&((l, _), _)) = open.peek() {
            let mut tiles: Layer = match &layers[l] {
                Some(old) => old.as_ref().clone(),
                None => vec![None; per].into(),
            };
            while let Some(((_, t), bits)) = open.next_if(|((m, _), _)| *m == l) {
                if tiles[t].as_ref().is_none_or(|old| old.bits != *bits) {
                    tiles[t] = seal(*bits);
                }
            }
            layers[l] = keep(layers[l].as_ref(), tiles);
        }
        Mask {
            n: self.base.n,
            layers: layers.into(),
        }
    }
}
