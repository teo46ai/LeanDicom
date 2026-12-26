//! Shared test infrastructure. The synthetic DICOM writer of the `lean-dicom` tests is REUSED.
#![allow(dead_code)]

#[path = "../../../lean-dicom/tests/support/mod.rs"]
pub mod synth;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub use lean_decode::*;
pub use lean_resources::{ByteCount, ResourceLimits, ResourceManager, ResourcePriority as P};
pub use synth::Synth;
#[allow(unused_imports)]
pub use synth::jpeg;

static NEXT: AtomicU32 = AtomicU32::new(0);

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "lean-decode-test-{}-{}-{tag}",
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
    pub fn write(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let p = self.0.join(rel);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).expect("mkdir");
        }
        std::fs::write(&p, bytes).expect("write");
        p
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `bits`: 8 | 16; `signed`: PixelRepresentation. The pattern changes with `seed`.
pub fn dicom_bytes(rows: u16, cols: u16, bits: u16, signed: bool, seed: u16) -> Vec<u8> {
    let mut s = Synth::ct();
    s.shape(rows, cols, bits, bits, u16::from(signed));
    let n = usize::from(rows) * usize::from(cols);
    let uid = format!("1.2.826.0.1.3680043.10.999.1.{seed}.{rows}.{cols}");
    s.ui(0x0008, 0x0018, &uid);
    if bits == 16 {
        let px: Vec<u8> = (0..n)
            .flat_map(|i| {
                ((i as u16)
                    .wrapping_mul(31)
                    .wrapping_add(seed.wrapping_mul(977)))
                .to_le_bytes()
            })
            .collect();
        s.pixel_ow(px);
    } else {
        let px: Vec<u8> = (0..n)
            .map(|i| (i as u16).wrapping_mul(7).wrapping_add(seed) as u8)
            .collect();
        s.pixel_ob(px);
    }
    s.build()
}

pub fn write_img(
    d: &TempDir,
    name: &str,
    rows: u16,
    cols: u16,
    bits: u16,
    signed: bool,
    seed: u16,
) -> (PathBuf, SourceRevision) {
    let p = d.write(name, &dicom_bytes(rows, cols, bits, signed, seed));
    let rev = SourceRevision::probe(&p).expect("probe");
    (p, rev)
}

pub fn fr(path: &Path, rev: SourceRevision, series: u64) -> FrameRequest {
    FrameRequest::new(
        FrameKey::new(Arc::<Path>::from(path), 0, rev),
        SeriesTag(series),
    )
}

pub fn mgr(hard: ByteCount) -> Arc<ResourceManager> {
    ResourceManager::new(ResourceLimits::new(hard))
}

pub fn cfg() -> DecodeConfig {
    DecodeConfig::default()
}

pub fn wait(t: &DecodeTicket) -> DecodeOutcome {
    t.wait(Duration::from_secs(30))
        .expect("ticket timeout: possible deadlock")
}

pub fn until(mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !f() {
        assert!(Instant::now() < end, "the condition did not come true");
        std::thread::yield_now();
    }
}

/// Leak check: after all frames have been released, the manager must be at zero.
pub fn assert_released(m: &ResourceManager) {
    let s = m.snapshot();
    assert_eq!(s.reserved, ByteCount::ZERO, "leaked reservation");
    assert_eq!(s.allocated, ByteCount::ZERO, "leaked allocation");
    assert_eq!(s.active_reservations, 0);
    assert_eq!(s.waiting_jobs, 0);
}

/// A gate: `enter_and_wait` blocks until it is opened.
#[derive(Clone, Default)]
pub struct Gate(Arc<(Mutex<(bool, u32)>, Condvar)>);

impl Gate {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn enter_and_wait(&self) {
        let (m, cv) = &*self.0;
        let mut g = m.lock().unwrap();
        g.1 += 1;
        cv.notify_all();
        let _ = cv
            .wait_timeout_while(g, Duration::from_secs(30), |g| !g.0)
            .unwrap();
    }
    pub fn wait_entered(&self, n: u32) -> bool {
        let (m, cv) = &*self.0;
        let g = m.lock().unwrap();
        !cv.wait_timeout_while(g, Duration::from_secs(30), |g| g.1 < n)
            .unwrap()
            .1
            .timed_out()
    }
    pub fn open(&self) {
        let (m, cv) = &*self.0;
        m.lock().unwrap().0 = true;
        cv.notify_all();
    }
}

/// Applies the gate only to the path `only`; the others pass. Records the order.
pub fn gate_hook(
    gate: Gate,
    only: Option<PathBuf>,
    log: Arc<Mutex<Vec<PathBuf>>>,
) -> Arc<dyn Fn(&Path) + Send + Sync> {
    Arc::new(move |p: &Path| {
        log.lock().unwrap().push(p.to_path_buf());
        if only.as_deref().is_none_or(|o| o == p) {
            gate.enter_and_wait();
        }
    })
}

pub fn engine_with(m: &Arc<ResourceManager>, c: DecodeConfig) -> Engine {
    Engine::new(c, m.clone()).expect("engine")
}
