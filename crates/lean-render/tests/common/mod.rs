#![allow(dead_code)]
//! Shared test infrastructure: synthetic DICOM → real reader + decode engine → `DecodedFrame`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

pub use lean_decode::{
    DecodeConfig, Engine, FrameHandle, FrameKey, FrameRequest, SeriesTag, ViewportId,
};
pub use lean_render::*;
use lean_resources::{ByteCount, ResourceLimits, ResourceManager, ResourcePriority};

#[path = "../../../lean-dicom/tests/support/mod.rs"]
pub mod synth;
pub use synth::Synth;
pub mod phantoms;

static N: AtomicU32 = AtomicU32::new(0);

pub struct Dir(pub PathBuf);
impl Dir {
    pub fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "lean-render-{}-{tag}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    pub fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let p = self.0.join(name);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(&p, bytes).unwrap();
        p
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub struct Rig {
    pub manager: Arc<ResourceManager>,
    pub engine: Engine,
    pub dir: Dir,
    pub renderer: CpuRenderer,
}

impl Rig {
    pub fn new(tag: &str) -> Self {
        let manager = ResourceManager::new(ResourceLimits::new(ByteCount::gib(1)));
        let engine = Engine::new(DecodeConfig::default(), manager.clone()).unwrap();
        let renderer = CpuRenderer::new(manager.clone(), 8, 64 << 20);
        Self {
            manager,
            engine,
            dir: Dir::new(tag),
            renderer,
        }
    }

    pub fn request_for(&self, path: &Path) -> FrameRequest {
        let rev = lean_decode::SourceRevision::probe(path).unwrap();
        FrameRequest::new(FrameKey::new(Arc::<Path>::from(path), 0, rev), SeriesTag(1))
    }

    /// Decodes an existing file (existing path).
    pub fn decode_path(&self, p: &Path) -> FrameHandle {
        let vp = self.engine.viewport(ViewportId(1));
        vp.request(self.request_for(p), ResourcePriority::Interactive)
            .wait(Duration::from_secs(30))
            .expect("timeout")
            .result
            .expect("decode")
    }

    /// Writes the file and decodes it through the REAL reader + decode engine (strict request).
    pub fn decode(&self, name: &str, bytes: &[u8]) -> FrameHandle {
        let p = self.dir.write(name, bytes);
        let vp = self.engine.viewport(ViewportId(1));
        let t = vp.request(self.request_for(&p), ResourcePriority::Interactive);
        t.wait(Duration::from_secs(30))
            .expect("timeout")
            .result
            .expect("decode")
    }
}

/// Single-sample gray DICOM with 16/16/rep (or `bits`/`stored`); `raw`: raw bit patterns (u16, for
/// 8 bit the low byte).
pub struct Spec {
    pub rows: u16,
    pub cols: u16,
    pub alloc: u16,
    pub stored: u16,
    pub signed: bool,
    pub slope: Option<f64>,
    pub intercept: Option<f64>,
    pub mono1: bool,
    /// (padding value as stored i32, optional range limit)
    pub padding: Option<(i32, Option<i32>)>,
    pub windows: Vec<(f64, f64)>,
    pub voi_func: Option<&'static str>,
    pub shape: Option<&'static str>,
    pub presentation_seq: bool,
    /// Window descriptions (UTF-8, ISO_IR 192), in the same order as `windows`.
    pub explanations: Vec<&'static str>,
}

impl Spec {
    pub fn new(rows: u16, cols: u16, alloc: u16, stored: u16, signed: bool) -> Self {
        Self {
            rows,
            cols,
            alloc,
            stored,
            signed,
            slope: Some(1.0),
            intercept: Some(0.0),
            mono1: false,
            padding: None,
            windows: Vec::new(),
            voi_func: None,
            shape: None,
            presentation_seq: false,
            explanations: Vec::new(),
        }
    }

    /// `stored_values`: STORED values (sign-extended if signed).
    pub fn build(&self, stored_values: &[i32]) -> Vec<u8> {
        let mut s = Synth::ct();
        s.shape(
            self.rows,
            self.cols,
            self.alloc,
            self.stored,
            u16::from(self.signed),
        );
        s.cs(
            0x0028,
            0x0004,
            if self.mono1 {
                "MONOCHROME1"
            } else {
                "MONOCHROME2"
            },
        );
        match (self.slope, self.intercept) {
            (Some(sl), Some(ic)) => {
                s.ds(0x0028, 0x1053, &fmt(sl));
                s.ds(0x0028, 0x1052, &fmt(ic));
            }
            (sl, ic) => {
                s.remove(0x0028, 0x1053);
                s.remove(0x0028, 0x1052);
                if let Some(sl) = sl {
                    s.ds(0x0028, 0x1053, &fmt(sl));
                }
                if let Some(ic) = ic {
                    s.ds(0x0028, 0x1052, &fmt(ic));
                }
            }
        }
        if let Some((v, lim)) = self.padding {
            let vr = if self.signed { "SS" } else { "US" };
            let enc = |x: i32| (x as i16 as u16).to_le_bytes().to_vec();
            s.raw(0x0028, 0x0120, vr, enc(v));
            if let Some(l) = lim {
                s.raw(0x0028, 0x0121, vr, enc(l));
            }
        }
        if !self.windows.is_empty() {
            let c: Vec<String> = self.windows.iter().map(|w| fmt(w.0)).collect();
            let w: Vec<String> = self.windows.iter().map(|w| fmt(w.1)).collect();
            s.ds(0x0028, 0x1050, &c.join("\\"));
            s.ds(0x0028, 0x1051, &w.join("\\"));
        }
        if !self.explanations.is_empty() {
            s.cs(0x0008, 0x0005, "ISO_IR 192");
            s.raw(
                0x0028,
                0x1055,
                "LO",
                self.explanations.join("\\").into_bytes(),
            );
        }
        if let Some(f) = self.voi_func {
            s.cs(0x0028, 0x1056, f);
        }
        if let Some(f) = self.shape {
            s.cs(0x2050, 0x0020, f);
        }
        if self.presentation_seq {
            s.raw(
                0x2050,
                0x0010,
                "SQ",
                vec![0xFE, 0xFF, 0x00, 0xE0, 0, 0, 0, 0],
            );
        }
        let mask: u32 = (1u32 << self.stored) - 1;
        let mut px = Vec::new();
        for &v in stored_values {
            let raw = (v as u32) & mask;
            if self.alloc == 8 {
                px.push(raw as u8);
            } else {
                px.extend_from_slice(&(raw as u16).to_le_bytes());
            }
        }
        if self.alloc == 8 {
            s.pixel_ob(px);
        } else {
            s.pixel_ow(px);
        }
        s.build()
    }
}

pub fn fmt(v: f64) -> String {
    // DS: at most 16 characters; the values in these tests are short decimals.
    let s = format!("{v}");
    let s = if s.len() > 16 { format!("{v:e}") } else { s };
    assert!(s.len() <= 16, "DS long: {s}");
    s
}

pub fn gray16(r: &(RenderedFrame, RenderStats)) -> Vec<u16> {
    r.0.as_gray16().expect("gray16").to_vec()
}
pub fn gray8(r: &(RenderedFrame, RenderStats)) -> Vec<u8> {
    r.0.as_gray8().expect("gray8").to_vec()
}
