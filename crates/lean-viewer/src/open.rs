//! Opening a folder: a single scan thread, the latest selection wins, and it can be cancelled. File
//! system access and scanning do not happen on the UI thread. Error texts contain no paths.

use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_index::{CancellationToken, IndexEngine, ScanOptions, ScanRequest};
use lean_resources::ResourceManager;

use crate::catalog::{self, Catalog};
use crate::demo::DemoDir;
use crate::job::Latest;

pub enum Source {
    Demo,
    Folder(Vec<Root>),
}

/// A folder to scan and its scope. The scope belongs to the root: a folder opened deep does not
/// lose its subfolders when it is scanned together with another one opened without subfolders, and
/// the other one does not become deep either.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Root {
    pub path: PathBuf,
    /// Subfolders are scanned too.
    pub deep: bool,
}

impl Root {
    pub fn covers(&self, other: &Self) -> bool {
        (self.deep || !other.deep) && covers(&self.path, &other.path, self.deep)
    }
}

pub struct Job {
    pub generation: u64,
    pub source: Source,
    pub token: CancellationToken,
}

pub struct Opened {
    pub catalog: Catalog,
    /// Owner of the demo files; `None` for a local folder (nothing is deleted).
    pub files: Option<Arc<DemoDir>>,
    /// The canonical roots that were scanned (demo: empty).
    pub roots: Vec<Root>,
    /// Reason for the skipped inputs (contains no path).
    pub skipped: Option<&'static str>,
}

pub enum OpenEvent {
    Progress {
        generation: u64,
        discovered: u64,
        processed: u64,
    },
    Done {
        generation: u64,
        /// `Ok(None)`: cancelled.
        result: Result<Option<Opened>, String>,
    },
}

/// One or more local inputs (the same drop, Browse, the path field, `--open`). Every input is
/// checked separately; a dropped DICOM file is opened with its own folder (C++ `openPath` discovers
/// sibling files). Invalid inputs are skipped and the first reason is returned; if there is no
/// valid root at all, it is an error. Roots are canonical, without duplicates and sorted.
pub fn validate_all(wanted: &[Root]) -> Result<(Vec<Root>, Option<&'static str>), &'static str> {
    if wanted.is_empty() {
        return Err("Select or drop a folder");
    }
    let mut roots: Vec<Root> = Vec::new();
    let mut skipped = None;
    for w in wanted {
        let dir = match std::fs::metadata(&w.path) {
            Ok(m) if m.is_file() => match w.path.parent() {
                Some(parent) => validate_one(parent),
                None => Err("The folder path is invalid"),
            },
            _ => validate_one(&w.path),
        };
        match dir.map(|d| canonical(&d)) {
            Ok(path) => match roots.iter_mut().find(|r| r.path == path) {
                Some(r) => r.deep |= w.deep,
                None => roots.push(Root { path, deep: w.deep }),
            },
            Err(e) => {
                skipped.get_or_insert(e);
            }
        }
    }
    if roots.is_empty() {
        return Err(skipped.unwrap_or("The folder was not found"));
    }
    roots.sort();
    Ok((roots, skipped))
}

/// The inputs of a single scan. If deep and shallow roots are mixed, only the shallow root's own
/// files are given: the scanner's scope choice is shared by all inputs.
fn inputs(roots: &[Root]) -> (Vec<PathBuf>, bool) {
    let deep = roots.iter().any(|r| r.deep);
    let mut out = Vec::new();
    for r in roots {
        match std::fs::read_dir(&r.path) {
            Ok(entries) if deep && !r.deep => out.extend(
                entries
                    .filter_map(Result::ok)
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                    .map(|e| e.path()),
            ),
            _ => out.push(r.path.clone()),
        }
    }
    (out, deep)
}

/// Canonical path (on Windows the `\\?\` prefix is dropped for a local drive); the absolute path if
/// it cannot be canonicalized.
pub fn canonical(path: &Path) -> PathBuf {
    let Ok(c) = std::fs::canonicalize(path) else {
        return path.to_path_buf();
    };
    let s = c.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => c,
    }
}

/// Does root `root` cover the folder `path` (including those below it if subfolder scanning is on).
pub fn covers(root: &Path, path: &Path, recursive: bool) -> bool {
    path == root || (recursive && path.starts_with(root))
}

/// A folder where the user keeps many unrelated things: a drive root, the user folder and, directly
/// below it (including those in OneDrive), desktop, documents and downloads. Looks only at the form
/// of the path.
pub fn broad(dir: &Path) -> bool {
    std::env::var_os("USERPROFILE").is_some_and(|h| broad_under(dir, Path::new(&h)))
        || dir.parent().is_none()
}

fn broad_under(dir: &Path, home: &Path) -> bool {
    let Some(up) = dir.parent() else {
        return true;
    };
    let name = |p: &Path| {
        p.file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().to_lowercase())
    };
    let same = |a: &Path, b: &Path| {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    };
    let cloud = |p: &Path| name(p).starts_with("onedrive");
    let shelf = [
        "desktop",
        "documents",
        "downloads",
        "pictures",
        "masaüstü",
        "belgeler",
        "indirilenler",
        "resimler",
    ];
    same(dir, home)
        || (same(up, home) && (shelf.contains(&name(dir).as_str()) || cloud(dir)))
        || (cloud(up)
            && up.parent().is_some_and(|p| same(p, home))
            && shelf.contains(&name(dir).as_str()))
}

/// Only a single real folder on a local drive. A mapped network drive letter CANNOT be told apart.
#[cfg(test)]
pub fn validate(paths: &[PathBuf]) -> Result<PathBuf, &'static str> {
    let [path] = paths else {
        return Err("Select or drop a single folder");
    };
    validate_one(path)
}

fn validate_one(path: &Path) -> Result<PathBuf, &'static str> {
    let path = std::path::absolute(path).map_err(|_| "The folder path is invalid")?;
    let local = matches!(
        path.components().next(),
        Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
    );
    if !local {
        return Err("Only folders on a local drive can be opened (network paths are not accepted)");
    }
    let meta = std::fs::symlink_metadata(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => "No permission to access the folder",
        _ => "The folder was not found",
    })?;
    if is_link(&meta) {
        return Err("Links and junctions are not followed; select the real folder");
    }
    if !meta.is_dir() {
        return Err("The selected item is not a folder; drop or select a folder");
    }
    std::fs::read_dir(&path)
        .map_err(|_| "The folder could not be read (permission or disk error)")?;
    Ok(path)
}

fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

/// `Ok(None)`: cancelled.
pub fn scan(
    dir: &Path,
    recursive: bool,
    synthetic: bool,
    token: &CancellationToken,
    manager: Option<Arc<ResourceManager>>,
    progress: impl FnMut(u64, u64),
) -> Result<Option<Catalog>, String> {
    scan_roots(
        &[dir.to_path_buf()],
        recursive,
        synthetic,
        token,
        manager,
        progress,
    )
}

/// Several roots in a single index (one budget, one thread pool; a covered root is eliminated in
/// the index).
pub fn scan_roots(
    dirs: &[PathBuf],
    recursive: bool,
    synthetic: bool,
    token: &CancellationToken,
    manager: Option<Arc<ResourceManager>>,
    mut progress: impl FnMut(u64, u64),
) -> Result<Option<Catalog>, String> {
    let engine = IndexEngine::new(ScanOptions {
        resources: manager,
        ..ScanOptions::default()
    })
    .map_err(|_| "The scan could not be started".to_string())?;
    let handle = engine
        .start_with_token(
            ScanRequest::inputs(dirs.iter().cloned(), recursive),
            token.clone(),
        )
        .map_err(|_| "The scan could not be started".to_string())?;
    // Completion is polled often (so that the first image is not delayed); progress is published
    // less often.
    let mut reported = Instant::now();
    while !handle.is_finished() {
        if reported.elapsed() >= Duration::from_millis(50) {
            let p = handle.progress();
            progress(p.discovered, p.processed);
            reported = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let report = handle
        .join()
        .map_err(|_| "The scan could not be completed".to_string())?;
    if token.is_cancelled() {
        return Ok(None);
    }
    Ok(catalog::build(report, synthetic, token))
}

fn open(
    job: &Job,
    manager: &Arc<ResourceManager>,
    progress: impl FnMut(u64, u64),
) -> Result<Option<Opened>, String> {
    let (roots, files, skipped) = match &job.source {
        Source::Demo => {
            let demo = DemoDir::create()
                .map_err(|_| "The synthetic demo could not be written".to_string())?;
            (
                vec![Root {
                    path: demo.path().to_path_buf(),
                    deep: false,
                }],
                Some(Arc::new(demo)),
                None,
            )
        }
        Source::Folder(wanted) => {
            let (roots, skipped) = validate_all(wanted)?;
            (roots, None, skipped)
        }
    };
    let (dirs, recursive) = inputs(&roots);
    let catalog = scan_roots(
        &dirs,
        recursive,
        files.is_some(),
        &job.token,
        Some(manager.clone()),
        progress,
    )?;
    let roots = if files.is_some() { Vec::new() } else { roots };
    Ok(catalog.map(|catalog| Opened {
        catalog,
        files,
        roots,
        skipped,
    }))
}

/// Returns when the queue closes.
pub fn run(queue: &Latest<Job>, manager: &Arc<ResourceManager>, publish: impl Fn(OpenEvent)) {
    while let Some(job) = queue.take() {
        let generation = job.generation;
        let result = if job.token.is_cancelled() {
            Ok(None)
        } else {
            open(&job, manager, |discovered, processed| {
                publish(OpenEvent::Progress {
                    generation,
                    discovered,
                    processed,
                });
            })
        };
        publish(OpenEvent::Done { generation, result });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(path: impl Into<PathBuf>) -> bool {
        validate(&[path.into()]).is_err()
    }

    #[test]
    fn a_file_on_the_desktop_does_not_scan_the_whole_desktop() {
        let home = Path::new(r"C:\Users\biri");
        for p in [
            r"C:\",
            r"C:\Users\biri",
            r"c:\users\BIRI\Desktop",
            r"C:\Users\biri\Downloads",
            r"C:\Users\biri\OneDrive",
            r"C:\Users\biri\OneDrive\Masaüstü",
        ] {
            assert!(broad_under(Path::new(p), home), "{p}");
        }
        for p in [
            r"C:\Users\biri\Desktop\tetkik",
            r"C:\Users\biri\OneDrive\Desktop\tetkik",
            r"D:\arsiv\Desktop",
            r"C:\data",
        ] {
            assert!(!broad_under(Path::new(p), home), "{p}");
        }
    }

    #[test]
    fn only_one_real_local_directory_is_accepted() {
        let base = DemoDir::create().expect("demo");
        let dir = base.path();
        assert_eq!(validate(&[dir.to_path_buf()]), Ok(dir.to_path_buf()));
        assert!(refused(dir.join("a000.dcm")), "dosya");
        assert!(refused(dir.join("yok")), "yok");
        assert!(refused(r"\\sunucu\paylasim\klasor"), "network");
        assert!(refused(r"\\?\UNC\sunucu\paylasim"), "long network");
        assert!(refused(r"\\.\PhysicalDrive0"), "device");
        assert!(
            validate(&[dir.to_path_buf(), dir.to_path_buf()]).is_err(),
            "multiple"
        );
    }

    /// Several inputs in the same drop; a file with its own folder; a duplicate root once; invalid
    /// ones skipped.
    #[test]
    fn several_inputs_are_accepted_together() {
        let base = DemoDir::create().expect("demo");
        let dir = base.path();
        let sub = dir.join("alt klasör ğüş");
        std::fs::create_dir(&sub).expect("alt");
        let deep = |path: PathBuf| Root { path, deep: true };
        let (roots, skipped) = validate_all(&[
            deep(sub.clone()),
            deep(dir.to_path_buf()),
            deep(dir.join("a000.dcm")),
            deep(dir.join("yok")),
        ])
        .expect("valid");
        assert_eq!(roots.len(), 2, "{roots:?}");
        assert!(roots.contains(&deep(canonical(dir))) && roots.contains(&deep(canonical(&sub))));
        assert!(skipped.is_some_and(|s| s.contains("not found")));
        assert!(covers(&canonical(dir), &canonical(&sub), true));
        assert!(!covers(&canonical(dir), &canonical(&sub), false));
        assert!(validate_all(&[deep(dir.join("yok"))]).is_err());
        assert!(validate_all(&[]).is_err());
    }

    /// A folder opened without subfolders, scanned together with one opened deep, neither drops the
    /// other's subfolders nor becomes deep itself.
    #[test]
    fn each_root_keeps_its_own_depth_in_one_scan() {
        let base = DemoDir::create().expect("demo");
        let at = |path: &Path, deep| Root {
            path: canonical(path),
            deep,
        };
        let (deep, flat) = (base.path().join("derin"), base.path().join("sig"));
        for dir in [&deep, &flat] {
            std::fs::create_dir_all(dir.join("alt")).expect("alt");
            std::fs::write(dir.join("ust.dcm"), b"x").expect("dosya");
            std::fs::write(dir.join("alt").join("ic.dcm"), b"x").expect("dosya");
        }
        let (dirs, recursive) = inputs(&[at(&deep, true), at(&flat, false)]);
        assert!(recursive);
        assert_eq!(
            dirs,
            [canonical(&deep), canonical(&flat).join("ust.dcm")],
            "only the shallow root's own file"
        );
        assert_eq!(
            inputs(&[at(&flat, false)]),
            (vec![canonical(&flat)], false),
            "shallow root only: the folder itself"
        );
        assert!(at(&deep, true).covers(&at(&deep, false)));
        assert!(at(&deep, true).covers(&at(&deep.join("alt"), true)));
        assert!(!at(&deep, false).covers(&at(&deep, true)));
        assert!(!at(&flat, true).covers(&at(&deep, false)));
        let (roots, _) = validate_all(&[at(&deep, false), at(&deep, true)]).expect("valid");
        assert_eq!(roots, [at(&deep, true)], "same root: the deep one applies");
    }

    #[cfg(windows)]
    #[test]
    fn junction_is_refused() {
        let base = DemoDir::create().expect("demo");
        let link = base.path().join("baglanti");
        let target = base.path().join("hedef");
        std::fs::create_dir(&target).expect("hedef");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .expect("mklink");
        assert!(made.status.success(), "the junction could not be created");
        assert!(refused(&link));
        std::fs::remove_dir(&link).expect("link");
        std::fs::remove_dir(&target).expect("hedef");
    }

    #[test]
    fn cancelled_scan_publishes_nothing() {
        let base = DemoDir::create().expect("demo");
        let token = CancellationToken::new();
        token.cancel();
        let got = scan(base.path(), false, true, &token, None, |_, _| {}).expect("tarama");
        assert!(got.is_none());
    }

    fn contents(dir: &Path) -> Vec<(std::ffi::OsString, Vec<u8>)> {
        let mut out: Vec<_> = std::fs::read_dir(dir)
            .expect("liste")
            .map(|e| {
                let e = e.expect("girdi");
                (e.file_name(), std::fs::read(e.path()).expect("oku"))
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn unicode_and_long_paths_open_and_inputs_stay_unchanged() {
        let base = DemoDir::create().expect("demo");
        let root = base.path().join("Örnek klasör %20 ığüşöç");
        let mut dir = root.clone();
        for i in 0..6 {
            dir = dir.join(format!("uzun-klasor-adi-{i}-abcdefghijklmnopqrstuvwxyz"));
        }
        std::fs::create_dir_all(&dir).expect("folder");
        assert!(dir.as_os_str().len() > 260, "long path");
        for e in std::fs::read_dir(base.path()).expect("liste") {
            let path = e.expect("girdi").path();
            if path.is_file() {
                std::fs::copy(&path, dir.join(path.file_name().expect("ad"))).expect("kopya");
            }
        }
        let before = contents(&dir);
        let valid = validate(std::slice::from_ref(&dir)).expect("valid");
        let got = scan(
            &valid,
            false,
            false,
            &CancellationToken::new(),
            None,
            |_, _| {},
        )
        .expect("tarama")
        .expect("not cancelled");
        let images: usize = got.studies.iter().map(|s| s.images()).sum();
        assert_eq!(images, before.len());
        assert!(got.partial.is_none());
        assert_eq!(contents(&dir), before, "the input changed");
        std::fs::remove_dir_all(&root).expect("its own folder");
    }

    #[test]
    fn tight_memory_budget_serialises_the_scan_without_losing_files() {
        let base = DemoDir::create().expect("demo");
        let files = std::fs::read_dir(base.path()).expect("liste").count();
        // A request larger than the cap is clamped to the cap: the scan proceeds in order and no
        // file is dropped.
        let manager = ResourceManager::new(lean_resources::ResourceLimits::new(
            lean_resources::ByteCount::new(64),
        ));
        let got = scan(
            base.path(),
            false,
            true,
            &CancellationToken::new(),
            Some(manager.clone()),
            |_, _| {},
        )
        .expect("tarama")
        .expect("not cancelled");
        assert_eq!(got.studies.iter().map(|s| s.images()).sum::<usize>(), files);
        let s = manager.snapshot();
        assert_eq!(s.active_reservations, 0);
        assert_eq!(s.waiting_jobs, 0);
    }
}
