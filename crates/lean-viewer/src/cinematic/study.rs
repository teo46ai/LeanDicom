//! 12F: pictures of the synthetic scenes without a window, for judging the looks side by side:
//! the classic 3D methods and the Cinematic Render with the same volume, camera and size.
//!
//! `--cinematic-study NEW_DIR [scene] [side] [samples] [look] [isik12f]`; scenes: chest, skeleton,
//! muscle, torso, analytic, analytic-hard, analytic-aniso, analytic-skin (the earlier Turkish names
//! are still accepted).

use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use lean_geometry::{ImagePlane, PatientPoint, PixelSpacing, Vec3};
use lean_gpu::cinematic::{CineRenderer, Pipelines, Tile};
use lean_gpu::dvr::{DvrMesh, DvrRenderer, DvrVolume};
use lean_gpu::{Backend, ConnectOptions, GpuCache, WgpuTransport, connect};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_volume::cinematic::{Light, Look, Material, Scene, Tone};
use lean_volume::dvr::{Camera, Clip, Grid, Method, Shot, Surface, Transfer, View};
use lean_volume::{Builder, Mapping, Volume};

use super::phantom::{HALF_MM, Thorax};
use crate::fixture;

type Shape = Box<dyn Fn([f64; 3], [f64; 3]) -> i16 + Sync>;

/// 12F.1: shapes with a known surface, for telling the volume's own steps from the renderer's: a
/// tilted bone tube with marrow, a thin shell, two thin vessels 1.2 mm apart, and a vessel 2 mm
/// before a bone plate. `blur` is half the width of the edges in voxels; 0: hard edges.
pub(super) fn analytic(p: [f64; 3], pitch: [f64; 3], blur: f64, skin: bool) -> f64 {
    let sub = |a: [f64; 3], b: [f64; 3]| -> [f64; 3] { std::array::from_fn(|i| a[i] - b[i]) };
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    // Distance from a line through `at` along `way`, and the place on it.
    let line = |at: [f64; 3], way: [f64; 3]| {
        let k = 1.0 / dot(way, way).sqrt();
        let way = way.map(|v| v * k);
        let d = sub(p, at);
        let t = dot(d, way);
        let r = sub(d, way.map(|v| v * t));
        (dot(r, r).sqrt(), t.abs())
    };
    let width = blur * (pitch[0] * pitch[1] * pitch[2]).cbrt();
    // Share of a body whose surface is `inside` millimeters away.
    let share = |inside: f64| {
        if width <= 0.0 {
            return f64::from(inside > 0.0);
        }
        let x = (inside / width * 0.5 + 0.5).clamp(0.0, 1.0);
        x * x * (3.0 - 2.0 * x)
    };
    if skin {
        // Skin 4 mm thick over fat and muscle: an ellipsoid, distances good near its surface.
        let k = [46.0, 26.0, 46.0];
        let r = (0..3).map(|a| (p[a] / k[a]).powi(2)).sum::<f64>().sqrt();
        let slope = (0..3)
            .map(|a| (p[a] / (k[a] * k[a])).powi(2))
            .sum::<f64>()
            .sqrt()
            .max(1e-6);
        let inside = r * (1.0 - r) / slope;
        let mut hu = -1000.0;
        for (depth, to) in [(0.0, 48.0), (4.0, -92.0), (10.0, 46.0)] {
            hu += (to - hu) * share(inside - depth);
        }
        return hu;
    }
    let mut hu = -80.0;
    let mut fill = |inside: f64, to: f64| hu += (to - hu) * share(inside);
    let (r, t) = line([-24.0, 0.0, 0.0], [0.35, 0.25, 1.0]);
    let body = |edge: f64| (edge - r).min(42.0 - t);
    fill(body(14.0), 1200.0);
    fill((11.0 - r).min(45.0 - t), 275.0);
    let c = sub(p, [26.0, 0.0, 26.0]);
    let r = dot(c, c).sqrt();
    fill((16.0 - r).min(r - 14.8), 700.0);
    for z in [-1.8, 1.8] {
        let (r, t) = line([26.0, -6.0, 2.0 + z], [1.0, 0.3, 0.2]);
        fill((1.2 - r).min(18.0 - t), 480.0);
    }
    let (r, t) = line([26.0, -6.0, -24.0], [1.0, 0.0, 0.3]);
    fill((4.0 - r).min(20.0 - t), 480.0);
    let plate = (3.0 - (p[1] - 3.0).abs())
        .min(18.0 - (p[0] - 26.0).abs())
        .min(12.0 - (p[2] + 24.0).abs());
    fill(plate, 1100.0);
    hu
}

/// HU by position and voxel size in mm, and the box it fills (mm, pitch).
///
/// The scene names of earlier versions are Turkish and stay accepted, because scripts pass them;
/// the English names are the documented ones.
fn scene(name: &str) -> Option<(Shape, [f64; 3], [f64; 3])> {
    let name = match name {
        "chest" => "toraks",
        "skeleton" => "iskelet",
        "muscle" => "kas",
        "torso" => "govde",
        "analytic" => "analitik",
        "analytic-hard" => "analitik-sert",
        "analytic-aniso" => "analitik-aniso",
        "analytic-skin" => "analitik-deri",
        other => other,
    };
    let flat = |f: fn(f64, f64, f64) -> Option<i32>| -> Shape {
        Box::new(move |p, _| f(p[0], p[1], p[2] + 135.0).map_or(-1024, |v| v as i16))
    };
    let body = [256.0, 256.0, 270.0];
    Some(match name {
        "toraks" => {
            let t = Thorax::new();
            (
                Box::new(move |p, s| t.voxel(p, s)),
                HALF_MM.map(|h| h * 2.0),
                [0.8; 3],
            )
        }
        "iskelet" => (flat(fixture::skeleton_hu), body, [0.5, 0.5, 0.9]),
        "kas" => (flat(fixture::muscle_hu), body, [0.8, 0.8, 1.0]),
        "govde" => (flat(fixture::anatomy_hu), body, [0.8, 0.8, 1.0]),
        "analitik" | "analitik-sert" | "analitik-aniso" | "analitik-deri" => {
            let skin = name == "analitik-deri";
            let blur = if name == "analitik-sert" { 0.0 } else { 1.0 };
            let pitch = if name == "analitik-aniso" {
                [0.6, 0.6, 2.0]
            } else {
                [0.8; 3]
            };
            (
                Box::new(move |p, s| analytic(p, s, blur, skin).round() as i16),
                [100.0, 60.0, 100.0],
                pitch,
            )
        }
        _ => return None,
    })
}

type Slices = Vec<Vec<i16>>;

/// The slices, the first voxel's position and the size.
fn voxels((shape, extent, pitch): &(Shape, [f64; 3], [f64; 3])) -> (Slices, [f64; 3], [usize; 3]) {
    let n: [usize; 3] = std::array::from_fn(|a| (extent[a] / pitch[a]).round() as usize);
    let first: [f64; 3] = std::array::from_fn(|a| -(n[a] as f64 - 1.0) / 2.0 * pitch[a]);
    let threads = std::thread::available_parallelism().map_or(4, |p| p.get());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut slices: Vec<(usize, Vec<i16>)> = std::thread::scope(|scope| {
        let jobs: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if k >= n[2] {
                            return mine;
                        }
                        let at = |i: usize, a: usize| first[a] + i as f64 * pitch[a];
                        let slice = (0..n[0] * n[1])
                            .map(|p| shape([at(p % n[0], 0), at(p / n[0], 1), at(k, 2)], *pitch))
                            .collect();
                        mine.push((k, slice));
                    }
                })
            })
            .collect();
        jobs.into_iter()
            .flat_map(|j| j.join().unwrap_or_default())
            .collect()
    });
    slices.sort_by_key(|s| s.0);
    (slices.into_iter().map(|s| s.1).collect(), first, n)
}

fn build(
    manager: &Arc<ResourceManager>,
    scene: &(Shape, [f64; 3], [f64; 3]),
) -> Result<Volume, String> {
    let ((slices, first, n), pitch) = (voxels(scene), scene.2);
    let planes = (0..n[2])
        .map(|k| {
            ImagePlane::new(
                PatientPoint::new(first[0], first[1], first[2] + k as f64 * pitch[2]),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
                PixelSpacing::new(pitch[1], pitch[0]),
                n[1] as u32,
                n[0] as u32,
            )
            .map_err(|e| format!("{e:?}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut b = Builder::new(manager, &planes, &|| false).map_err(|e| format!("{e:?}"))?;
    while let Some(k) = b.next_index() {
        let map = Mapping {
            signed: true,
            slope: 1.0,
            intercept: 0.0,
            padding: Some((-1024, -1024)),
        };
        b.push(k, &slices[k], map, &|| false)
            .map_err(|e| format!("{e:?}"))?;
    }
    b.finish().map_err(|e| format!("{e:?}"))
}

/// The three-quarter camera of the comparisons.
pub fn oblique() -> Camera {
    let mut c = Camera::looking(View::Anterior);
    let pixels = |d: f64| d.to_radians() / lean_volume::dvr::DRAG_RADIANS;
    c.rotate(pixels(38.0), pixels(14.0));
    c
}

struct Studio {
    cache: Arc<GpuCache<WgpuTransport>>,
    volume: Volume,
    resident: DvrVolume,
    grid: Grid,
    classic: DvrRenderer,
    cine: CineRenderer,
    side: u32,
}

impl Studio {
    fn classic(&mut self, surface: Option<Surface>, camera: Camera) -> Result<Vec<u8>, String> {
        let say = |e: lean_gpu::GpuError| e.to_string();
        let transfer = Transfer {
            method: if surface.is_some() {
                Method::Surface
            } else {
                Method::Volume
            },
            surface: surface.unwrap_or(Surface::Bone),
            ..Transfer::default()
        };
        let lut = transfer.lut(self.resident.range);
        let shot = Shot {
            camera,
            width: self.side,
            height: self.side,
            step_mm: 0.5 * self.resident.texels.min_pitch(),
            shading: true,
            smooth: true,
            clip: Clip::default(),
            surface: transfer.iso(),
        };
        if surface == Some(Surface::Bone) {
            // The product's bone: the reconstructed model.
            let stop = AtomicBool::new(false);
            let spec = lean_volume::mesh::Spec {
                iso: transfer.iso().ok_or("no surface")?,
                values: None,
                cuts: &[],
                body: None,
                stride: self.resident.stride,
                max_triangles: 20_000_000,
                bone: Some(lean_volume::bone::Levels::of(0.0)),
            };
            let mesh = lean_volume::mesh::extract(&self.volume, &self.grid, &spec, &stop)
                .map_err(|e| format!("{e:?}"))?;
            let model = DvrMesh::upload(&self.cache, &mesh, &stop).map_err(say)?;
            self.classic
                .render_mesh(&self.resident, &model, &shot)
                .map_err(say)?;
        } else {
            self.classic
                .render(&self.resident, &lut, &shot, &[], false)
                .map_err(say)?;
        }
        self.classic.finish().map_err(say)?;
        Ok(self.classic.readback().map_err(say)?.2)
    }

    fn cinematic(&mut self, scene: &Scene, tone: &Tone, spp: u32) -> Result<Vec<u8>, String> {
        let say = |e: lean_gpu::GpuError| e.to_string();
        let tile = Tile::all((self.side, self.side));
        let mut spent = 0.0;
        self.cine.unbind();
        while self.cine.samples() < spp {
            let n = (spp - self.cine.samples()).min(8);
            let began = Instant::now();
            self.cine
                .add(&self.resident, scene, &[], 0, tile, tone, n)
                .map_err(say)?;
            self.cine.finish().map_err(say)?;
            spent += began.elapsed().as_secs_f64() * 1000.0;
        }
        println!(
            "  {:?}: {spp} samples {spent:.0} ms, {:.2} ms per sample",
            scene.material.look,
            spent / f64::from(spp)
        );
        Ok(self.cine.readback().map_err(say)?.2)
    }
}

fn save(dir: &Path, name: &str, side: u32, rgba: &[u8]) -> Result<(), String> {
    let rgb = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    let png = crate::export::png_rgb(side, side, rgb, &AtomicBool::new(false)).ok_or("png")?;
    std::fs::write(dir.join(format!("{name}.png")), png).map_err(|e| e.to_string())
}

fn run(args: &[OsString]) -> Result<(), String> {
    let text = |i: usize, or: &str| {
        args.get(i)
            .map_or(or.to_string(), |a| a.to_string_lossy().into_owned())
    };
    let dir = std::path::PathBuf::from(args.first().ok_or("the folder is missing")?);
    let name = text(1, "chest");
    let side: u32 = text(2, "768").parse().map_err(|_| "side")?;
    let spp: u32 = text(3, "256").parse().map_err(|_| "sample")?;
    let only = text(4, "");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let shape =
        scene(&name).ok_or("scene: chest|skeleton|muscle|torso|analytic[-hard|-aniso|-skin]")?;
    if only == "raw" || only == "ham" {
        // The same voxels for another renderer: i16 little endian, x fastest.
        let (slices, _, n) = voxels(&shape);
        let raw: Vec<u8> = slices
            .iter()
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        println!("{} {} {} {:?}", n[0], n[1], n[2], shape.2);
        return std::fs::write(dir.join(format!("{name}.raw")), raw).map_err(|e| e.to_string());
    }
    let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(4096)));
    let began = Instant::now();
    let volume = build(&manager, &shape)?;
    println!("{name}: volume {:.1} s", began.elapsed().as_secs_f64());
    let transport =
        connect(Backend::Dx12, &ConnectOptions::default()).map_err(|e| format!("{e:?}"))?;
    let cache = Arc::new(crate::engine::gpu_cache(transport, &manager, 1024, 512));
    let say = |e: lean_gpu::GpuError| e.to_string();
    let resident = DvrVolume::upload(&cache, &volume, &AtomicBool::new(false)).map_err(say)?;
    let grid = Grid::of(volume.geometry()).ok_or("geometri")?;
    let pipes = Arc::new(Pipelines::new(&cache).map_err(say)?);
    let mut s = Studio {
        classic: DvrRenderer::new(cache.clone()).map_err(say)?,
        cine: CineRenderer::new(cache.clone(), pipes).map_err(say)?,
        cache,
        volume,
        resident,
        grid,
        side,
    };
    let mut front = Camera::looking(View::Anterior);
    let mut turned = oblique();
    front.zoom = 1.45;
    turned.zoom = 1.45;
    println!(
        "framing {:.3} mm",
        front.mm_per_pixel(&grid, side, side) * f64::from(side)
    );
    // 12F.1: the framing of a 10 degree lens at zoom 1 on the same picture height.
    let mut lens = turned;
    lens.fov = 2.0 * (5f64.to_radians().tan() * 1.45).atan().to_degrees();
    let mut light = Light::default();
    if text(5, "") == "isik12f" {
        (light.key_power, light.rim_power, light.fill) = (4.0, 1.2, 0.55);
    }
    for (at, camera) in [("on", front), ("egik", turned), ("egik10", lens)] {
        if only.is_empty() {
            for (label, surface) in [
                ("A-bone", Some(Surface::Bone)),
                ("A-doku", Some(Surface::Soft)),
                ("A-volume", None),
            ] {
                let rgba = s.classic(surface, camera)?;
                save(&dir, &format!("{name}-{at}-{label}"), side, &rgba)?;
            }
        }
        for look in Look::CT {
            if !only.is_empty() && only != format!("{look:?}") {
                continue;
            }
            let scene = Scene {
                camera,
                clip: Clip::default(),
                material: Material::of(look, (-160.0, 240.0)),
                light,
                bounces: 3,
            };
            let rgba = s.cinematic(&scene, &Tone::default(), spp)?;
            save(&dir, &format!("{name}-{at}-C-{look:?}"), side, &rgba)?;
        }
    }
    Ok(())
}

pub fn main(args: &[OsString]) -> ExitCode {
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("--cinematic-study: {e}");
            ExitCode::FAILURE
        }
    }
}
