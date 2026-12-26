//! End to end: the same synthetic CT volume is written as Native, RLE, and (when the feature is on)
//! JPEG Lossless SV1, passes through the real reader and decode engine, and is transferred to the
//! `lean-volume` Builder; then the stored values, calibrated voxel values, reslice, CPU MIP/MinIP,
//! ProjectionPool, NativeSweep, and the GPU intersecting methods are compared BIT FOR BIT. Because
//! geometry and sampling are the same, there is no tolerance. Test infrastructure only; does not
//! touch production code. Synthetic data.
#![cfg(feature = "projection")]
#![allow(clippy::type_complexity)]

#[path = "../../lean-dicom/tests/support/mod.rs"]
mod synth;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use lean_decode::{
    DecodeConfig, Engine, FrameKey, FrameRequest, SeriesTag, SourceRevision, ViewportId,
};
use lean_dicom::{DicomReader, image_plane};
use lean_geometry::{ImagePlane, PixelSpacing, VoxelCoord};
use lean_gpu::{
    Backend, CacheConfig, ConnectOptions, GpuCache, connect,
    slab::{Request, Session},
};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager, ResourcePriority};
use lean_volume::{
    Axis, Builder, Filter, Mapping, Volume,
    projection::{Depth, Mode, NativeSweep, Settings, pool::ProjectionPool},
};
use synth::Synth;

const W: u16 = 21;
const H: u16 = 17;
const NZ: usize = 9;
static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[derive(Clone, Copy, PartialEq, Debug)]
enum Format {
    Native,
    Rle,
    JpegLs,
}
impl Format {
    fn all() -> Vec<Format> {
        let mut v = vec![Format::Native, Format::Rle];
        if cfg!(feature = "jpeg-lossless") {
            v.push(Format::JpegLs);
        }
        v
    }
}

struct Case {
    name: &'static str,
    alloc: u16,
    stored: u16,
    signed: bool,
    slope: f64,
    intercept: f64,
    /// Included range in the stored value field.
    padding: (i32, i32),
    mono1: bool,
    /// Slice spacing (mm) and rotation of the stack around the z axis (degrees).
    spacing: f64,
    degrees: f64,
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "ct12-signed-negint-spacing2.5",
            alloc: 16,
            stored: 12,
            signed: true,
            slope: 1.0,
            intercept: -1024.0,
            padding: (-2048, -2000),
            mono1: false,
            spacing: 2.5,
            degrees: 0.0,
        },
        Case {
            name: "ct16-signed-negslope-spacing1.0-rot30",
            alloc: 16,
            stored: 16,
            signed: true,
            slope: -0.75,
            intercept: 300.5,
            padding: (-32768, -32768),
            mono1: false,
            spacing: 1.0,
            degrees: 30.0,
        },
        Case {
            name: "u16-fraction-slope-spacing3.2",
            alloc: 16,
            stored: 16,
            signed: false,
            slope: 0.015625,
            intercept: -17.5,
            padding: (0, 0),
            mono1: false,
            spacing: 3.2,
            degrees: 0.0,
        },
        Case {
            name: "u12-monochrome1-spacing0.8-rot90",
            alloc: 16,
            stored: 12,
            signed: false,
            slope: 2.0,
            intercept: 11.0,
            padding: (4000, 4095),
            mono1: true,
            spacing: 0.8,
            degrees: 90.0,
        },
    ]
}

fn hash(x: u32, y: u32, z: u32) -> u32 {
    (x.wrapping_mul(73856093) ^ y.wrapping_mul(19349663) ^ z.wrapping_mul(83492791))
        .wrapping_mul(2654435761)
        >> 8
}

/// Source stored values: the full range, padding limits and neighbors, empty (padding) column/slice
/// parts.
fn source(c: &Case, z: u32) -> Vec<i32> {
    let (lo, hi) = if c.signed {
        (-(1i32 << (c.stored - 1)), (1i32 << (c.stored - 1)) - 1)
    } else {
        (0, (1i32 << c.stored) - 1)
    };
    let span = (hi - lo) as u32 + 1;
    (0..u32::from(W) * u32::from(H))
        .map(|i| {
            let (x, y) = (i % u32::from(W), i / u32::from(W));
            let h = hash(x, y, z);
            match (x + y + z) % 7 {
                0 => [c.padding.0, c.padding.1][(h & 1) as usize],
                1 => (c.padding.0 - 1).max(lo),
                2 => (c.padding.1 + 1).min(hi),
                3 => [lo, hi][(h & 1) as usize],
                _ => lo + (h % span) as i32,
            }
        })
        .collect()
}

fn file_bytes(c: &Case, z: u32, values: &[i32], format: Format) -> Vec<u8> {
    let mut s = Synth::ct();
    s.shape(H, W, c.alloc, c.stored, u16::from(c.signed));
    let (sn, cs) = c.degrees.to_radians().sin_cos();
    let ipp = {
        // Stack normal (0,0,1); slice z position = z * spacing. The origin does not rotate.
        format!("{}\\{}\\{}", -100.5, 20.25, f64::from(z) * c.spacing)
    };
    let row_cos = format!("{cs}\\{sn}\\0\\{}\\{cs}\\0", -sn);
    let uid = format!("1.2.826.0.1.3680043.10.999.9.{z}");
    s.ui(0x0008, 0x0018, &uid)
        .ds(0x0020, 0x0032, &ipp)
        .ds(0x0020, 0x0037, &row_cos)
        .is(0x0020, 0x0013, &(z + 1).to_string())
        .ds(0x0028, 0x0030, "0.9\\0.7")
        .ds(0x0028, 0x1052, &format!("{}", c.intercept))
        .ds(0x0028, 0x1053, &format!("{}", c.slope))
        .cs(
            0x0028,
            0x0004,
            if c.mono1 {
                "MONOCHROME1"
            } else {
                "MONOCHROME2"
            },
        );
    // Pixel Padding Value/Range Limit: in the stored value field (SS if signed, US otherwise).
    let (lo, hi) = c.padding;
    if c.signed {
        s.ss(0x0028, 0x0120, lo as i16);
    } else {
        s.us(0x0028, 0x0120, lo as u16);
    }
    if hi != lo {
        if c.signed {
            s.ss(0x0028, 0x0121, hi as i16);
        } else {
            s.us(0x0028, 0x0121, hi as u16);
        }
    }
    let bytes: Vec<u8> = values
        .iter()
        .flat_map(|&v| {
            let raw = if c.signed {
                (v as i16 as u16) & mask(c.stored)
            } else {
                v as u16
            };
            raw.to_le_bytes()
        })
        .collect();
    s.pixel_ow(bytes);
    match format {
        Format::Native => {}
        Format::Rle => {
            s.rle(false);
        }
        Format::JpegLs => {
            s.jpeg_lossless_native(false);
        }
    }
    s.build()
}
fn mask(stored: u16) -> u16 {
    if stored >= 16 {
        u16::MAX
    } else {
        (1u16 << stored) - 1
    }
}

struct Decoded {
    /// Common stored values of the reader (`DicomReader`) and the engine (`Engine`) results, slice
    /// by slice.
    stored: Vec<Vec<i32>>,
    volume: Volume,
}

fn build_volume(
    m: &Arc<ResourceManager>,
    c: &Case,
    format: Format,
    corrupt: Option<(u32, usize)>,
) -> Decoded {
    let dir = std::env::temp_dir().join(format!(
        "lean-09d1-{}-{}-{:?}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        format,
        c.name
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let engine = Engine::new(DecodeConfig::default(), m.clone()).expect("motor");
    let vp = engine.viewport(ViewportId(0));
    let reader = DicomReader::default();
    let mut planes = Vec::new();
    let mut stored = Vec::new();
    let mut mappings = Vec::new();
    for z in 0..NZ as u32 {
        let mut values = source(c, z);
        if let Some((cz, at)) = corrupt
            && cz == z
        {
            // Deliberate corruption: only in the copy that goes into the Builder, one stored value.
            values[at] ^= 1;
        }
        let path = dir.join(format!("{z}.dcm"));
        std::fs::write(&path, file_bytes(c, z, &values, format)).unwrap();
        let meta = reader.read_metadata(&path).expect("metadata");
        planes.push(image_plane(&meta).expect("plane"));
        let rev = SourceRevision::probe(&path).expect("version");
        let req = FrameRequest::new(
            FrameKey::new(Arc::<Path>::from(path.as_path()), 0, rev),
            SeriesTag(1),
        );
        let frame = vp
            .request(req, ResourcePriority::Interactive)
            .wait(Duration::from_secs(30))
            .expect("timeout")
            .result
            .expect("decode");
        let n = frame.pixels().len();
        let engine_values: Vec<i32> = (0..n).map(|i| frame.pixels().get(i).unwrap()).collect();
        // The direct result of the reader must match the engine.
        let (_, direct) = reader.read_frame(&path).expect("okuyucu");
        let direct: Vec<i32> = (0..n).map(|i| direct.pixels.get(i).unwrap()).collect();
        assert_eq!(direct, engine_values, "reader != engine, {format:?} z={z}");
        let rescale = frame.rescale().unwrap().expect("kalibrasyon");
        let padding = frame.padding().unwrap().expect("padding");
        mappings.push(Mapping {
            signed: frame.format().signed(),
            slope: rescale.slope,
            intercept: rescale.intercept,
            padding: Some((padding.low(), padding.high())),
        });
        stored.push(engine_values);
    }
    let mut b = Builder::new(m, &planes, &|| false).expect("builder");
    while let Some(index) = b.next_index() {
        b.push(index, &stored[index], mappings[index], &|| false)
            .expect("push");
    }
    let volume = b.finish().expect("hacim");
    drop(vp);
    engine.shutdown();
    let _ = std::fs::remove_dir_all(dir);
    Decoded { stored, volume }
}

fn same_bits(a: &[f64], b: &[f64]) -> Result<(), String> {
    if a.len() != b.len() {
        return Err(format!("length {} != {}", a.len(), b.len()));
    }
    for (i, (x, y)) in a.iter().zip(b).enumerate() {
        if !(x.to_bits() == y.to_bits() || x.is_nan() && y.is_nan()) {
            return Err(format!("{i}: {x} != {y}"));
        }
    }
    Ok(())
}

/// Comparison tool: tests every layer of two encoded volumes; reports the first difference.
fn compare(a: &Decoded, b: &Decoded) -> Result<(), String> {
    if a.stored != b.stored {
        return Err("stored values differ".into());
    }
    if a.volume.biased_codes() != b.volume.biased_codes() {
        return Err("volume codes differ".into());
    }
    let ga = a.volume.geometry();
    let nx = ga.nx() as usize;
    let ny = ga.ny() as usize;
    for k in 0..ga.nz() {
        for j in 0..ny {
            for i in 0..nx {
                let v = VoxelCoord::new(i as f64, j as f64, k as f64);
                let (x, y) = (
                    a.volume
                        .sample_voxel(v, Filter::Nearest)
                        .unwrap_or(f64::NAN),
                    b.volume
                        .sample_voxel(v, Filter::Nearest)
                        .unwrap_or(f64::NAN),
                );
                same_bits(&[x], &[y]).map_err(|e| format!("voxel {i},{j},{k}: {e}"))?;
            }
        }
    }
    Ok(())
}

/// Independent expectation: calibrated value computed from the source (padding NaN).
fn expected(c: &Case, z: u32, i: usize) -> f64 {
    let v = source(c, z)[i];
    if (c.padding.0..=c.padding.1).contains(&v) {
        f64::NAN
    } else {
        f64::from(v) * c.slope + c.intercept
    }
}

/// The same plane as the GPU request's source ray grid (full slice axis, also in the rotated
/// volume).
fn plane(
    g: &lean_geometry::VolumeGeometry,
    axis: Axis,
    first: u32,
    last: u32,
) -> (ImagePlane, f64) {
    let m = f64::from(first + last) * 0.5;
    let top = (g.nz() - 1) as f64;
    let n = g.normal();
    let neg = lean_geometry::Vec3::new(-n.x, -n.y, -n.z);
    let (o, u, v, sp, rows, cols, step) = match axis {
        Axis::Axial => (
            g.voxel_to_patient(VoxelCoord::new(0., 0., m)),
            g.x_direction(),
            g.y_direction(),
            (g.row_spacing(), g.column_spacing()),
            g.ny(),
            g.nx(),
            g.normal_spacing(),
        ),
        Axis::Sagittal => (
            g.voxel_to_patient(VoxelCoord::new(m, 0., top)),
            g.y_direction(),
            neg,
            (g.normal_spacing(), g.row_spacing()),
            g.nz() as u32,
            g.ny(),
            g.column_spacing(),
        ),
        Axis::Coronal => (
            g.voxel_to_patient(VoxelCoord::new(0., m, top)),
            g.x_direction(),
            neg,
            (g.normal_spacing(), g.column_spacing()),
            g.nz() as u32,
            g.nx(),
            g.row_spacing(),
        ),
    };
    let p = ImagePlane::new(
        o,
        u,
        v,
        PixelSpacing {
            row: sp.0,
            column: sp.1,
        },
        rows,
        cols,
    )
    .unwrap();
    (p, (f64::from(last - first) + 0.5) * step)
}

fn axis_len(g: &lean_geometry::VolumeGeometry, axis: Axis) -> u32 {
    match axis {
        Axis::Axial => g.nz() as u32,
        Axis::Sagittal => g.nx(),
        Axis::Coronal => g.ny(),
    }
}

fn an(a: Axis) -> &'static str {
    ["axial", "sagittal", "coronal"][a as usize]
}

fn manager() -> Arc<ResourceManager> {
    ResourceManager::new(ResourceLimits::new(ByteCount::mib(512)))
}

#[test]
fn stored_calibrated_reslice_projection_and_sweep_agree_across_native_rle_and_jpeg() {
    let m = manager();
    let mut pool = ProjectionPool::new(4).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut compared = 0usize;
    for c in cases() {
        let decoded: Vec<(Format, Decoded)> = Format::all()
            .into_iter()
            .map(|f| (f, build_volume(&m, &c, f, None)))
            .collect();
        let (_, base) = &decoded[0];
        // Stored values identical to the source (independent expectation).
        for z in 0..NZ as u32 {
            assert_eq!(base.stored[z as usize], source(&c, z), "{} z={z}", c.name);
        }
        let g = base.volume.geometry();
        assert_eq!(g.nz(), NZ, "{}", c.name);
        // Calibrated voxel values: bit-equal to the independent expectation (padding NaN).
        let order_z = |k: usize| -> u32 {
            // Volume Z is ordered by slice position; file name increases with z position.
            k as u32
        };
        for k in 0..NZ {
            for j in 0..H as usize {
                for i in 0..W as usize {
                    let got = base
                        .volume
                        .sample_voxel(
                            VoxelCoord::new(i as f64, j as f64, k as f64),
                            Filter::Nearest,
                        )
                        .unwrap_or(f64::NAN);
                    let want = expected(&c, order_z(k), j * W as usize + i);
                    same_bits(&[got], &[want])
                        .unwrap_or_else(|e| panic!("{} voxel {i},{j},{k}: {e}", c.name));
                    compared += 1;
                }
            }
        }
        for (f, d) in &decoded[1..] {
            compare(base, d).unwrap_or_else(|e| panic!("{} {f:?}: {e}", c.name));
        }
        // Axial reslice: its own slice plane, one-to-one with the source.
        for (f, d) in &decoded {
            for k in [0usize, 4, NZ - 1] {
                let p = ImagePlane::new(
                    d.volume
                        .geometry()
                        .voxel_to_patient(VoxelCoord::new(0., 0., k as f64)),
                    d.volume.geometry().x_direction(),
                    d.volume.geometry().y_direction(),
                    PixelSpacing {
                        row: d.volume.geometry().row_spacing(),
                        column: d.volume.geometry().column_spacing(),
                    },
                    u32::from(H),
                    u32::from(W),
                )
                .unwrap();
                let s = d.volume.reslice(p, Filter::Nearest, &|| false).unwrap();
                let want: Vec<f64> = (0..W as usize * H as usize)
                    .map(|i| expected(&c, order_z(k), i))
                    .collect();
                same_bits(s.values(), &want)
                    .unwrap_or_else(|e| panic!("{} {f:?} axial k={k}: {e}", c.name));
            }
        }
        // Axis slices and slab projections: across formats and across methods.
        let base_vol = Arc::new(decoded.into_iter().next().unwrap().1.volume);
        for axis in [Axis::Axial, Axis::Sagittal, Axis::Coronal] {
            let n = axis_len(base_vol.geometry(), axis);
            for (first, last) in [
                (0, 0),
                (n - 1, n - 1),
                (0, n - 1),
                (1, n - 2),
                (n / 2, n / 2 + 1),
            ] {
                for mode in [Mode::Mip, Mode::MinIp] {
                    let (p, depth) = plane(base_vol.geometry(), axis, first, last);
                    let settings = Settings {
                        mode,
                        depth: Depth::Millimeters(depth),
                        step: 1.,
                        filter: Filter::Nearest,
                    };
                    let serial = base_vol.project(p, settings, &|| false).unwrap();
                    let pooled = pool.project(&base_vol, p, settings, &cancel, 4).unwrap();
                    same_bits(pooled.values(), serial.values()).unwrap_or_else(|e| {
                        panic!(
                            "{} {} {first}..={last} {mode:?} pool: {e}",
                            c.name,
                            an(axis)
                        )
                    });
                    compared += 1;
                }
            }
        }
        // Equivalent slab with NativeSweep (axial only, inner slices, radius 2).
        for mode in [Mode::Mip, Mode::MinIp] {
            let mut sweep = NativeSweep::new(&base_vol, mode, 2, &|| false).unwrap();
            for k in 2..NZ - 2 {
                let swept = sweep.at(k, &|| false).unwrap();
                let (p, depth) = plane(
                    base_vol.geometry(),
                    Axis::Axial,
                    (k - 2) as u32,
                    (k + 2) as u32,
                );
                let settings = Settings {
                    mode,
                    depth: Depth::Millimeters(depth),
                    step: 1.,
                    filter: Filter::Nearest,
                };
                let serial = base_vol.project(p, settings, &|| false).unwrap();
                same_bits(swept.values(), serial.values())
                    .unwrap_or_else(|e| panic!("{} sweep {mode:?} k={k}: {e}", c.name));
                compared += 1;
            }
        }
    }
    assert!(compared > 4 * NZ * 17 * 21);
}

#[test]
fn formats_produce_identical_projections() {
    let m = manager();
    for c in cases() {
        let all: Vec<(Format, Decoded)> = Format::all()
            .into_iter()
            .map(|f| (f, build_volume(&m, &c, f, None)))
            .collect();
        let base = &all[0].1;
        for (f, d) in &all[1..] {
            for axis in [Axis::Axial, Axis::Sagittal, Axis::Coronal] {
                let n = axis_len(base.volume.geometry(), axis);
                for mode in [Mode::Mip, Mode::MinIp] {
                    let (p, depth) = plane(base.volume.geometry(), axis, 1, n - 2);
                    let s = Settings {
                        mode,
                        depth: Depth::Millimeters(depth),
                        step: 1.,
                        filter: Filter::Nearest,
                    };
                    let a = base.volume.project(p, s, &|| false).unwrap();
                    let b = d.volume.project(p, s, &|| false).unwrap();
                    same_bits(a.values(), b.values())
                        .unwrap_or_else(|e| panic!("{} {f:?} {} {mode:?}: {e}", c.name, an(axis)));
                }
            }
        }
    }
}

#[test]
fn deliberate_single_value_corruption_is_caught_by_the_comparison() {
    let m = manager();
    let c = &cases()[0];
    let good = build_volume(&m, c, Format::Native, None);
    let same = build_volume(&m, c, Format::Rle, None);
    assert!(compare(&good, &same).is_ok());
    for f in Format::all() {
        // One bit, one stored value; a position with no padding is chosen.
        let at = (0..W as usize * H as usize)
            .find(|&i| source(c, 3)[i] > c.padding.1 + 1 && source(c, 3)[i] < 2000)
            .unwrap();
        let bad = build_volume(&m, c, f, Some((3, at)));
        let err = compare(&good, &bad).expect_err("corruption must be caught");
        assert!(err.contains("differ"), "{f:?}: {err}");
    }
}

fn gpu(backend: Backend, soft: bool) {
    let m = manager();
    let t = match connect(
        backend,
        &ConnectOptions {
            allow_software: soft,
            ..Default::default()
        },
    ) {
        Ok(t) => t,
        Err(e) => panic!("GPU could not be opened: {e:?}"),
    };
    println!("{:?}", t.report());
    let cache = GpuCache::new(t, m.clone(), CacheConfig::default());
    let mut compared = 0;
    for c in cases() {
        let base = build_volume(&m, &c, Format::Native, None);
        let vol = Arc::new(base.volume);
        let mut s = Session::new(&cache, &vol);
        for axis in [Axis::Axial, Axis::Sagittal, Axis::Coronal] {
            let n = axis_len(vol.geometry(), axis);
            for (first, last) in [(0, 0), (0, n - 1), (1, n - 2), (n / 2, n / 2 + 1)] {
                for mode in [Mode::Mip, Mode::MinIp] {
                    let (p, depth) = plane(vol.geometry(), axis, first, last);
                    let settings = Settings {
                        mode,
                        depth: Depth::Millimeters(depth),
                        step: 1.,
                        filter: Filter::Nearest,
                    };
                    let want = vol.project(p, settings, &|| false).unwrap();
                    let got = s
                        .project(
                            Request {
                                axis,
                                first,
                                last,
                                mode,
                            },
                            false,
                            &|| false,
                        )
                        .unwrap();
                    assert!(got.fallback.is_none(), "{} {}", c.name, an(axis));
                    same_bits(got.values.as_slice(), want.values()).unwrap_or_else(|e| {
                        panic!("{} GPU {} {first}..={last} {mode:?}: {e}", c.name, an(axis))
                    });
                    compared += 1;
                }
            }
        }
    }
    assert_eq!(compared, 4 * 3 * 4 * 2);
}

#[test]
#[ignore = "requires a Vulkan adapter, real or software"]
fn gpu_matches_cpu_software() {
    gpu(Backend::Vulkan, true);
}
#[test]
#[ignore = "requires a real GPU"]
fn gpu_matches_cpu_dx12() {
    gpu(Backend::Dx12, false);
}
#[test]
#[ignore = "requires a real GPU"]
fn gpu_matches_cpu_vulkan() {
    gpu(Backend::Vulkan, false);
}
