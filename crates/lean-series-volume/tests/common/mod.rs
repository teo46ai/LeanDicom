//! Synthetic DICOM series generator and shared test helpers. Generated data only; no real patient
//! data. Expected values are computed INDEPENDENTLY of the generator parameters (reader and Builder
//! code are not referenced).
#![allow(dead_code)]

#[path = "../../../lean-dicom/tests/support/mod.rs"]
pub mod synth;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use lean_index::{IndexEngine, ScanOptions, ScanRequest, StudyIndex};
use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
use lean_series_volume::SeriesRef;
pub use synth::Synth;

static NEXT: AtomicU32 = AtomicU32::new(0);
pub const BASE: &str = "1.2.826.0.1.3680043.10.998";

pub struct TempDir(pub PathBuf);
impl TempDir {
    pub fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "lean-09f-{}-{}-{tag}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&p).expect("temp dir");
        // TEMP may be a short name (`RUNNER~1`); the scanner reports the long one.
        let long = std::fs::canonicalize(&p).expect("temp dir");
        let text = long.to_string_lossy();
        Self(PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text)))
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Format {
    Native,
    Rle,
    JpegLs,
}
impl Format {
    pub fn all() -> Vec<Format> {
        let mut v = vec![Format::Native, Format::Rle];
        if cfg!(feature = "jpeg-lossless") {
            v.push(Format::JpegLs);
        }
        v
    }
}

#[derive(Clone, Copy, Debug)]
pub enum FileOrder {
    Forward,
    Reverse,
    Shuffled,
}

/// Series definition. Physical slice `k` (0..n) is at a position that increases along the normal
/// with `k`.
#[derive(Clone)]
pub struct Spec {
    pub n: usize,
    pub rows: u16,
    pub cols: u16,
    pub alloc: u16,
    pub stored: u16,
    pub signed: bool,
    pub slope: f64,
    pub intercept: f64,
    /// Included range in the stored value field.
    pub padding: Option<(i32, i32)>,
    pub mono1: bool,
    pub format: Format,
    /// Column (x) and row (y) spacing.
    pub sx: f64,
    pub sy: f64,
    pub xdir: [f64; 3],
    pub ydir: [f64; 3],
    pub origin: [f64; 3],
    pub spacing: f64,
    /// Extra shift off the normal in each slice (gantry tilt).
    pub shear: [f64; 3],
    /// `Some`: slice offsets along the normal (mm), not regular.
    pub offsets: Option<Vec<f64>>,
    pub order: FileOrder,
    pub study: u32,
    pub series: u32,
    pub frame_of_ref: Option<u32>,
    pub rescale: bool,
    /// Per slice (slope, intercept); `None`: constant.
    pub per_slice: Option<fn(usize) -> (f64, f64)>,
    /// Last touch for physical slice k (add/remove/change label).
    pub tweak: Option<fn(usize, &mut Synth)>,
    /// This physical slice is written with corrupt RLE (only `Format::Rle`).
    pub broken: Option<usize>,
    /// Values stored for physical slice k (row-major); `None`: mixed pattern.
    pub values: Option<fn(&Spec, usize) -> Vec<i32>>,
    pub tag: &'static str,
}

impl Spec {
    pub fn ct(n: usize) -> Self {
        Self {
            n,
            rows: 17,
            cols: 21,
            alloc: 16,
            stored: 12,
            signed: true,
            slope: 1.0,
            intercept: -1024.0,
            padding: Some((-2048, -2000)),
            mono1: false,
            format: Format::Native,
            sx: 0.7,
            sy: 0.9,
            xdir: [1.0, 0.0, 0.0],
            ydir: [0.0, 1.0, 0.0],
            origin: [-100.5, 20.25, 7.0],
            spacing: 2.5,
            shear: [0.0; 3],
            offsets: None,
            order: FileOrder::Forward,
            study: 1,
            series: 1,
            frame_of_ref: Some(1),
            rescale: true,
            per_slice: None,
            tweak: None,
            broken: None,
            values: None,
            tag: "ct",
        }
    }

    pub fn normal(&self) -> [f64; 3] {
        let (x, y) = (self.xdir, self.ydir);
        [
            x[1] * y[2] - x[2] * y[1],
            x[2] * y[0] - x[0] * y[2],
            x[0] * y[1] - x[1] * y[0],
        ]
    }

    pub fn offset(&self, k: usize) -> f64 {
        match &self.offsets {
            Some(o) => o[k],
            None => k as f64 * self.spacing,
        }
    }

    /// ImagePositionPatient of physical slice k.
    pub fn ipp(&self, k: usize) -> [f64; 3] {
        let n = self.normal();
        let off = self.offset(k);
        let kf = k as f64;
        [
            self.origin[0] + n[0] * off + self.shear[0] * kf,
            self.origin[1] + n[1] * off + self.shear[1] * kf,
            self.origin[2] + n[2] * off + self.shear[2] * kf,
        ]
    }

    /// File index f → physical slice k.
    pub fn phys_of_file(&self, f: usize) -> usize {
        match self.order {
            FileOrder::Forward => f,
            FileOrder::Reverse => self.n - 1 - f,
            FileOrder::Shuffled => {
                // Deterministic real permutation: sorts file indices by a hash key.
                let mut idx: Vec<usize> = (0..self.n).collect();
                idx.sort_by_key(|&i| (i as u32).wrapping_mul(2654435761).rotate_left(13) ^ 0x9E37);
                idx[f]
            }
        }
    }

    pub fn range(&self) -> (i32, i32) {
        if self.signed {
            (
                -(1i32 << (self.stored - 1)),
                (1i32 << (self.stored - 1)) - 1,
            )
        } else {
            (0, (1i32 << self.stored) - 1)
        }
    }

    pub fn calibration(&self, k: usize) -> (f64, f64) {
        self.per_slice
            .map_or((self.slope, self.intercept), |f| f(k))
    }

    /// Stored values (physical slice k): full range, padding boundaries and neighbors.
    pub fn stored_values(&self, k: usize) -> Vec<i32> {
        if let Some(f) = self.values {
            return f(self, k);
        }
        let (lo, hi) = self.range();
        let span = (hi - lo) as u32 + 1;
        let pad = self.padding;
        (0..u32::from(self.cols) * u32::from(self.rows))
            .map(|i| {
                let (x, y, z) = (i % u32::from(self.cols), i / u32::from(self.cols), k as u32);
                let h =
                    x.wrapping_mul(73856093) ^ y.wrapping_mul(19349663) ^ z.wrapping_mul(83492791);
                let h = h.wrapping_mul(2654435761) >> 8;
                match ((x + y + z) % 7, pad) {
                    (0, Some((a, b))) => [a, b][(h & 1) as usize],
                    (1, Some((a, _))) => (a - 1).max(lo),
                    (2, Some((_, b))) => (b + 1).min(hi),
                    (3, _) => [lo, hi][(h & 1) as usize],
                    _ => lo + (h % span) as i32,
                }
            })
            .collect()
    }

    /// Independent expected calibrated value (padding NaN).
    pub fn expected(&self, k: usize, i: usize) -> f64 {
        let v = self.stored_values(k)[i];
        if self.padding.is_some_and(|(a, b)| (a..=b).contains(&v)) {
            return f64::NAN;
        }
        let (s, c) = self.calibration(k);
        if self.rescale {
            f64::from(v) * s + c
        } else {
            f64::from(v)
        }
    }

    pub fn uid(&self, k: usize) -> String {
        format!("{BASE}.{}.{}.{k}", self.study, self.series)
    }

    pub fn file_bytes(&self, k: usize, instance: i64) -> Vec<u8> {
        let mut s = Synth::ct();
        s.shape(
            self.rows,
            self.cols,
            self.alloc,
            self.stored,
            u16::from(self.signed),
        );
        let ipp = self.ipp(k);
        let iop = [self.xdir, self.ydir].concat();
        s.ui(0x0020, 0x000D, &format!("{BASE}.{}", self.study))
            .ui(
                0x0020,
                0x000E,
                &format!("{BASE}.{}.{}", self.study, self.series),
            )
            .ui(0x0008, 0x0018, &self.uid(k))
            .ds(
                0x0020,
                0x0032,
                &format!("{}\\{}\\{}", ipp[0], ipp[1], ipp[2]),
            )
            .ds(
                0x0020,
                0x0037,
                &iop.iter()
                    .map(|v| v.to_string())
                    .collect::<Vec<_>>()
                    .join("\\"),
            )
            .is(0x0020, 0x0013, &instance.to_string())
            .ds(0x0028, 0x0030, &format!("{}\\{}", self.sy, self.sx))
            .cs(
                0x0028,
                0x0004,
                if self.mono1 {
                    "MONOCHROME1"
                } else {
                    "MONOCHROME2"
                },
            );
        if let Some(f) = self.frame_of_ref {
            s.ui(0x0020, 0x0052, &format!("{BASE}.{}.F{f}", self.study));
        } else {
            s.remove(0x0020, 0x0052);
        }
        if self.rescale {
            let (sl, ic) = self.calibration(k);
            s.ds(0x0028, 0x1052, &ic.to_string())
                .ds(0x0028, 0x1053, &sl.to_string());
        } else {
            s.remove(0x0028, 0x1052).remove(0x0028, 0x1053);
        }
        if let Some((lo, hi)) = self.padding {
            if self.signed {
                s.ss(0x0028, 0x0120, lo as i16);
            } else {
                s.us(0x0028, 0x0120, lo as u16);
            }
            if hi != lo {
                if self.signed {
                    s.ss(0x0028, 0x0121, hi as i16);
                } else {
                    s.us(0x0028, 0x0121, hi as u16);
                }
            }
        }
        let mask = |stored: u16| {
            if stored >= 16 {
                u16::MAX
            } else {
                (1u16 << stored) - 1
            }
        };
        let bytes: Vec<u8> = if self.alloc == 8 {
            self.stored_values(k)
                .iter()
                .map(|&v| if self.signed { v as i8 as u8 } else { v as u8 })
                .collect()
        } else {
            self.stored_values(k)
                .iter()
                .flat_map(|&v| {
                    let raw = if self.signed {
                        (v as i16 as u16) & mask(self.stored)
                    } else {
                        v as u16
                    };
                    raw.to_le_bytes()
                })
                .collect()
        };
        if self.alloc == 8 {
            s.pixel_ob(bytes);
        } else {
            s.pixel_ow(bytes);
        }
        if let Some(t) = self.tweak {
            t(k, &mut s);
        }
        match self.format {
            Format::Native => {}
            Format::Rle => {
                s.rle(self.broken == Some(k));
            }
            Format::JpegLs => {
                s.jpeg_lossless_native(false);
            }
        }
        s.build()
    }

    /// Writes files under `dir/<tag>`; file paths are in file index order.
    pub fn write(&self, dir: &Path) -> Vec<PathBuf> {
        let sub = dir.join(format!("s{}-{}", self.study, self.series));
        std::fs::create_dir_all(&sub).expect("mkdir");
        (0..self.n)
            .map(|f| {
                let k = self.phys_of_file(f);
                // InstanceNumber deliberately unrelated to physical position: file order + 1.
                let p = sub.join(format!("{}-{f:04}.dcm", self.tag));
                std::fs::write(&p, self.file_bytes(k, f as i64 + 1)).expect("write");
                p
            })
            .collect()
    }
}

pub fn manager(mib: u32) -> Arc<ResourceManager> {
    ResourceManager::new(ResourceLimits::new(ByteCount::mib(mib)))
}

pub fn scan(dir: &Path) -> Arc<StudyIndex> {
    let e = IndexEngine::new(ScanOptions {
        workers: 2,
        ..Default::default()
    })
    .expect("index engine");
    let r = e.scan(ScanRequest::directory(dir, true)).expect("tarama");
    Arc::new(r.index)
}

/// All candidates in the index (deterministic order).
pub fn keys(index: &StudyIndex) -> Vec<SeriesRef> {
    lean_series_volume::candidates(index)
}

/// Candidate keys for the given SeriesInstanceUID suffix (`study.series`).
pub fn keys_of(index: &StudyIndex, study: u32, series: u32) -> Vec<SeriesRef> {
    let want = format!("{BASE}.{study}.{series}");
    keys(index)
        .into_iter()
        .filter(|k| k.series.uid() == Some(want.as_str()))
        .collect()
}

pub fn only_key(index: &StudyIndex, study: u32, series: u32) -> SeriesRef {
    let v = keys_of(index, study, series);
    assert_eq!(v.len(), 1, "one candidate expected: {}", v.len());
    v.into_iter().next().unwrap()
}

pub fn reserved(m: &ResourceManager) -> u64 {
    m.snapshot().reserved.as_bytes()
}
