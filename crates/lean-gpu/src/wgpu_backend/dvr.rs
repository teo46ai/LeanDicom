//! Direct volume rendering on the shared device. The volume is uploaded once into a 3D texture of
//! the stored codes; a frame only writes a small uniform block, and a changed transfer function
//! only its table. The image stays on the GPU: the presenter samples the target texture.
//!
//! Nothing here waits for rendering. Upload waits are bounded and belong on a worker thread.

use super::WgpuTransport;
use crate::{GpuCache, GpuError as E, cache::Charge};
use lean_volume::Volume;
use lean_volume::dvr::{Body, Cut, Grid, LUT_SIZE, Lut, MAX_CUTS, Shot, Side};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

const SHADER: &str = include_str!("dvr.wgsl");
/// 12A: the shaded surface drawn from persistent geometry.
const MESH_SHADER: &str = include_str!("mesh.wgsl");
const MESH_PARAMS: u64 = 15 * 16;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const PARAMS: u64 = 15 * 16;
/// One cut header in the shader, and the mask words reserved for each cut.
pub(super) const HEAD: u64 = 48;
pub(super) const CUT_WORDS: u64 = 1024 * 1024 / 32;
pub(super) const MASK_BYTES: u64 = MAX_CUTS as u64 * CUT_WORDS * 4;
/// Logical GPU budget left free for render targets and the other views.
const RESERVE: u64 = 24 << 20;
/// Upload staging is flushed at this size, so host memory never holds a second whole volume.
const CHUNK: u64 = 64 << 20;
pub(super) const UPLOAD_WAIT: Duration = Duration::from_secs(20);
pub const TARGET_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// The finest preview stride whose texture fits the device and the budget; `[1, 1, 1]` is the
/// full volume.
pub fn plan_stride(dims: [u32; 3], max_side: u32, budget: u64) -> Option<[u32; 3]> {
    [[1, 1, 1], [2, 2, 1], [2, 2, 2], [3, 3, 2], [4, 4, 4]]
        .into_iter()
        .find(|s| {
            let n: [u32; 3] = std::array::from_fn(|a| dims[a].div_ceil(s[a]));
            n.iter().all(|&n| n <= max_side)
                && n.iter().map(|&n| u64::from(n)).product::<u64>() * 2 <= budget
        })
}

/// 12A.7: edge of an empty-space block in texels. A block holds texels `[8b, 8b + 8]` on each
/// axis (the next block's first one too): every texel a trilinear or nearest sample at a point
/// of `[8b, 8b + 8)` reads.
const BLOCK: u32 = 8;

fn blocks_of(size: [u32; 3]) -> [u32; 3] {
    size.map(|n| n.max(1).div_ceil(BLOCK))
}

/// The calibrated value range of every block column of one slice (`plane`, row-major by block);
/// padding codes are left out, an empty column is `[MAX, MIN]`. `map` is slope and intercept on
/// the biased code, as the shader computes them.
fn block_ranges(
    slice: &[u16],
    [w, h]: [u32; 2],
    nb: [u32; 3],
    pad: (i32, i32),
    map: [f32; 2],
    plane: &mut [[f32; 2]],
) {
    let (w, h) = (w as usize, h as usize);
    let (bw, bh) = (nb[0] as usize, nb[1] as usize);
    let b = BLOCK as usize;
    // Lowest and highest data code of each row in each block column.
    let mut rows = vec![(u16::MAX, 0u16); h * bw];
    for (y, row) in slice.chunks_exact(w).enumerate() {
        for bx in 0..bw {
            let (mut lo, mut hi) = (u16::MAX, 0u16);
            for &code in &row[bx * b..(bx * b + b + 1).min(w)] {
                let c = i32::from(code);
                if c < pad.0 || c > pad.1 {
                    lo = lo.min(code);
                    hi = hi.max(code);
                }
            }
            rows[y * bw + bx] = (lo, hi);
        }
    }
    for by in 0..bh {
        for bx in 0..bw {
            let (mut lo, mut hi) = (u16::MAX, 0u16);
            for y in by * b..(by * b + b + 1).min(h) {
                let r = rows[y * bw + bx];
                lo = lo.min(r.0);
                hi = hi.max(r.1);
            }
            plane[by * bw + bx] = if lo > hi {
                [f32::MAX, f32::MIN]
            } else {
                let (a, z) = (
                    f32::from(lo) * map[0] + map[1],
                    f32::from(hi) * map[0] + map[1],
                );
                [a.min(z), a.max(z)]
            };
        }
    }
}

/// The block table as GPU words: value range (empty is `[3e38, -3e38]`), and whether the body
/// extents may reach into the block (the hull of the extents of its rows and columns).
fn block_cells(ranges: &[[f32; 2]], body: &Body, nb: [u32; 3]) -> Vec<u8> {
    let [w, h, d] = body.size.map(|n| n as usize);
    let b = BLOCK as usize;
    let mut out = Vec::with_capacity(ranges.len() * 16);
    for bz in 0..nb[2] as usize {
        let zs = bz * b..(bz * b + b + 1).min(d);
        for by in 0..nb[1] as usize {
            let ys = by * b..(by * b + b + 1).min(h);
            // Rows of this block: hull of the x extents.
            let mut rows = [f32::INFINITY, f32::NEG_INFINITY];
            for z in zs.clone() {
                for y in ys.clone() {
                    let r = body.rows[z * h + y];
                    if r[0] <= r[1] {
                        rows = [rows[0].min(r[0]), rows[1].max(r[1])];
                    }
                }
            }
            for bx in 0..nb[0] as usize {
                let xs = bx * b..(bx * b + b + 1).min(w);
                let mut cols = [f32::INFINITY, f32::NEG_INFINITY];
                for z in zs.clone() {
                    for x in xs.clone() {
                        let c = body.cols[z * w + x];
                        if c[0] <= c[1] {
                            cols = [cols[0].min(c[0]), cols[1].max(c[1])];
                        }
                    }
                }
                let (x0, y0) = ((bx * b) as f32, (by * b) as f32);
                let inside = rows[0] < x0 + BLOCK as f32
                    && rows[1] > x0
                    && cols[0] < y0 + BLOCK as f32
                    && cols[1] > y0;
                let r = ranges[(bz * nb[1] as usize + by) * nb[0] as usize + bx];
                let (lo, hi) = if r[0] > r[1] {
                    (3.0e38, -3.0e38)
                } else {
                    (r[0].clamp(-3.0e38, 3.0e38), r[1].clamp(-3.0e38, 3.0e38))
                };
                for v in [lo, hi, f32::from(u8::from(inside)), 0.0] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
    }
    out
}

/// 12A.7: the pipelines a renderer starts with; the others are made later ([`PipelineMaker`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stages {
    /// The volume method (`fs`).
    pub volume: bool,
    /// The shaded surface ray search (`fs_surface`).
    pub surface: bool,
    /// 12E: the layered soft tissue look (`fs_tissue`).
    pub tissue: bool,
}

impl Stages {
    pub const ALL: Self = Self {
        volume: true,
        surface: true,
        tissue: true,
    };

    pub fn only(stage: Stage) -> Self {
        Self {
            volume: stage == Stage::Volume,
            surface: stage == Stage::Surface,
            tissue: stage == Stage::Tissue,
        }
    }

    pub fn has(&self, stage: Stage) -> bool {
        match stage {
            Stage::Volume => self.volume,
            Stage::Surface => self.surface,
            Stage::Tissue => self.tissue,
        }
    }
}

/// 12E: the pipeline that draws a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Volume,
    Surface,
    Tissue,
}

impl Stage {
    pub const ALL: [Self; 3] = [Self::Volume, Self::Surface, Self::Tissue];

    pub fn of(surface: Option<&lean_volume::dvr::Iso>) -> Self {
        match surface {
            None => Self::Volume,
            Some(s) if s.layered.is_some() => Self::Tissue,
            Some(_) => Self::Surface,
        }
    }

    fn entry(self) -> &'static str {
        match self {
            Self::Volume => "fs",
            Self::Surface => "fs_surface",
            Self::Tissue => "fs_tissue",
        }
    }
}

/// 12A.7: a pipeline made apart from its renderer, to be installed with [`DvrRenderer::install`].
pub struct Compiled {
    stage: Stage,
    pipeline: wgpu::RenderPipeline,
}

/// 12A.7: makes the missing pipelines of one renderer on any thread (seconds on DX12).
pub struct PipelineMaker {
    cache: Arc<GpuCache<WgpuTransport>>,
    module: wgpu::ShaderModule,
    shape: wgpu::PipelineLayout,
}

impl PipelineMaker {
    pub fn make(&self, stage: Stage) -> Result<Compiled, E> {
        let t = self.cache.transport();
        let pipeline = make_pipeline(t, &self.module, &self.shape, stage.entry())?;
        Ok(Compiled { stage, pipeline })
    }
}

fn make_pipeline(
    t: &WgpuTransport,
    module: &wgpu::ShaderModule,
    shape: &wgpu::PipelineLayout,
    fragment: &'static str,
) -> Result<wgpu::RenderPipeline, E> {
    t.scoped(|| {
        t.device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fragment),
                layout: Some(shape),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(TARGET_FORMAT.into())],
                }),
                multiview_mask: None,
                cache: None,
            })
    })
}

/// One slice of a volume, ready for the device.
struct Prepared {
    /// Slope, intercept and padding range of its codes.
    map: [f32; 4],
    range: (f64, f64),
    plane: Vec<[f32; 2]>,
    data: Vec<u8>,
}

/// One volume resident on the device.
pub struct DvrVolume {
    /// Never reused in this process: an address may belong to the next volume.
    pub(super) id: u64,
    pub(super) texture: wgpu::Texture,
    /// 12A.7: per 8³ block of texels (with the next texel on each axis): lowest and highest
    /// calibrated value of its data voxels, and 1 where the body extents may reach into it.
    blocks: wgpu::Buffer,
    pub(super) maps: wgpu::Buffer,
    /// 11E: body extents of the texel grid (`lean_volume::dvr::Body`), for interior surfaces.
    extents: wgpu::Buffer,
    /// Full-resolution grid (camera framing) and the grid of the texture.
    pub grid: Grid,
    pub texels: Grid,
    pub stride: [u32; 3],
    /// Calibrated range of the data, padding excluded.
    pub range: (f64, f64),
    pub bytes: u64,
    _charge: Charge,
}

fn failed(t: &WgpuTransport, deadline: Duration) -> Result<(), E> {
    t.queue.submit([]);
    if t.settle(deadline, &t.submitted()) {
        Ok(())
    } else {
        Err(E::Timeout)
    }
}

static UPLOADS: AtomicU64 = AtomicU64::new(0);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
/// 12A.7: microseconds the volume uploads of this process spent waiting for the device.
static UPLOAD_WAIT_US: AtomicU64 = AtomicU64::new(0);

/// 12A.7 measurements: total device wait inside volume uploads, in microseconds.
pub fn upload_wait_us() -> u64 {
    UPLOAD_WAIT_US.load(Ordering::Relaxed)
}

fn waited(t: &WgpuTransport) -> Result<(), E> {
    let began = std::time::Instant::now();
    let r = failed(t, UPLOAD_WAIT);
    UPLOAD_WAIT_US.fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
    r
}
static GEOMETRY_UPLOADS: AtomicU64 = AtomicU64::new(0);
static GEOMETRY_BYTES: AtomicU64 = AtomicU64::new(0);

/// 12A: surface models uploaded by this process, and their bytes. A camera change never adds one.
pub fn geometry_uploads() -> (u64, u64) {
    (
        GEOMETRY_UPLOADS.load(Ordering::Relaxed),
        GEOMETRY_BYTES.load(Ordering::Relaxed),
    )
}

/// 12A: one surface model resident on the device: vertices (position, normal and cap) and
/// indexed triangles. Immutable; a new threshold, filter or cut builds a new one.
pub struct DvrMesh {
    vertex: wgpu::Buffer,
    index: wgpu::Buffer,
    count: u32,
    /// Box of the packed positions: low corner, extent (mm from the grid center).
    bounds: ([f32; 3], [f32; 3]),
    pub triangles: usize,
    pub vertices: usize,
    pub bytes: u64,
    /// 12A.8: a reconstructed bone model (shaded with its own normals and values).
    pub bone: bool,
    /// 12A.8: the bone model's cortex floor.
    floor: f64,
    _charge: Charge,
}

impl DvrMesh {
    /// Uploads `mesh` in bounded pieces. Blocking (bounded); call it off the UI thread.
    pub fn upload(
        cache: &GpuCache<WgpuTransport>,
        mesh: &lean_volume::mesh::Mesh,
        cancel: &AtomicBool,
    ) -> Result<Self, E> {
        let (vb, ib) = mesh.gpu_bytes().ok_or(E::Mismatch)?;
        let count = u32::try_from(mesh.indices.len()).map_err(|_| E::Mismatch)?;
        let bytes = vb.checked_add(ib).ok_or(E::Mismatch)?;
        let charge = cache.charge_model(bytes)?;
        let _staging = cache.charge_staging(CHUNK.min(bytes.max(4)))?;
        let t = cache.transport();
        let (vertex, index) = t.scoped(|| {
            let make = |label, size: u64, usage| {
                t.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size: size.max(4),
                    usage: usage | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            };
            (
                make("mesh-vertices", vb, wgpu::BufferUsages::VERTEX),
                make("mesh-indices", ib, wgpu::BufferUsages::INDEX),
            )
        })?;
        let per = (CHUNK / lean_volume::mesh::VERTEX_BYTES) as usize;
        let bounds = mesh.bounds();
        let mut queued = 0u64;
        for from in (0..mesh.vertices()).step_by(per) {
            if cancel.load(Ordering::Acquire) {
                return Err(E::Cancelled);
            }
            let data = mesh.packed(from..(from + per).min(mesh.vertices()), bounds);
            let at = from as u64 * lean_volume::mesh::VERTEX_BYTES;
            t.scoped(|| t.queue.write_buffer(&vertex, at, &data))?;
            queued += data.len() as u64;
            if queued >= CHUNK {
                failed(t, UPLOAD_WAIT)?;
                queued = 0;
            }
        }
        let per = (CHUNK / lean_volume::mesh::INDEX_BYTES) as usize;
        for (n, chunk) in mesh.indices.chunks(per).enumerate() {
            if cancel.load(Ordering::Acquire) {
                return Err(E::Cancelled);
            }
            let data: Vec<u8> = chunk.iter().flat_map(|v| v.to_le_bytes()).collect();
            let at = (n * per) as u64 * lean_volume::mesh::INDEX_BYTES;
            t.scoped(|| t.queue.write_buffer(&index, at, &data))?;
            queued += data.len() as u64;
            if queued >= CHUNK {
                failed(t, UPLOAD_WAIT)?;
                queued = 0;
            }
        }
        failed(t, UPLOAD_WAIT)?;
        GEOMETRY_UPLOADS.fetch_add(1, Ordering::Relaxed);
        GEOMETRY_BYTES.fetch_add(bytes, Ordering::Relaxed);
        Ok(Self {
            vertex,
            index,
            count,
            bounds,
            triangles: mesh.triangles(),
            vertices: mesh.vertices(),
            bytes,
            bone: mesh.bone.is_some(),
            floor: mesh.floor.unwrap_or(0.0),
            _charge: charge,
        })
    }
}

/// Volume uploads completed by this process; a camera or transfer change never adds one.
pub fn uploads() -> u64 {
    UPLOADS.load(Ordering::Relaxed)
}

impl DvrVolume {
    /// Uploads `volume` once. Blocking (bounded); call it off the UI thread.
    pub fn upload(
        cache: &GpuCache<WgpuTransport>,
        volume: &Volume,
        cancel: &AtomicBool,
    ) -> Result<Self, E> {
        let t = cache.transport();
        let grid = Grid::of(volume.geometry()).ok_or(E::Mismatch)?;
        let max_side = t.device.limits().max_texture_dimension_3d;
        let mut budget = cache.gpu_headroom().saturating_sub(RESERVE);
        let mut stride = plan_stride(grid.size, max_side, budget);
        // 12D: cached 2D frames that nobody shows must not make the 3D volume coarser.
        if stride != Some([1; 3]) {
            cache.trim();
            budget = cache.gpu_headroom().saturating_sub(RESERVE);
            stride = plan_stride(grid.size, max_side, budget);
        }
        let stride = stride.ok_or(E::GpuBudget {
            requested: grid.size.iter().map(|&n| u64::from(n)).product::<u64>() * 2,
            limit: budget,
        })?;
        let texels = grid.strided(stride).ok_or(E::Mismatch)?;
        let [w, h, d] = texels.size;
        let bytes = u64::from(w) * u64::from(h) * u64::from(d) * 2;
        // 11E: the body extents (two f32 per row and per column of every slice) count too, and
        // 12A.7 the block table (16 bytes per 8³ block).
        let extents_bytes = u64::from(d) * (u64::from(w) + u64::from(h)) * 8;
        let blocks_bytes = blocks_of([w, h, d])
            .iter()
            .map(|&n| u64::from(n))
            .product::<u64>()
            * 16;
        let charge = cache.charge_slab(bytes + extents_bytes + blocks_bytes, 0)?;
        let _staging = cache.charge_staging(CHUNK.min(bytes))?;
        let size = wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: d,
        };
        let (texture, maps) = t.scoped(|| {
            let texture = t.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("dvr-volume"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D3,
                format: wgpu::TextureFormat::R16Uint,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let maps = t.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("dvr-maps"),
                size: u64::from(d) * 16,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            (texture, maps)
        })?;

        let source = volume.biased_codes();
        let [sw, sh, _] = grid.size.map(|n| n as usize);
        let mappings = volume.slice_mappings();
        let mut table = Vec::with_capacity(d as usize * 16);
        let mut range = (f64::INFINITY, f64::NEG_INFINITY);
        let mut queued = 0;
        let nb = blocks_of([w, h, d]);
        let mut ranges = vec![[f32::MAX, f32::MIN]; nb.iter().map(|&n| n as usize).product()];
        // 12F.1: a slice is read, checked and turned into bytes on a worker; one batch at a time, so
        // only a few slices exist twice. This thread hands them to the device in order.
        let prepare = |k: u32| {
            let z = (k * stride[2]) as usize;
            let m = &mappings[z];
            let offset = if m.signed { 32768 } else { 0 };
            let pad = m.padding.map_or((1, 0), |(a, b)| (a + offset, b + offset));
            let map = [
                m.slope as f32,
                (m.intercept - f64::from(offset) * m.slope) as f32,
            ];
            let full = &source[z * sw * sh..(z + 1) * sw * sh];
            let mut slice = vec![0u16; w as usize * h as usize];
            let (mut lo, mut hi) = (u16::MAX, 0u16);
            for (j, row) in slice.chunks_exact_mut(w as usize).enumerate() {
                let from = &full[j * stride[1] as usize * sw..][..sw];
                for (to, &code) in row.iter_mut().zip(from.iter().step_by(stride[0] as usize)) {
                    *to = code;
                    let c = i32::from(code);
                    if c < pad.0 || c > pad.1 {
                        lo = lo.min(code);
                        hi = hi.max(code);
                    }
                }
            }
            let mut range = (f64::INFINITY, f64::NEG_INFINITY);
            if lo <= hi {
                for code in [lo, hi] {
                    let v = (f64::from(code) - f64::from(offset)) * m.slope + m.intercept;
                    range = (range.0.min(v), range.1.max(v));
                }
            }
            // 12A.7: the value range of each block column of this slice.
            let mut plane = vec![[f32::MAX, f32::MIN]; (nb[0] * nb[1]) as usize];
            block_ranges(&slice, [w, h], nb, pad, map, &mut plane);
            let mut data = vec![0u8; slice.len() * 2];
            for (to, v) in data.as_chunks_mut::<2>().0.iter_mut().zip(&slice) {
                *to = v.to_le_bytes();
            }
            Prepared {
                map: [map[0], map[1], pad.0 as f32, pad.1 as f32],
                range,
                plane,
                data,
            }
        };
        let batch = 4 * lean_volume::dvr::workers() as u32;
        for first in (0..d).step_by(batch as usize) {
            if cancel.load(Ordering::Acquire) {
                return Err(E::Cancelled);
            }
            if t.lost.load(Ordering::Acquire) {
                return Err(E::DeviceLost);
            }
            let slices: Vec<u32> = (first..(first + batch).min(d)).collect();
            let ready: Vec<Prepared> = std::thread::scope(|scope| {
                let jobs: Vec<_> = slices
                    .chunks(4)
                    .map(|few| {
                        let prepare = &prepare;
                        scope.spawn(move || few.iter().map(|&k| prepare(k)).collect::<Vec<_>>())
                    })
                    .collect();
                jobs.into_iter()
                    .map(|j| j.join().map_err(|_| E::Cancelled))
                    .collect::<Result<Vec<_>, E>>()
            })?
            .into_iter()
            .flatten()
            .collect();
            for (k, own) in slices.into_iter().zip(ready) {
                for v in own.map {
                    table.extend_from_slice(&v.to_le_bytes());
                }
                range = (range.0.min(own.range.0), range.1.max(own.range.1));
                // A slice on a border belongs to the blocks on both sides.
                for bz in [k / BLOCK, k.wrapping_sub(1) / BLOCK] {
                    if bz >= nb[2] || (bz != k / BLOCK && k % BLOCK != 0) {
                        continue;
                    }
                    let layer = &mut ranges[(bz * nb[0] * nb[1]) as usize..][..own.plane.len()];
                    for (to, from) in layer.iter_mut().zip(&own.plane) {
                        to[0] = to[0].min(from[0]);
                        to[1] = to[1].max(from[1]);
                    }
                }
                let data = own.data;
                t.scoped(|| {
                    t.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d { x: 0, y: 0, z: k },
                            aspect: wgpu::TextureAspect::All,
                        },
                        &data,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(w * 2),
                            rows_per_image: Some(h),
                        },
                        wgpu::Extent3d {
                            width: w,
                            height: h,
                            depth_or_array_layers: 1,
                        },
                    )
                })?;
                queued += data.len() as u64;
                if queued >= CHUNK {
                    waited(t)?;
                    queued = 0;
                }
            }
        }
        t.scoped(|| t.queue.write_buffer(&maps, 0, &table))?;
        let body = Body::of(volume, stride).ok_or(E::Mismatch)?;
        let words: Vec<u8> = body
            .rows
            .iter()
            .chain(&body.cols)
            .flatten()
            .flat_map(|v| v.clamp(-1.0e30, 1.0e30).to_le_bytes())
            .collect();
        let extents = t.scoped(|| {
            let b = t.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("dvr-body"),
                size: words.len() as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            t.queue.write_buffer(&b, 0, &words);
            b
        })?;
        let cells = block_cells(&ranges, &body, nb);
        let blocks = t.scoped(|| {
            let b = t.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("dvr-blocks"),
                size: cells.len() as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            t.queue.write_buffer(&b, 0, &cells);
            b
        })?;
        waited(t)?;
        if range.0 > range.1 {
            range = (0.0, 1.0);
        }
        UPLOADS.fetch_add(1, Ordering::Relaxed);
        Ok(Self {
            texture,
            maps,
            extents,
            blocks,
            grid,
            texels,
            stride,
            range,
            bytes,
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            _charge: charge,
        })
    }
}

struct Target {
    texture: wgpu::Texture,
    size: (u32, u32),
    _charge: Charge,
}

/// Pipeline, table and output of one view.
pub struct DvrRenderer {
    cache: Arc<GpuCache<WgpuTransport>>,
    pipeline: Option<wgpu::RenderPipeline>,
    /// 11E: the shaded surface entry point, same layout and bind group.
    surface: Option<wgpu::RenderPipeline>,
    /// 12E: the layered soft tissue entry point, same layout and bind group.
    tissue: Option<wgpu::RenderPipeline>,
    module: wgpu::ShaderModule,
    shape: wgpu::PipelineLayout,
    /// 12A.7: the surface ray search skips 8³ blocks that cannot hold the surface (exact: the
    /// same samples are taken where it matters). Off only to prove that in tests.
    pub skip: bool,
    layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
    table: wgpu::Texture,
    lut: Option<Lut>,
    bind: Option<(wgpu::BindGroup, usize)>,
    heads: wgpu::Buffer,
    bits: wgpu::Buffer,
    /// The reservation of the full mask buffer, once a cut needs it.
    mask: Option<Charge>,
    /// Which cut's words each slot holds.
    slots: [u64; MAX_CUTS],
    mask_bytes: u64,
    target: Option<Target>,
    busy: Arc<AtomicBool>,
    frames: Arc<AtomicU64>,
    /// Tests: a surface frame writes the hit depth (1/16 mm, 24 bits in RGB) instead of color.
    pub depth_probe: bool,
    /// 12A.8: how much of the bone model's look is on (comparison pictures; default all).
    pub bone_look: lean_volume::bone::Look,
    /// 12A: the pipeline of persistent surface geometry, its uniform and the depth target.
    mesh: wgpu::RenderPipeline,
    mesh_params: wgpu::Buffer,
    mesh_layout: wgpu::BindGroupLayout,
    /// Bound to one resident volume, by address (as `bind`).
    mesh_bind: Option<(wgpu::BindGroup, usize)>,
    depth: Option<(wgpu::Texture, (u32, u32), Charge)>,
}

impl DvrRenderer {
    pub fn new(cache: Arc<GpuCache<WgpuTransport>>) -> Result<Self, E> {
        Self::with(cache, Stages::ALL)
    }

    /// 12A.7: a renderer with only the pipelines `want` (and the mesh one); the others come later
    /// through [`Self::maker`] and [`Self::install`]. A frame whose pipeline is missing is
    /// [`E::NotReady`]; [`Self::can_draw`] tells beforehand.
    pub fn with(cache: Arc<GpuCache<WgpuTransport>>, want: Stages) -> Result<Self, E> {
        let t = cache.transport();
        let (module, shape, layout, params, table) = t.scoped(|| {
            let module = t.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("dvr"),
                source: wgpu::ShaderSource::Wgsl(SHADER.into()),
            });
            // 11E: one layout for both entry points, so one bind group serves both pipelines.
            let entry = |binding: u32, ty: wgpu::BindingType| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty,
                count: None,
            };
            let uniform = wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            };
            let storage = wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            };
            let layout = t
                .device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("dvr"),
                    entries: &[
                        entry(0, uniform),
                        entry(
                            1,
                            wgpu::BindingType::Texture {
                                sample_type: wgpu::TextureSampleType::Uint,
                                view_dimension: wgpu::TextureViewDimension::D3,
                                multisampled: false,
                            },
                        ),
                        entry(2, storage),
                        entry(
                            3,
                            wgpu::BindingType::Texture {
                                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                                view_dimension: wgpu::TextureViewDimension::D2,
                                multisampled: false,
                            },
                        ),
                        entry(4, uniform),
                        entry(5, storage),
                        entry(6, storage),
                        entry(7, storage),
                    ],
                });
            let shape = t
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("dvr"),
                    bind_group_layouts: &[Some(&layout)],
                    immediate_size: 0,
                });
            let params = t.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("dvr-params"),
                size: PARAMS,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let table = t.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("dvr-table"),
                size: wgpu::Extent3d {
                    width: LUT_SIZE as u32,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            (module, shape, layout, params, table)
        })?;
        // 11E: the two entry points compile in parallel (on DX12 each takes seconds); error
        // scopes are per thread, so each thread opens its own.
        let make = |fragment: &'static str| make_pipeline(t, &module, &shape, fragment);
        let make_mesh = || -> Result<_, E> {
            t.scoped(|| {
                let module = t.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("mesh"),
                    source: wgpu::ShaderSource::Wgsl(MESH_SHADER.into()),
                });
                let layout = t
                    .device
                    .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                        label: Some("mesh"),
                        entries: &[
                            wgpu::BindGroupLayoutEntry {
                                binding: 0,
                                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                                ty: wgpu::BindingType::Buffer {
                                    ty: wgpu::BufferBindingType::Uniform,
                                    has_dynamic_offset: false,
                                    min_binding_size: None,
                                },
                                count: None,
                            },
                            wgpu::BindGroupLayoutEntry {
                                binding: 1,
                                visibility: wgpu::ShaderStages::FRAGMENT,
                                ty: wgpu::BindingType::Texture {
                                    sample_type: wgpu::TextureSampleType::Uint,
                                    view_dimension: wgpu::TextureViewDimension::D3,
                                    multisampled: false,
                                },
                                count: None,
                            },
                            wgpu::BindGroupLayoutEntry {
                                binding: 2,
                                visibility: wgpu::ShaderStages::FRAGMENT,
                                ty: wgpu::BindingType::Buffer {
                                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                                    has_dynamic_offset: false,
                                    min_binding_size: None,
                                },
                                count: None,
                            },
                        ],
                    });
                let shape = t
                    .device
                    .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("mesh"),
                        bind_group_layouts: &[Some(&layout)],
                        immediate_size: 0,
                    });
                let attributes = [
                    wgpu::VertexAttribute {
                        format: wgpu::VertexFormat::Unorm16x4,
                        offset: 0,
                        shader_location: 0,
                    },
                    wgpu::VertexAttribute {
                        format: wgpu::VertexFormat::Snorm16x2,
                        offset: 8,
                        shader_location: 1,
                    },
                    wgpu::VertexAttribute {
                        format: wgpu::VertexFormat::Unorm16x2,
                        offset: 12,
                        shader_location: 2,
                    },
                ];
                let pipeline = t
                    .device
                    .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                        label: Some("mesh"),
                        layout: Some(&shape),
                        vertex: wgpu::VertexState {
                            module: &module,
                            entry_point: Some("vs_mesh"),
                            compilation_options: Default::default(),
                            buffers: &[Some(wgpu::VertexBufferLayout {
                                array_stride: lean_volume::mesh::VERTEX_BYTES,
                                step_mode: wgpu::VertexStepMode::Vertex,
                                attributes: &attributes,
                            })],
                        },
                        primitive: wgpu::PrimitiveState {
                            topology: wgpu::PrimitiveTopology::TriangleList,
                            front_face: wgpu::FrontFace::Ccw,
                            cull_mode: None,
                            ..Default::default()
                        },
                        depth_stencil: Some(wgpu::DepthStencilState {
                            format: DEPTH_FORMAT,
                            depth_write_enabled: Some(true),
                            depth_compare: Some(wgpu::CompareFunction::Less),
                            stencil: Default::default(),
                            bias: Default::default(),
                        }),
                        multisample: Default::default(),
                        fragment: Some(wgpu::FragmentState {
                            module: &module,
                            entry_point: Some("fs_mesh"),
                            compilation_options: Default::default(),
                            targets: &[Some(TARGET_FORMAT.into())],
                        }),
                        multiview_mask: None,
                        cache: None,
                    });
                let params = t.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("mesh-params"),
                    size: MESH_PARAMS,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                (pipeline, params, layout)
            })
        };
        let (pipeline, surface, tissue, mesh) = std::thread::scope(|scope| {
            let surface = scope.spawn(|| want.surface.then(|| make("fs_surface")).transpose());
            let tissue = scope.spawn(|| want.tissue.then(|| make("fs_tissue")).transpose());
            let mesh = scope.spawn(make_mesh);
            let pipeline = want.volume.then(|| make("fs")).transpose();
            (
                pipeline,
                surface.join().unwrap_or(Err(E::NotReady)),
                tissue.join().unwrap_or(Err(E::NotReady)),
                mesh.join().unwrap_or(Err(E::NotReady)),
            )
        });
        let (pipeline, surface, tissue) = (pipeline?, surface?, tissue?);
        let (mesh, mesh_params, mesh_layout) = mesh?;
        let (heads, bits) = t.scoped(|| {
            let heads = t.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("dvr-cuts"),
                size: MAX_CUTS as u64 * HEAD,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            (heads, mask_buffer(&t.device, 4))
        })?;
        Ok(Self {
            cache,
            pipeline,
            surface,
            tissue,
            module,
            shape,
            skip: true,
            layout,
            params,
            table,
            lut: None,
            bind: None,
            heads,
            bits,
            mask: None,
            slots: [0; MAX_CUTS],
            mask_bytes: 0,
            target: None,
            busy: Arc::default(),
            frames: Arc::default(),
            depth_probe: false,
            bone_look: lean_volume::bone::Look::Full,
            mesh,
            mesh_params,
            mesh_layout,
            mesh_bind: None,
            depth: None,
        })
    }

    fn pipeline_of(&self, stage: Stage) -> &Option<wgpu::RenderPipeline> {
        match stage {
            Stage::Volume => &self.pipeline,
            Stage::Surface => &self.surface,
            Stage::Tissue => &self.tissue,
        }
    }

    /// 12A.7: whether the pipeline of `stage` is made.
    pub fn can_draw(&self, stage: Stage) -> bool {
        self.pipeline_of(stage).is_some()
    }

    /// 12A.7: the pipelines still missing.
    pub fn missing(&self) -> Stages {
        Stages {
            volume: self.pipeline.is_none(),
            surface: self.surface.is_none(),
            tissue: self.tissue.is_none(),
        }
    }

    /// 12A.7: makes this renderer's missing pipelines on another thread.
    pub fn maker(&self) -> PipelineMaker {
        PipelineMaker {
            cache: self.cache.clone(),
            module: self.module.clone(),
            shape: self.shape.clone(),
        }
    }

    pub fn install(&mut self, compiled: Compiled) {
        let slot = match compiled.stage {
            Stage::Volume => &mut self.pipeline,
            Stage::Surface => &mut self.surface,
            Stage::Tissue => &mut self.tissue,
        };
        *slot = Some(compiled.pipeline);
    }

    /// Reserves the mask memory before the first cut is accepted: a cut that is taken can be
    /// drawn, and a refusal leaves everything as it was.
    pub fn reserve_cuts(&mut self) -> Result<(), E> {
        if self.mask.is_some() {
            return Ok(());
        }
        let charge = self.cache.charge_slab(MASK_BYTES, 0)?;
        let t = self.cache.transport();
        self.bits = t.scoped(|| mask_buffer(&t.device, MASK_BYTES))?;
        self.mask = Some(charge);
        self.slots = [0; MAX_CUTS];
        self.bind = None;
        Ok(())
    }

    /// Mask words written since the view started.
    pub fn mask_bytes(&self) -> u64 {
        self.mask_bytes
    }

    /// Writes the headers of `cuts` in the voxel space of this volume, and the words of any
    /// cut its slot does not hold yet. 12A.8: public, so that a view waiting for its bone model
    /// keeps the device's cuts current as the ray picture did.
    pub fn write_cuts(&mut self, volume: &DvrVolume, cuts: &[Arc<Cut>]) -> Result<(), E> {
        if cuts.is_empty() {
            return Ok(());
        }
        if cuts.len() > MAX_CUTS {
            return Err(E::Mismatch);
        }
        self.reserve_cuts()?;
        let t = self.cache.transport();
        let grid = &volume.texels;
        let mut heads = Vec::with_capacity(cuts.len() * HEAD as usize);
        for (i, cut) in cuts.iter().enumerate() {
            for v in cut.in_grid(grid).iter().flatten() {
                heads.extend_from_slice(&(*v as f32).to_le_bytes());
            }
            for v in [
                cut.width,
                cut.height,
                i as u32 * CUT_WORDS as u32,
                u32::from(cut.keep),
            ] {
                heads.extend_from_slice(&v.to_le_bytes());
            }
            if self.slots[i] != cut.id {
                let data: Vec<u8> = cut.bits.iter().flat_map(|v| v.to_le_bytes()).collect();
                t.scoped(|| {
                    t.queue
                        .write_buffer(&self.bits, i as u64 * CUT_WORDS * 4, &data)
                })?;
                self.slots[i] = cut.id;
                self.mask_bytes += data.len() as u64;
            }
        }
        t.scoped(|| t.queue.write_buffer(&self.heads, 0, &heads))?;
        Ok(())
    }

    /// A submitted frame is not finished yet: the caller comes back later instead of queueing more.
    pub fn busy(&self) -> bool {
        let _ = self.cache.transport().device.poll(wgpu::PollType::Poll);
        self.busy.load(Ordering::Acquire)
    }

    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Acquire)
    }

    pub fn target(&self) -> Option<(&wgpu::Texture, (u32, u32))> {
        self.target.as_ref().map(|t| (&t.texture, t.size))
    }

    fn ensure_target(&mut self, size: (u32, u32)) -> Result<(), E> {
        if self.target.as_ref().is_some_and(|t| t.size == size) {
            return Ok(());
        }
        self.target = None;
        let charge = self
            .cache
            .charge_slab(u64::from(size.0) * u64::from(size.1) * 4, 0)?;
        let t = self.cache.transport();
        let texture = t.scoped(|| {
            t.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("dvr-target"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: TARGET_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        })?;
        self.target = Some(Target {
            texture,
            size,
            _charge: charge,
        });
        Ok(())
    }

    /// Submits one frame. `nearest` trades the trilinear filter for speed while the user drags.
    pub fn render(
        &mut self,
        volume: &DvrVolume,
        lut: &Lut,
        shot: &Shot,
        cuts: &[Arc<Cut>],
        nearest: bool,
    ) -> Result<(), E> {
        if shot.width == 0 || shot.height == 0 || !shot.step_mm.is_finite() || shot.step_mm <= 0.0 {
            return Err(E::Mismatch);
        }
        self.write_cuts(volume, cuts)?;
        self.ensure_target((shot.width, shot.height))?;
        let t = self.cache.transport();
        if self.lut.as_ref() != Some(lut) {
            let data: Vec<u8> = lut
                .rgba
                .iter()
                .flatten()
                .flat_map(|v| v.to_le_bytes())
                .collect();
            t.scoped(|| {
                t.queue.write_texture(
                    self.table.as_image_copy(),
                    &data,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(LUT_SIZE as u32 * 16),
                        rows_per_image: Some(1),
                    },
                    self.table.size(),
                )
            })?;
            self.lut = Some(lut.clone());
        }
        let params = params(
            volume,
            lut,
            shot,
            cuts.len(),
            nearest,
            self.depth_probe,
            self.skip,
        );
        t.scoped(|| t.queue.write_buffer(&self.params, 0, &params))?;
        // The volume's address identifies it for the life of the bind group, which holds it alive.
        let id = std::ptr::from_ref(volume) as usize;
        if self.bind.as_ref().is_none_or(|b| b.1 != id) {
            let bind = t.scoped(|| {
                t.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("dvr"),
                    layout: &self.layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.params.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &volume.texture.create_view(&Default::default()),
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: volume.maps.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(
                                &self.table.create_view(&Default::default()),
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 4,
                            resource: self.heads.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 5,
                            resource: self.bits.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 6,
                            resource: volume.extents.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 7,
                            resource: volume.blocks.as_entire_binding(),
                        },
                    ],
                })
            })?;
            self.bind = Some((bind, id));
        }
        let pipeline = self.pipeline_of(Stage::of(shot.surface.as_ref()));
        let (Some(target), Some((bind, _)), Some(pipeline)) = (&self.target, &self.bind, pipeline)
        else {
            return Err(E::NotReady);
        };
        let view = target.texture.create_view(&Default::default());
        t.scoped(|| {
            let mut encoder = t.device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("dvr"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, bind, &[]);
                pass.draw(0..3, 0..1);
            }
            t.queue.submit([encoder.finish()]);
        })?;
        self.busy.store(true, Ordering::Release);
        let (busy, frames) = (self.busy.clone(), self.frames.clone());
        t.queue.on_submitted_work_done(move || {
            busy.store(false, Ordering::Release);
            frames.fetch_add(1, Ordering::AcqRel);
        });
        Ok(())
    }

    /// 12A: submits one frame of the shaded surface from persistent geometry: the same target, the
    /// same camera and lighting as the ray search, no volume access. Only the uniform block is
    /// written; the model is never re-uploaded for a camera, pan, zoom or slab change.
    /// 12A.8: how much of the bone look the next frames show.
    pub fn set_bone_look(&mut self, look: lean_volume::bone::Look) {
        self.bone_look = look;
    }

    pub fn render_mesh(
        &mut self,
        volume: &DvrVolume,
        mesh: &DvrMesh,
        shot: &Shot,
    ) -> Result<(), E> {
        let iso = shot.surface.ok_or(E::Mismatch)?;
        if shot.width == 0 || shot.height == 0 {
            return Err(E::Mismatch);
        }
        self.ensure_target((shot.width, shot.height))?;
        let size = (shot.width, shot.height);
        if self.depth.as_ref().is_none_or(|d| d.1 != size) {
            self.depth = None;
            let charge = self
                .cache
                .charge_slab(u64::from(size.0) * u64::from(size.1) * 4, 0)?;
            let t = self.cache.transport();
            let texture = t.scoped(|| {
                t.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("mesh-depth"),
                    size: wgpu::Extent3d {
                        width: size.0,
                        height: size.1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: DEPTH_FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
            })?;
            self.depth = Some((texture, size, charge));
        }
        let grid = &volume.grid;
        let camera = &shot.camera;
        let mm = camera.mm_per_pixel(grid, shot.width, shot.height);
        let radius = grid.radius();
        let half = radius * 1.01 + 1.0;
        let forward = camera.forward();
        let slab = shot.clip.slab;
        let flag = |b: bool| f64::from(u8::from(b));
        let texels = &volume.texels;
        let centre = grid.center();
        let origin = [
            texels.origin.x - centre.x,
            texels.origin.y - centre.y,
            texels.origin.z - centre.z,
        ];
        let inv = texels.inverse_rows();
        let top = texels.size.map(|n| f64::from(n - 1));
        let dir = texels.voxel_of_vector(forward);
        // Half a sample cell along the ray, at least: the model lies within one cell of the
        // reference's surface.
        let window = 0.75 * texels.step_along(forward).max(texels.min_pitch());
        let (side, threshold) = match iso.side {
            _ if mesh.bone => (0.0, mesh.floor),
            Side::Above(t) => (0.0, t),
            Side::Below(t) => (1.0, t),
            Side::Band(..) => return Err(E::Mismatch),
        };
        let values = shot.clip.values.unwrap_or((-3.0e38, 3.0e38));
        let (lo, ext) = mesh.bounds;
        let rows: [[f64; 4]; 15] = [
            [
                camera.right.x,
                camera.right.y,
                camera.right.z,
                2.0 / (mm * f64::from(shot.width)),
            ],
            [
                camera.up.x,
                camera.up.y,
                camera.up.z,
                2.0 / (mm * f64::from(shot.height)),
            ],
            [forward.x, forward.y, forward.z, 1.0 / (2.0 * half)],
            [camera.pan.0, camera.pan.1, half, 2.0 * radius],
            [iso.rgb[0], iso.rgb[1], iso.rgb[2], flag(self.depth_probe)],
            [
                slab.map_or(0.0, |s| s.0),
                slab.map_or(0.0, |s| s.1),
                flag(slab.is_some()),
                if mesh.bone {
                    f64::from(self.bone_look.bits())
                } else {
                    0.0
                },
            ],
            [origin[0], origin[1], origin[2], 0.0],
            [inv[0].x, inv[0].y, inv[0].z, 0.0],
            [inv[1].x, inv[1].y, inv[1].z, 0.0],
            [inv[2].x, inv[2].y, inv[2].z, 0.0],
            [top[0], top[1], top[2], window],
            [dir[0], dir[1], dir[2], 0.0],
            [side, threshold, values.0.max(-3.0e38), values.1.min(3.0e38)],
            [f64::from(lo[0]), f64::from(lo[1]), f64::from(lo[2]), 0.0],
            [f64::from(ext[0]), f64::from(ext[1]), f64::from(ext[2]), 0.0],
        ];
        let params: Vec<u8> = rows
            .iter()
            .flatten()
            .flat_map(|&v| (v as f32).to_le_bytes())
            .collect();
        let t = self.cache.transport();
        t.scoped(|| t.queue.write_buffer(&self.mesh_params, 0, &params))?;
        let id = std::ptr::from_ref(volume) as usize;
        if self.mesh_bind.as_ref().is_none_or(|b| b.1 != id) {
            let bind = t.scoped(|| {
                t.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("mesh"),
                    layout: &self.mesh_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.mesh_params.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                &volume.texture.create_view(&Default::default()),
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: volume.maps.as_entire_binding(),
                        },
                    ],
                })
            })?;
            self.mesh_bind = Some((bind, id));
        }
        let (Some(target), Some((depth, _, _)), Some((bind, _))) =
            (&self.target, &self.depth, &self.mesh_bind)
        else {
            return Err(E::NotReady);
        };
        let view = target.texture.create_view(&Default::default());
        let depth = depth.create_view(&Default::default());
        t.scoped(|| {
            let mut encoder = t.device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("mesh"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &depth,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    ..Default::default()
                });
                if mesh.count > 0 {
                    pass.set_pipeline(&self.mesh);
                    pass.set_bind_group(0, bind, &[]);
                    pass.set_vertex_buffer(0, mesh.vertex.slice(..));
                    pass.set_index_buffer(mesh.index.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..mesh.count, 0, 0..1);
                }
            }
            t.queue.submit([encoder.finish()]);
        })?;
        self.busy.store(true, Ordering::Release);
        let (busy, frames) = (self.busy.clone(), self.frames.clone());
        t.queue.on_submitted_work_done(move || {
            busy.store(false, Ordering::Release);
            frames.fetch_add(1, Ordering::AcqRel);
        });
        Ok(())
    }

    /// Releases the bind group so a dropped volume is freed with its owner.
    pub fn unbind(&mut self) {
        self.bind = None;
        self.mesh_bind = None;
    }

    /// Tests and benchmarks: waits (bounded) until the submitted frame is done.
    pub fn finish(&self) -> Result<(), E> {
        let t = self.cache.transport();
        if t.settle(UPLOAD_WAIT, &t.submitted()) {
            Ok(())
        } else {
            Err(E::Timeout)
        }
    }

    /// Tests and screenshots: the RGBA bytes of the last frame.
    pub fn readback(&self) -> Result<(u32, u32, Vec<u8>), E> {
        let t = self.cache.transport();
        let target = self.target.as_ref().ok_or(E::NotReady)?;
        let (w, h) = target.size;
        let row = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = t.scoped(|| {
            let buffer = t.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("dvr-read"),
                size: u64::from(row) * u64::from(h),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = t.device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_buffer(
                target.texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(row),
                        rows_per_image: None,
                    },
                },
                target.texture.size(),
            );
            t.queue.submit([encoder.finish()]);
            buffer
        })?;
        let (tx, rx) = std::sync::mpsc::channel();
        buffer.map_async(wgpu::MapMode::Read, .., move |r| {
            let _ = tx.send(r.is_ok());
        });
        self.finish()?;
        if rx.recv_timeout(UPLOAD_WAIT) != Ok(true) {
            return Err(E::Timeout);
        }
        let view = buffer.get_mapped_range(..).map_err(|_| E::NotReady)?;
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for line in view.chunks_exact(row as usize) {
            out.extend_from_slice(&line[..w as usize * 4]);
        }
        Ok((w, h, out))
    }
}

fn mask_buffer(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("dvr-mask"),
        size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// The uniform block: the camera is carried into the voxel space of the texture here, so the
/// shader only adds.
fn params(
    volume: &DvrVolume,
    lut: &Lut,
    shot: &Shot,
    cuts: usize,
    nearest: bool,
    probe: bool,
    skip: bool,
) -> Vec<u8> {
    // The slab is perpendicular to the rays, so its ends are the same t for every pixel.
    let start = shot
        .camera
        .ray_origin(&volume.grid, shot.width, shot.height, 0.0, 0.0);
    let centre = volume.grid.center();
    let ahead = shot.camera.forward();
    let depth = (start.x - centre.x) * ahead.x
        + (start.y - centre.y) * ahead.y
        + (start.z - centre.z) * ahead.z;
    let slab = shot
        .clip
        .slab
        .map_or((0.0, 0.0), |(a, b)| (a - depth, b - depth));
    let values = shot.clip.values.unwrap_or((-3.0e38, 3.0e38));
    let ray = |x: f64, y: f64| {
        let p = shot
            .camera
            .ray_origin(&volume.grid, shot.width, shot.height, x, y);
        volume.texels.voxel_of(p)
    };
    let (o, right, down) = (ray(0.0, 0.0), ray(1.0, 0.0), ray(0.0, 1.0));
    let forward = shot.camera.forward();
    let d = volume.texels.voxel_of_vector(forward);
    let inverse = volume.texels.inverse_rows();
    // 12A.7: the surface key light (lean_volume::dvr::surface_light), patient space.
    let light = lean_volume::dvr::surface_light(&shot.camera);
    let flag = |b: bool| f64::from(u8::from(b));
    let size = volume.texels.size.map(f64::from);
    let surface = shot.surface.map_or(([0.0; 4], [0.0; 4]), |s| {
        let (a, b, side) = match s.side {
            Side::Above(t) => (t, t, 0.0),
            Side::Below(t) => (t, t, 1.0),
            Side::Band(lo, hi) => (lo, hi, 2.0),
        };
        (
            [if probe { 2.0 } else { 1.0 }, a, b, side],
            [s.rgb[0], s.rgb[1], s.rgb[2], flag(s.interior)],
        )
    });
    // 12E: the layered look sees every value of its table (y, for the empty blocks); z: the shift.
    let surface = match shot.surface.and_then(|s| s.layered) {
        Some(shift) => ([1.0, lut.lo, shift, 0.0], [0.0; 4]),
        None => surface,
    };
    let top = volume.texels.size.map(|n| f64::from(n - 1));
    let rows: [[f64; 4]; 15] = [
        [o[0], o[1], o[2], 0.0],
        [right[0] - o[0], right[1] - o[1], right[2] - o[2], 0.0],
        [down[0] - o[0], down[1] - o[1], down[2] - o[2], 0.0],
        [d[0], d[1], d[2], 0.0],
        [forward.x, forward.y, forward.z, 0.0],
        [inverse[0].x, inverse[0].y, inverse[0].z, light.x],
        [inverse[1].x, inverse[1].y, inverse[1].z, light.y],
        [inverse[2].x, inverse[2].y, inverse[2].z, light.z],
        [top[0], top[1], top[2], shot.step_mm],
        [
            lut.lo,
            1.0 / (lut.hi - lut.lo),
            flag(shot.shading),
            flag(nearest),
        ],
        [slab.0, slab.1, values.0.max(-3.0e38), values.1.min(3.0e38)],
        [
            flag(shot.smooth),
            cuts as f64,
            flag(shot.clip.slab.is_some()),
            flag(skip),
        ],
        surface.0,
        surface.1,
        [
            shot.surface.map_or(0.0, |s| s.min_mm),
            size[0],
            size[1],
            size[2],
        ],
    ];
    rows.iter()
        .flatten()
        .flat_map(|&v| (v as f32).to_le_bytes())
        .collect()
}
