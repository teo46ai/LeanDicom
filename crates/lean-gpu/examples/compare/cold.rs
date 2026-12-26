//! Cold process: device open, open check, first load and later slices in the SAME process.
//!
//! `open` is device opening (pipeline compilation `pipeline` is INSIDE it); `selftest` is separate;
//! `first` is the first raw load + LUT + draw + completion. `cumulative_*` is counted from the
//! start of opening.
use std::process::{Command, ExitCode};
use std::time::Instant;

use lean_gpu::{CacheConfig, ConnectOptions, connect, self_test};
use lean_render::{RenderOptions, WindowSource};

use crate::common::Rig;
use crate::compare::engine::{Engine, Path, Run, T, frames, list, us};

const SLICES: usize = 40;

fn options(center: f64) -> RenderOptions {
    RenderOptions {
        window: WindowSource::Manual {
            center,
            width: 1500.0,
        },
        ..RenderOptions::default()
    }
}

fn measure(path: Path, side: u16, changing: bool) -> Result<String, String> {
    let rig = Rig::new("cmp-cold");
    // Fixture and decode are outside the timing.
    let frames = frames(&rig, side, 12, 8);
    let zero = Instant::now();
    let (mut open, mut pipeline, mut tested) = (0.0, 0.0, 0.0);
    let mut engine = if let Path::Gpu(backend) = path {
        let gpu = connect(backend, &ConnectOptions::default()).map_err(|e| e.to_string())?;
        open = us(zero.elapsed());
        pipeline = us(gpu.pipeline_time());
        let start = Instant::now();
        self_test(&gpu, &rig.manager, T).map_err(|e| e.to_string())?;
        tested = us(start.elapsed());
        Engine::with(gpu, &rig, 1, CacheConfig::default())
    } else {
        Engine::open(path, &rig, 1, CacheConfig::default())?
    };
    let start = Instant::now();
    engine.show(&rig.renderer, 0, &frames[0], &options(40.0), false)?;
    let first = us(start.elapsed());
    let mut total = us(zero.elapsed());
    let mut cumulative = vec![total];
    for i in 1..SLICES {
        let center = if changing {
            40.0 + i as f64 * 9.0
        } else {
            40.0
        };
        total += us(engine.show(&rig.renderer, 0, &frames[i % 8], &options(center), false)?);
        cumulative.push(total);
    }
    engine.close()?;
    Ok(format!(
        "\"open\":{open:.1},\"pipeline\":{pipeline:.1},\"selftest\":{tested:.1},\"first\":{first:.1},\"cumulative\":{}",
        list(&cumulative)
    ))
}

pub fn child(args: &[String]) -> ExitCode {
    let parsed = (|| {
        let path = Path::parse(args.first()?)?;
        let side: u16 = args.get(1)?.parse().ok()?;
        Some((path, side, args.get(2)? == "changing"))
    })();
    let Some((path, side, changing)) = parsed else {
        return ExitCode::from(64);
    };
    match measure(path, side, changing) {
        Ok(body) => {
            println!("{body}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(1)
        }
    }
}

pub fn parent(run: &mut Run) {
    let processes = if run.quick { 1 } else { 5 };
    let sides: &[u16] = if run.quick { &[512] } else { &[512, 4096] };
    for &side in sides {
        for changing in [false, true] {
            let kind = if changing { "degisen" } else { "sabit" };
            let name = format!("acilis-{kind}/{side}");
            if !run.wants(&name) {
                continue;
            }
            eprintln!("{name}");
            for process in 0..processes {
                for path in run.order(process) {
                    let out = std::env::current_exe().and_then(|exe| {
                        Command::new(exe)
                            .args([
                                "cold-child",
                                path.name(),
                                &side.to_string(),
                                kind_arg(changing),
                            ])
                            .output()
                    });
                    match out {
                        Ok(o) if o.status.success() => {
                            let body = String::from_utf8_lossy(&o.stdout);
                            run.write(&format!(
                                "\"type\":\"cold\",\"scenario\":\"{name}\",\"path\":\"{}\",\"process\":{process},{}",
                                path.name(),
                                body.trim()
                            ));
                        }
                        Ok(o) => run.fail(&name, path, &String::from_utf8_lossy(&o.stderr)),
                        Err(e) => run.fail(&name, path, &e.to_string()),
                    }
                }
            }
        }
    }
}

fn kind_arg(changing: bool) -> &'static str {
    if changing { "changing" } else { "fixed" }
}
