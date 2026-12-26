//! JPEG-LS decoder (ITU-T T.87 | ISO/IEC 14495-1), written from the text of the recommendation.
//! No dependencies, no `unsafe`, no threads; the caller provides the output.
//!
//! Scope: one frame (SOF55), 2 to 16 bits, one to four components of the same size, interleave
//! modes none, line and sample, lossless and near-lossless, preset parameters (LSE type 1).
//! Refused with a reason: mapping tables, oversize images, restart intervals, point transform,
//! subsampled components and the color transform some encoders announce in APP8 (`mrfx`).
//!
//! Samples come out as the unsigned codes of the stream. What they mean (sign, bits stored, color)
//! is decided by the caller.
#![forbid(unsafe_code)]

mod bits;
mod header;
mod scan;

pub use header::{Info, Interleave, info};

/// Why a stream is not decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    Corrupt(&'static str),
    Unsupported(&'static str),
    Cancelled,
    Memory,
}

pub type Result<T> = std::result::Result<T, Reject>;

/// Working memory of `decode` in bytes, without the output.
pub fn scratch_bytes(width: u32, components: u8) -> u64 {
    (u64::from(width) + 2) * 2 * u64::from(components) * 4 + 16 * 1024
}

/// Decodes the whole stream. `out` takes width × height × components samples, interleaved by
/// pixel. On an error the content of `out` is undefined and must not be used.
pub fn decode(data: &[u8], out: &mut [u16], cancelled: &dyn Fn() -> bool) -> Result<Info> {
    header::decode(data, out, cancelled)
}

#[cfg(test)]
mod tests;
