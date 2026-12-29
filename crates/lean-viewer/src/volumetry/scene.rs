//! The 3D view: surfaces that stay on the graphics card. Turning, moving and enlarging draw them
//! again but never make or send them again; a change of a segment sends only the pieces near it.

use std::collections::BTreeMap;
use std::sync::Arc;

use lean_geometry::Vec3;
use lean_resources::{
    ByteCount, Reservation, ResourceClass, ResourceManager, ResourcePriority, ResourceRequest,
};
use lean_volume::dvr::{self, Camera};
use lean_volumetry::surface::{Key, Piece, Surface, Vertex};

const COLOR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SAMPLES: u32 = 4;
/// Bytes of a buffer that holds several pieces.
const CHUNK: usize = 32 << 20;
const FRAME: u64 = 128;
const PART: u64 = 32;

/// Pieces that were sent together.
struct Chunk {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    bytes: usize,
    _charge: Reservation,
}

struct Place {
    chunk: Arc<Chunk>,
    base: i32,
    first: u32,
    count: u32,
    bytes: usize,
}

#[derive(Default)]
struct Model {
    pieces: BTreeMap<Key, Place>,
    lines: BTreeMap<Key, Place>,
}

/// What a model is drawn with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paint {
    pub id: u32,
    pub color: [u8; 3],
    pub opacity: f32,
    /// Surroundings for orientation: only their rim is clearly seen.
    pub faint: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    pub camera: Camera,
    pub size: (u32, u32),
    /// A place stays when `normal · (place - origin) <= limit`.
    pub clip: [Option<(Vec3, f64)>; 3],
    pub paints: Vec<Paint>,
    pub outline: bool,
    pub wire: bool,
}

struct Target {
    size: (u32, u32),
    smooth: wgpu::TextureView,
    depth: wgpu::TextureView,
    texture: wgpu::Texture,
    _charge: Reservation,
}

pub struct Scene {
    device: wgpu::Device,
    queue: wgpu::Queue,
    manager: Arc<ResourceManager>,
    /// The volume, for the size of the picture and the center of rotation.
    pub grid: dvr::Grid,
    solid: wgpu::RenderPipeline,
    faint: wgpu::RenderPipeline,
    wire: wgpu::RenderPipeline,
    part_layout: wgpu::BindGroupLayout,
    frame: wgpu::Buffer,
    frame_bind: wgpu::BindGroup,
    parts: Vec<(wgpu::Buffer, wgpu::BindGroup)>,
    models: BTreeMap<u32, Model>,
    target: Option<Target>,
    drawn: Option<(Shot, u64)>,
    /// Counts the sent surfaces: a picture of an older one is drawn again.
    version: u64,
    pub sent_bytes: u64,
    pub sends: u64,
    pub draws: u64,
}

impl Scene {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        manager: Arc<ResourceManager>,
        grid: dvr::Grid,
    ) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("volumetry"),
            source: wgpu::ShaderSource::Wgsl(include_str!("scene.wgsl").into()),
        });
        let layout = |size: u64, stages| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: None,
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: stages,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: std::num::NonZeroU64::new(size),
                    },
                    count: None,
                }],
            })
        };
        let frame_layout = layout(FRAME, wgpu::ShaderStages::VERTEX_FRAGMENT);
        let part_layout = layout(PART, wgpu::ShaderStages::FRAGMENT);
        let shape = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&frame_layout), Some(&part_layout)],
            immediate_size: 0,
        });
        let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Snorm8x4];
        let make = |entry: &str, topology, write: bool, cull| {
            let blend = (!write).then_some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("volumetry"),
                layout: Some(&shape),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<Vertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &attributes,
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    topology,
                    cull_mode: cull,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(write),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: SAMPLES,
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: COLOR,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        use wgpu::PrimitiveTopology::{LineList, TriangleList};
        let frame = uniform(device, FRAME);
        let frame_bind = bind(device, &frame_layout, &frame);
        Self {
            solid: make("fs", TriangleList, true, None),
            faint: make("fs", TriangleList, false, None),
            wire: make("fs_wire", LineList, true, None),
            device: device.clone(),
            queue: queue.clone(),
            manager,
            grid,
            part_layout,
            frame,
            frame_bind,
            parts: Vec::new(),
            models: BTreeMap::new(),
            target: None,
            drawn: None,
            version: 0,
            sent_bytes: 0,
            sends: 0,
            draws: 0,
        }
    }

    /// Takes a surface over. `changed`: only these pieces differ from what is there.
    pub fn set(&mut self, id: u32, s: &Surface, changed: Option<&[Key]>) -> Result<(), String> {
        let model = self.models.remove(&id).unwrap_or_default();
        let mut pieces = model.pieces;
        let mut keys: Vec<Key> = match changed {
            Some(k) if !pieces.is_empty() => k.to_vec(),
            _ => {
                pieces.clear();
                s.pieces.keys().copied().collect()
            }
        };
        for k in &keys {
            pieces.remove(k);
        }
        // Buffers are kept while a piece of them is used: when most of them is waste, all is sent
        // again, packed.
        let live: usize = pieces.values().map(|p| p.bytes).sum();
        let mut seen: Vec<*const Chunk> = Vec::new();
        let mut held = 0;
        for p in pieces.values() {
            let at = Arc::as_ptr(&p.chunk);
            if !seen.contains(&at) {
                seen.push(at);
                held += p.chunk.bytes;
            }
        }
        if held > 2 * live + (4 << 20) || seen.len() > 64 {
            pieces.clear();
            keys = s.pieces.keys().copied().collect();
        }
        self.version += 1;
        let added = self.send(
            keys.iter()
                .filter_map(|k| Some((*k, s.pieces.get(k)?.clone())))
                .filter(|p| !p.1.indices.is_empty()),
            |p| p.indices.clone(),
        )?;
        pieces.extend(added);
        self.models.insert(
            id,
            Model {
                pieces,
                lines: BTreeMap::new(),
            },
        );
        Ok(())
    }

    fn send(
        &mut self,
        pieces: impl Iterator<Item = (Key, Arc<Piece>)>,
        indices: impl Fn(&Piece) -> Vec<u32>,
    ) -> Result<Vec<(Key, Place)>, String> {
        let mut out = Vec::new();
        let mut open: Vec<(Key, i32, u32, u32, usize)> = Vec::new();
        let (mut v, mut i): (Vec<u8>, Vec<u8>) = (Vec::new(), Vec::new());
        let mut pieces = pieces.peekable();
        while let Some((key, p)) = pieces.next() {
            let list = indices(&p);
            let base = (v.len() / size_of::<Vertex>()) as i32;
            let first = (i.len() / 4) as u32;
            for x in &p.vertices {
                for c in x.at {
                    v.extend_from_slice(&c.to_le_bytes());
                }
                v.extend(x.normal.map(|c| c as u8));
            }
            i.extend(list.iter().flat_map(|x| x.to_le_bytes()));
            let bytes = p.vertices.len() * size_of::<Vertex>() + list.len() * 4;
            open.push((key, base, first, list.len() as u32, bytes));
            if v.len() + i.len() < CHUNK && pieces.peek().is_some() {
                continue;
            }
            let bytes = v.len() + i.len();
            let charge = self
                .manager
                .try_reserve(ResourceRequest::new(
                    ResourceClass::GpuTransfer,
                    ResourcePriority::Interactive,
                    ByteCount::new(bytes as u64),
                ))
                .map_err(|e| format!("3D surface budget: {e:?}"))?;
            let buffer = |bytes: &[u8], usage| {
                let b = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("volumetry-surface"),
                    size: bytes.len().max(4) as u64,
                    usage: usage | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                self.queue.write_buffer(&b, 0, bytes);
                b
            };
            let chunk = Arc::new(Chunk {
                vertices: buffer(&v, wgpu::BufferUsages::VERTEX),
                indices: buffer(&i, wgpu::BufferUsages::INDEX),
                bytes,
                _charge: charge,
            });
            self.sent_bytes += bytes as u64;
            self.sends += 1;
            for (key, base, first, count, bytes) in open.drain(..) {
                out.push((
                    key,
                    Place {
                        chunk: chunk.clone(),
                        base,
                        first,
                        count,
                        bytes,
                    },
                ));
            }
            v.clear();
            i.clear();
        }
        Ok(out)
    }

    /// The edges of the triangles, made when they are first asked for.
    pub fn need_lines(&mut self, id: u32, s: &Surface) -> Result<(), String> {
        if self.models.get(&id).is_none_or(|m| !m.lines.is_empty()) {
            return Ok(());
        }
        let all = s.pieces.iter().map(|(k, p)| (*k, p.clone()));
        let lines = self.send(all.filter(|p| !p.1.indices.is_empty()), |p| {
            let mut edges: Vec<[u32; 2]> = Vec::with_capacity(p.indices.len());
            for t in p.indices.as_chunks::<3>().0 {
                for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                    edges.push([a.min(b), a.max(b)]);
                }
            }
            edges.sort_unstable();
            edges.dedup();
            edges.into_flattened()
        })?;
        self.version += 1;
        if let Some(m) = self.models.get_mut(&id) {
            m.lines = lines.into_iter().collect();
        }
        Ok(())
    }

    pub fn has(&self, id: u32) -> bool {
        self.models.contains_key(&id)
    }

    pub fn keep_only(&mut self, ids: &[u32]) {
        let before = self.models.len();
        self.models.retain(|id, _| ids.contains(id));
        self.version += u64::from(self.models.len() != before);
    }

    pub fn millimeters_per_pixel(&self, camera: &Camera, size: (u32, u32)) -> f64 {
        camera.mm_per_pixel(&self.grid, size.0, size.1)
    }

    pub fn texture(&self) -> Option<&wgpu::Texture> {
        self.target.as_ref().map(|t| &t.texture)
    }

    /// Draws when something changed. Tells whether the texture is a new one or has a new picture.
    pub fn draw(&mut self, shot: &Shot) -> Result<bool, String> {
        if self
            .drawn
            .as_ref()
            .is_some_and(|d| d.0 == *shot && d.1 == self.version)
        {
            return Ok(false);
        }
        self.aim(shot.size)?;
        self.queue
            .write_buffer(&self.frame, 0, &self.frame_bytes(shot));
        while self.parts.len() < shot.paints.len() {
            let b = uniform(&self.device, PART);
            let g = bind(&self.device, &self.part_layout, &b);
            self.parts.push((b, g));
        }
        for (p, (b, _)) in shot.paints.iter().zip(&self.parts) {
            let c = p.color.map(|c| f32::from(c) / 255.0);
            let look = [
                f32::from(u8::from(shot.outline)),
                f32::from(u8::from(p.faint)),
            ];
            let data = [c[0], c[1], c[2], p.opacity, look[0], look[1], 0.0, 0.0];
            self.queue.write_buffer(b, 0, &floats(&data));
        }
        let t = self.target.as_ref().ok_or("the 3D picture is missing")?;
        let view = t.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("volumetry"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.smooth,
                    depth_slice: None,
                    resolve_target: Some(&view),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.035,
                            g: 0.043,
                            b: 0.055,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, &self.frame_bind, &[]);
            // Opaque ones first; translucent ones from the smallest to the largest, so what lies
            // inside another is seen through it.
            let clear = |p: &Paint| p.faint || p.opacity < 0.995;
            let mut order: Vec<usize> = (0..shot.paints.len()).collect();
            let size = |i: &usize| {
                let m = self.models.get(&shot.paints[*i].id);
                m.map_or(0, |m| m.pieces.len())
            };
            order.sort_by_key(|i| (clear(&shot.paints[*i]), size(i)));
            for i in order {
                let p = &shot.paints[i];
                let Some(m) = self.models.get(&p.id) else {
                    continue;
                };
                pass.set_bind_group(1, &self.parts[i].1, &[]);
                let wire = shot.wire && !p.faint && !m.lines.is_empty();
                let list = if wire { &m.lines } else { &m.pieces };
                pass.set_pipeline(if wire {
                    &self.wire
                } else if clear(p) {
                    &self.faint
                } else {
                    &self.solid
                });
                let mut bound: *const Chunk = std::ptr::null();
                for q in list.values() {
                    if bound != Arc::as_ptr(&q.chunk) {
                        bound = Arc::as_ptr(&q.chunk);
                        pass.set_vertex_buffer(0, q.chunk.vertices.slice(..));
                        pass.set_index_buffer(q.chunk.indices.slice(..), wgpu::IndexFormat::Uint32);
                    }
                    pass.draw_indexed(q.first..q.first + q.count, q.base, 0..1);
                }
            }
        }
        self.queue.submit([encoder.finish()]);
        self.draws += 1;
        self.drawn = Some((shot.clone(), self.version));
        Ok(true)
    }

    fn frame_bytes(&self, s: &Shot) -> Vec<u8> {
        let (w, h) = (f64::from(s.size.0), f64::from(s.size.1));
        let mm = self.millimeters_per_pixel(&s.camera, s.size);
        let half = self.grid.radius() * 1.02;
        let c = self.grid.center();
        let o = self.grid.origin;
        let f = s.camera.forward();
        let mut data: Vec<f32> = Vec::with_capacity(32);
        let mut put = |x: f64, y: f64, z: f64, w: f64| {
            data.extend([x as f32, y as f32, z as f32, w as f32]);
        };
        let (r, u) = (s.camera.right, s.camera.up);
        put(r.x, r.y, r.z, 2.0 / (mm * w));
        put(u.x, u.y, u.z, 2.0 / (mm * h));
        put(f.x, f.y, f.z, 1.0 / (2.0 * half));
        put(s.camera.pan.0, s.camera.pan.1, half, 0.0);
        put(c.x - o.x, c.y - o.y, c.z - o.z, 0.0);
        for clip in s.clip {
            let (n, d) = clip.unwrap_or((Vec3::new(0.0, 0.0, 0.0), 1.0));
            put(n.x, n.y, n.z, d);
        }
        floats(&data)
    }

    fn aim(&mut self, size: (u32, u32)) -> Result<(), String> {
        if self.target.as_ref().is_some_and(|t| t.size == size) {
            return Ok(());
        }
        self.target = None;
        let most = self.device.limits().max_texture_dimension_2d;
        if size.0 == 0 || size.1 == 0 || size.0 > most || size.1 > most {
            return Err("the 3D view has no size that can be drawn".into());
        }
        let bytes = u64::from(size.0) * u64::from(size.1) * 4 * u64::from(2 * SAMPLES + 1);
        let charge = self
            .manager
            .try_reserve(ResourceRequest::new(
                ResourceClass::GpuTransfer,
                ResourcePriority::Interactive,
                ByteCount::new(bytes),
            ))
            .map_err(|e| format!("3D view budget: {e:?}"))?;
        let texture = |format, samples, usage| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("volumetry-3d"),
                size: wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: usage | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
        };
        let none = wgpu::TextureUsages::empty();
        let whole = |t: wgpu::Texture| t.create_view(&Default::default());
        self.target = Some(Target {
            size,
            smooth: whole(texture(COLOR, SAMPLES, none)),
            depth: whole(texture(DEPTH, SAMPLES, none)),
            texture: texture(COLOR, 1, wgpu::TextureUsages::TEXTURE_BINDING),
            _charge: charge,
        });
        Ok(())
    }
}

fn uniform(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("volumetry-uniform"),
        size,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn bind(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    b: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: b.as_entire_binding(),
        }],
    })
}

fn floats(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// Where a place in the patient is on the screen of the 3D view, points from its middle, and how
/// deep it lies.
pub fn project(camera: &Camera, center: Vec3, at: Vec3) -> (f64, f64, f64) {
    let q = at - center;
    (
        q.dot(camera.right) + camera.pan.0,
        -(q.dot(camera.up) + camera.pan.1),
        q.dot(camera.forward()),
    )
}
