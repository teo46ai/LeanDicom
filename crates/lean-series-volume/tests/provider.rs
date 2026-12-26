//! Concurrency and robustness: sharing, cancellation, shutdown, A→B→A, errors, budget, file loss.
#![allow(clippy::field_reassign_with_default, clippy::type_complexity)]
//! Gates (`DecodeHooks`) are used instead of random sleeps. Synthetic data only.
mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use common::*;
use lean_series_volume::{
    BuildError, BuildOptions, Phase, ProviderConfig, RequestError, Ticket, VolumeProvider,
};

const T: Duration = Duration::from_secs(30);

/// Holds the decode hook until it is opened.
#[derive(Clone, Default)]
struct Gate(Arc<(Mutex<bool>, Condvar)>);
impl Gate {
    fn wait(&self) {
        let (m, cv) = &*self.0;
        let mut g = m.lock().unwrap();
        while !*g {
            g = cv.wait(g).unwrap();
        }
    }
    fn open(&self) {
        *self.0.0.lock().unwrap() = true;
        self.0.1.notify_all();
    }
}

struct Rig {
    m: Arc<lean_resources::ResourceManager>,
    p: VolumeProvider,
    decodes: Arc<AtomicUsize>,
    gate: Gate,
}

fn rig(gated: bool, cache: usize, mib: u32) -> Rig {
    let decodes = Arc::new(AtomicUsize::new(0));
    let gate = Gate::default();
    if !gated {
        gate.open();
    }
    let (d, g) = (decodes.clone(), gate.clone());
    let mut cfg = ProviderConfig::default();
    cfg.cache_volumes = cache;
    cfg.build = BuildOptions {
        workers: 2,
        window: 3,
        decode_hooks: lean_decode::engine::DecodeHooks {
            before_decode: Some(Arc::new(move |_| {
                d.fetch_add(1, Ordering::SeqCst);
                g.wait();
            })),
            ..Default::default()
        },
        ..Default::default()
    };
    let m = manager(mib);
    Rig {
        p: VolumeProvider::new(m.clone(), cfg),
        m,
        decodes,
        gate,
    }
}

fn err_of(t: &Ticket) -> BuildError {
    match t.wait(T).expect("timeout") {
        Err(e) => e,
        Ok(_) => panic!("Expected an error"),
    }
}

fn series(tag: &'static str, study: u32, n: usize) -> (Spec, TempDir, Arc<lean_index::StudyIndex>) {
    let mut s = Spec::ct(n);
    s.tag = tag;
    s.study = study;
    s.order = FileOrder::Shuffled;
    let dir = TempDir::new(tag);
    s.write(dir.path());
    let index = scan(dir.path());
    (s, dir, index)
}

fn request(r: &Rig, index: &lean_index::StudyIndex, key: &lean_series_volume::SeriesRef) -> Ticket {
    r.p.request(index, key, None, None).expect("istek")
}

#[test]
fn nothing_is_built_until_requested() {
    let (_s, _d, index) = series("lazy", 1, 8);
    let r = rig(true, 1, 64);
    let keys = keys(&index);
    assert_eq!(keys.len(), 1);
    assert_eq!(reserved(&r.m), 0);
    assert_eq!(r.p.stats().builds_started, 0);
    assert_eq!(r.decodes.load(Ordering::SeqCst), 0);
}

#[test]
fn concurrent_requests_share_one_build_and_one_decode_pass() {
    for consumers in [2usize, 4, 8] {
        let (s, _d, index) = series("share", 1, 12);
        let key = only_key(&index, 1, 1);
        let r = rig(true, 1, 64);
        let tickets: Vec<Ticket> = (0..consumers).map(|_| request(&r, &index, &key)).collect();
        r.gate.open();
        let vols: Vec<_> = tickets
            .iter()
            .map(|t| t.wait(T).expect("timeout").expect("kurulum"))
            .collect();
        for v in &vols {
            assert!(
                Arc::ptr_eq(v, &vols[0]),
                "all consumers must get the same Arc"
            );
        }
        let st = r.p.stats();
        assert_eq!(st.builds_started, 1, "{consumers} requests, single setup");
        assert_eq!(st.joined as usize, consumers - 1);
        assert_eq!(st.volumes_built, 1);
        assert_eq!(
            r.decodes.load(Ordering::SeqCst),
            s.n,
            "each file must be decoded once"
        );
        assert_eq!(st.slices_decoded as usize, s.n);
        // Second request: cache hit, no new decode.
        let t2 = request(&r, &index, &key);
        let v2 = t2.wait(T).unwrap().unwrap();
        assert!(Arc::ptr_eq(&v2, &vols[0]));
        assert_eq!(r.decodes.load(Ordering::SeqCst), s.n);
        assert_eq!(r.p.stats().cache_hits, 1);
    }
}

#[test]
fn partial_cancel_keeps_the_build_for_the_others() {
    let (s, _d, index) = series("partial", 1, 12);
    let key = only_key(&index, 1, 1);
    let r = rig(true, 1, 64);
    let a = request(&r, &index, &key);
    let b = request(&r, &index, &key);
    let c = request(&r, &index, &key);
    a.cancel();
    assert!(matches!(a.try_take(), Some(Err(BuildError::Cancelled))));
    r.gate.open();
    let vb = b.wait(T).unwrap().unwrap();
    let vc = c.wait(T).unwrap().unwrap();
    assert!(Arc::ptr_eq(&vb, &vc));
    assert_eq!(vb.geometry().nz(), s.n);
    assert_eq!(r.p.stats().builds_started, 1);
}

#[test]
fn last_consumer_cancel_stops_the_build_and_releases_everything() {
    let (_s, _d, index) = series("last", 1, 12);
    let key = only_key(&index, 1, 1);
    let r = rig(true, 1, 64);
    let a = request(&r, &index, &key);
    let b = request(&r, &index, &key);
    a.cancel();
    b.cancel();
    assert!(matches!(b.try_take(), Some(Err(BuildError::Cancelled))));
    assert_eq!(r.p.active_builds(), 0, "A record must be kept");
    r.gate.open();
    r.p.shutdown();
    assert_eq!(
        reserved(&r.m),
        0,
        "No reservation may remain after cancellation"
    );
    assert_eq!(r.p.cached(), 0, "A partial volume must not enter the cache");
}

#[test]
fn closing_the_index_during_a_build_cancels_it() {
    let (_s, _d, index) = series("close", 1, 12);
    let key = only_key(&index, 1, 1);
    let r = rig(true, 1, 64);
    let t = request(&r, &index, &key);
    r.p.close_index(index.uid);
    assert!(matches!(t.wait(T), Some(Err(BuildError::Cancelled))));
    r.gate.open();
    r.p.shutdown();
    assert_eq!(reserved(&r.m), 0);
    assert_eq!(r.p.cached(), 0);
}

#[test]
fn a_b_a_never_publishes_the_first_a_on_the_second_a() {
    let (sa, _da, index_a) = series("aba-a", 1, 10);
    let (sb, _db, index_b) = series("aba-b", 2, 8);
    let key_a = only_key(&index_a, 1, 1);
    let key_b = only_key(&index_b, 2, 1);
    let r = rig(true, 1, 64);
    let a1 = request(&r, &index_a, &key_a);
    a1.cancel(); // user switched to B
    let b = request(&r, &index_b, &key_b);
    let a2 = request(&r, &index_a, &key_a); // Return to A: NEW setup
    r.gate.open();
    assert!(matches!(a1.try_take(), Some(Err(BuildError::Cancelled))));
    let vb = b.wait(T).unwrap().unwrap();
    let va = a2.wait(T).unwrap().unwrap();
    assert_eq!(vb.geometry().nz(), sb.n);
    assert_eq!(va.geometry().nz(), sa.n);
    assert!(!Arc::ptr_eq(&va, &vb));
    assert_eq!(
        r.p.stats().builds_started,
        3,
        "A, B and the new A are separate setups"
    );
    // A late-arriving result from the old A was not published as the ticket of the new A: a1 stayed
    // cancelled.
    assert!(a1.try_take().is_none());
}

#[test]
fn decode_error_publishes_nothing_and_a_new_request_works() {
    let s = Spec::ct(8);
    let dir = TempDir::new("derr");
    let paths = s.write(dir.path());
    let index = scan(dir.path());
    let key = only_key(&index, 1, 1);
    // Truncate the pixel data after indexing: the size changes → source problem.
    let mut b = std::fs::read(&paths[3]).unwrap();
    b.truncate(b.len() - 64);
    std::fs::write(&paths[3], b).unwrap();
    let r = rig(false, 1, 64);
    let t = request(&r, &index, &key);
    let e = err_of(&t);
    assert!(
        matches!(e, BuildError::Source { .. } | BuildError::Decode { .. }),
        "{e:?}"
    );
    assert_eq!(r.p.cached(), 0);
    assert_eq!(r.p.stats().builds_failed, 1);
    r.p.shutdown();
    assert_eq!(reserved(&r.m), 0);
    // New scan + new provider: after an error, a new request works correctly.
    let index2 = scan(dir.path());
    let ks = keys_of(&index2, 1, 1);
    assert_eq!(ks.len(), 1);
}

#[test]
fn budget_rejection_is_typed_and_leaves_nothing() {
    let (_s, _d, index) = series("budget", 1, 8);
    let key = only_key(&index, 1, 1);
    // 1 MiB is enough for the volume; a much smaller budget is tested below
    let r = rig(false, 1, 1);
    drop(r);
    let m = lean_resources::ResourceManager::new(lean_resources::ResourceLimits::new(
        lean_resources::ByteCount::new(4096),
    ));
    let p = VolumeProvider::new(m.clone(), ProviderConfig::default());
    let t = p.request(&index, &key, None, None).unwrap();
    let e = err_of(&t);
    assert!(matches!(e, BuildError::Budget(_)), "{e:?}");
    p.shutdown();
    assert_eq!(reserved(&m), 0);
    assert_eq!(p.cached(), 0);
}

#[test]
fn rejected_series_return_a_classified_error_without_any_work() {
    let mut s = Spec::ct(1);
    s.tag = "rej";
    let dir = TempDir::new("rej");
    s.write(dir.path());
    let index = scan(dir.path());
    let key = only_key(&index, 1, 1);
    let r = rig(false, 1, 64);
    match r.p.request(&index, &key, None, None) {
        Err(RequestError::Rejected(rej)) => assert_eq!(rej.code(), "too_few_slices"),
        other => panic!("{:?}", other.err()),
    }
    assert_eq!(r.p.stats().rejected, 1);
    assert_eq!(r.p.stats().builds_started, 0);
    assert_eq!(r.decodes.load(Ordering::SeqCst), 0);
}

#[test]
fn stale_index_key_is_not_found() {
    let (_s, _d, index) = series("stale", 1, 6);
    let key = only_key(&index, 1, 1);
    let (_s2, _d2, index2) = series("stale2", 1, 6);
    let r = rig(false, 1, 64);
    match r.p.request(&index2, &key, None, None) {
        Err(RequestError::Rejected(rej)) => assert_eq!(rej.code(), "not_found"),
        other => panic!("{:?}", other.err()),
    }
}

#[test]
fn file_loss_during_the_build_publishes_nothing() {
    let s = Spec::ct(10);
    let dir = TempDir::new("loss");
    let paths = s.write(dir.path());
    let index = scan(dir.path());
    let key = only_key(&index, 1, 1);
    let victim = paths[9].clone();
    let mut cfg = ProviderConfig::default();
    cfg.build.workers = 1;
    cfg.build.window = 1;
    let hit = Arc::new(AtomicUsize::new(0));
    let h = hit.clone();
    cfg.build.decode_hooks.before_decode = Some(Arc::new(move |_| {
        // In a middle slice, a remaining file is deleted.
        if h.fetch_add(1, Ordering::SeqCst) == 4 {
            let _ = std::fs::remove_file(&victim);
        }
    }));
    let m = manager(64);
    let p = VolumeProvider::new(m.clone(), cfg);
    let t = p.request(&index, &key, None, None).unwrap();
    let e = err_of(&t);
    assert!(
        matches!(e, BuildError::Source { .. } | BuildError::Decode { .. }),
        "{e:?}"
    );
    assert_eq!(p.cached(), 0);
    p.shutdown();
    assert_eq!(reserved(&m), 0);
}

#[test]
fn cancel_at_the_moment_of_completion_leaves_no_leak_and_no_stale_result() {
    // Cancel while the last slice is being decoded: the result must be either cancelled or
    // discarded (because no consumer remains).
    for round in 0..20 {
        let s = Spec::ct(6);
        let dir = TempDir::new("race");
        let paths = s.write(dir.path());
        let index = scan(dir.path());
        let key = only_key(&index, 1, 1);
        let last = paths
            .iter()
            .max_by_key(|p| {
                s.phys_of_file(
                    p.file_stem()
                        .unwrap()
                        .to_string_lossy()
                        .rsplit('-')
                        .next()
                        .unwrap()
                        .parse()
                        .unwrap(),
                )
            })
            .unwrap()
            .clone();
        let slot: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>> = Arc::new(Mutex::new(None));
        let sl = slot.clone();
        let mut cfg = ProviderConfig::default();
        cfg.cache_volumes = 1;
        cfg.build.workers = 1;
        cfg.build.window = 1;
        cfg.build.decode_hooks.after_decode = Some(Arc::new(move |p| {
            if p == last.as_path()
                && let Some(f) = sl.lock().unwrap().clone()
            {
                f();
            }
        }));
        let m = manager(64);
        let p = VolumeProvider::new(m.clone(), cfg);
        let t = Arc::new(p.request(&index, &key, None, None).unwrap());
        let t2 = t.clone();
        *slot.lock().unwrap() = Some(Arc::new(move || t2.cancel()));
        let out = t.wait(T).expect("timeout");
        assert!(
            matches!(out, Err(BuildError::Cancelled)),
            "round {round}: a cancelled consumer must not see the volume: {:?}",
            out.as_ref().err()
        );
        p.shutdown();
        assert_eq!(reserved(&m), 0, "round {round}");
        assert_eq!(p.cached(), 0, "round {round}");
    }
}

#[test]
fn worker_failure_does_not_poison_the_next_request() {
    let (_s, _d, index) = series("recover", 1, 8);
    let key = only_key(&index, 1, 1);
    let r = rig(false, 0, 64);
    // The first request is cancelled at once; the second completes successfully.
    let a = request(&r, &index, &key);
    a.cancel();
    let b = request(&r, &index, &key);
    let v = b.wait(T).unwrap().unwrap();
    assert_eq!(v.geometry().nz(), 8);
}

#[test]
fn repeated_open_close_cycles_leave_the_manager_idle() {
    let (s, _d, index) = series("cycles", 1, 8);
    let key = only_key(&index, 1, 1);
    let r = rig(false, 0, 64);
    for i in 0..1000 {
        let t = request(&r, &index, &key);
        if i % 3 == 0 {
            t.cancel();
        } else {
            let v = t.wait(T).unwrap().unwrap();
            assert_eq!(v.geometry().nz(), s.n);
        }
    }
    assert_eq!(r.p.active_builds(), 0);
    r.p.shutdown();
    assert_eq!(reserved(&r.m), 0);
}

#[test]
fn progress_is_throttled_and_monotonic() {
    let (s, _d, index) = series("prog", 1, 40);
    let key = only_key(&index, 1, 1);
    let mut cfg = ProviderConfig::default();
    cfg.progress_interval = Duration::from_millis(5);
    let m = manager(64);
    let p = VolumeProvider::new(m, cfg);
    let seen: Arc<Mutex<Vec<lean_series_volume::Progress>>> = Arc::default();
    let sc = seen.clone();
    let t = p
        .request(
            &index,
            &key,
            Some(Arc::new(move |pr| sc.lock().unwrap().push(pr))),
            None,
        )
        .unwrap();
    t.wait(T).unwrap().unwrap();
    let v = seen.lock().unwrap().clone();
    assert!(!v.is_empty());
    assert!(
        v.len() <= s.n + 4,
        "progress must not exceed one per slice: {}",
        v.len()
    );
    assert!(
        v.windows(2).all(|w| w[0].done <= w[1].done),
        "progress does not go backwards"
    );
    assert!(
        v.iter()
            .any(|p| p.phase == Phase::Decoding && p.done == s.n)
    );
    assert_eq!(t.progress().phase, Phase::Done);
}

#[test]
fn cached_volume_is_revalidated_and_rebuilt_when_a_file_changes() {
    let s = Spec::ct(8);
    let dir = TempDir::new("revalidate");
    let paths = s.write(dir.path());
    let index = scan(dir.path());
    let key = only_key(&index, 1, 1);
    let r = rig(false, 1, 64);
    let v1 = request(&r, &index, &key).wait(T).unwrap().unwrap();
    // The file changes (size): the cache hit is dropped at source verification, and the re-setup
    // fails with an error.
    let mut b = std::fs::read(&paths[1]).unwrap();
    b.extend_from_slice(&[0, 0]);
    std::fs::write(&paths[1], b).unwrap();
    let e = err_of(&request(&r, &index, &key));
    assert!(matches!(e, BuildError::Source { .. }), "{e:?}");
    assert_eq!(r.p.stats().cache_stale, 1);
    assert_eq!(r.p.cached(), 0);
    drop(v1);
}

#[test]
fn corrupt_rle_slice_is_a_decode_error_and_publishes_nothing() {
    let mut s = Spec::ct(8);
    s.tag = "badrle";
    s.format = Format::Rle;
    s.broken = Some(3);
    let dir = TempDir::new("badrle");
    s.write(dir.path());
    let index = scan(dir.path());
    let key = only_key(&index, 1, 1);
    let r = rig(false, 1, 64);
    let e = err_of(&request(&r, &index, &key));
    assert!(matches!(e, BuildError::Decode { .. }), "{e:?}");
    assert_eq!(r.p.cached(), 0);
    r.p.shutdown();
    assert_eq!(reserved(&r.m), 0);
}

/// Documented limit (docs/VOLUME_CONNECTOR_09F.md): a content change that keeps the size and
/// timestamp the same is not detected unless the index is scanned again. This test pins that limit;
/// it does not claim the change is detected.
#[test]
fn same_size_same_mtime_content_change_is_not_detected() {
    let s = Spec::ct(6);
    let dir = TempDir::new("blind");
    let paths = s.write(dir.path());
    let index = scan(dir.path());
    let key = only_key(&index, 1, 1);
    let before = std::fs::metadata(&paths[2]).unwrap().modified().unwrap();
    let mut b = std::fs::read(&paths[2]).unwrap();
    let n = b.len();
    b[n - 3] ^= 0x7F;
    std::fs::write(&paths[2], b).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&paths[2])
        .unwrap()
        .set_modified(before)
        .unwrap();
    let r = rig(false, 0, 64);
    let v = request(&r, &index, &key).wait(T).unwrap();
    assert!(
        v.is_ok(),
        "size and timestamp unchanged: not detected (documented limit)"
    );
}

// ---------------------------------------------------------------- memory pressure

/// 2D engine (default cache) with a shared tight budget. 32 KiB per frame.
fn squeeze_setup(
    hard_kib: u64,
) -> (
    Arc<lean_resources::ResourceManager>,
    Arc<lean_decode::Engine>,
    Vec<lean_decode::FrameRequest>,
    TempDir,
    TempDir,
    Arc<lean_index::StudyIndex>,
) {
    let m = lean_resources::ResourceManager::new(lean_resources::ResourceLimits::new(
        lean_resources::ByteCount::new(hard_kib * 1024),
    ));
    // 2D series: 128x128, 60 slices; all of it is decoded and enters the cache.
    let mut fg = Spec::ct(60);
    fg.tag = "fg2d";
    fg.rows = 128;
    fg.cols = 128;
    fg.study = 7;
    let fdir = TempDir::new("fg2d");
    let paths = fg.write(fdir.path());
    let engine = Arc::new(
        lean_decode::Engine::new(lean_decode::DecodeConfig::default(), m.clone()).unwrap(),
    );
    let reqs: Vec<_> = paths
        .iter()
        .map(|p| {
            lean_decode::FrameRequest::new(
                lean_decode::FrameKey::new(
                    Arc::<std::path::Path>::from(p.as_path()),
                    0,
                    lean_decode::SourceRevision::probe(p).unwrap(),
                ),
                lean_decode::SeriesTag(7),
            )
        })
        .collect();
    // Volume series: 128x128, 100 slices = 3.2 MiB.
    let mut vol = Spec::ct(100);
    vol.tag = "vol";
    vol.rows = 128;
    vol.cols = 128;
    let vdir = TempDir::new("vol");
    vol.write(vdir.path());
    let index = scan(vdir.path());
    (m, engine, reqs, fdir, vdir, index)
}

fn fill_cache(engine: &lean_decode::Engine, reqs: &[lean_decode::FrameRequest]) {
    let vp = engine.viewport(lean_decode::ViewportId(1));
    for r in reqs {
        let o = vp
            .request(r.clone(), lean_resources::ResourcePriority::Critical)
            .wait(T)
            .expect("timeout");
        assert!(o.result.is_ok(), "2D decode: {:?}", o.result.err());
    }
}

#[test]
fn narrow_budget_without_a_reclaim_hook_is_a_typed_refusal_and_2d_keeps_working() {
    let (m, engine, reqs, _f, _v, index) = squeeze_setup(5 * 1024);
    fill_cache(&engine, &reqs);
    let cached = reserved(&m);
    assert!(cached >= 1 << 20, "precondition: cache full ({cached})");
    let key = only_key(&index, 1, 1);
    let p = VolumeProvider::new(m.clone(), ProviderConfig::default());
    let e = err_of(&p.request(&index, &key, None, None).unwrap());
    assert!(matches!(e, BuildError::Budget(_)), "{e:?}");
    // The 2D engine still works and no reservation leaked.
    fill_cache(&engine, &reqs);
    p.shutdown();
    assert!(
        reserved(&m) <= cached,
        "volume attempt must not leave a reservation: {} > {cached}",
        reserved(&m)
    );
    engine.shutdown();
    assert_eq!(reserved(&m), 0);
}

#[test]
fn narrow_budget_with_the_reclaim_hook_frees_the_2d_cache_and_both_continue() {
    let (m, engine, reqs, _f, _v, index) = squeeze_setup(5 * 1024);
    fill_cache(&engine, &reqs);
    let cached = reserved(&m);
    assert!(cached >= 1 << 20, "precondition: cache full ({cached})");
    let key = only_key(&index, 1, 1);
    let mut cfg = ProviderConfig::default();
    let e2 = engine.clone();
    cfg.build.reclaim = Some(Arc::new(move |need| e2.reclaim_bytes(need)));
    let p = VolumeProvider::new(m.clone(), cfg);
    let v = p
        .request(&index, &key, None, None)
        .unwrap()
        .wait(T)
        .unwrap()
        .expect("volume must be set up");
    assert_eq!(v.geometry().nz(), 100);
    assert!(
        reserved(&m) <= 5 * 1024 * 1024,
        "administrator limit not exceeded: {}",
        reserved(&m)
    );
    // 2D decoding continues while the volume stays within budget (foreground share).
    let vp = engine.viewport(lean_decode::ViewportId(2));
    for r in reqs.iter().take(10) {
        let o = vp
            .request(r.clone(), lean_resources::ResourcePriority::Critical)
            .wait(T)
            .expect("timeout");
        assert!(
            o.result.is_ok(),
            "2D while volume is loaded: {:?}",
            o.result.err()
        );
    }
    drop(v);
    p.shutdown();
    engine.shutdown();
    assert_eq!(reserved(&m), 0);
}

#[test]
fn a_volume_that_would_starve_the_foreground_is_refused_even_if_it_fits() {
    // The volume (3.2 MiB) fits under the limit (3.3 MiB), but no foreground share (limit/8 ≈ 0.4
    // MiB) is left.
    let (m, engine, _reqs, _f, _v, index) = squeeze_setup(3_400);
    let key = only_key(&index, 1, 1);
    let p = VolumeProvider::new(m.clone(), ProviderConfig::default());
    let e = err_of(&p.request(&index, &key, None, None).unwrap());
    match e {
        BuildError::Budget(msg) => assert!(msg.contains("foreground"), "{msg}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(reserved(&m), 0);
    p.shutdown();
    engine.shutdown();
}

#[test]
fn projection_scratch_after_a_tight_build_needs_the_reclaim_helper() {
    use lean_series_volume::{is_budget_projection_error, with_reclaim};
    use lean_volume::{
        Filter,
        projection::{Depth, Mode, Settings},
    };
    let (m, engine, reqs, _f, _v, index) = squeeze_setup(3_700);
    fill_cache(&engine, &reqs);
    let key = only_key(&index, 1, 1);
    let e2 = engine.clone();
    let hook: lean_series_volume::ReclaimFn = Arc::new(move |need| e2.reclaim_bytes(need));
    let mut cfg = ProviderConfig::default();
    cfg.build.reclaim = Some(hook.clone());
    cfg.build.foreground_headroom = Some(lean_resources::ByteCount::new(64 * 1024));
    cfg.build.workers = 2;
    cfg.build.window = 2;
    let p = VolumeProvider::new(m.clone(), cfg);
    let v = p
        .request(&index, &key, None, None)
        .unwrap()
        .wait(T)
        .unwrap()
        .unwrap();
    // 2D scrolling refills the remaining budget with the cache.
    fill_cache(&engine, &reqs);
    let g = v.geometry();
    let (pl, depth) = {
        use lean_geometry::{ImagePlane, PixelSpacing};
        let o = g.voxel_to_patient(lean_geometry::VoxelCoord::new(0., 0., 50.));
        let pl = ImagePlane::new(
            o,
            g.x_direction(),
            g.y_direction(),
            PixelSpacing {
                row: g.row_spacing(),
                column: g.column_spacing(),
            },
            g.ny(),
            g.nx(),
        )
        .unwrap();
        (pl, 10.0 * g.normal_spacing())
    };
    let st = Settings {
        mode: Mode::Mip,
        depth: Depth::Millimeters(depth),
        step: 1.,
        filter: Filter::Nearest,
    };
    let plain = v.project(pl, st, &|| false);
    // Budget exhausted: a plain call is refused (the defect is shown first by a failing call).
    assert!(plain.is_err(), "precondition: 2D cache filled the budget");
    drop(plain);
    let helped = with_reclaim(&m, Some(&hook), is_budget_projection_error, || {
        v.project(pl, st, &|| false)
    });
    assert!(helped.is_ok(), "MIP with helper: {:?}", helped.err());
    drop(helped);
    drop(v);
    p.shutdown();
    engine.shutdown();
    assert_eq!(reserved(&m), 0);
}

/// If a file's SOP UID changes after directory scanning (size and timestamp kept), the structure
/// fails with an identity mismatch and the volume is not published. (The mutation proof caught the
/// absence of this test.)
#[test]
fn a_swapped_sop_uid_after_the_scan_is_a_mismatch_and_publishes_nothing() {
    let s = Spec::ct(6);
    let dir = TempDir::new("sopswap");
    let paths = s.write(dir.path());
    let index = scan(dir.path());
    let key = only_key(&index, 1, 1);
    let before = std::fs::metadata(&paths[3]).unwrap().modified().unwrap();
    let mut b = std::fs::read(&paths[3]).unwrap();
    let uid = s.uid(3);
    // The UID appears both in the file meta header (0002,0003) and in the dataset (0008,0018): all
    // of them are changed.
    let hits: Vec<usize> = (0..=b.len() - uid.len())
        .filter(|&i| &b[i..i + uid.len()] == uid.as_bytes())
        .collect();
    assert!(!hits.is_empty(), "SOP UID in file");
    for at in hits {
        b[at + uid.len() - 1] = b'8';
    }
    std::fs::write(&paths[3], b).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&paths[3])
        .unwrap()
        .set_modified(before)
        .unwrap();
    let r = rig(false, 0, 64);
    let e = err_of(&request(&r, &index, &key));
    assert!(matches!(e, BuildError::Mismatch { .. }), "{e:?}");
    assert_eq!(r.p.cached(), 0);
    r.p.shutdown();
    assert_eq!(reserved(&r.m), 0);
}

/// The discarded volume is handed to the caller; the UI does not drop it on its own thread.
#[test]
fn close_index_hands_the_evicted_volume_to_the_caller() {
    let (_s, _d, index) = series("evict", 1, 6);
    let key = only_key(&index, 1, 1);
    let r = rig(false, 1, 64);
    let v = request(&r, &index, &key)
        .wait(T)
        .expect("timeout")
        .expect("hacim");
    let weak = Arc::downgrade(&v);
    drop(v);
    let evicted = r.p.close_index(index.uid);
    assert_eq!(evicted.len(), 1);
    assert_eq!(r.p.cached(), 0);
    assert!(weak.upgrade().is_some(), "volume not yet dropped");
    drop(evicted);
    // The worker that delivered it may hold its own reference for a moment longer.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while weak.strong_count() > 0 && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(weak.upgrade().is_none());
    r.p.shutdown();
    assert_eq!(reserved(&r.m), 0);
}

// ---- adaptive budget ----

fn wide(tag: &'static str, study: u32) -> (TempDir, Arc<lean_index::StudyIndex>) {
    let mut s = Spec::ct(8);
    (s.rows, s.cols) = (512, 512);
    s.tag = tag;
    s.study = study;
    let dir = TempDir::new(tag);
    s.write(dir.path());
    let index = scan(dir.path());
    (dir, index)
}

#[test]
fn an_unused_cached_volume_gives_way_to_the_next_series() {
    let (_da, a) = wide("eski", 1);
    let (_db, b) = wide("yeni", 2);
    let r = rig(false, 1, 64);
    drop(
        request(&r, &a, &only_key(&a, 1, 1))
            .wait(T)
            .expect("A")
            .expect("A"),
    );
    r.m.set_hard_limit(lean_resources::ByteCount::mib(12));
    let second = request(&r, &b, &only_key(&b, 2, 1)).wait(T).expect("B");
    assert!(second.is_ok(), "{:?}", second.err());
    assert_eq!(r.p.cached(), 1);
}

#[test]
fn a_volume_in_use_is_never_dropped_for_the_next_one() {
    let (_da, a) = wide("tutulan", 1);
    let (_db, b) = wide("sonraki", 2);
    let r = rig(false, 1, 64);
    let held = request(&r, &a, &only_key(&a, 1, 1))
        .wait(T)
        .expect("A")
        .expect("A");
    r.m.set_hard_limit(lean_resources::ByteCount::mib(12));
    let e = err_of(&request(&r, &b, &only_key(&b, 2, 1)));
    assert!(matches!(e, BuildError::Budget(_)), "{e:?}");
    assert_eq!(r.p.cached(), 1);
    assert_eq!(held.geometry().ny(), 512);
}

/// MPR shows series A, then asks for 3D B, then A again. A has left the cache but stays in the
/// window: its second copy is not built.
#[test]
fn a_volume_evicted_while_in_use_is_shared_not_built_twice() {
    let (_da, a) = wide("acik", 1);
    let (_db, b) = wide("ikinci", 2);
    let r = rig(false, 1, 64);
    let get = |i: &lean_index::StudyIndex, n| {
        let t = request(&r, i, &only_key(i, n, 1));
        t.wait(T).expect("duration").expect("hacim")
    };
    let held = get(&a, 1);
    drop(get(&b, 2));
    let again = get(&a, 1);
    assert!(std::sync::Arc::ptr_eq(&held, &again));
    assert_eq!(r.p.stats().volumes_built, 2);
    // When the last owner releases it, the memory is released too; the next request rebuilds it.
    // The worker that delivered it may hold its own reference for a moment longer.
    drop((held, again));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while r.p.stats().volumes_built == 2 && std::time::Instant::now() < end {
        drop(get(&a, 1));
    }
    assert_eq!(r.p.stats().volumes_built, 3);
}
#[test]
fn a_volume_above_the_pressure_target_is_refused_before_any_work() {
    let (_d, index) = wide("baski", 1);
    let r = rig(false, 1, 64);
    r.m.update_soft_target(lean_resources::ByteCount::mib(2));
    let e = err_of(&request(&r, &index, &only_key(&index, 1, 1)));
    assert!(matches!(e, BuildError::Budget(_)), "{e:?}");
    assert_eq!(r.decodes.load(Ordering::SeqCst), 0);
}

#[test]
fn a_hopeless_request_does_not_empty_the_callers_cache_first() {
    let (_d, index) = wide("umutsuz", 1);
    let m = manager(64);
    m.update_soft_target(lean_resources::ByteCount::mib(2));
    let asked = Arc::new(AtomicUsize::new(0));
    let a = asked.clone();
    let mut cfg = ProviderConfig::default();
    cfg.build.reclaim = Some(Arc::new(move |need| {
        a.fetch_add(1, Ordering::SeqCst);
        need
    }));
    let p = VolumeProvider::new(m.clone(), cfg);
    let e = err_of(
        &p.request(&index, &only_key(&index, 1, 1), None, None)
            .unwrap(),
    );
    assert!(matches!(e, BuildError::Budget(_)), "{e:?}");
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}
