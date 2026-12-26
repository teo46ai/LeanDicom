//! Shared test infrastructure. The synthetic DICOM writer is REUSED from the `lean-dicom` tests
//! (not copied).
#![allow(dead_code)]

#[path = "../../../lean-dicom/tests/support/mod.rs"]
pub mod synth;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub use lean_index::*;
pub use synth::Synth;

static NEXT: AtomicU32 = AtomicU32::new(0);

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "lean-index-test-{}-{}-{tag}",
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

const BASE: &str = "1.2.826.0.1.3680043.10.999";

/// Axial CT slice: Study `st`, Series `se`, instance `n`, z position `z` (mm).
pub fn slice(st: u32, se: u32, n: i64, z: f64) -> Synth {
    let mut s = Synth::ct();
    s.ui(0x0020, 0x000D, &format!("{BASE}.{st}"))
        .ui(0x0020, 0x000E, &format!("{BASE}.{st}.{se}"))
        .ui(0x0008, 0x0018, &format!("{BASE}.{st}.{se}.{n}"))
        .ui(0x0020, 0x0052, &format!("{BASE}.{st}.99"))
        .is(0x0020, 0x0013, &n.to_string())
        .ds(0x0020, 0x0032, &format!("0\\0\\{z}"))
        .ds(0x0020, 0x0037, "1\\0\\0\\0\\1\\0")
        .ds(0x0028, 0x0030, "0.5\\0.5");
    s
}

pub fn set_ipp(s: &mut Synth, p: [f64; 3]) {
    s.ds(0x0020, 0x0032, &format!("{}\\{}\\{}", p[0], p[1], p[2]));
}

pub fn set_iop(s: &mut Synth, o: [f64; 6]) {
    s.ds(0x0020, 0x0037, &o.map(|v| v.to_string()).join("\\"));
}

/// Writes regular axial stack files with n slices (path list).
pub fn write_stack(d: &TempDir, dir: &str, st: u32, se: u32, n: i64, step: f64) -> Vec<PathBuf> {
    (0..n)
        .map(|i| {
            d.write(
                &format!("{dir}/{i:04}.dcm"),
                &slice(st, se, i + 1, i as f64 * step).build(),
            )
        })
        .collect()
}

pub fn engine(workers: usize) -> IndexEngine {
    IndexEngine::new(ScanOptions {
        workers,
        ..Default::default()
    })
    .expect("engine")
}

pub fn scan_dir(d: &TempDir, workers: usize) -> ScanReport {
    engine(workers)
        .scan(ScanRequest::directory(d.path(), true))
        .expect("scan")
}

/// Join with timeout, so a deadlock test does not hang.
pub fn join_timeout(h: ScanHandle, secs: u64) -> ScanReport {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(h.join());
    });
    rx.recv_timeout(Duration::from_secs(secs))
        .expect("scan timeout: possible deadlock")
        .expect("join")
}

/// Gate: `wait` blocks until it is opened. Controlled synchronization instead of random sleep.
#[derive(Clone, Default)]
pub struct Gate(Arc<(Mutex<(bool, u32)>, Condvar)>);

impl Gate {
    pub fn new() -> Self {
        Self::default()
    }
    /// Increments the count of entering threads and waits until the gate opens (at most 20 s).
    pub fn enter_and_wait(&self) {
        let (m, cv) = &*self.0;
        let mut g = m.lock().unwrap();
        g.1 += 1;
        cv.notify_all();
        let _ = cv
            .wait_timeout_while(g, Duration::from_secs(20), |g| !g.0)
            .unwrap();
    }
    /// Waits until at least `n` threads have entered.
    pub fn wait_entered(&self, n: u32) -> bool {
        let (m, cv) = &*self.0;
        let g = m.lock().unwrap();
        !cv.wait_timeout_while(g, Duration::from_secs(20), |g| g.1 < n)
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

pub fn index_paths(r: &ScanReport) -> Vec<String> {
    r.index
        .sources
        .iter()
        .map(|s| s.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}
