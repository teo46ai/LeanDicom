//! Shared request engine, recording and verification for a single "path" (CPU or GPU backend).
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_decode::FrameHandle;
use lean_gpu::{
    Backend, CacheConfig, CacheStats, ConnectOptions, GpuCache, GpuFrame, Pump, Transport,
    WgpuTransport, WindowView, connect,
};
use lean_render::{
    CpuRenderer, OutputFormat, RenderCancellation, RenderMode, RenderOptions, RenderSurface,
    RenderedFrame,
};

use crate::common::{Rig, Spec};
use crate::compare::diff::diff;

pub const T: Duration = Duration::from_secs(30);
type Texture = <WgpuTransport as Transport>::Texture;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Path {
    Cpu,
    Gpu(Backend),
}

impl Path {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "cpu" => Some(Self::Cpu),
            "dx12" => Some(Self::Gpu(Backend::Dx12)),
            "vulkan" => Some(Self::Gpu(Backend::Vulkan)),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Gpu(Backend::Dx12) => "dx12",
            Self::Gpu(Backend::Vulkan) => "vulkan",
        }
    }
}

pub struct Run {
    pub paths: Vec<Path>,
    pub rounds: usize,
    pub samples: usize,
    pub quick: bool,
    only: Option<String>,
    /// Corrupts the first byte of every output to show that the verifier fails.
    corrupt: bool,
    out: Box<dyn Write>,
    pub records: usize,
    pub verified: usize,
    pub wrong: usize,
    pub failed: usize,
}

/// JSON text: only the names we produce and driver strings.
pub fn text(s: &str) -> String {
    let clean: String = s
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if matches!(c, '"' | '\\') { '\'' } else { c })
        .collect();
    format!("\"{}\"", clean.trim())
}

pub fn list(v: &[f64]) -> String {
    let v: Vec<String> = v.iter().map(|x| format!("{x:.1}")).collect();
    format!("[{}]", v.join(","))
}

pub fn us(d: Duration) -> f64 {
    d.as_secs_f64() * 1e6
}

impl Run {
    pub fn new(
        paths: Vec<Path>,
        quick: bool,
        only: Option<String>,
        corrupt: bool,
        out: Box<dyn Write>,
    ) -> Self {
        Self {
            paths,
            rounds: if quick { 1 } else { 3 },
            samples: if quick { 8 } else { 40 },
            quick,
            only,
            corrupt,
            out,
            records: 0,
            verified: 0,
            wrong: 0,
            failed: 0,
        }
    }

    pub fn wants(&self, scenario: &str) -> bool {
        self.only.as_deref().is_none_or(|o| scenario.contains(o))
    }

    /// The round order rotates: CPU/DX12/Vulkan, DX12/Vulkan/CPU, Vulkan/CPU/DX12.
    pub fn order(&self, round: usize) -> Vec<Path> {
        let mut p = self.paths.clone();
        let n = p.len().max(1);
        p.rotate_left(round % n);
        p
    }

    pub fn write(&mut self, json: &str) {
        self.records += 1;
        writeln!(self.out, "{{{json}}}").expect("record could not be written");
        self.out.flush().ok();
    }

    /// A failed row is recorded as an error, NOT as zero.
    pub fn fail(&mut self, scenario: &str, path: Path, error: &str) {
        self.failed += 1;
        eprintln!("FAILED {scenario} {}: {error}", path.name());
        self.write(&format!(
            "\"type\":\"error\",\"scenario\":{},\"path\":\"{}\",\"error\":{}",
            text(scenario),
            path.name(),
            text(error)
        ));
    }

    pub fn environment(&mut self) {
        for path in self.paths.clone() {
            let Path::Gpu(backend) = path else {
                let n = std::thread::available_parallelism().map_or(0, usize::from);
                self.write(&format!(
                    "\"type\":\"env\",\"path\":\"cpu\",\"model\":\"CPU\",\"driver\":\"\",\"device_type\":\"Cpu\",\"threads\":{n},\"render_threads\":1"
                ));
                continue;
            };
            match connect(backend, &ConnectOptions::default()) {
                Ok(gpu) => {
                    let r = gpu.report().clone();
                    self.write(&format!(
                        "\"type\":\"env\",\"path\":\"{}\",\"model\":{},\"driver\":{},\"device_type\":{},\"software\":{}",
                        path.name(),
                        text(&r.name),
                        text(&r.driver),
                        text(&r.device_type),
                        r.software
                    ));
                }
                Err(e) => self.fail("ortam", path, &e.to_string()),
            }
        }
    }

    /// Comparison outside timing; `expected` is the CPU Scalar.
    pub fn compare(
        &mut self,
        scalar: &[u8],
        mut actual: Vec<u8>,
        frame: &FrameHandle,
        output: OutputFormat,
        tally: &mut Tally,
    ) {
        if self.corrupt
            && let Some(b) = actual.first_mut()
        {
            *b ^= 1;
        }
        let bpp = if output == OutputFormat::Gray8 { 1 } else { 2 };
        tally.verified += 1;
        self.verified += 1;
        match diff(
            scalar,
            &actual,
            frame.columns() as usize,
            frame.rows() as usize,
            bpp,
        ) {
            Ok(d) => {
                self.wrong += d.wrong;
                tally.wrong += d.wrong;
                tally.max_abs = tally.max_abs.max(d.max_abs);
                if tally.first.is_none() {
                    tally.first = d.first;
                }
            }
            Err(e) => {
                eprintln!("FORMAT DIFFERENCE: {e}");
                self.wrong += 1;
                tally.wrong += 1;
            }
        }
    }
}

#[derive(Default)]
pub struct Tally {
    pub verified: usize,
    pub wrong: usize,
    pub max_abs: u32,
    pub first: Option<(usize, usize, u32, u32)>,
}

impl Tally {
    pub fn json(&self) -> String {
        let first = self.first.map_or("null".to_string(), |(x, y, e, a)| {
            format!("[{x},{y},{e},{a}]")
        });
        format!(
            "\"verified\":{},\"wrong\":{},\"max_abs\":{},\"first\":{first}",
            self.verified, self.wrong, self.max_abs
        )
    }
}

pub fn bytes_of(f: &RenderedFrame, output: OutputFormat) -> Vec<u8> {
    match output {
        OutputFormat::Gray8 => f.as_gray8().expect("gray8").to_vec(),
        OutputFormat::Gray16 => f
            .as_gray16()
            .expect("gray16")
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect(),
    }
}

/// Independent reference: separate manager and renderer, Scalar path.
pub struct Reference(Rig);

impl Reference {
    pub fn new() -> Self {
        Self(Rig::new("cmp-ref"))
    }
    pub fn bytes(&self, frame: &FrameHandle, o: &RenderOptions) -> Result<Vec<u8>, String> {
        let o = RenderOptions {
            mode: RenderMode::Scalar,
            ..*o
        };
        self.0
            .renderer
            .render(frame, &o, &RenderCancellation::new())
            .map(|(f, _)| bytes_of(&f, o.output))
            .map_err(|e| e.to_string())
    }
}

/// Fixed-seed synthetic slices: including calibration and padding; each seed has different content.
pub fn frames(rig: &Rig, side: u16, bits: u16, count: usize) -> Vec<FrameHandle> {
    let spec = spec(side, bits);
    (0..count)
        .map(|seed| {
            rig.decode(
                &format!("{side}-{bits}-{seed}.dcm"),
                &spec.build(&values(side, bits, seed)),
            )
        })
        .collect()
}

pub fn spec(side: u16, bits: u16) -> Spec {
    let mut spec = Spec::new(side, side, 16, bits, true);
    spec.slope = Some(1.0);
    spec.intercept = Some(-1024.0);
    spec.padding = Some((-(1 << (bits - 1)), None));
    spec
}

pub fn values(side: u16, bits: u16, seed: usize) -> Vec<i32> {
    let span = 1i64 << bits;
    (0..usize::from(side) * usize::from(side))
        .map(|i| ((i as i64 * 31 + seed as i64 * 977) % span - span / 2) as i32)
        .collect()
}

pub enum Engine {
    Cpu {
        surfaces: Vec<RenderSurface>,
        /// Stage times of the latest requests (plan, LUT, apply).
        stats: [Vec<f64>; 3],
        lut_hits: u64,
    },
    Gpu {
        cache: Arc<GpuCache<WgpuTransport>>,
        views: Vec<WindowView<Texture>>,
        /// The previously shown output that the consumer still holds.
        held: Vec<Option<Arc<GpuFrame<Texture>>>>,
        /// Stage times of the latest requests (preparation, submission, completion).
        phases: [Vec<f64>; 3],
    },
}

impl Engine {
    pub fn open(path: Path, rig: &Rig, views: usize, config: CacheConfig) -> Result<Self, String> {
        Ok(match path {
            Path::Cpu => Self::Cpu {
                surfaces: (0..views).map(|_| RenderSurface::new()).collect(),
                stats: Default::default(),
                lut_hits: 0,
            },
            Path::Gpu(backend) => {
                let gpu =
                    connect(backend, &ConnectOptions::default()).map_err(|e| e.to_string())?;
                if gpu.report().software {
                    return Err("a software adapter does not count as hardware".into());
                }
                Self::with(gpu, rig, views, config)
            }
        })
    }

    /// Engine on an opened (and, if needed, checked) device.
    pub fn with(gpu: WgpuTransport, rig: &Rig, views: usize, config: CacheConfig) -> Self {
        Self::Gpu {
            cache: Arc::new(GpuCache::new(gpu, rig.manager.clone(), config)),
            views: (0..views).map(|_| WindowView::default()).collect(),
            held: vec![None; views],
            phases: Default::default(),
        }
    }

    /// From request to ready output. `ram`: the result must be accessible in RAM (including
    /// read-back from the GPU). A forced GPU error does NOT fall back to the CPU.
    pub fn show(
        &mut self,
        cpu: &CpuRenderer,
        view: usize,
        frame: &FrameHandle,
        o: &RenderOptions,
        ram: bool,
    ) -> Result<Duration, String> {
        let start = Instant::now();
        match self {
            Self::Cpu {
                surfaces,
                stats,
                lut_hits,
            } => {
                let (out, s) = surfaces[view]
                    .render(cpu, frame, o, &RenderCancellation::new())
                    .map_err(|e| e.to_string())?;
                std::hint::black_box(out.as_gray8().map(|p| p[0]));
                let total = start.elapsed();
                stats[0].push(us(s.plan_time));
                stats[1].push(us(s.lut_build_time));
                stats[2].push(us(s.apply_time));
                *lut_hits += u64::from(s.lut_cache_hit);
                Ok(total)
            }
            Self::Gpu {
                cache,
                views,
                held,
                phases,
            } => {
                let v = &mut views[view];
                v.request(cache, cpu, frame, o).map_err(|e| e.to_string())?;
                let planned = start.elapsed();
                let mut state = v.pump(cache, cpu).map_err(|e| e.to_string())?;
                let submitted = start.elapsed();
                while state != Pump::Presented {
                    if start.elapsed() > T {
                        return Err("timeout".into());
                    }
                    std::thread::yield_now();
                    state = v.pump(cache, cpu).map_err(|e| e.to_string())?;
                }
                held[view] = v.front(cache).cloned();
                if ram {
                    let out = held[view].as_ref().ok_or("no preceding frame")?;
                    let bytes = cache.readback(out, T).map_err(|e| e.to_string())?;
                    std::hint::black_box(bytes[0]);
                }
                let total = start.elapsed();
                phases[0].push(us(planned));
                phases[1].push(us(submitted - planned));
                phases[2].push(us(total - submitted));
                Ok(total)
            }
        }
    }

    /// Verification pass only: the view's current output.
    pub fn output(&self, view: usize, output: OutputFormat) -> Result<Vec<u8>, String> {
        match self {
            Self::Cpu { surfaces, .. } => surfaces[view]
                .front()
                .map(|f| bytes_of(f, output))
                .ok_or_else(|| "no preceding frame".into()),
            Self::Gpu { cache, held, .. } => {
                let out = held[view].as_ref().ok_or("no preceding frame")?;
                cache
                    .readback(out, T)
                    .map(|b| b.to_vec())
                    .map_err(|e| e.to_string())
            }
        }
    }

    pub fn gpu_stats(&self) -> Option<CacheStats> {
        match self {
            Self::Cpu { .. } => None,
            Self::Gpu { cache, .. } => Some(cache.stats()),
        }
    }

    pub fn clear_samples(&mut self) {
        match self {
            Self::Cpu {
                stats, lut_hits, ..
            } => {
                stats.iter_mut().for_each(Vec::clear);
                *lut_hits = 0;
            }
            Self::Gpu { phases, .. } => phases.iter_mut().for_each(Vec::clear),
        }
    }

    pub fn phase_json(&self) -> String {
        match self {
            Self::Cpu {
                stats, lut_hits, ..
            } => format!(
                "\"plan\":{},\"lut_build\":{},\"apply\":{},\"cpu_lut_hits\":{lut_hits}",
                list(&stats[0]),
                list(&stats[1]),
                list(&stats[2])
            ),
            Self::Gpu { phases, .. } => format!(
                "\"prepare\":{},\"submit\":{},\"complete\":{}",
                list(&phases[0]),
                list(&phases[1]),
                list(&phases[2])
            ),
        }
    }

    /// Closes and releases the owners. Returns the remaining GPU reservation.
    pub fn close(self) -> Result<u64, String> {
        match self {
            Self::Cpu { .. } => Ok(0),
            Self::Gpu {
                cache, views, held, ..
            } => {
                drop((views, held));
                cache.shutdown(T).map_err(|e| e.to_string())?;
                Ok(cache.stats().gpu_reserved)
            }
        }
    }
}
