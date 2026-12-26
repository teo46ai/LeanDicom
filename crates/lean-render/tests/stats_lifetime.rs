//! Automatic window statistics are tied to the decoded frame instance, not to the source
//! path/size/mtime.
mod common;
use common::*;
use lean_pixel::Curve;

fn auto(curve: Curve) -> RenderOptions {
    RenderOptions {
        window: WindowSource::AutoMinMax,
        curve: Some(curve),
        output: OutputFormat::Gray16,
        mode: RenderMode::Scalar,
        ..Default::default()
    }
}

#[test]
fn same_path_size_mtime_with_new_content_gets_fresh_auto_window() {
    let rig = Rig::new("stats-life");
    let c = RenderCancellation::new();
    let mut sp = Spec::new(2, 2, 16, 16, false);
    sp.slope = Some(1.0);
    sp.intercept = Some(0.0);
    let path = rig.dir.write("s.dcm", &sp.build(&[10, 20, 30, 40]));
    let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
    let old = rig.decode_path(&path);
    let (p_old, scanned) = rig
        .renderer
        .plan(&old, &auto(Curve::LinearExact), &c)
        .unwrap();
    assert!(scanned);
    assert_eq!((p_old.window().center, p_old.window().width), (25.0, 30.0));

    // Same path, same size, SAME mtime, different content. The old frame stays alive.
    std::fs::write(&path, sp.build(&[100, 200, 300, 400])).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), mtime);
    rig.engine.invalidate_source(&path);
    let new = rig.decode_path(&path);
    assert!(!std::sync::Arc::ptr_eq(&old, &new));
    let (p_new, scanned) = rig
        .renderer
        .plan(&new, &auto(Curve::LinearExact), &c)
        .unwrap();
    assert!(scanned, "the new frame must perform the first scan");
    assert_eq!(
        (p_new.window().center, p_new.window().width),
        (250.0, 300.0),
        "old statistics were used"
    );
    // A second call does not repeat the scan; with alternating use, both frames keep their own
    // window.
    for _ in 0..3 {
        let (a, sa) = rig
            .renderer
            .plan(&old, &auto(Curve::LinearExact), &c)
            .unwrap();
        let (b, sb) = rig
            .renderer
            .plan(&new, &auto(Curve::LinearExact), &c)
            .unwrap();
        assert!(!sa && !sb);
        assert_eq!((a.window().center, b.window().center), (25.0, 250.0));
    }
}

#[test]
fn stats_cache_does_not_keep_frames_alive_and_cancelled_scan_is_not_cached() {
    let rig = Rig::new("stats-mem");
    let base = rig.manager.snapshot().reserved.as_bytes();
    let mut sp = Spec::new(2, 2, 16, 16, false);
    sp.slope = Some(1.0);
    sp.intercept = Some(0.0);
    let f = rig.decode("m.dcm", &sp.build(&[1, 2, 3, 4]));
    let cancelled = RenderCancellation::new();
    cancelled.cancel();
    assert_eq!(
        rig.renderer
            .plan(&f, &auto(Curve::Linear), &cancelled)
            .err(),
        Some(RenderError::Cancelled)
    );
    let (_, scanned) = rig
        .renderer
        .plan(&f, &auto(Curve::Linear), &RenderCancellation::new())
        .unwrap();
    assert!(scanned, "cancelled scan did not enter the cache");
    let w = std::sync::Arc::downgrade(&f);
    drop(f);
    // A frame is held only by external owners and the engine cache; the statistics cache does not
    // hold an Arc.
    rig.engine.invalidate_source(&rig.dir.0.join("m.dcm"));
    until_dead(&w);
    rig.renderer.clear_luts();
    assert_eq!(rig.manager.snapshot().reserved.as_bytes(), base);
}

fn until_dead(w: &std::sync::Weak<lean_decode::DecodedFrame>) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while w.strong_count() > 0 {
        assert!(
            std::time::Instant::now() < end,
            "frame not released: the statistics cache may still hold it"
        );
        std::thread::yield_now();
    }
}

#[test]
fn window_as_pixel_includes_padding_default_excludes_it() {
    let rig = Rig::new("stats-pad");
    let c = RenderCancellation::new();
    let mut sp = Spec::new(2, 2, 16, 16, false);
    sp.slope = Some(1.0);
    sp.intercept = Some(0.0);
    sp.padding = Some((0, None));
    let f = rig.decode("p.dcm", &sp.build(&[0, 100, 200, 0]));
    let plan = |pad| {
        rig.renderer
            .plan(
                &f,
                &RenderOptions {
                    padding: pad,
                    ..auto(Curve::LinearExact)
                },
                &c,
            )
            .unwrap()
            .0
            .window()
    };
    let excl = plan(PaddingPolicy::BackgroundBlack);
    assert_eq!((excl.center, excl.width), (150.0, 100.0));
    assert_eq!(plan(PaddingPolicy::BackgroundWhite).center, 150.0);
    let incl = plan(PaddingPolicy::WindowAsPixel);
    assert_eq!(
        (incl.center, incl.width),
        (100.0, 200.0),
        "WindowAsPixel includes padding in the statistics"
    );
}
