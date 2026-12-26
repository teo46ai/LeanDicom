//! Streaming file discovery. Paths are not collected all at once: folder by folder they are read,
//! and files are passed to `sink` as they are found. Memory: folder stack + entries of the widest
//! single folder.
//!
//! Policy:
//! - Extension is for PRIORITY only (`.dcm`/`.dicom`/`.dic`/no extension/numeric first); a file is
//!   processed whatever its extension. If `skip_extensions` is given (default empty), those are
//!   explicitly skipped.
//! - Symlinks and Windows junction/reparse points are not followed by default and are reported.
//!   When following is enabled, loops are blocked by the canonical folder set.
//! - Unreadable folders, vanished files and access errors are reported; discovery continues.
//! - Paths are carried as `Path`/`PathBuf`; they are not converted to UTF-8.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::diagnostics::IssueKind;

pub(crate) struct Found {
    pub path: PathBuf,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

pub(crate) enum Event {
    File(Found),
    Problem(PathBuf, IssueKind),
}

#[derive(Clone)]
pub(crate) struct WalkOptions {
    pub recursive: bool,
    pub follow_links: bool,
    pub skip_extensions: Vec<OsString>,
    pub max_depth: u32,
}

#[derive(Clone)]
pub(crate) struct Root {
    pub path: PathBuf,
    pub is_dir: bool,
}

/// Canonical path; on Windows the `\\?\` prefix is removed (for short paths).
fn display_canonical(p: &Path) -> PathBuf {
    let s = p.as_os_str().to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\")
        && !rest.starts_with("UNC\\")
        && rest.len() < 240
        && rest.as_bytes().get(1) == Some(&b':')
    {
        return PathBuf::from(rest);
    }
    p.to_path_buf()
}

fn is_link(md: &fs::Metadata) -> bool {
    if md.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT: junctions, symlinks, cloud placeholders.
        if md.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    false
}

/// Normalizes inputs: canonical path; duplicates and inputs covered by another input are dropped.
/// Result is independent of input order (sorted by path). A missing input is reported as an issue.
pub(crate) fn normalize_roots(
    inputs: &[PathBuf],
    recursive: bool,
    follow_links: bool,
    problems: &mut dyn FnMut(PathBuf, IssueKind),
) -> Vec<Root> {
    let mut roots: Vec<Root> = Vec::new();
    for input in inputs {
        let md = match fs::symlink_metadata(input) {
            Ok(m) => m,
            Err(e) => {
                problems(input.clone(), IssueKind::Io(e.kind()));
                continue;
            }
        };
        if is_link(&md) && !follow_links {
            problems(input.clone(), IssueKind::LinkSkipped);
            continue;
        }
        let canon = match fs::canonicalize(input) {
            Ok(c) => display_canonical(&c),
            Err(e) => {
                problems(input.clone(), IssueKind::Io(e.kind()));
                continue;
            }
        };
        let is_dir = fs::metadata(&canon)
            .map(|m| m.is_dir())
            .unwrap_or(md.is_dir());
        roots.push(Root {
            path: canon,
            is_dir,
        });
    }
    roots.sort_by(|a, b| a.path.cmp(&b.path));
    roots.dedup_by(|a, b| a.path == b.path);

    let dirs: HashSet<PathBuf> = roots
        .iter()
        .filter(|r| r.is_dir)
        .map(|r| r.path.clone())
        .collect();
    roots
        .into_iter()
        .filter(|r| {
            let covered = if recursive {
                r.path.ancestors().skip(1).any(|a| dirs.contains(a))
            } else {
                // A non-recursive folder covers only its direct child FILES.
                !r.is_dir && r.path.parent().is_some_and(|p| dirs.contains(p))
            };
            !covered
        })
        .collect()
}

fn priority(name: &OsStr) -> u8 {
    let p = Path::new(name);
    match p
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
    {
        None => 0,
        Some(e) if matches!(e.as_str(), "dcm" | "dicom" | "dic") => 0,
        Some(e) if e.bytes().all(|b| b.is_ascii_digit()) => 0,
        Some(_) => 1,
    }
}

fn skipped(name: &OsStr, skip: &[OsString]) -> bool {
    Path::new(name).extension().is_some_and(|e| {
        let e = e.to_string_lossy().to_ascii_lowercase();
        skip.iter()
            .any(|s| s.to_string_lossy().to_ascii_lowercase() == e)
    })
}

struct Entry {
    name: OsString,
    path: PathBuf,
    kind: Kind,
    md: Option<fs::Metadata>,
}

enum Kind {
    File,
    Dir,
    Link,
    Other,
}

fn read_dir_entries(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir)? {
        let Ok(e) = e else { continue };
        let md = e.metadata().ok();
        let kind = match (e.file_type(), &md) {
            (Ok(t), _) if t.is_symlink() => Kind::Link,
            (_, Some(m)) if is_link(m) => Kind::Link,
            (Ok(t), _) if t.is_dir() => Kind::Dir,
            (Ok(t), _) if t.is_file() => Kind::File,
            _ => Kind::Other,
        };
        out.push(Entry {
            name: e.file_name(),
            path: e.path(),
            kind,
            md,
        });
    }
    Ok(out)
}

/// Walks the roots. If `emit` returns `Break` (cancel/limit), it stops immediately.
pub(crate) fn walk(
    roots: &[Root],
    opts: &WalkOptions,
    emit: &mut dyn FnMut(Event) -> ControlFlow<()>,
) {
    let mut visited: HashSet<PathBuf> = HashSet::new();
    for root in roots {
        if !root.is_dir {
            let md = fs::metadata(&root.path).ok();
            let f = Found {
                path: root.path.clone(),
                size: md.as_ref().map_or(0, fs::Metadata::len),
                modified: md.and_then(|m| m.modified().ok()),
            };
            if emit(Event::File(f)).is_break() {
                return;
            }
            continue;
        }
        let mut stack: Vec<(PathBuf, u32)> = vec![(root.path.clone(), 0)];
        while let Some((dir, depth)) = stack.pop() {
            if opts.follow_links
                && let Ok(c) = fs::canonicalize(&dir)
                && !visited.insert(c)
            {
                continue; // loop or repeat
            }
            let mut entries = match read_dir_entries(&dir) {
                Ok(e) => e,
                Err(e) => {
                    if emit(Event::Problem(
                        dir,
                        IssueKind::DirectoryUnreadable(e.kind()),
                    ))
                    .is_break()
                    {
                        return;
                    }
                    continue;
                }
            };
            entries.sort_by(|a, b| (priority(&a.name), &a.name).cmp(&(priority(&b.name), &b.name)));
            let mut subdirs: Vec<PathBuf> = Vec::new();
            for en in entries {
                let kind = match en.kind {
                    Kind::Link if opts.follow_links => match fs::metadata(&en.path) {
                        Ok(m) if m.is_dir() => Kind::Dir,
                        Ok(m) if m.is_file() => Kind::File,
                        _ => Kind::Other,
                    },
                    Kind::Link => {
                        if emit(Event::Problem(en.path, IssueKind::LinkSkipped)).is_break() {
                            return;
                        }
                        continue;
                    }
                    k => k,
                };
                match kind {
                    Kind::File => {
                        if skipped(&en.name, &opts.skip_extensions) {
                            if emit(Event::Problem(en.path, IssueKind::ExtensionSkipped)).is_break()
                            {
                                return;
                            }
                            continue;
                        }
                        let f = Found {
                            size: en.md.as_ref().map_or(0, fs::Metadata::len),
                            modified: en.md.as_ref().and_then(|m| m.modified().ok()),
                            path: en.path,
                        };
                        if emit(Event::File(f)).is_break() {
                            return;
                        }
                    }
                    Kind::Dir if opts.recursive => subdirs.push(en.path),
                    _ => {}
                }
            }
            if depth + 1 > opts.max_depth {
                if !subdirs.is_empty()
                    && emit(Event::Problem(dir, IssueKind::DirectoryDepthLimit)).is_break()
                {
                    return;
                }
                continue;
            }
            // Push in reverse: so that the stack pops in alphabetical order.
            for d in subdirs.into_iter().rev() {
                stack.push((d, depth + 1));
            }
        }
    }
}
