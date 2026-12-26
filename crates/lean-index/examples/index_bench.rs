//! Lightweight indexing measurement (no new framework). Usage:
//!   index_bench gen <folder> <count> <rows> <series>      writes synthetic files
//!   index_bench scan <folder> <workers> <repeats>          scans, prints the median
//!   index_bench group <series> <slices>                    file grouping without I/O
//! File creation time is NOT included in the scan time (separate command).
#[path = "../../lean-dicom/tests/support/mod.rs"]
mod synth;

use lean_index::{IndexEngine, ScanOptions, ScanRequest, bench};
use std::time::Duration;

fn median<T: Ord + Copy>(v: &mut [T]) -> T {
    v.sort();
    v[v.len() / 2]
}

fn gen_files(dir: &str, count: usize, side: u16, series: usize) {
    std::fs::create_dir_all(dir).expect("mkdir");
    let per = count.div_ceil(series);
    for i in 0..count {
        let (se, k) = (i / per, i % per);
        let mut s = synth::Synth::ct();
        s.ui(
            0x0020,
            0x000E,
            &format!("1.2.826.0.1.3680043.10.999.1.{}", se + 10),
        )
        .ui(
            0x0008,
            0x0018,
            &format!("1.2.826.0.1.3680043.10.999.1.{}.{}", se + 10, k + 1),
        )
        .is(0x0020, 0x0013, &(k + 1).to_string())
        .ds(0x0020, 0x0032, &format!("0\\0\\{}", k as f64 * 1.5))
        .shape(side, side, 16, 16, 0)
        .pixel_ow(vec![0x5A; usize::from(side) * usize::from(side) * 2]);
        std::fs::write(format!("{dir}/s{se:03}_{k:05}.dcm"), s.build()).expect("write");
    }
}

fn peak_working_set() -> Option<u64> {
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!("(Get-Process -Id {}).PeakWorkingSet64", std::process::id()),
        ])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    match a.get(1).map(String::as_str) {
        Some("gen") => gen_files(
            &a[2],
            a[3].parse().unwrap(),
            a[4].parse().unwrap(),
            a[5].parse().unwrap(),
        ),
        Some("scan") => {
            let (dir, workers, reps) = (
                &a[2],
                a[3].parse::<usize>().unwrap(),
                a[4].parse::<usize>().unwrap(),
            );
            // 5th argument `shared`: uses the central ResourceManager. Otherwise, the original
            // path.
            let resources = (a.get(5).map(String::as_str) == Some("shared")).then(|| {
                lean_resources::ResourceManager::new(lean_resources::ResourceLimits::new(
                    lean_resources::ByteCount::mib(32),
                ))
            });
            let e = IndexEngine::new(ScanOptions {
                workers,
                resources: resources.clone(),
                ..Default::default()
            })
            .unwrap();
            let (mut total, mut first, mut disc) = (vec![], vec![], vec![]);
            let mut last = None;
            for _ in 0..reps {
                let r = e.scan(ScanRequest::directory(dir, true)).unwrap();
                total.push(r.stats.total);
                first.push(r.stats.first_candidate.unwrap_or_default());
                disc.push(r.stats.discovery);
                last = Some(r);
            }
            let r = last.unwrap();
            let t = median(&mut total);
            if let Some(m) = &resources {
                let s = m.snapshot();
                println!(
                    "shared: granted={} rejected={} peak_reserved={} final_reserved={} peak_waiting={}",
                    s.metrics.granted,
                    s.metrics.rejected,
                    s.metrics.peak_reserved,
                    s.reserved,
                    s.metrics.peak_waiting_jobs
                );
            }
            println!(
                "workers={workers} total_ms={:.1} first_ms={:.2} discovery_ms={:.1} files_per_s={:.0} instances={} issues={} meta_bytes={} max_pending_jobs={} max_pending_results={} max_concurrent={} peak_admitted_bytes={} grouping_ms={:.2} sorting_ms={:.2} peak_ws_bytes={}",
                ms(t),
                ms(median(&mut first)),
                ms(median(&mut disc)),
                r.index.instance_count() as f64 / t.as_secs_f64(),
                r.index.instance_count(),
                r.issue_summary.unsupported
                    + r.issue_summary.invalid
                    + r.issue_summary.skipped
                    + r.issue_summary.failed,
                r.stats.metadata_bytes_read,
                r.stats.max_pending_jobs,
                r.stats.max_pending_results,
                r.stats.max_concurrent_jobs,
                r.stats.peak_admitted_bytes,
                ms(r.stats.grouping),
                ms(r.stats.sorting),
                peak_working_set().unwrap_or(0),
            );
        }
        Some("analysis") => {
            let (n, many): (usize, bool) = (a[2].parse().unwrap(), a[3] == "many");
            let mut best: Option<bench::AnalysisBench> = None;
            let mut totals = vec![];
            for _ in 0..3 {
                let r = bench::synthetic_analysis(n, many);
                totals.push(r.stats.t_total);
                best = Some(r);
            }
            let r = best.unwrap();
            let s = &r.stats;
            println!(
                "instances={} candidates={} groups={} relationships={} volume_candidates={} basic_ms={:.2} analysis_ms={:.2} fragments_ms={:.2} axis_ms={:.2} blocks_ms={:.2} radial_ms={:.2} cross_ms={:.2} comparisons={} derived_refs={} extra_bytes={} peak_ws_bytes={}",
                r.instances,
                r.candidates,
                r.groups,
                r.relationships,
                r.volume_candidates,
                ms(r.basic_grouping),
                ms(median(&mut totals)),
                ms(s.t_fragments),
                ms(s.t_axis),
                ms(s.t_blocks),
                ms(s.t_radial),
                ms(s.t_cross),
                s.comparisons,
                s.derived_refs,
                s.estimated_extra_bytes,
                peak_working_set().unwrap_or(0)
            );
        }
        Some("group") => {
            let (s, k) = (a[2].parse().unwrap(), a[3].parse().unwrap());
            let mut totals = vec![];
            let mut last = None;
            for _ in 0..3 {
                let t = bench::synthetic_grouping(s, k);
                totals.push(t.total);
                last = Some(t);
            }
            let t = last.unwrap();
            println!(
                "instances={} regular_volumes={} total_ms={:.2} grouping_ms={:.2} sorting_ms={:.2} peak_ws_bytes={}",
                t.instances,
                t.regular_volumes,
                ms(median(&mut totals)),
                ms(t.grouping),
                ms(t.sorting),
                peak_working_set().unwrap_or(0)
            );
        }
        _ => eprintln!("Usage: gen|scan|group"),
    }
}
