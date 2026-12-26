//! Type-safe memory amount. Overflow is never silently clipped anywhere: arithmetic with
//! `checked_*` returns an `Option`. `saturating_sub` is used only for display and remainder
//! calculations such as 'remaining space', not for allocation decisions.

use core::fmt;

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;
const GIB: u64 = 1024 * MIB;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ByteCount(u64);

impl ByteCount {
    pub const ZERO: Self = Self(0);

    pub const fn new(bytes: u64) -> Self {
        Self(bytes)
    }
    pub const fn kib(n: u32) -> Self {
        Self(n as u64 * KIB)
    }
    pub const fn mib(n: u32) -> Self {
        Self(n as u64 * MIB)
    }
    pub const fn gib(n: u32) -> Self {
        Self(n as u64 * GIB)
    }
    pub const fn checked_from_kib(n: u64) -> Option<Self> {
        match n.checked_mul(KIB) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }
    pub const fn checked_from_mib(n: u64) -> Option<Self> {
        match n.checked_mul(MIB) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }
    pub const fn checked_from_gib(n: u64) -> Option<Self> {
        match n.checked_mul(GIB) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }
    pub const fn as_bytes(self) -> u64 {
        self.0
    }
    /// `None` if it does not fit in `usize` on this platform.
    pub fn as_usize(self) -> Option<usize> {
        usize::try_from(self.0).ok()
    }
    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }
    pub const fn checked_add(self, o: Self) -> Option<Self> {
        match self.0.checked_add(o.0) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }
    pub const fn checked_sub(self, o: Self) -> Option<Self> {
        match self.0.checked_sub(o.0) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }
    pub const fn checked_mul(self, k: u64) -> Option<Self> {
        match self.0.checked_mul(k) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }
    /// Only for display calculations such as remaining space or remainder.
    pub const fn saturating_sub(self, o: Self) -> Self {
        Self(self.0.saturating_sub(o.0))
    }
    /// `count` elements × `element_size` bytes.
    pub fn of_elements(count: u64, element_size: usize) -> Option<Self> {
        Self::checked_mul(Self(count), u64::try_from(element_size).ok()?)
    }
    /// rows × columns × frames × samples × bytes per sample. Zero size is valid (0 bytes).
    pub fn image(
        rows: u64,
        columns: u64,
        frames: u64,
        samples: u64,
        bytes_per_sample: u64,
    ) -> Option<Self> {
        rows.checked_mul(columns)?
            .checked_mul(frames)?
            .checked_mul(samples)?
            .checked_mul(bytes_per_sample)
            .map(Self)
    }
    pub const fn min(self, o: Self) -> Self {
        if self.0 <= o.0 { self } else { o }
    }
    pub const fn max(self, o: Self) -> Self {
        if self.0 >= o.0 { self } else { o }
    }
    /// `percent` percentage (may also be above 0..=100), rounded down; overflow gives `None`.
    pub fn percent(self, percent: u32) -> Option<Self> {
        let v = u128::from(self.0) * u128::from(percent) / 100;
        u64::try_from(v).ok().map(Self)
    }
}

impl fmt::Display for ByteCount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = self.0;
        let (unit, name) = if b >= GIB {
            (GIB, "GiB")
        } else if b >= MIB {
            (MIB, "MiB")
        } else if b >= KIB {
            (KIB, "KiB")
        } else {
            return write!(f, "{b} B");
        };
        let (whole, rem) = (b / unit, b % unit);
        if rem == 0 {
            write!(f, "{whole} {name}")
        } else {
            write!(f, "{whole}.{} {name}", rem * 10 / unit)
        }
    }
}

impl fmt::Debug for ByteCount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self} ({} B)", self.0)
    }
}
