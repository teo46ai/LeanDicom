//! Opening draw check: the transfer, shader, and readback path used in production, with known
//! asymmetric values. Runs once per adapter; there is NO readback per image.
use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_resources::{
    ByteCount, ResourceClass, ResourceManager, ResourcePriority, ResourceRequest,
};

use crate::{Completion, DrawJob, GpuError, Layout, PixelView, TransferFormat, Transport};

/// Upper limit of the check's resources (staging, textures, readback).
const BYTES: u64 = 16 * 1024;
const WIDTH: u32 = 9;
const ENTRIES: usize = 512;
/// LUT indices: the start and end of both rows and the row transition; 9x2, asymmetric.
const INDEX: [usize; 18] = [
    0, 1, 254, 255, 256, 257, 300, 510, 511, 511, 256, 255, 7, 0, 129, 384, 2, 500,
];

/// Independent expected table values (not derived from the production window).
fn entry(i: usize, wide: bool) -> u16 {
    if wide {
        (i * 131 + 7) as u16
    } else {
        ((i * 7 + i / 256 * 101 + 3) % 256) as u16
    }
}

fn finish<X: Transport>(x: &X, done: &Completion, deadline: Instant) -> Result<(), GpuError> {
    loop {
        x.poll();
        if x.is_lost() {
            return Err(GpuError::DeviceLost);
        }
        if done.is_complete() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(GpuError::Timeout);
        }
        x.wait(Duration::from_millis(2));
    }
}

/// Four pipelines (signed/unsigned x Gray8/Gray16). On the first wrong result, `SelfTestFailed`.
pub fn self_test<X: Transport>(
    x: &X,
    manager: &Arc<ResourceManager>,
    timeout: Duration,
) -> Result<(), GpuError> {
    let _budget = manager
        .try_reserve(ResourceRequest::new(
            ResourceClass::GpuTransfer,
            ResourcePriority::Interactive,
            ByteCount::new(BYTES),
        ))
        .map_err(|e| GpuError::HostBudget(format!("{e:?}")))?;
    let deadline = Instant::now() + timeout;
    for signed in [false, true] {
        let stored_lo: i32 = if signed { -256 } else { 0 };
        let format = if signed {
            TransferFormat::R16Sint
        } else {
            TransferFormat::R16Uint
        };
        let raw_layout = Layout::new(WIDTH, 2, format)?;
        let stored = INDEX.iter().map(|&i| stored_lo + i as i32);
        let raw = if signed {
            let v: Vec<i16> = stored.map(|v| v as i16).collect();
            x.upload(&raw_layout, PixelView::I16(&v))?
        } else {
            let v: Vec<u16> = stored.map(|v| v as u16).collect();
            x.upload(&raw_layout, PixelView::U16(&v))?
        };
        for wide in [false, true] {
            let out_format = if wide {
                TransferFormat::R16Uint
            } else {
                TransferFormat::R8Uint
            };
            let lut_layout = Layout::new(256, (ENTRIES / 256) as u32, out_format)?;
            let lut = if wide {
                let v: Vec<u16> = (0..ENTRIES).map(|i| entry(i, true)).collect();
                x.upload(&lut_layout, PixelView::U16(&v))?
            } else {
                let v: Vec<u8> = (0..ENTRIES).map(|i| entry(i, false) as u8).collect();
                x.upload(&lut_layout, PixelView::U8(&v))?
            };
            let target_layout = Layout::new(WIDTH, 2, out_format)?;
            let target = x.target(&target_layout)?;
            let draw = x.draw(&DrawJob {
                raw: &raw.texture,
                raw_layout,
                lut: &lut.texture,
                stored_lo,
                target: &target,
                target_layout,
            })?;
            finish(x, &draw.done, deadline)?;
            let left = deadline.saturating_duration_since(Instant::now());
            let got = x.readback(&target, &target_layout, left, &Completion::default())?;
            let bytes = if wide { 2 } else { 1 };
            let want: Vec<u8> = INDEX
                .iter()
                .flat_map(|&i| entry(i, wide).to_le_bytes().into_iter().take(bytes))
                .collect();
            if got != want {
                return Err(GpuError::SelfTestFailed(format!(
                    "signed={signed} 16bit={wide}: pixel mismatch"
                )));
            }
        }
    }
    Ok(())
}
