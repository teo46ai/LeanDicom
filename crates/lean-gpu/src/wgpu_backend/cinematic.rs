//! 12F Cinematic Render on the shared device: a progressive volume path tracer over the resident
//! texture of the 3D views ([`DvrVolume`]). No second copy of the volume is made.
//!
//! [`CineRenderer::add`] submits one bounded batch of samples together with the filter and the tone
//! curve; the caller asks [`CineRenderer::busy`] and never queues a second batch behind it. The
//! image stays on the GPU. Creation compiles shaders and belongs on a worker thread.

use super::WgpuTransport;
use super::dvr::{CUT_WORDS, DvrVolume, MASK_BYTES, UPLOAD_WAIT};
use crate::{GpuCache, GpuError as E, cache::Charge};
use lean_volume::cinematic::{Material, Scene, TABLE_SIZE, Table, Tone, Vec3};
use lean_volume::dvr::{Cut, MAX_CUTS};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

const TRACE: &str = include_str!("cinematic.wgsl");
const FILM: &str = include_str!("cinematic_film.wgsl");
const CELLS: &str = include_str!("cinematic_cells.wgsl");
const SCENE: u64 = 24 * 16;
const FILM_PARAMS: u64 = 3 * 16;
const CELLS_PARAMS: u64 = 3 * 16;
/// Texels along the edge of an empty-space cell.
const EDGE: u32 = 4;
/// One cut: three axes and its place in the mask buffer.
const HEAD: u64 = 64;
/// Bytes of one cell: its value range and its bound (twice, for the distance passes).
const CELL_BYTES: u64 = 16;
/// À-trous passes while there are few samples.
const PASSES: usize = 4;
/// Longest side of one frame: its light buffer fits the smallest storage binding of the device.
pub const MAX_SIDE: u32 = 2048;
/// GPU bytes of one pixel: light and guides (32), two filter images and the marks (24), picture (4).
pub const PIXEL_BYTES: u64 = 60;
/// One scattered contribution is limited to this (relative to a white wall under the key lamp):
/// a small, documented loss of energy instead of single bright pixels that never settle.
const FIREFLY: f64 = 6.0;
/// How far behind a border its color is read: about the width of a CT edge.
const COLOUR_DEPTH_MM: f64 = 1.2;
/// 12F.1: reads on the way to that depth.
const COLOUR_STEPS: f64 = 4.0;

/// The part of a larger image a frame shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tile {
    pub whole: (u32, u32),
    pub at: (u32, u32),
    pub size: (u32, u32),
}

impl Tile {
    pub fn all(size: (u32, u32)) -> Self {
        Self {
            whole: size,
            at: (0, 0),
            size,
        }
    }
}

/// What decides one accumulated picture; a different one starts again.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Key {
    scene: Scene,
    tile: Tile,
    cuts: u64,
    volume: u64,
    skip: bool,
}

/// The pipelines; shared by the window and its PNG export.
pub struct Pipelines {
    trace: wgpu::ComputePipeline,
    spread: wgpu::ComputePipeline,
    smooth: wgpu::ComputePipeline,
    develop: wgpu::ComputePipeline,
    measure: wgpu::ComputePipeline,
    limit: wgpu::ComputePipeline,
    distances: wgpu::ComputePipeline,
}

impl Pipelines {
    /// Compiles everything (seconds on DX12). Call it off the UI thread.
    pub fn new(cache: &GpuCache<WgpuTransport>) -> Result<Self, E> {
        let t = cache.transport();
        let make = |source: &'static str, entry: &'static str| {
            t.scoped(|| {
                let module = t.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("cinematic"),
                    source: wgpu::ShaderSource::Wgsl(source.into()),
                });
                t.device
                    .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some(entry),
                        layout: None,
                        module: &module,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        cache: None,
                    })
            })
        };
        let (trace, spread, smooth, measure, limit, distances, develop) =
            std::thread::scope(|scope| {
                let trace = scope.spawn(|| make(TRACE, "trace"));
                let spread = scope.spawn(|| make(FILM, "spread"));
                let smooth = scope.spawn(|| make(FILM, "smooth_out"));
                let measure = scope.spawn(|| make(CELLS, "measure"));
                let limit = scope.spawn(|| make(CELLS, "limit"));
                let distances = scope.spawn(|| make(CELLS, "distances"));
                let develop = make(FILM, "develop");
                let get =
                    |h: std::thread::ScopedJoinHandle<'_, _>| h.join().unwrap_or(Err(E::NotReady));
                (
                    get(trace),
                    get(spread),
                    get(smooth),
                    get(measure),
                    get(limit),
                    get(distances),
                    develop,
                )
            });
        Ok(Self {
            trace: trace?,
            spread: spread?,
            smooth: smooth?,
            develop: develop?,
            measure: measure?,
            limit: limit?,
            distances: distances?,
        })
    }
}

/// The empty-space cells of one volume.
struct Cells {
    count: [u32; 3],
    /// Identity of the volume they were measured on.
    volume: u64,
    bounds: wgpu::Texture,
    /// The bound, then its distances along x, y and z.
    limit: wgpu::BindGroup,
    distances: [wgpu::BindGroup; 3],
    _charge: Charge,
}

/// Everything whose size follows the frame.
struct Frame {
    size: (u32, u32),
    light: wgpu::Buffer,
    guide: wgpu::Buffer,
    picture: wgpu::Texture,
    /// The filter's bind groups: spread, then one per pass, then develop after `n` passes.
    spread: wgpu::BindGroup,
    passes: Vec<wgpu::BindGroup>,
    develop: Vec<wgpu::BindGroup>,
    _charge: Charge,
}

pub struct CineRenderer {
    cache: Arc<GpuCache<WgpuTransport>>,
    pipes: Arc<Pipelines>,
    scene: wgpu::Buffer,
    /// One uniform per filter pass: 0 is for spread and develop.
    films: Vec<wgpu::Buffer>,
    table: wgpu::Texture,
    /// Table maxima for the bound, one row per span.
    peaks: wgpu::Texture,
    cell_params: wgpu::Buffer,
    cells: Option<Cells>,
    heads: wgpu::Buffer,
    bits: wgpu::Buffer,
    mask: Option<Charge>,
    slots: [u64; MAX_CUTS],
    /// The table on the device, the volume its bound belongs to, and its highest extinction.
    dressed: Option<(Material, u64)>,
    values: Option<Table>,
    frame: Option<Frame>,
    bind: Option<(wgpu::BindGroup, u64)>,
    key: Option<Key>,
    samples: u32,
    /// Off: every cell is walked with the highest extinction of the table (reference).
    pub skip: bool,
    /// Another random sequence.
    pub seed: u32,
    busy: Arc<AtomicBool>,
    /// Microseconds from the last submission to its completion.
    took: Arc<AtomicU64>,
    done: Arc<AtomicU64>,
    /// Times the light or the bound was prepared again (diagnostics).
    pub restarts: u64,
    pub dressings: u64,
}

impl CineRenderer {
    pub fn new(cache: Arc<GpuCache<WgpuTransport>>, pipes: Arc<Pipelines>) -> Result<Self, E> {
        let t = cache.transport();
        let uniform = |label, size| {
            t.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let (scene, films, table, peaks, cell_params, heads, bits) = t.scoped(|| {
            let wide = |label, height, format| {
                t.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: TABLE_SIZE as u32,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                })
            };
            (
                uniform("cinematic-scene", SCENE),
                (0..=PASSES)
                    .map(|_| uniform("cinematic-film", FILM_PARAMS))
                    .collect(),
                wide("cinematic-table", 2, wgpu::TextureFormat::Rgba32Float),
                wide(
                    "cinematic-peaks",
                    TABLE_SIZE.ilog2() + 1,
                    wgpu::TextureFormat::R32Float,
                ),
                uniform("cinematic-cells", CELLS_PARAMS),
                uniform("cinematic-cuts", MAX_CUTS as u64 * HEAD),
                storage(t, "cinematic-mask", 4, wgpu::BufferUsages::COPY_DST),
            )
        })?;
        Ok(Self {
            cache,
            pipes,
            scene,
            films,
            table,
            peaks,
            cell_params,
            cells: None,
            heads,
            bits,
            mask: None,
            slots: [0; MAX_CUTS],
            dressed: None,
            values: None,
            frame: None,
            bind: None,
            key: None,
            samples: 0,
            skip: true,
            seed: 0,
            busy: Arc::default(),
            took: Arc::default(),
            done: Arc::default(),
            restarts: 0,
            dressings: 0,
        })
    }

    pub fn pipelines(&self) -> Arc<Pipelines> {
        self.pipes.clone()
    }

    /// The submitted batch is not finished yet.
    pub fn busy(&self) -> bool {
        let _ = self.cache.transport().device.poll(wgpu::PollType::Poll);
        self.busy.load(Ordering::Acquire)
    }

    /// Samples per pixel of the picture on the target.
    pub fn samples(&self) -> u32 {
        self.samples
    }

    /// Batches finished, and how long the last one took from submission to completion.
    pub fn finished(&self) -> (u64, std::time::Duration) {
        (
            self.done.load(Ordering::Acquire),
            std::time::Duration::from_micros(self.took.load(Ordering::Acquire)),
        )
    }

    pub fn target(&self) -> Option<(&wgpu::Texture, (u32, u32))> {
        self.frame.as_ref().map(|f| (&f.picture, f.size))
    }

    /// GPU bytes held by this renderer, the shared volume left out.
    pub fn bytes(&self) -> u64 {
        let frame = self.frame.as_ref().map_or(0, |f| {
            u64::from(f.size.0) * u64::from(f.size.1) * PIXEL_BYTES
        });
        let cells = self.cells.as_ref().map_or(0, |c| {
            c.count.iter().map(|&n| u64::from(n)).product::<u64>() * CELL_BYTES
        });
        frame + cells + if self.mask.is_some() { MASK_BYTES } else { 0 }
    }

    /// Reserves the mask memory before the first cut is accepted.
    pub fn reserve_cuts(&mut self) -> Result<(), E> {
        if self.mask.is_some() {
            return Ok(());
        }
        let charge = self.cache.charge_slab(MASK_BYTES, 0)?;
        let t = self.cache.transport();
        self.bits = t.scoped(|| {
            storage(
                t,
                "cinematic-mask",
                MASK_BYTES,
                wgpu::BufferUsages::COPY_DST,
            )
        })?;
        self.mask = Some(charge);
        self.slots = [0; MAX_CUTS];
        self.bind = None;
        Ok(())
    }

    fn write_cuts(&mut self, volume: &DvrVolume, cuts: &[Arc<Cut>]) -> Result<(), E> {
        if cuts.is_empty() {
            return Ok(());
        }
        if cuts.len() > MAX_CUTS {
            return Err(E::Mismatch);
        }
        self.reserve_cuts()?;
        let t = self.cache.transport();
        let mut heads = Vec::with_capacity(cuts.len() * HEAD as usize);
        for (i, cut) in cuts.iter().enumerate() {
            let axes = cut.in_grid(&volume.texels);
            let eye = cut.eye_in_grid(&volume.texels);
            for v in axes.iter().chain([&eye]).flatten() {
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
            }
        }
        t.scoped(|| t.queue.write_buffer(&self.heads, 0, &heads))
    }

    /// Measures the cells of `volume` once: one submission, read only from the resident texture.
    fn measure(&mut self, volume: &DvrVolume) -> Result<(), E> {
        let id = volume.id;
        if self.cells.as_ref().is_some_and(|c| c.volume == id) {
            return Ok(());
        }
        self.cells = None;
        self.bind = None;
        self.dressed = None;
        let count = cells_of(volume.texels.size);
        let charge = self.cache.charge_slab(
            count.iter().map(|&n| u64::from(n)).product::<u64>() * CELL_BYTES,
            0,
        )?;
        let t = self.cache.transport();
        t.queue
            .write_buffer(&self.cell_params, 0, &cell_words(volume, None));
        let (bounds, limit, distances) = t.scoped(|| {
            let grid = |label, format| {
                t.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: count[0],
                        height: count[1],
                        depth_or_array_layers: count[2],
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D3,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::STORAGE_BINDING,
                    view_formats: &[],
                })
            };
            let ranges = grid("cinematic-ranges", wgpu::TextureFormat::Rg32Float);
            let bounds = grid("cinematic-bounds", wgpu::TextureFormat::R32Float);
            let other = grid("cinematic-bounds-b", wgpu::TextureFormat::R32Float);
            let view = |x: &wgpu::Texture| x.create_view(&Default::default());
            let (data, ranged, bounded, others, peaks) = (
                view(&volume.texture),
                view(&ranges),
                view(&bounds),
                view(&other),
                view(&self.peaks),
            );
            use wgpu::BindingResource::TextureView as V;
            let measure = group(
                t,
                &self.pipes.measure,
                &[
                    (0, self.cell_params.as_entire_binding()),
                    (1, V(&data)),
                    (2, volume.maps.as_entire_binding()),
                    (3, V(&ranged)),
                ],
            );
            let limit = group(
                t,
                &self.pipes.limit,
                &[
                    (0, self.cell_params.as_entire_binding()),
                    (4, V(&ranged)),
                    (5, V(&peaks)),
                    (6, V(&others)),
                ],
            );
            let distances = std::array::from_fn(|a| {
                let axis = t.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("cinematic-axis"),
                    size: 16,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let way: Vec<u8> = (0..4)
                    .flat_map(|i| i32::from(i == a).to_le_bytes())
                    .collect();
                t.queue.write_buffer(&axis, 0, &way);
                let (from, to) = if a % 2 == 0 {
                    (&others, &bounded)
                } else {
                    (&bounded, &others)
                };
                group(
                    t,
                    &self.pipes.distances,
                    &[
                        (0, self.cell_params.as_entire_binding()),
                        (4, V(from)),
                        (6, V(to)),
                        (7, axis.as_entire_binding()),
                    ],
                )
            });
            run_cells(t, &self.pipes.measure, &measure, count);
            (bounds, limit, distances)
        })?;
        self.cells = Some(Cells {
            count,
            volume: id,
            bounds,
            limit,
            distances,
            _charge: charge,
        });
        Ok(())
    }

    /// The material table and the bound of every cell, when the material or the volume changed.
    fn dress(&mut self, volume: &DvrVolume, material: &Material) -> Result<(), E> {
        self.measure(volume)?;
        let id = volume.id;
        if self.dressed == Some((*material, id)) {
            return Ok(());
        }
        self.dressed = None;
        let table = material.table(volume.range);
        let bytes = |v: &mut dyn Iterator<Item = f32>| -> Vec<u8> {
            v.flat_map(|v| v.to_le_bytes()).collect()
        };
        let optics = bytes(&mut table.optics.iter().chain(&table.finish).flatten().copied());
        let peaks = bytes(&mut table.peaks().into_iter().flatten());
        let t = self.cache.transport();
        let cells = self.cells.as_ref().ok_or(E::NotReady)?;
        t.scoped(|| {
            for (texture, data, texel) in [(&self.table, &optics, 16), (&self.peaks, &peaks, 4)] {
                t.queue.write_texture(
                    texture.as_image_copy(),
                    data,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(TABLE_SIZE as u32 * texel),
                        rows_per_image: Some(texture.height()),
                    },
                    texture.size(),
                );
            }
            t.queue
                .write_buffer(&self.cell_params, 0, &cell_words(volume, Some(&table)));
            run_cells(t, &self.pipes.limit, &cells.limit, cells.count);
            for bind in &cells.distances {
                run_cells(t, &self.pipes.distances, bind, cells.count);
            }
        })?;
        self.values = Some(table);
        self.dressed = Some((*material, id));
        self.dressings += 1;
        Ok(())
    }

    fn ensure_frame(&mut self, size: (u32, u32)) -> Result<(), E> {
        if self.frame.as_ref().is_some_and(|f| f.size == size) {
            return Ok(());
        }
        if size.0 == 0 || size.1 == 0 || size.0.max(size.1) > MAX_SIDE {
            return Err(E::Mismatch);
        }
        // The old frame leaves first: two never stand at once.
        self.frame = None;
        self.bind = None;
        self.samples = 0;
        self.key = None;
        let pixels = u64::from(size.0) * u64::from(size.1);
        let charge = self.cache.charge_slab(pixels * PIXEL_BYTES, 0)?;
        let t = self.cache.transport();
        let image = |label, format, usage| {
            t.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::STORAGE_BINDING
                    | usage,
                view_formats: &[],
            })
        };
        let frame = t.scoped(|| {
            let half = wgpu::TextureFormat::Rgba16Float;
            let none = wgpu::TextureUsages::empty();
            let light = storage(
                t,
                "cinematic-light",
                pixels * 16,
                wgpu::BufferUsages::COPY_SRC,
            );
            let guide = storage(
                t,
                "cinematic-guide",
                pixels * 16,
                wgpu::BufferUsages::COPY_SRC,
            );
            let marks = image("cinematic-marks", half, none);
            let swap = [
                image("cinematic-a", half, none),
                image("cinematic-b", half, none),
            ];
            let picture = image(
                "cinematic-picture",
                super::dvr::TARGET_FORMAT,
                wgpu::TextureUsages::COPY_SRC,
            );
            let view = |x: &wgpu::Texture| x.create_view(&Default::default());
            let (m, a, p) = (
                view(&marks),
                [view(&swap[0]), view(&swap[1])],
                view(&picture),
            );
            use wgpu::BindingResource::TextureView as V;
            let spread = group(
                t,
                &self.pipes.spread,
                &[
                    (0, self.films[0].as_entire_binding()),
                    (1, light.as_entire_binding()),
                    (2, guide.as_entire_binding()),
                    (5, V(&a[0])),
                    (6, V(&m)),
                ],
            );
            let passes = (0..PASSES)
                .map(|i| {
                    group(
                        t,
                        &self.pipes.smooth,
                        &[
                            (0, self.films[i + 1].as_entire_binding()),
                            (3, V(&a[i % 2])),
                            (4, V(&m)),
                            (5, V(&a[(i + 1) % 2])),
                        ],
                    )
                })
                .collect();
            let develop = (0..2)
                .map(|i| {
                    group(
                        t,
                        &self.pipes.develop,
                        &[
                            (0, self.films[0].as_entire_binding()),
                            (3, V(&a[i])),
                            (7, V(&p)),
                        ],
                    )
                })
                .collect();
            Frame {
                size,
                light,
                guide,
                picture,
                spread,
                passes,
                develop,
                _charge: charge,
            }
        })?;
        self.frame = Some(frame);
        Ok(())
    }

    /// Adds `spp` samples per pixel to the picture of `scene` and develops it. Another scene, tile,
    /// cut list (`revision`) or volume starts from nothing. One bounded submission.
    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &mut self,
        volume: &DvrVolume,
        scene: &Scene,
        cuts: &[Arc<Cut>],
        revision: u64,
        tile: Tile,
        tone: &Tone,
        spp: u32,
    ) -> Result<(), E> {
        let id = volume.id;
        self.ensure_frame(tile.size)?;
        self.dress(volume, &scene.material)?;
        self.write_cuts(volume, cuts)?;
        let key = Key {
            scene: *scene,
            tile,
            cuts: revision,
            volume: id,
            skip: self.skip,
        };
        if self.key != Some(key) {
            self.samples = 0;
            self.restarts += 1;
        }
        self.key = None;
        let table = self.values.as_ref().ok_or(E::NotReady)?;
        let words = scene_words(
            volume,
            scene,
            table,
            cuts.len() as u32,
            tile,
            [self.samples, spp, scene.bounces, self.seed],
            self.skip,
        );
        let t = self.cache.transport();
        t.scoped(|| t.queue.write_buffer(&self.scene, 0, &words))?;
        if self.bind.as_ref().is_none_or(|b| b.1 != id) {
            let (Some(frame), Some(cells)) = (&self.frame, &self.cells) else {
                return Err(E::NotReady);
            };
            let view = |x: &wgpu::Texture| x.create_view(&Default::default());
            use wgpu::BindingResource::TextureView as V;
            let bind = t.scoped(|| {
                let (data, table) = (view(&volume.texture), view(&self.table));
                let bounds = view(&cells.bounds);
                let entries: Vec<_> = [
                    self.scene.as_entire_binding(),
                    V(&data),
                    volume.maps.as_entire_binding(),
                    V(&table),
                    V(&bounds),
                    self.heads.as_entire_binding(),
                    self.bits.as_entire_binding(),
                    frame.light.as_entire_binding(),
                    frame.guide.as_entire_binding(),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, resource)| wgpu::BindGroupEntry {
                    binding: i as u32,
                    resource,
                })
                .collect();
                t.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("cinematic"),
                    layout: &self.pipes.trace.get_bind_group_layout(0),
                    entries: &entries,
                })
            })?;
            self.bind = Some((bind, id));
        }
        let mm = scene
            .camera
            .mm_per_pixel(&volume.grid, tile.whole.0, tile.whole.1);
        self.submit(self.samples + spp, tone, mm, true)?;
        self.samples += spp;
        self.key = Some(key);
        Ok(())
    }

    /// Converts the accumulated light again (exposure, contrast, color, filter): no new samples.
    pub fn develop(&mut self, volume: &DvrVolume, tone: &Tone) -> Result<(), E> {
        let key = self.key.ok_or(E::NotReady)?;
        let mm = key
            .scene
            .camera
            .mm_per_pixel(&volume.grid, key.tile.whole.0, key.tile.whole.1);
        self.submit(self.samples, tone, mm, false)
    }

    fn submit(&self, samples: u32, tone: &Tone, mm: f64, trace: bool) -> Result<(), E> {
        let frame = self.frame.as_ref().ok_or(E::NotReady)?;
        let level = filter_level(samples, tone.denoise);
        let passes = level.ceil() as usize;
        let t = self.cache.transport();
        for (i, film) in self.films.iter().enumerate().take(passes + 1) {
            let mut words: Vec<u8> = [
                frame.size.0,
                frame.size.1,
                samples,
                if i == 0 { 0 } else { 1 << (i - 1) },
            ]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
            // The color tolerance in standard errors.
            for v in [
                tone.exposure.exp2() * 1.15,
                tone.contrast,
                tone.saturation,
                3.0 * (level + 1.0 - i as f64).clamp(0.0, 1.0),
                mm,
                0.0,
                0.0,
                0.0,
            ] {
                words.extend_from_slice(&(v as f32).to_le_bytes());
            }
            t.scoped(|| t.queue.write_buffer(film, 0, &words))?;
        }
        let groups = (frame.size.0.div_ceil(8), frame.size.1.div_ceil(8));
        t.scoped(|| {
            let mut encoder = t.device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                if let (true, Some((bind, _))) = (trace, &self.bind) {
                    pass.set_pipeline(&self.pipes.trace);
                    pass.set_bind_group(0, bind, &[]);
                    pass.dispatch_workgroups(groups.0, groups.1, 1);
                }
                pass.set_pipeline(&self.pipes.spread);
                pass.set_bind_group(0, &frame.spread, &[]);
                pass.dispatch_workgroups(groups.0, groups.1, 1);
                pass.set_pipeline(&self.pipes.smooth);
                for bind in &frame.passes[..passes] {
                    pass.set_bind_group(0, bind, &[]);
                    pass.dispatch_workgroups(groups.0, groups.1, 1);
                }
                pass.set_pipeline(&self.pipes.develop);
                pass.set_bind_group(0, &frame.develop[passes % 2], &[]);
                pass.dispatch_workgroups(groups.0, groups.1, 1);
            }
            t.queue.submit([encoder.finish()]);
        })?;
        self.busy.store(true, Ordering::Release);
        let (busy, took, done) = (self.busy.clone(), self.took.clone(), self.done.clone());
        let began = Instant::now();
        t.queue.on_submitted_work_done(move || {
            took.store(began.elapsed().as_micros() as u64, Ordering::Release);
            done.fetch_add(1, Ordering::AcqRel);
            busy.store(false, Ordering::Release);
        });
        Ok(())
    }

    /// Releases the bind group so a dropped volume is freed with its owner.
    pub fn unbind(&mut self) {
        self.bind = None;
        self.dressed = None;
        self.key = None;
        self.samples = 0;
    }

    /// Tests and benchmarks: waits (bounded) until the submitted batch is done.
    pub fn finish(&self) -> Result<(), E> {
        let t = self.cache.transport();
        if t.settle(UPLOAD_WAIT, &t.submitted()) {
            Ok(())
        } else {
            Err(E::Timeout)
        }
    }

    /// Tests: the RGBA bytes of the picture.
    pub fn readback(&self) -> Result<(u32, u32, Vec<u8>), E> {
        let frame = self.frame.as_ref().ok_or(E::NotReady)?;
        let bytes = read_picture(self, &frame.picture)?;
        Ok((frame.size.0, frame.size.1, bytes))
    }

    /// Tests: the accumulated light before the filter and the tone curve, with coverage.
    pub fn light(&self) -> Result<Vec<[f32; 4]>, E> {
        let frame = self.frame.as_ref().ok_or(E::NotReady)?;
        let size = frame.light.size();
        let bytes = self.fetch(size, |encoder, buffer| {
            encoder.copy_buffer_to_buffer(&frame.light, 0, buffer, 0, size);
        })?;
        Ok(bytes
            .as_chunks::<16>()
            .0
            .iter()
            .map(|p| {
                std::array::from_fn(|c| {
                    f32::from_le_bytes([p[c * 4], p[c * 4 + 1], p[c * 4 + 2], p[c * 4 + 3]])
                })
            })
            .collect())
    }

    /// Mean normal of the first events of every pixel, in the patient. For tests.
    pub fn normals(&self) -> Result<Vec<[f32; 3]>, E> {
        let frame = self.frame.as_ref().ok_or(E::NotReady)?;
        let size = frame.guide.size();
        let bytes = self.fetch(size, |encoder, buffer| {
            encoder.copy_buffer_to_buffer(&frame.guide, 0, buffer, 0, size);
        })?;
        let half = |b: &[u8]| {
            let bits = u16::from_le_bytes([b[0], b[1]]);
            let sign = if bits >> 15 == 1 { -1.0 } else { 1.0 };
            let (e, m) = (i32::from(bits >> 10 & 31), f32::from(bits & 1023));
            sign * if e == 0 {
                m * 2f32.powi(-24)
            } else {
                (1024.0 + m) * 2f32.powi(e - 25)
            }
        };
        Ok(bytes
            .as_chunks::<16>()
            .0
            .iter()
            .map(|p| [half(&p[..2]), half(&p[2..4]), half(&p[4..6])])
            .collect())
    }

    fn fetch(
        &self,
        size: u64,
        copy: impl FnOnce(&mut wgpu::CommandEncoder, &wgpu::Buffer),
    ) -> Result<Vec<u8>, E> {
        let t = self.cache.transport();
        let buffer = t.scoped(|| {
            let buffer = t.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("cinematic-read"),
                size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = t.device.create_command_encoder(&Default::default());
            copy(&mut encoder, &buffer);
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
        Ok(view.to_vec())
    }
}

fn read_picture(renderer: &CineRenderer, picture: &wgpu::Texture) -> Result<Vec<u8>, E> {
    let (w, h) = (picture.width(), picture.height());
    let row = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let bytes = renderer.fetch(u64::from(row) * u64::from(h), |encoder, buffer| {
        encoder.copy_texture_to_buffer(
            picture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            picture.size(),
        );
    })?;
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for line in bytes.chunks_exact(row as usize) {
        out.extend_from_slice(&line[..w as usize * 4]);
    }
    Ok(out)
}

fn group(
    t: &WgpuTransport,
    pipe: &wgpu::ComputePipeline,
    list: &[(u32, wgpu::BindingResource<'_>)],
) -> wgpu::BindGroup {
    let entries: Vec<_> = list
        .iter()
        .map(|(binding, resource)| wgpu::BindGroupEntry {
            binding: *binding,
            resource: resource.clone(),
        })
        .collect();
    t.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("cinematic"),
        layout: &pipe.get_bind_group_layout(0),
        entries: &entries,
    })
}

fn run_cells(
    t: &WgpuTransport,
    pipe: &wgpu::ComputePipeline,
    bind: &wgpu::BindGroup,
    count: [u32; 3],
) {
    let mut encoder = t.device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(pipe);
        pass.set_bind_group(0, bind, &[]);
        let n = count.map(|n| n.div_ceil(4));
        pass.dispatch_workgroups(n[0], n[1], n[2]);
    }
    t.queue.submit([encoder.finish()]);
}

fn cell_words(volume: &DvrVolume, table: Option<&Table>) -> Vec<u8> {
    let (n, size) = (cells_of(volume.texels.size), volume.texels.size);
    let lut = table.map_or([0.0; 3], |t| {
        let last = (TABLE_SIZE - 1) as f64;
        [t.lo, last / (t.hi - t.lo), last]
    });
    let mut out: Vec<u8> = [n[0], n[1], n[2], 0, size[0], size[1], size[2], 0]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    for v in [lut[0], lut[1], lut[2], 0.0] {
        out.extend_from_slice(&(v as f32).to_le_bytes());
    }
    out
}

/// How much filter a picture of `samples` gets, in passes; the last one is weaker by the missing
/// part. One pass less for each doubling and never a step, so refining does not jump. One pass
/// always stays: its color tolerance follows the error of the mean, so it ends by itself.
fn filter_level(samples: u32, denoise: bool) -> f64 {
    if !denoise {
        return 0.0;
    }
    let most = PASSES as f64;
    (most - (f64::from(samples.max(1)) / 24.0).log2()).clamp(1.0, most)
}

fn cells_of(size: [u32; 3]) -> [u32; 3] {
    size.map(|n| n.max(1).div_ceil(EDGE))
}

fn storage(
    t: &WgpuTransport,
    label: &'static str,
    size: u64,
    more: wgpu::BufferUsages,
) -> wgpu::Buffer {
    t.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage: wgpu::BufferUsages::STORAGE | more,
        mapped_at_creation: false,
    })
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}

/// The uniform block: camera, slab and rig carried into the shader's spaces.
fn scene_words(
    volume: &DvrVolume,
    scene: &Scene,
    table: &Table,
    cuts: u32,
    tile: Tile,
    count: [u32; 4],
    skip: bool,
) -> Vec<u8> {
    let (camera, grid, texels) = (&scene.camera, &volume.grid, &volume.texels);
    let (w, h) = tile.whole;
    let ahead = camera.forward();
    // Pixel corners: the shader adds a place inside the pixel. Directions are scaled to depth 1, so
    // that they change evenly over the picture.
    let ray = |x: f64, y: f64| {
        let (o, d) = camera.ray(grid, w, h, x, y);
        let k = 1.0 / (d.x * ahead.x + d.y * ahead.y + d.z * ahead.z);
        (texels.voxel_of(o), [d.x * k, d.y * k, d.z * k])
    };
    let ((o, d0), (right, dx), (down, dy)) = (ray(0.0, 0.0), ray(1.0, 0.0), ray(0.0, 1.0));
    let start = camera.eye_distance(grid).unwrap_or(2.0 * grid.radius());
    let centre = grid.center();
    let along = |v: Vec3| v.x * ahead.x + v.y * ahead.y + v.z * ahead.z;
    let inverse = texels.inverse_rows();
    let top = texels.size.map(|n| f64::from(n - 1));
    let light = &scene.light;
    let (key, rim) = (
        light.in_patient(camera, light.key),
        light.in_patient(camera, light.rim()),
    );
    let rig = light.frame(camera);
    let flag = |b: bool| f64::from(u8::from(b));
    let slab = scene.clip.slab;
    let (warm, cool) = ([1.0, 0.955, 0.89], [0.80, 0.90, 1.0]);
    let rows: [[f64; 4]; 18] = [
        [o[0], o[1], o[2], -start],
        [
            right[0] - o[0],
            right[1] - o[1],
            right[2] - o[2],
            COLOUR_DEPTH_MM.max(texels.min_pitch()),
        ],
        [down[0] - o[0], down[1] - o[1], down[2] - o[2], COLOUR_STEPS],
        [ahead.x, ahead.y, ahead.z, scene.material.surface_rate()],
        [inverse[0].x, inverse[0].y, inverse[0].z, 0.0],
        [inverse[1].x, inverse[1].y, inverse[1].z, 0.0],
        [inverse[2].x, inverse[2].y, inverse[2].z, 0.0],
        [top[0], top[1], top[2], f64::from(table.most())],
        [
            table.lo,
            (TABLE_SIZE - 1) as f64 / (table.hi - table.lo),
            (TABLE_SIZE - 1) as f64,
            flag(skip),
        ],
        [
            along(texels.axis[0]),
            along(texels.axis[1]),
            along(texels.axis[2]),
            along(texels.origin) - along(centre),
        ],
        [
            slab.map_or(0.0, |s| s.0),
            slab.map_or(0.0, |s| s.1),
            flag(slab.is_some()),
            FIREFLY,
        ],
        [key.x, key.y, key.z, light.softness],
        [
            warm[0] * light.key_power,
            warm[1] * light.key_power,
            warm[2] * light.key_power,
            0.0,
        ],
        [rim.x, rim.y, rim.z, 0.22],
        [
            cool[0] * light.rim_power,
            cool[1] * light.rim_power,
            cool[2] * light.rim_power,
            0.0,
        ],
        [rig[0].x, rig[0].y, rig[0].z, light.fill],
        [rig[1].x, rig[1].y, rig[1].z, 0.0],
        [rig[2].x, rig[2].y, rig[2].z, 0.0],
    ];
    let n = cells_of(texels.size);
    let words: [[u32; 4]; 3] = [
        [n[0], n[1], n[2], cuts],
        [tile.size.0, tile.size.1, tile.at.0, tile.at.1],
        count,
    ];
    let mut out: Vec<u8> = rows
        .iter()
        .flatten()
        .flat_map(|&v| (v as f32).to_le_bytes())
        .collect();
    out.extend(words.iter().flatten().flat_map(|v| v.to_le_bytes()));
    for v in [d0, sub(dx, d0), sub(dy, d0)] {
        for c in [v[0], v[1], v[2], 0.0] {
            out.extend((c as f32).to_le_bytes());
        }
    }
    out
}

/// Side of one tile of a [`Still`], and how far tiles overlap: more than the filter reaches, so a
/// tile's inside equals the same part of the whole picture.
const STILL_TILE: u32 = 1024;
const STILL_MARGIN: u32 = 32;

/// A picture of any size, computed from the volume in tiles of equal size, one bounded batch at a
/// time. Its own renderer shares the pipelines; the picture on screen is not touched.
pub struct Still {
    renderer: CineRenderer,
    whole: (u32, u32),
    tiles: Vec<Piece>,
    next: usize,
    spp: u32,
    picture: wgpu::Texture,
    _charge: Charge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Piece {
    tile: Tile,
    /// The part of the tile that is kept, in the whole picture.
    at: (u32, u32),
    size: (u32, u32),
}

/// Side of every tile along one axis, and for each one its start and the kept part. The picture is
/// divided evenly: no pixel is computed twice except the margins.
fn spans(whole: u32) -> (u32, Vec<(u32, u32, u32)>) {
    if whole <= STILL_TILE {
        return (whole, vec![(0, 0, whole)]);
    }
    let step = whole.div_ceil(whole.div_ceil(STILL_TILE - 2 * STILL_MARGIN));
    let side = (step + 2 * STILL_MARGIN).min(whole);
    let list = (0..whole.div_ceil(step))
        .map(|i| {
            let at = i * step;
            let start = at.saturating_sub(STILL_MARGIN).min(whole - side);
            (start, at, step.min(whole - at))
        })
        .collect();
    (side, list)
}

fn pieces(whole: (u32, u32)) -> Vec<Piece> {
    let ((wide, across), (high, down)) = (spans(whole.0), spans(whole.1));
    let size = (wide, high);
    down.into_iter()
        .flat_map(|y| {
            across.iter().map(move |x| Piece {
                tile: Tile {
                    whole,
                    at: (x.0, y.0),
                    size,
                },
                at: (x.1, y.1),
                size: (x.2, y.2),
            })
        })
        .collect()
}

impl Still {
    pub fn new(
        cache: Arc<GpuCache<WgpuTransport>>,
        pipes: Arc<Pipelines>,
        whole: (u32, u32),
        spp: u32,
    ) -> Result<Self, E> {
        let t = cache.transport();
        let most = t.device.limits().max_texture_dimension_2d;
        if whole.0 == 0 || whole.1 == 0 || whole.0.max(whole.1) > most {
            return Err(E::Mismatch);
        }
        let charge = cache.charge_slab(u64::from(whole.0) * u64::from(whole.1) * 4, 0)?;
        let picture = t.scoped(|| {
            t.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("cinematic-still"),
                size: wgpu::Extent3d {
                    width: whole.0,
                    height: whole.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: super::dvr::TARGET_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        })?;
        let mut renderer = CineRenderer::new(cache, pipes)?;
        let tiles = pieces(whole);
        // Everything the job needs is reserved before it starts.
        renderer.ensure_frame(tiles[0].tile.size)?;
        Ok(Self {
            renderer,
            whole,
            tiles,
            next: 0,
            spp: spp.max(1),
            picture,
            _charge: charge,
        })
    }

    /// Submits at most `batch` samples per pixel of the tile in work; nothing while the device is
    /// busy. `true`: the picture is complete.
    pub fn step(
        &mut self,
        volume: &DvrVolume,
        scene: &Scene,
        cuts: &[Arc<Cut>],
        revision: u64,
        tone: &Tone,
        batch: u32,
    ) -> Result<bool, E> {
        if self.renderer.busy() {
            return Ok(false);
        }
        let Some(piece) = self.tiles.get(self.next).copied() else {
            return Ok(true);
        };
        let have = if self.renderer.key.is_some_and(|k| k.tile == piece.tile) {
            self.renderer.samples
        } else {
            0
        };
        if have < self.spp {
            let n = batch.clamp(1, self.spp - have);
            self.renderer
                .add(volume, scene, cuts, revision, piece.tile, tone, n)?;
            return Ok(false);
        }
        let frame = self.renderer.frame.as_ref().ok_or(E::NotReady)?;
        let t = self.renderer.cache.transport();
        t.scoped(|| {
            let mut encoder = t.device.create_command_encoder(&Default::default());
            let mut from = frame.picture.as_image_copy();
            from.origin = wgpu::Origin3d {
                x: piece.at.0 - piece.tile.at.0,
                y: piece.at.1 - piece.tile.at.1,
                z: 0,
            };
            let mut to = self.picture.as_image_copy();
            to.origin = wgpu::Origin3d {
                x: piece.at.0,
                y: piece.at.1,
                z: 0,
            };
            encoder.copy_texture_to_texture(
                from,
                to,
                wgpu::Extent3d {
                    width: piece.size.0,
                    height: piece.size.1,
                    depth_or_array_layers: 1,
                },
            );
            t.queue.submit([encoder.finish()]);
        })?;
        self.next += 1;
        self.renderer.key = None;
        Ok(self.next == self.tiles.len())
    }

    /// Finished part, 0 to 1.
    pub fn progress(&self) -> f32 {
        let part = if self.renderer.key.is_some() {
            self.renderer.samples as f32 / self.spp as f32
        } else {
            0.0
        };
        (self.next as f32 + part.min(1.0)) / self.tiles.len() as f32
    }

    pub fn busy(&self) -> bool {
        self.renderer.busy()
    }

    pub fn finished(&self) -> (u64, std::time::Duration) {
        self.renderer.finished()
    }

    pub fn size(&self) -> (u32, u32) {
        self.whole
    }

    /// The picture; complete once [`Still::step`] has returned `true`.
    pub fn texture(&self) -> &wgpu::Texture {
        &self.picture
    }

    /// Tests: waits (bounded) for the submitted batch.
    pub fn finish(&self) -> Result<(), E> {
        self.renderer.finish()
    }

    /// Tests: the RGBA bytes of the picture.
    pub fn readback(&self) -> Result<Vec<u8>, E> {
        read_picture(&self.renderer, &self.picture)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_of_a_still_cover_every_pixel_once() {
        for whole in [
            (640, 420),
            (1024, 1024),
            (1025, 700),
            (4096, 2731),
            (2048, 3000),
        ] {
            let mut seen = vec![0u8; (whole.0 * whole.1) as usize];
            let list = pieces(whole);
            for p in &list {
                assert_eq!(p.tile.size, list[0].tile.size, "one frame serves all tiles");
                for (at, tile, keep, size, all) in [
                    (p.at.0, p.tile.at.0, p.size.0, p.tile.size.0, whole.0),
                    (p.at.1, p.tile.at.1, p.size.1, p.tile.size.1, whole.1),
                ] {
                    assert!(tile <= at && at + keep <= tile + size && tile + size <= all);
                    // Away from the picture's border the filter sees everything it needs.
                    assert!(at == 0 || at - tile >= STILL_MARGIN);
                    assert!(at + keep == all || tile + size - (at + keep) >= STILL_MARGIN);
                }
                for y in p.at.1..p.at.1 + p.size.1 {
                    for x in p.at.0..p.at.0 + p.size.0 {
                        seen[(y * whole.0 + x) as usize] += 1;
                    }
                }
            }
            assert!(seen.iter().all(|&n| n == 1), "{whole:?}");
        }
    }
}
