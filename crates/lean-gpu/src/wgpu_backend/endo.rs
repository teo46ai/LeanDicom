//! 12H: the inner view of virtual endoscopy on the shared device. It reads the volume texture the
//! classic 3D page and the Cinematic Render use; a frame only writes a small uniform block. The
//! picture stays on the GPU: the presenter samples the target texture.
//!
//! One frame is one pass and is final: nothing is gathered over frames, so a moving camera leaves
//! no trace of where it was.

use super::WgpuTransport;
use super::dvr::{DvrVolume, TARGET_FORMAT, UPLOAD_WAIT};
use crate::{GpuCache, GpuError as E, cache::Charge};
use lean_volume::endo::Pose;
use lean_volume::endo::look::FAR;
use lean_volume::endo::picture::Look;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const SHADER: &str = include_str!("endo.wgsl");
const PARAMS: u64 = 9 * 16;

/// One picture: where the camera is and how it looks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    pub pose: Pose,
    pub look: Look,
    pub size: (u32, u32),
    /// Tests: the distance to the wall (1/16 mm in 24 bits; alpha 255 wall, 128 end of the data,
    /// 64 nothing met, 32 camera not in air) instead of the color.
    pub probe: bool,
}

struct Target {
    texture: wgpu::Texture,
    size: (u32, u32),
    _charge: Charge,
}

pub struct EndoRenderer {
    cache: Arc<GpuCache<WgpuTransport>>,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    params: wgpu::Buffer,
    /// Bound to one resident volume, by its number.
    bind: Option<(wgpu::BindGroup, u64)>,
    target: Option<Target>,
    busy: Arc<AtomicBool>,
    frames: Arc<AtomicU64>,
}

/// Step of a ray in the grid of the texture, mm (as `lean_volume::endo::picture::step`).
pub fn step_of(volume: &DvrVolume) -> f64 {
    0.5 * volume
        .texels
        .axis
        .iter()
        .map(|a| a.length())
        .fold(f64::MAX, f64::min)
}

impl EndoRenderer {
    /// Compiles the shader: takes a moment on DX12, call it off the interface thread.
    pub fn new(cache: Arc<GpuCache<WgpuTransport>>) -> Result<Self, E> {
        let t = cache.transport();
        let (pipeline, layout, params) = t.scoped(|| {
            let module = t.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("endo"),
                source: wgpu::ShaderSource::Wgsl(SHADER.into()),
            });
            let entry = |binding: u32, ty: wgpu::BindingType| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty,
                count: None,
            };
            let layout = t
                .device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("endo"),
                    entries: &[
                        entry(
                            0,
                            wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Uniform,
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                        ),
                        entry(
                            1,
                            wgpu::BindingType::Texture {
                                sample_type: wgpu::TextureSampleType::Uint,
                                view_dimension: wgpu::TextureViewDimension::D3,
                                multisampled: false,
                            },
                        ),
                        entry(
                            2,
                            wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Storage { read_only: true },
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                        ),
                    ],
                });
            let shape = t
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("endo"),
                    bind_group_layouts: &[Some(&layout)],
                    immediate_size: 0,
                });
            let pipeline = t
                .device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("endo"),
                    layout: Some(&shape),
                    vertex: wgpu::VertexState {
                        module: &module,
                        entry_point: Some("vs"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    primitive: Default::default(),
                    depth_stencil: None,
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &module,
                        entry_point: Some("fs"),
                        compilation_options: Default::default(),
                        targets: &[Some(TARGET_FORMAT.into())],
                    }),
                    multiview_mask: None,
                    cache: None,
                });
            let params = t.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("endo-params"),
                size: PARAMS,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            (pipeline, layout, params)
        })?;
        Ok(Self {
            cache,
            pipeline,
            layout,
            params,
            bind: None,
            target: None,
            busy: Arc::default(),
            frames: Arc::default(),
        })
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

    /// Bytes of the target on the device.
    pub fn bytes(&self) -> u64 {
        self.target
            .as_ref()
            .map_or(0, |t| u64::from(t.size.0) * u64::from(t.size.1) * 4)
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
                label: Some("endo-target"),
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

    /// Submits one frame.
    pub fn render(&mut self, volume: &DvrVolume, shot: &Shot) -> Result<(), E> {
        let (w, h) = shot.size;
        if w == 0 || h == 0 {
            return Err(E::Mismatch);
        }
        self.ensure_target(shot.size)?;
        let t = self.cache.transport();
        let params = params(volume, shot);
        t.scoped(|| t.queue.write_buffer(&self.params, 0, &params))?;
        if self.bind.as_ref().is_none_or(|b| b.1 != volume.id) {
            let bind = t.scoped(|| {
                t.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("endo"),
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
                    ],
                })
            })?;
            self.bind = Some((bind, volume.id));
        }
        let (Some(target), Some((bind, _))) = (&self.target, &self.bind) else {
            return Err(E::NotReady);
        };
        let view = target.texture.create_view(&Default::default());
        t.scoped(|| {
            let mut encoder = t.device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("endo"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                pass.set_pipeline(&self.pipeline);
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

    /// Releases the bind group so a dropped volume is freed with its owner.
    pub fn unbind(&mut self) {
        self.bind = None;
    }

    /// Tests, measurements and saved pictures: waits (bounded) until the submitted frame is done.
    pub fn finish(&self) -> Result<(), E> {
        let t = self.cache.transport();
        if t.settle(UPLOAD_WAIT, &t.submitted()) {
            Ok(())
        } else {
            Err(E::Timeout)
        }
    }

    /// Tests: the RGBA bytes of the last frame.
    pub fn readback(&self) -> Result<(u32, u32, Vec<u8>), E> {
        let t = self.cache.transport();
        let target = self.target.as_ref().ok_or(E::NotReady)?;
        let (w, h) = target.size;
        let row = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = t.scoped(|| {
            let buffer = t.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("endo-read"),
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

/// The uniform block: the camera is carried into the voxel space of the texture here.
fn params(volume: &DvrVolume, shot: &Shot) -> Vec<u8> {
    let g = &volume.texels;
    let eye = g.voxel_of(shot.pose.eye);
    let inv = g.inverse_rows();
    let (f, r, u) = (shot.pose.forward, shot.pose.right(), shot.pose.up);
    let top = g.size.map(|n| f64::from(n - 1));
    let (w, h) = (f64::from(shot.size.0), f64::from(shot.size.1));
    let b = shot.look.base;
    let rows: [[f64; 4]; 9] = [
        [eye[0], eye[1], eye[2], shot.look.wall],
        [inv[0].x, inv[0].y, inv[0].z, shot.look.tan()],
        [inv[1].x, inv[1].y, inv[1].z, w / h],
        [inv[2].x, inv[2].y, inv[2].z, step_of(volume)],
        [f.x, f.y, f.z, FAR],
        [r.x, r.y, r.z, w],
        [u.x, u.y, u.z, h],
        [top[0], top[1], top[2], shot.look.light],
        [b[0], b[1], b[2], f64::from(u8::from(shot.probe))],
    ];
    rows.iter()
        .flatten()
        .flat_map(|&v| (v as f32).to_le_bytes())
        .collect()
}
