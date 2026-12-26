//! JPEG 2000 Part 1 codestreams as DICOM carries them (PS3.5 8.2.4): a raw codestream, never a JP2
//! file. The entropy and wavelet decoding is done by `hayro-jpeg2000`; this crate checks the
//! headers and bounds the work before, and turns the result into integers after.
//!
//! Scope: one component or three of the same kind, 1 to 16 bits, signed or unsigned, any
//! progression order, tiles, up to 256 quality layers, RCT and ICT. The full resolution and all
//! layers are always decoded. Refused with a reason: JP2 files, Part 2, HTJ2K, subsampling,
//! offset grids, regions of interest, progression order changes and codings that differ by tile
//! or component.
#![forbid(unsafe_code)]

mod header;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use hayro_jpeg2000::error::DecodeError;
use hayro_jpeg2000::{CancelHandle, DecodeSettings, DecoderContext, Image};
pub use header::Info;

/// Why a codestream is not decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    Corrupt(&'static str),
    Unsupported(&'static str),
    Cancelled,
}

pub type Result<T> = std::result::Result<T, Reject>;

/// Reads and checks the headers; decodes nothing and allocates next to nothing.
pub fn info(data: &[u8]) -> Result<Info> {
    header::info(data)
}

/// How often the caller's `cancelled` is asked while the decoder works.
const POLL: Duration = Duration::from_millis(2);

/// Decodes to integers, interleaved by pixel. `out` takes width × height × components values.
/// The inverse component transformation and the level shift are already applied. On an error the
/// content of `out` must not be used.
///
/// The decoder runs on a thread of its own that has ended when this returns: it can only be stopped
/// through a check that outlives the call, and a panic in it becomes an error here.
pub fn decode(data: &[u8], out: &mut [i32], cancelled: &dyn Fn() -> bool) -> Result<Info> {
    let info = header::info(data)?;
    let n = usize::from(info.components);
    let samples = u64::from(info.width) * u64::from(info.height);
    if out.len() as u64 != samples * n as u64 {
        return Err(Reject::Corrupt("boyut"));
    }
    if cancelled() {
        return Err(Reject::Cancelled);
    }
    let stop = Arc::new(AtomicBool::new(false));
    let (done, wait) = mpsc::sync_channel::<()>(1);
    std::thread::scope(|scope| {
        let flag = stop.clone();
        let work = std::thread::Builder::new()
            .name("jpeg2000".into())
            .spawn_scoped(scope, move || {
                // Dropped at the end, also by a panic: that ends the wait below.
                let _done = done;
                run(data, &info, out, flag)
            })
            .map_err(|_| Reject::Corrupt("is-parcacigi"))?;
        while wait.recv_timeout(POLL) == Err(mpsc::RecvTimeoutError::Timeout) {
            if cancelled() {
                stop.store(true, Ordering::Relaxed);
            }
        }
        work.join().unwrap_or(Err(Reject::Corrupt("kod-akisi")))
    })?;
    Ok(info)
}

fn run(data: &[u8], info: &Info, out: &mut [i32], flag: Arc<AtomicBool>) -> Result<()> {
    let n = usize::from(info.components);
    let samples = u64::from(info.width) * u64::from(info.height);
    let settings = DecodeSettings {
        strict: true,
        resolve_palette_indices: false,
        target_resolution: None,
        cancel: Some(CancelHandle::new(move || flag.load(Ordering::Relaxed))),
    };
    let reject = |e| match e {
        DecodeError::Cancelled => Reject::Cancelled,
        _ => Reject::Corrupt("kod-akisi"),
    };
    let image = Image::from_codestream(data, info.components, &settings).map_err(reject)?;
    if (image.width(), image.height()) != (info.width, info.height) {
        return Err(Reject::Corrupt("boyut"));
    }
    let mut context = DecoderContext::default();
    let decoded = image.decode(&mut context).map_err(reject)?;
    let parts = decoded.components();
    if parts.len() != n || parts.iter().any(|c| c.samples().len() as u64 != samples) {
        return Err(Reject::Corrupt("boyut"));
    }
    // The decoder adds the level shift of unsigned samples to signed ones as well.
    let shift = if info.signed {
        1 << (info.precision - 1)
    } else {
        0
    };
    let top = ((1u32 << info.precision) - 1) as f32;
    for (i, c) in parts.iter().enumerate() {
        for (v, o) in c.samples().iter().zip(out[i..].iter_mut().step_by(n)) {
            *o = v.round_ties_even().clamp(0.0, top) as i32 - shift;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
