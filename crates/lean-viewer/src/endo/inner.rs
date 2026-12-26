//! The inner picture: drawn on the graphics card from the volume texture the 3D windows share, or,
//! where that cannot be done, as a small preview on the processor by the reference of the core.
//! Both follow the same rays; the preview says that it is one.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};

use lean_gpu::{GpuCache, WgpuTransport};
use lean_volume::Volume;
use lean_volume::endo::Pose;
use lean_volume::endo::picture::{self, Look};
use lean_volume::vessel::Sampler;

use crate::gpu::Presenter;

/// Longest edge of the processor's preview, pixels.
const PREVIEW: u32 = 288;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    pub pose: Pose,
    pub look: Look,
    pub size: (u32, u32),
}

#[cfg(feature = "projection")]
mod card {
    use super::*;
    pub use lean_gpu::endo::EndoRenderer;

    pub struct Loaded {
        pub volume: Arc<crate::slab::volume3d::DvrVolume>,
        pub renderer: EndoRenderer,
    }

    pub fn load(
        cache: &Arc<GpuCache<WgpuTransport>>,
        volume: &Arc<Volume>,
        stop: &AtomicBool,
    ) -> Result<Loaded, String> {
        let text = |e: lean_gpu::GpuError| e.to_string();
        // The shader is compiled while the volume is sent, or found.
        std::thread::scope(|scope| {
            let compile = scope.spawn(|| EndoRenderer::new(cache.clone()));
            let copy = crate::resident::resident(cache, volume, stop).map_err(text);
            let renderer = compile
                .join()
                .map_err(|_| "the renderer could not be set up".to_string())?
                .map_err(text)?;
            Ok(Loaded {
                volume: copy?,
                renderer,
            })
        })
    }

    pub fn shot(s: &Shot) -> lean_gpu::endo::Shot {
        lean_gpu::endo::Shot {
            pose: s.pose,
            look: s.look,
            size: s.size,
            probe: false,
        }
    }
}

#[cfg(not(feature = "projection"))]
mod card {
    use super::*;

    pub struct Loaded(std::convert::Infallible);

    pub fn load(
        _: &Arc<GpuCache<WgpuTransport>>,
        _: &Arc<Volume>,
        _: &AtomicBool,
    ) -> Result<Loaded, String> {
        Err("this build has no graphics card rendering".into())
    }
}

enum Card {
    None,
    Loading(Receiver<Result<card::Loaded, String>>),
    Ready(Box<card::Loaded>),
}

type Preview = (Shot, (u32, u32), Vec<u8>);

pub struct Inner {
    volume: Arc<Volume>,
    card: Card,
    stop: Arc<AtomicBool>,
    /// Why the processor draws.
    pub why: String,
    preview: Option<Receiver<Preview>>,
    wake: Arc<dyn Fn() + Send + Sync>,
    /// What the picture on the presenter shows.
    shown: Option<Shot>,
    bound: Option<(u32, u32)>,
    pub draws: u64,
}

impl Inner {
    pub fn start(
        volume: Arc<Volume>,
        cache: Option<Arc<GpuCache<WgpuTransport>>>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let stop = Arc::new(AtomicBool::new(false));
        let mut why = String::new();
        let card = match cache {
            Some(cache) => {
                let (tx, rx) = channel();
                let (volume, stop, wake) = (volume.clone(), stop.clone(), wake.clone());
                let spawned =
                    std::thread::Builder::new()
                        .name("endo-load".into())
                        .spawn(move || {
                            // A closed window's copy leaves here, not on the interface thread.
                            let _ = tx.send(card::load(&cache, &volume, &stop));
                            wake();
                        });
                match spawned {
                    Ok(_) => Card::Loading(rx),
                    Err(_) => {
                        why = "the render thread could not be started".into();
                        Card::None
                    }
                }
            }
            None => {
                why = "graphics card acceleration is not available in this session".into();
                Card::None
            }
        };
        Self {
            volume,
            card,
            stop,
            why,
            preview: None,
            wake,
            shown: None,
            bound: None,
            draws: 0,
        }
    }

    /// Takes a finished load. Returns whether anything changed.
    pub fn poll(&mut self) -> bool {
        let Card::Loading(rx) = &self.card else {
            // A preview that was asked for may be the one that woke the window: it is taken
            // when the window draws.
            return self.preview.is_some();
        };
        match rx.try_recv() {
            Ok(Ok(l)) => self.card = Card::Ready(Box::new(l)),
            Ok(Err(e)) => {
                eprintln!("Virtual bronchoscopy rendering: {e}");
                self.why = e;
                self.card = Card::None;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.why = "rendering could not be prepared".into();
                self.card = Card::None;
            }
            Err(_) => return false,
        }
        true
    }

    pub fn loading(&self) -> bool {
        matches!(self.card, Card::Loading(_))
    }

    /// A word under the picture when it is not the full one.
    pub fn preview_text(&self) -> Option<String> {
        match &self.card {
            Card::None => Some(format!("Preview · rendered on the CPU ({})", self.why)),
            #[cfg(feature = "projection")]
            Card::Ready(l) if l.volume.stride != [1; 3] => {
                Some("Preview · the volume is reduced on the graphics card".into())
            }
            _ => None,
        }
    }

    pub fn on_card(&self) -> bool {
        matches!(self.card, Card::Ready(_))
    }

    /// The picture on the presenter is the one of `shot`.
    pub fn shows(&self, shot: &Shot) -> bool {
        self.shown.as_ref() == Some(shot)
    }

    pub fn has_picture(&self) -> bool {
        self.shown.is_some()
    }

    /// Bytes on the graphics card that belong to this window alone.
    pub fn own_bytes(&self) -> u64 {
        match &self.card {
            #[cfg(feature = "projection")]
            Card::Ready(l) => l.renderer.bytes(),
            _ => 0,
        }
    }

    /// Draws `shot` when the picture on the presenter is another one.
    pub fn draw(
        &mut self,
        presenter: &mut Presenter,
        pane: u64,
        shot: &Shot,
    ) -> Result<(), String> {
        match &mut self.card {
            Card::Loading(_) => Ok(()),
            #[cfg(feature = "projection")]
            Card::Ready(l) => {
                if self.shown.as_ref() == Some(shot) {
                    return Ok(());
                }
                l.renderer
                    .render(&l.volume, &card::shot(shot))
                    .map_err(|e| e.to_string())?;
                if self.bound != Some(shot.size)
                    && let Some((texture, size)) = l.renderer.target()
                {
                    presenter.set_texture(pane, texture);
                    self.bound = Some(size);
                }
                self.shown = Some(*shot);
                self.draws += 1;
                Ok(())
            }
            #[cfg(not(feature = "projection"))]
            Card::Ready(_) => Ok(()),
            Card::None => self.draw_preview(presenter, pane, shot),
        }
    }

    fn draw_preview(
        &mut self,
        presenter: &mut Presenter,
        pane: u64,
        shot: &Shot,
    ) -> Result<(), String> {
        if let Some(rx) = &self.preview {
            match rx.try_recv() {
                Ok((of, (w, h), rgba)) => {
                    presenter.set_rgba8(pane, &rgba, w, h)?;
                    self.shown = Some(of);
                    self.bound = None;
                    self.draws += 1;
                    self.preview = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.preview = None,
                Err(_) => return Ok(()),
            }
        }
        if self.shown.as_ref() == Some(shot) {
            return Ok(());
        }
        let (tx, rx) = channel();
        let (volume, stop, wake, shot) = (
            self.volume.clone(),
            self.stop.clone(),
            self.wake.clone(),
            *shot,
        );
        let k = f64::from(PREVIEW) / f64::from(shot.size.0.max(shot.size.1).max(1));
        let small = |n: u32| ((f64::from(n) * k.min(1.0)).round() as u32).max(1);
        let size = (small(shot.size.0), small(shot.size.1));
        std::thread::Builder::new()
            .name("endo-preview".into())
            .spawn(move || {
                if stop.load(Ordering::Acquire) {
                    return;
                }
                let rgba = picture::render(
                    &Sampler::new(&volume),
                    &shot.pose,
                    &shot.look,
                    size.0 as usize,
                    size.1 as usize,
                );
                drop(volume);
                if tx.send((shot, size, rgba)).is_ok() {
                    wake();
                }
            })
            .map_err(|e| format!("the preview could not be started: {e}"))?;
        self.preview = Some(rx);
        Ok(())
    }

    /// Measurements and saved pictures: waits (bounded) until the picture is drawn.
    pub fn finish(
        &mut self,
        presenter: &mut Presenter,
        pane: u64,
        shot: &Shot,
    ) -> Result<(), String> {
        match &self.card {
            #[cfg(feature = "projection")]
            Card::Ready(l) => l.renderer.finish().map_err(|e| e.to_string()),
            Card::None => {
                for _ in 0..400 {
                    self.draw_preview(presenter, pane, shot)?;
                    if self.shows(shot) {
                        return Ok(());
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err("the preview did not finish in time".into())
            }
            _ => Ok(()),
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
