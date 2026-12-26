//! Equivalent workload comparison for CPU / DX12 / Vulkan. Synthetic data only.
//!
//! `compare_render [--backends cpu,dx12,vulkan] [--quick] [--only METIN] [--out DOSYA] [--corrupt]`
//! Each line is one JSON record (raw samples, µs). Summary: `python tools/render_decision.py`.
//! Exit: 0 clean, 1 wrong pixel or failed row, 64 usage.
//!
//! Timing scope: CPU wall clock from when the request is submitted until a valid output is ready.
//! On CPU the output is ready in RAM; on GPU it is ready ON THE DEVICE (read-back included only in
//! `ram`-target rows).
//! The measured pass has no read-back; verification is a separate pass of the same sequence.

#[path = "../../lean-render/tests/common/mod.rs"]
mod common;

mod compare {
    pub mod cold;
    pub mod diff;
    pub mod engine;
    pub mod flows;
}

use std::io::Write;
use std::process::ExitCode;

use compare::engine::{Path, Run};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "cold-child") {
        return compare::cold::child(&args[1..]);
    }
    let value = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let mut paths = Vec::new();
    for name in value("--backends")
        .unwrap_or_else(|| "cpu,dx12,vulkan".into())
        .split(',')
    {
        match Path::parse(name) {
            Some(p) => paths.push(p),
            None => return ExitCode::from(64),
        }
    }
    let out: Box<dyn Write> = match value("--out") {
        Some(f) => match std::fs::File::create(f) {
            Ok(f) => Box::new(f),
            Err(_) => return ExitCode::from(64),
        },
        None => Box::new(std::io::stdout()),
    };
    let flag = |f: &str| args.iter().any(|a| a == f);
    let mut run = Run::new(
        paths,
        flag("--quick"),
        value("--only"),
        flag("--corrupt"),
        out,
    );
    run.environment();
    compare::flows::matrix(&mut run);
    compare::flows::drag(&mut run);
    compare::flows::series(&mut run);
    compare::cold::parent(&mut run);
    eprintln!(
        "done: {} records, {} verified requests, {} wrong pixels, {} failed rows",
        run.records, run.verified, run.wrong, run.failed
    );
    ExitCode::from(u8::from(run.wrong != 0 || run.failed != 0))
}
