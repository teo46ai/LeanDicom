//! Without the `projection` feature there is no GPU volume rendering: the window opens and says so.

use std::sync::Arc;
use std::time::Duration;

use lean_gpu::{GpuCache, GpuError, WgpuTransport};
use lean_volume::cinematic::{Scene, Tone};
use lean_volume::dvr::Cut;

pub use crate::slab::volume3d::DvrVolume;

pub const MAX_SIDE: u32 = 2048;

pub enum Never {}

#[allow(dead_code)]
pub struct Tile;

impl Tile {
    pub fn all(_: (u32, u32)) -> Self {
        Self
    }
}

pub struct Pipelines(Never);

impl Pipelines {
    pub fn new(_: &GpuCache<WgpuTransport>) -> Result<Self, GpuError> {
        Err(GpuError::ShuttingDown)
    }
}

pub struct CineRenderer(Never);

#[allow(clippy::too_many_arguments)]
impl CineRenderer {
    pub fn new(_: Arc<GpuCache<WgpuTransport>>, pipes: Arc<Pipelines>) -> Result<Self, GpuError> {
        match pipes.0 {}
    }
    pub fn pipelines(&self) -> Arc<Pipelines> {
        match self.0 {}
    }
    pub fn busy(&self) -> bool {
        match self.0 {}
    }
    pub fn samples(&self) -> u32 {
        match self.0 {}
    }
    pub fn finished(&self) -> (u64, Duration) {
        match self.0 {}
    }
    pub fn target(&self) -> Option<(&wgpu::Texture, (u32, u32))> {
        match self.0 {}
    }
    pub fn bytes(&self) -> u64 {
        match self.0 {}
    }
    pub fn reserve_cuts(&mut self) -> Result<(), GpuError> {
        match self.0 {}
    }
    pub fn add(
        &mut self,
        _: &DvrVolume,
        _: &Scene,
        _: &[Arc<Cut>],
        _: u64,
        _: Tile,
        _: &Tone,
        _: u32,
    ) -> Result<(), GpuError> {
        match self.0 {}
    }
    pub fn develop(&mut self, _: &DvrVolume, _: &Tone) -> Result<(), GpuError> {
        match self.0 {}
    }
}

pub struct Still(Never);

impl Still {
    pub fn new(
        _: Arc<GpuCache<WgpuTransport>>,
        pipes: Arc<Pipelines>,
        _: (u32, u32),
        _: u32,
    ) -> Result<Self, GpuError> {
        match pipes.0 {}
    }
    pub fn step(
        &mut self,
        _: &DvrVolume,
        _: &Scene,
        _: &[Arc<Cut>],
        _: u64,
        _: &Tone,
        _: u32,
    ) -> Result<bool, GpuError> {
        match self.0 {}
    }
    pub fn progress(&self) -> f32 {
        match self.0 {}
    }
    pub fn busy(&self) -> bool {
        match self.0 {}
    }
    pub fn finished(&self) -> (u64, Duration) {
        match self.0 {}
    }
    pub fn texture(&self) -> &wgpu::Texture {
        match self.0 {}
    }
}
