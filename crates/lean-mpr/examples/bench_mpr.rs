//! MPR computation measurement (in release): reslice time per plane, comparison of worker counts,
//! session-level fast drag, scroll, rotate and window scenarios. Synthetic volume, no files. Usage:
//! `cargo run --release -p lean-mpr --example bench_mpr -- <side> <slices> [workers,...] [json]`.
//! Measured values are COMPUTE time (queue waiting, GPU upload, surface and VSync are NOT included:
//! those are in the window report).

use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_geometry::{ImagePlane, PatientPoint, PixelSpacing, Vec3};
use lean_mpr::plane::{Geo, Sampling, fitted_plane, source_plane};
use lean_mpr::reslice::reslice;
use lean_mpr::session::Session;
use lean_mpr::triad::Triad;
use lean_mpr::window::{Voi, to_gray8};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::{Builder, Mapping, Volume};

fn build(manager: &Arc<ResourceManager>, side: u32, slices: u32) -> (Arc<Volume>, Duration) {
    let t = Instant::now();
    let planes: Vec<_> = (0..slices)
        .map(|k| {
            ImagePlane::new(
                PatientPoint(Vec3::new(
                    -0.35 * f64::from(side),
                    -0.35 * f64::from(side),
                    f64::from(k),
                )),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
                PixelSpacing::new(0.7, 0.7),
                side,
                side,
            )
            .expect("plane")
        })
        .collect();
    let mut b = Builder::new(manager, &planes, &|| false).expect("kurucu");
    let n = (side * side) as usize;
    let mut data = vec![0i16; n];
    while let Some(k) = b.next_index() {
        for (i, d) in data.iter_mut().enumerate() {
            let (x, y) = ((i as u32 % side) as i32, (i as u32 / side) as i32);
            *d = ((x * 3 + y * 5 + k as i32 * 7) % 2000 - 1000) as i16;
        }
        let map = Mapping {
            signed: true,
            slope: 1.0,
            intercept: 0.0,
            padding: None,
        };
        b.push(k, &data, map, &|| false).expect("kesit");
    }
    (Arc::new(b.finish().expect("hacim")), t.elapsed())
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn stats(mut v: Vec<f64>) -> (f64, f64, f64) {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    (v[n / 2], v[(n * 95 / 100).min(n - 1)], v[n - 1])
}

fn time_plane(
    volume: &Volume,
    m: &Arc<ResourceManager>,
    p: Sampling,
    workers: usize,
    reps: usize,
) -> (f64, f64, f64) {
    let mut v = Vec::new();
    for _ in 0..reps {
        let t = Instant::now();
        let s = reslice(volume, m, p, true, workers, &|| false).expect("reslice");
        v.push(ms(t.elapsed()));
        drop(s);
    }
    stats(v)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let side: u32 = args.first().and_then(|a| a.parse().ok()).unwrap_or(512);
    let slices: u32 = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(100);
    let workers: Vec<usize> = args
        .get(2)
        .map(|a| a.split(',').filter_map(|w| w.parse().ok()).collect())
        .unwrap_or_else(|| vec![1, 2, 4, 8, 16]);
    let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(6 * 1024)));
    let (volume, build_time) = build(&manager, side, slices);
    let g = Geo(volume.geometry());
    let cursor = g.center();
    let mut out = String::new();
    out.push_str(&format!(
        "{{\"kenar\": {side}, \"kesit\": {slices}, \"hacim_mib\": {:.1}, \"bellekten_kurma_ms\": {:.1},\n \"reslice\": [\n",
        (u64::from(side) * u64::from(side) * u64::from(slices) * 2) as f64 / 1048576.0,
        ms(build_time)
    ));
    let mut tri = Triad::new();
    let axial = source_plane(&g, (f64::from(slices) - 1.0) / 2.0, 1);
    let sag = fitted_plane(&g, tri.planes[1], cursor, 1024);
    let cor = fitted_plane(&g, tri.planes[2], cursor, 1024);
    tri.rotate_in_view(0, 30f64.to_radians());
    let oblique = fitted_plane(&g, tri.planes[1], cursor, 1024);
    let cases = [
        ("aksiyel_kaynak", axial),
        ("sagittal", sag),
        ("koronal", cor),
        ("oblik_30", oblique),
    ];
    let mut rows = Vec::new();
    for (name, plane) in cases {
        for &w in &workers {
            let reps = if side >= 1024 { 8 } else { 20 };
            let (p50, p95, max) = time_plane(&volume, &manager, plane, w, reps);
            rows.push(format!(
                "  {{\"düzlem\": \"{name}\", \"piksel\": [{}, {}], \"işçi\": {w}, \"p50_ms\": {p50:.3}, \"p95_ms\": {p95:.3}, \"max_ms\": {max:.3}}}",
                plane.width, plane.height
            ));
        }
    }
    out.push_str(&rows.join(",\n"));
    out.push_str("\n ],\n");
    // Windowing (W/L): Gray8 from the sampled values.
    let s = reslice(&volume, &manager, sag, true, 4, &|| false).expect("reslice");
    let mut gray = vec![0u8; sag.pixels()];
    let mut wl = Vec::new();
    for n in 0..100 {
        let voi = Voi {
            center: f64::from(n),
            width: 800.0,
            invert: false,
        };
        let t = Instant::now();
        to_gray8(s.values.as_slice(), voi, &mut gray, 4);
        wl.push(ms(t.elapsed()));
    }
    let (a, b, c) = stats(wl);
    out.push_str(&format!(
        " \"pencereleme_100\": {{\"p50_ms\": {a:.3}, \"p95_ms\": {b:.3}, \"max_ms\": {c:.3}}},\n"
    ));
    drop(s);

    // Session-level scenarios (real engine, worker threads).
    let voi = Voi {
        center: 0.0,
        width: 1000.0,
        invert: false,
    };
    let mut sess = Session::new(
        volume.clone(),
        manager.clone(),
        1,
        cursor,
        voi,
        4,
        Arc::new(|| {}),
    );
    assert!(sess.wait_settled(Duration::from_secs(60)), "first frames");
    let mut scen = Vec::new();
    // 1000 fast crosshair moves, each one in sequence; the last frame must be correct at the end.
    let c0 = sess.requested().cursor;
    let before = (sess.counters().clone(), sess.engine_stats());
    let t = Instant::now();
    let mut ui_us = Vec::new();
    let mut last = c0;
    for n in 0..1000u32 {
        let a = f64::from(n);
        last = c0
            + Vec3::new(
                (a * 0.013).sin() * 10.0,
                (a * 0.021).cos() * 8.0,
                (a * 0.007).sin() * 6.0,
            );
        let t0 = Instant::now();
        sess.set_cursor(last);
        sess.poll();
        ui_us.push(t0.elapsed().as_secs_f64() * 1e6);
        std::thread::sleep(Duration::from_micros(1500));
    }
    let issue = ms(t.elapsed());
    let ok = sess.wait_settled(Duration::from_secs(60));
    let total = ms(t.elapsed());
    let after = (sess.counters().clone(), sess.engine_stats());
    let (u50, u95, umax) = stats(ui_us);
    let correct = sess
        .frame(0)
        .is_some_and(|f| (f.meta.cursor - sess.requested().cursor).length() < 1e-9)
        && (0..3).all(|v| {
            sess.frame(v)
                .is_some_and(|f| f.meta.plane.distance(last).abs() < 1e-6)
        });
    scen.push(format!(
        "  {{\"senaryo\": \"1000_carpi_hareketi\", \"ui_cagri_us_p50\": {u50:.1}, \"ui_cagri_us_p95\": {u95:.1}, \"ui_cagri_us_max\": {umax:.1}, \"gonderim_ms\": {issue:.1}, \"son_kare_ms\": {total:.1}, \"durdu\": {ok}, \"son_kare_dogru\": {correct}, \"reslice_is\": {}, \"birlestirilen\": {}, \"tamamlanan\": {}, \"pencere_isi\": {}}}",
        after.0.resamples() - before.0.resamples(),
        after.1.coalesced - before.1.coalesced,
        after.1.completed - before.1.completed,
        after.0.window_jobs.iter().sum::<u64>() - before.0.window_jobs.iter().sum::<u64>()
    ));
    // 1000 slice scroll requests (axial).
    let before = (sess.counters().clone(), sess.engine_stats());
    let t = Instant::now();
    for n in 0..1000i64 {
        sess.step(0, if (n / 50) % 2 == 0 { 1 } else { -1 });
        sess.poll();
        std::thread::sleep(Duration::from_micros(1500));
    }
    let ok = sess.wait_settled(Duration::from_secs(60));
    let total = ms(t.elapsed());
    let after = (sess.counters().clone(), sess.engine_stats());
    scen.push(format!(
        "  {{\"senaryo\": \"1000_kesit_istegi\", \"son_kare_ms\": {total:.1}, \"durdu\": {ok}, \"reslice_is\": {}, \"birlestirilen\": {}, \"tamamlanan\": {}}}",
        after.0.resamples() - before.0.resamples(),
        after.1.coalesced - before.1.coalesced,
        after.1.completed - before.1.completed
    ));
    // 300 steps of continuous rotation.
    let before = (sess.counters().clone(), sess.engine_stats());
    let t = Instant::now();
    for _ in 0..300 {
        sess.rotate(0, 0.01);
        sess.poll();
        std::thread::sleep(Duration::from_micros(1500));
    }
    let ok = sess.wait_settled(Duration::from_secs(60));
    let total = ms(t.elapsed());
    let after = (sess.counters().clone(), sess.engine_stats());
    scen.push(format!(
        "  {{\"senaryo\": \"300_dondurme\", \"son_kare_ms\": {total:.1}, \"durdu\": {ok}, \"reslice_is\": {}, \"birlestirilen\": {}, \"tamamlanan\": {}, \"ortogonallik_hatasi\": {:.2e}}}",
        after.0.resamples() - before.0.resamples(),
        after.1.coalesced - before.1.coalesced,
        after.1.completed - before.1.completed,
        sess.requested().triad.orthogonality_error()
    ));
    // 100 W/L changes.
    let before = (sess.counters().clone(), sess.engine_stats());
    let t = Instant::now();
    for n in 0..100 {
        sess.set_voi(f64::from(n) * 3.0, 800.0 + f64::from(n));
        sess.poll();
        std::thread::sleep(Duration::from_micros(1500));
    }
    let ok = sess.wait_settled(Duration::from_secs(60));
    let total = ms(t.elapsed());
    let after = (sess.counters().clone(), sess.engine_stats());
    scen.push(format!(
        "  {{\"senaryo\": \"100_wl\", \"son_kare_ms\": {total:.1}, \"durdu\": {ok}, \"reslice_is\": {}, \"pencere_isi\": {}, \"birlestirilen\": {}}}",
        after.0.resamples() - before.0.resamples(),
        after.0.window_jobs.iter().sum::<u64>() - before.0.window_jobs.iter().sum::<u64>(),
        after.1.coalesced - before.1.coalesced
    ));
    // Single crosshair move: from the request to three correct frames.
    let mut one = Vec::new();
    for n in 0..40 {
        let t = Instant::now();
        sess.set_cursor(
            c0 + Vec3::new(
                f64::from(n % 7) * 0.9 - 2.0,
                f64::from(n % 5) * 0.7 - 1.0,
                0.0,
            ),
        );
        assert!(sess.wait_settled(Duration::from_secs(10)));
        one.push(ms(t.elapsed()));
    }
    let (a, b, c) = stats(one);
    scen.push(format!("  {{\"senaryo\": \"tek_carpi_hareketi_ucuncu_kareye\", \"p50_ms\": {a:.3}, \"p95_ms\": {b:.3}, \"max_ms\": {c:.3}}}"));
    out.push_str(" \"oturum\": [\n");
    out.push_str(&scen.join(",\n"));
    out.push_str(&format!(
        "\n ],\n \"yonetilen_rezervasyon_mib\": {:.1}\n}}\n",
        manager.snapshot().reserved.as_bytes() as f64 / 1048576.0
    ));
    // Shutdown time: the session and the volume are dropped.
    let t = Instant::now();
    drop(sess);
    let drop_ms = ms(t.elapsed());
    drop(volume);
    lean_mpr::reaper::wait_idle(Duration::from_secs(60));
    out.push_str(&format!("{{\"oturum_birakma_ui_ms\": {drop_ms:.3}}}\n"));
    println!("{out}");
}
