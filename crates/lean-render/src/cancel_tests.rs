//! //! FORCED cancellation after the first block (Scalar and LUT), and the cancellation race after
//! the last block.
use std::cell::Cell;
use std::rc::Rc;

use common::*;
use lean_pixel::Curve;

#[path = "../tests/common/mod.rs"]
mod common;

const SIDE: usize = 512; // 262 144 pixels = 4 blocks × 65 536
const BLOCK: usize = 65_536;

/// /// Cancels when block `at` finishes; returns the number of completed blocks.
fn cancel_after(at: usize, c: &RenderCancellation) -> Rc<Cell<usize>> {
    let done = Rc::new(Cell::new(0));
    let (d, c) = (done.clone(), c.clone());
    crate::test_hook::set(Some(Box::new(move || {
        d.set(d.get() + 1);
        if d.get() == at {
            c.cancel();
        }
    })));
    done
}

fn setup(tag: &str) -> (Rig, FrameHandle) {
    let rig = Rig::new(tag);
    let mut sp = Spec::new(SIDE as u16, SIDE as u16, 16, 16, false);
    sp.slope = Some(1.0);
    sp.intercept = Some(0.0);
    let v: Vec<i32> = (0..SIDE * SIDE).map(|i| (i % 4000) as i32).collect();
    let f = rig.decode("k.dcm", &sp.build(&v));
    (rig, f)
}

fn opts(out: OutputFormat, center: f64, mode: RenderMode) -> RenderOptions {
    RenderOptions {
        window: WindowSource::Manual {
            center,
            width: 3000.0,
        },
        curve: Some(Curve::Linear),
        output: out,
        mode,
        ..Default::default()
    }
}

fn pixels(f: &RenderedFrame) -> Vec<u16> {
    match f.format() {
        OutputFormat::Gray8 => f.as_gray8().unwrap().iter().map(|&v| v.into()).collect(),
        OutputFormat::Gray16 => f.as_gray16().unwrap().to_vec(),
    }
}

#[test]
fn cancel_after_first_block_keeps_front_and_next_render_is_exact() {
    let (rig, f) = setup("hook-mid");
    let live = RenderCancellation::new();
    for mode in [RenderMode::Scalar, RenderMode::Lut] {
        for out in [OutputFormat::Gray8, OutputFormat::Gray16] {
            let mut s = RenderSurface::new();
            let old = opts(out, 1000.0, mode);
            let new = opts(out, 3000.0, mode);
            drop(s.render(&rig.renderer, &f, &old, &live).unwrap());
            let front = pixels(s.front().unwrap());

            let c = RenderCancellation::new();
            let done = cancel_after(1, &c);
            let r = s.render(&rig.renderer, &f, &new, &c);
            crate::test_hook::set(None);
            assert_eq!(r.err(), Some(RenderError::Cancelled), "{mode:?} {out:?}");
            assert_eq!(done.get(), 1, "stopped after the first block");
            assert_eq!(pixels(s.front().unwrap()), front, "front frame identical");

            let (next, _) = s.render(&rig.renderer, &f, &new, &live).unwrap();
            let (fresh, _) = rig.renderer.render(&f, &new, &live).unwrap();
            assert_eq!(pixels(&next), pixels(&fresh));
            assert_ne!(pixels(&next), front);
        }
    }
}

#[test]
fn raw_target_is_partially_written_when_cancelled_mid_render() {
    let (rig, f) = setup("hook-raw");
    for mode in [RenderMode::Scalar, RenderMode::Lut] {
        let c = RenderCancellation::new();
        cancel_after(1, &c);
        let mut b = vec![7u8; SIDE * SIDE];
        let o = opts(OutputFormat::Gray8, 0.0, mode); // center 0: most pixels 255
        let r = rig
            .renderer
            .render_into(&f, &o, &mut RenderTarget::Gray8(&mut b), &c);
        crate::test_hook::set(None);
        assert_eq!(r.err(), Some(RenderError::Cancelled));
        assert!(b[..BLOCK].iter().any(|&v| v != 7), "first block written");
        assert!(b[BLOCK..].iter().all(|&v| v == 7), "after it untouched");
    }
}

/// /// A cancel that arrives AFTER the last block finishes is not seen: the frame is complete and
/// is published. The caller checks staleness itself.
#[test]
fn cancel_after_last_block_returns_the_complete_frame() {
    let (rig, f) = setup("hook-last");
    let live = RenderCancellation::new();
    for mode in [RenderMode::Scalar, RenderMode::Lut] {
        let o = opts(OutputFormat::Gray8, 1500.0, mode);
        let c = RenderCancellation::new();
        let done = cancel_after(4, &c);
        let mut s = RenderSurface::new();
        let r = s.render(&rig.renderer, &f, &o, &c);
        crate::test_hook::set(None);
        assert_eq!(done.get(), 4);
        assert!(c.is_cancelled());
        let (got, _) = r.unwrap();
        let (fresh, _) = rig.renderer.render(&f, &o, &live).unwrap();
        assert_eq!(pixels(&got), pixels(&fresh));
    }
}
