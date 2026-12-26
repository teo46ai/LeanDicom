//! Bits of one scan. After a byte `FF` the next byte carries seven bits (T.87 A.1); a marker never
//! lies inside, because the caller cuts the data at the first one.

use crate::{Reject, Result};

pub(crate) struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    cache: u64,
    have: u32,
    after_ff: bool,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            at: 0,
            cache: 0,
            have: 0,
            after_ff: false,
        }
    }

    /// Fills the cache to more than 48 bits, or with everything that is left.
    #[inline]
    fn fill(&mut self) {
        while self.have <= 48 {
            let Some(&b) = self.data.get(self.at) else {
                return;
            };
            self.at += 1;
            let n = if self.after_ff { 7 } else { 8 };
            self.cache = (self.cache << n) | u64::from(b);
            self.have += n;
            self.after_ff = b == 0xFF;
        }
    }

    /// `n` ≤ 32 bits.
    #[inline]
    pub fn take(&mut self, n: u32) -> Result<u32> {
        if self.have < n {
            self.fill();
            if self.have < n {
                return Err(Reject::Corrupt("eksik-veri"));
            }
        }
        self.have -= n;
        Ok(((self.cache >> self.have) & ((1u64 << n) - 1)) as u32)
    }

    /// Number of zeros before the next one; the one is consumed. More than `max` zeros cannot come
    /// from a valid stream.
    #[inline]
    pub fn zeros(&mut self, max: u32) -> Result<u32> {
        let mut n = 0;
        loop {
            if self.have == 0 {
                self.fill();
                if self.have == 0 {
                    return Err(Reject::Corrupt("eksik-veri"));
                }
            }
            let window = self.cache << (64 - self.have);
            let lead = window.leading_zeros().min(self.have);
            n += lead;
            if n > max {
                return Err(Reject::Corrupt("kod-uzunlugu"));
            }
            if lead < self.have {
                self.have -= lead + 1;
                return Ok(n);
            }
            self.have = 0;
        }
    }

    /// The scan must end here: only the padding of the last byte may be left, and one byte more
    /// where a stuffed zero follows a last `FF`. The value of the padding is not judged.
    pub fn finish(mut self) -> Result<()> {
        self.fill();
        if self.at < self.data.len() || self.have > 14 {
            return Err(Reject::Corrupt("artik-veri"));
        }
        Ok(())
    }
}
