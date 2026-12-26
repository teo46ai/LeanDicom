//! LUT cache never exceeds its configured limits under any condition.
mod common;
use std::sync::Arc;

use common::*;
use lean_pixel::Curve;
use lean_render::lut_cache::LutCache;
use lean_resources::ResourcePriority;

struct Env {
    rig: Rig,
    frame: FrameHandle,
}

fn env(tag: &str) -> Env {
    let rig = Rig::new(tag);
    let mut sp = Spec::new(4, 4, 16, 16, false);
    sp.slope = Some(1.0);
    sp.intercept = Some(0.0);
    let frame = rig.decode("c.dcm", &sp.build(&(0..16).collect::<Vec<_>>()));
    Env { rig, frame }
}

fn lut(e: &Env, out: OutputFormat, center: f64) -> Arc<Lut> {
    let c = RenderCancellation::new();
    let o = RenderOptions {
        window: WindowSource::Manual {
            center,
            width: 100.0,
        },
        curve: Some(Curve::LinearExact),
        output: out,
        ..Default::default()
    };
    let (plan, _) = e.rig.renderer.plan(&e.frame, &o, &c).unwrap();
    Arc::new(
        e.rig
            .renderer
            .build_lut(&plan, ResourcePriority::Interactive, &c)
            .unwrap(),
    )
}

#[test]
fn oversized_table_is_returned_but_neither_cached_nor_evicts_others() {
    let e = env("lc-big");
    let small = lut(&e, OutputFormat::Gray8, 1.0); // 64 KiB
    let big = lut(&e, OutputFormat::Gray16, 1.0); // 128 KiB
    assert!(big.bytes() > 65536 && small.bytes() <= 65536);
    let cache = LutCache::new(8, 65536);
    cache.insert(small.clone());
    let got = cache.insert(big.clone());
    assert!(Arc::ptr_eq(&got, &big), "given to the caller");
    let m = cache.metrics();
    assert_eq!(m.entries, 1, "small table is kept");
    assert!(m.bytes <= 65536);
    assert!(cache.get(small.key()).is_some());
    assert!(cache.get(big.key()).is_none());
}

#[test]
fn exact_fit_one_byte_short_and_zero_limits() {
    let e = env("lc-fit");
    let t = lut(&e, OutputFormat::Gray8, 1.0);
    let b = t.bytes();
    let exact = LutCache::new(4, b);
    exact.insert(t.clone());
    assert_eq!((exact.metrics().entries, exact.metrics().bytes), (1, b));
    let short = LutCache::new(4, b - 1);
    short.insert(t.clone());
    assert_eq!(short.metrics().entries, 0, "one byte short does not fit");
    for cache in [LutCache::new(0, u64::MAX), LutCache::new(4, 0)] {
        let got = cache.insert(t.clone());
        assert!(Arc::ptr_eq(&got, &t));
        let m = cache.metrics();
        assert_eq!((m.entries, m.bytes), (0, 0), "runs without cache");
        assert!(cache.get(t.key()).is_none());
    }
    let empty = LutCache::new(4, b);
    assert_eq!((empty.metrics().entries, empty.metrics().bytes), (0, 0));
}

#[test]
fn bounds_hold_and_reservation_returns_after_last_arc_drops() {
    let e = env("lc-ret");
    let base = e.rig.manager.snapshot().reserved.as_bytes();
    let cache = LutCache::new(3, 3 * 65536);
    for i in 0..20 {
        let t = lut(&e, OutputFormat::Gray8, f64::from(i));
        let held = cache.insert(t);
        let m = cache.metrics();
        assert!(m.entries <= 3 && m.bytes <= 3 * 65536, "i={i}: {m:?}");
        drop(held);
    }
    assert_eq!(cache.metrics().entries, 3);
    cache.clear();
    assert_eq!(e.rig.manager.snapshot().reserved.as_bytes(), base);
    // An evicted table that an external owner still holds keeps its reservation until the last Arc
    // is dropped.
    let t = lut(&e, OutputFormat::Gray8, 99.0);
    let keep = cache.insert(t);
    let other = LutCache::new(1, 65536);
    other.insert(keep.clone());
    other.insert(lut(&e, OutputFormat::Gray8, 100.0));
    assert!(e.rig.manager.snapshot().reserved.as_bytes() >= base + 65536);
    other.clear();
    cache.clear();
    drop(keep);
    assert_eq!(e.rig.manager.snapshot().reserved.as_bytes(), base);
}

#[test]
fn concurrent_inserts_never_exceed_limits_and_converge() {
    let e = Arc::new(env("lc-par"));
    let cache = Arc::new(LutCache::new(4, 4 * 65536));
    let tables: Vec<Arc<Lut>> = (0..16)
        .map(|i| lut(&e, OutputFormat::Gray8, f64::from(i % 6)))
        .collect();
    let tables = Arc::new(tables);
    std::thread::scope(|s| {
        for t in 0..4 {
            let (cache, tables) = (cache.clone(), tables.clone());
            s.spawn(move || {
                for k in 0..200 {
                    let l = &tables[(k * 7 + t) % tables.len()];
                    cache.insert(l.clone());
                    let m = cache.metrics();
                    assert!(m.entries <= 4 && m.bytes <= 4 * 65536, "{m:?}");
                }
            });
        }
    });
    let m = cache.metrics();
    assert!(m.entries <= 4);
    drop(tables);
    cache.clear();
}
