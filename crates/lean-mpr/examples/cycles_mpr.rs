//! Memory and lifetime measurement: volume and session open/close cycles; after each cycle, the
//! process private bytes and the managed reservation. Synthetic volume, no files.
//!
//! Usage: `cargo run --release -p lean-mpr --example cycles_mpr -- <side> <slices> <cycles>`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_geometry::{ImagePlane, PatientPoint, PixelSpacing, Vec3};
use lean_mpr::plane::Geo;
use lean_mpr::session::Session;
use lean_mpr::window::Voi;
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

fn private_mib() -> f64 {
    lean_platform_windows::query_process().map_or(f64::NAN, |p| p.private_bytes as f64 / 1048576.0)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let side: u32 = args.first().and_then(|a| a.parse().ok()).unwrap_or(96);
    let slices: u32 = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(48);
    let cycles: usize = args.get(2).and_then(|a| a.parse().ok()).unwrap_or(100);
    let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(6 * 1024)));
    let start = private_mib();
    let mut rows = Vec::new();
    let mut worst_close = 0.0f64;
    let mut worst_open = 0.0f64;
    for n in 0..cycles {
        let t = Instant::now();
        let (volume, _) = build(&manager, side, slices);
        let g = Geo(volume.geometry());
        let voi = Voi {
            center: 0.0,
            width: 1000.0,
            invert: false,
        };
        let mut s = Session::new(
            volume.clone(),
            manager.clone(),
            n as u64 + 1,
            g.center(),
            voi,
            4,
            Arc::new(|| {}),
        );
        assert!(s.wait_settled(Duration::from_secs(60)));
        let open_ms = t.elapsed().as_secs_f64() * 1000.0;
        let peak = private_mib();
        s.set_cursor(g.center() + Vec3::new(3.0, 2.0, 1.0));
        assert!(s.wait_settled(Duration::from_secs(60)));
        let t = Instant::now();
        drop(s);
        drop(volume);
        let close_ms = t.elapsed().as_secs_f64() * 1000.0;
        assert!(lean_mpr::reaper::wait_idle(Duration::from_secs(60)));
        worst_close = worst_close.max(close_ms);
        worst_open = worst_open.max(open_ms);
        let after = private_mib();
        let reserved = manager.snapshot().reserved.as_bytes() as f64 / 1048576.0;
        rows.push((n, open_ms, close_ms, peak, after, reserved));
    }
    let every = (cycles / 10).max(1);
    println!(
        "{{\"kenar\": {side}, \"kesit\": {slices}, \"dongu\": {cycles}, \"baslangic_ozel_mib\": {start:.1},"
    );
    println!(
        " \"en_kotu_acilis_ms\": {worst_open:.2}, \"en_kotu_kapanis_ui_ms\": {worst_close:.3},"
    );
    println!(" \"ornekler\": [");
    let mut out = Vec::new();
    for (n, o, c, p, a, r) in &rows {
        if n % every == 0 || *n == cycles - 1 {
            out.push(format!("  {{\"dongu\": {n}, \"acilis_ms\": {o:.2}, \"kapanis_ui_ms\": {c:.3}, \"tepe_ozel_mib\": {p:.1}, \"sonra_ozel_mib\": {a:.1}, \"rezervasyon_mib\": {r:.2}}}"));
        }
    }
    println!("{}", out.join(",\n"));
    let last = rows.last().map_or(0.0, |r| r.4);
    let first_quarter = rows.get(cycles / 4).map_or(0.0, |r| r.4);
    println!(
        " ],\n \"son_ozel_mib\": {last:.1}, \"ceyrek_sonrasi_ozel_mib\": {first_quarter:.1}, \"son_rezervasyon_mib\": {:.2}}}",
        manager.snapshot().reserved.as_bytes() as f64 / 1048576.0
    );
}
