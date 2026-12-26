//! Windowless probe: `gpu_probe [auto|dx12|vulkan|cpu] [--low-power]`. Exit: 0 verified, 1 pixel
//! difference/error, 2 forced backend could not be opened, 3 timeout, 64 usage.
#[path = "../../lean-render/tests/common/mod.rs"]
mod common;

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use common::{Rig, Spec};
use lean_gpu::*;
use lean_render::{RenderCancellation, RenderMode, RenderOptions};
use lean_resources::ResourcePriority;

const T: Duration = Duration::from_secs(30);

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let choice = match args.first().map_or("auto", String::as_str) {
        "auto" => BackendChoice::Auto,
        "dx12" => BackendChoice::Only(Backend::Dx12),
        "vulkan" => BackendChoice::Only(Backend::Vulkan),
        "cpu" => BackendChoice::Cpu,
        _ => return ExitCode::from(64),
    };
    let options = ConnectOptions {
        low_power: args.iter().any(|a| a == "--low-power"),
        allow_software: false,
    };
    let rig = Rig::new("gpu-probe");
    let manager = Arc::clone(&rig.manager);
    let pending = connect_in_background(choice, options, manager, Quarantine::default());
    let Ok(selection) = pending.wait(T) else {
        println!("STARTUP TIMEOUT");
        return ExitCode::from(3);
    };
    for a in &selection.attempts {
        match &a.error {
            None => println!("attempt {:?} {:?}: OK", a.backend, a.adapter),
            Some(e) => println!("attempt {:?} {:?}: FAILED {e}", a.backend, a.adapter),
        }
    }
    if selection.forced_failed(choice) {
        println!("forced backend could not be opened");
        return ExitCode::from(2);
    }

    // Synthetic DICOM → real strict decode.
    let spec = Spec::new(33, 129, 16, 12, true);
    let values: Vec<i32> = (0..33 * 129).map(|i| (i * 7) % 4096 - 2048).collect();
    let frame = rig.decode("probe.dcm", &spec.build(&values));

    let Some((backend, transport)) = selection.device else {
        // CPU path: Auto and LUT outputs are compared with the scalar reference.
        let render = |mode| {
            let o = RenderOptions {
                mode,
                ..RenderOptions::default()
            };
            rig.renderer
                .render(&frame, &o, &RenderCancellation::new())
                .map(|(f, _)| f.as_gray8().map(<[u8]>::to_vec))
        };
        let Ok(Some(reference)) = render(RenderMode::Scalar) else {
            println!("CPU render error");
            return ExitCode::from(1);
        };
        let mut wrong = 0;
        for mode in [RenderMode::Auto, RenderMode::Lut] {
            let Ok(Some(out)) = render(mode) else {
                println!("CPU render error");
                return ExitCode::from(1);
            };
            let diff = out.iter().zip(&reference).filter(|(a, b)| a != b).count()
                + out.len().abs_diff(reference.len());
            println!(
                "CPU path {mode:?}: {} pixels, differing from scalar reference {diff}",
                out.len()
            );
            wrong += diff;
        }
        return ExitCode::from(u8::from(wrong != 0));
    };

    let r = transport.report();
    println!(
        "backend {backend:?}\nadapter {}\ntype {} (software: {})\ndriver {}",
        r.name, r.device_type, r.software, r.driver
    );
    println!(
        "max_texture_dimension_2d {}\nmax_buffer_size {} (NOT VRAM)\nrow alignment {}\nformats \
         {}\nshared memory {}",
        r.limits.max_texture_dimension_2d,
        r.limits.max_buffer_size,
        r.copy_row_alignment,
        r.formats.join(" "),
        r.limits.shared_memory
    );
    let cache = GpuCache::new(transport, Arc::clone(&rig.manager), CacheConfig::default());
    let result = cache
        .acquire(&frame, ResourcePriority::Interactive)
        .and_then(|(g, _)| {
            cache.wait(&g, T, &|| false)?;
            cache.readback(&g, T)
        });
    let bytes = match result {
        Ok(b) => b,
        Err(e) => {
            println!("transfer error: {e}");
            return ExitCode::from(1);
        }
    };
    let wrong = bytes
        .chunks(2)
        .zip(&values)
        .filter(|(b, v)| *b != (**v as i16).to_le_bytes())
        .count()
        + (bytes.len() / 2).abs_diff(values.len());
    println!("roundtrip: {} pixels, wrong {wrong}", values.len());
    let closed = cache.shutdown(T);
    println!(
        "shutdown {closed:?}, GPU reservation {}",
        cache.stats().gpu_reserved
    );
    ExitCode::from(u8::from(wrong != 0 || closed.is_err()))
}
