//! Source and output protection of the audit. The input is only the single local folder given by
//! the user; links and junctions (reparse points) are not followed in any component. The output is
//! a direct NEW child of an existing local parent folder (`create_dir`, rejected on collision);
//! files are written with fixed names using `create_new`, and nothing is overwritten or deleted.
//! Error text contains no paths.
//!
//! Limitation: the safe std API cannot tell a network drive with a drive letter from a local disk,
//! and cannot strictly rule out a path change between check and use (a race). The usage guide
//! therefore requires a verified local folder; the re-check after creation only detects the race.

use std::path::{Component, Path, PathBuf, Prefix};

/// Fixed names of the output files. `DURUM.txt` (the status file) is written last: without it the
/// run is not complete.
pub const REPORT: &str = "RAPOR.txt";
pub const JSON: &str = "audit.json";
pub const SHARE: &str = "PAYLASIM_OZETI.txt";
pub const STATUS: &str = "DURUM.txt";
/// The marker file the user creates in the output folder to cancel.
pub const STOP: &str = "DUR";

#[derive(Debug, PartialEq, Eq)]
pub enum OutError {
    /// Usage / parameter error (exit code 2).
    Usage(&'static str),
    /// Run error (exit code 1).
    Io(&'static str),
}

/// Only an absolute or relative local path of the form `C:\...`, without `..` / `.` and without an
/// ADS (`:`).
fn plain_local(path: &Path) -> Result<PathBuf, &'static str> {
    let text = path.as_os_str().to_string_lossy();
    if text.is_empty() {
        return Err("the path is empty");
    }
    if text.starts_with(r"\\") || text.starts_with("//") {
        return Err("network, device and long path forms are not accepted");
    }
    // `Path::components` silently drops an intermediate `.` component; the raw text segments are
    // checked.
    if text.split(['\\', '/']).any(|seg| seg == "." || seg == "..")
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err("'.' and '..' are not accepted in the path");
    }
    let abs = std::path::absolute(path).map_err(|_| "the path is invalid")?;
    let mut comps = abs.components();
    match comps.next() {
        Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)) => {}
        _ => return Err("only a path on a local drive with a drive letter is accepted"),
    }
    for c in comps {
        if let Component::Normal(n) = c {
            let n = n.to_string_lossy();
            // A second ':' is an alternate data stream (ADS); not allowed.
            if n.contains(':') {
                return Err("':' (alternate data stream) is not accepted in the path");
            }
        }
    }
    Ok(abs)
}

fn is_reparse(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

/// From the drive root down to the path, every existing component must be a real folder (no link or
/// junction).
fn no_links_up_to(path: &Path) -> Result<(), &'static str> {
    let mut acc = PathBuf::new();
    for (i, c) in path.components().enumerate() {
        acc.push(c);
        if i < 2 {
            continue; // prefix and root
        }
        let meta = std::fs::symlink_metadata(&acc).map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => "no permission to access a path component",
            _ => "the path was not found",
        })?;
        if is_reparse(&meta) {
            return Err("the path contains a link or junction; give the real folder");
        }
        if !meta.is_dir() {
            return Err("a path component is not a folder");
        }
    }
    Ok(())
}

fn lower(p: &Path) -> Vec<String> {
    p.components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect()
}

/// Whether `inner` is the same as or below `outer` (case-insensitive, component by component).
fn within(inner: &Path, outer: &Path) -> bool {
    let (i, o) = (lower(inner), lower(outer));
    i.len() >= o.len() && i[..o.len()] == o[..]
}

/// Validates the input folder. Returns: (absolute path to scan, canonical path for comparison).
pub fn input(path: &Path) -> Result<(PathBuf, PathBuf), &'static str> {
    let abs = plain_local(path)?;
    if abs.components().count() <= 2 {
        return Err("a drive root cannot be the input; give a subfolder");
    }
    no_links_up_to(&abs)?;
    std::fs::read_dir(&abs).map_err(|_| "the input folder could not be read")?;
    let canon =
        std::fs::canonicalize(&abs).map_err(|_| "the input folder could not be resolved")?;
    Ok((abs, canon))
}

const RESERVED: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];

fn valid_name(name: &str) -> bool {
    if name.is_empty() || name.ends_with('.') || name.ends_with(' ') || name.starts_with(' ') {
        return false;
    }
    if name
        .chars()
        .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
    {
        return false;
    }
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let device = RESERVED.contains(&stem.as_str())
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    !device
}

/// Creates the new output folder; the input or anything below it, an existing item, a link and an
/// ambiguous name are rejected.
pub fn output(path: &Path, input_canon: &Path) -> Result<PathBuf, OutError> {
    let abs = plain_local(path).map_err(OutError::Usage)?;
    let name = abs
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(OutError::Usage("the output folder name is invalid"))?;
    if !valid_name(name) {
        return Err(OutError::Usage(
            "the output folder name is invalid or reserved",
        ));
    }
    let parent = abs.parent().ok_or(OutError::Usage(
        "the parent of the output folder does not exist",
    ))?;
    no_links_up_to(parent).map_err(|_| {
        OutError::Usage(
            "the parent of the output folder must be an existing local folder without \
                         links",
        )
    })?;
    let parent_canon = std::fs::canonicalize(parent)
        .map_err(|_| OutError::Usage("the parent of the output folder could not be resolved"))?;
    let target = parent_canon.join(name);
    if within(&target, input_canon) || within(input_canon, &target) {
        return Err(OutError::Usage(
            "the output cannot be inside the input folder or the same as it",
        ));
    }
    match std::fs::symlink_metadata(&abs) {
        Ok(_) => {
            return Err(OutError::Usage(
                "the output target already exists; it is not overwritten, give a new name",
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(OutError::Usage("the output target could not be checked")),
    }
    // The real protection: atomic creation of a new folder (in a race the second call is rejected
    // here).
    std::fs::create_dir(&abs).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => OutError::Usage(
            "the output target already exists; it is not overwritten, give a new \
                             name",
        ),
        _ => OutError::Io("the output folder could not be created"),
    })?;
    // Re-check after creation (detects a racing path change; does not prevent it).
    let meta = std::fs::symlink_metadata(&abs).map_err(|_| {
        OutError::Io(
            "the output folder could not be \
                                                                  checked",
        )
    })?;
    let canon = std::fs::canonicalize(&abs).map_err(|_| {
        OutError::Io(
            "the output folder could not be \
                                                              resolved",
        )
    })?;
    if is_reparse(&meta)
        || !meta.is_dir()
        || within(&canon, input_canon)
        || lower(canon.parent().unwrap_or(&canon)) != lower(&parent_canon)
    {
        return Err(OutError::Io(
            "the path changed while the output folder was being created; stopped",
        ));
    }
    Ok(abs)
}

/// Temporary name of the completion marker (in the same new folder).
pub const STATUS_TMP: &str = "DURUM.yazim";

#[cfg(test)]
thread_local! {
    /// Test hook: writing the file with this name is cut short (a deterministic write error).
    pub static FAIL_WRITE: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

/// A new file with a fixed name; an existing file, a link or the output of another run is not
/// overwritten. The write is made durable with `sync_all`, and the file length must equal the bytes
/// written.
pub fn create_new(dir: &Path, name: &'static str, bytes: &[u8]) -> Result<(), &'static str> {
    use std::io::Write as _;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(name))
        .map_err(|_| "the output file could not be created")?;
    #[cfg(test)]
    if FAIL_WRITE.with(std::cell::Cell::get) == Some(name) {
        let _ = file.write_all(&bytes[..bytes.len() / 2]);
        return Err("the output file could not be written");
    }
    file.write_all(bytes)
        .and_then(|()| file.flush())
        .and_then(|()| file.sync_all())
        .map_err(|_| "the output file could not be written")?;
    let len = file
        .metadata()
        .map_err(|_| "the output file could not be checked")?
        .len();
    if len != bytes.len() as u64 {
        return Err("the output file was written incompletely");
    }
    Ok(())
}

/// Publishes the completion marker: a temporary file in the same folder is first written completely
/// and made durable, then linked as `DURUM.txt` with `hard_link` (which NEVER overwrites an
/// existing target). If links are not supported (an error other than `AlreadyExists`), it is
/// written directly with `create_new`. On both paths the content is read back and compared. The
/// temporary file is one this run created itself, and it is removed afterwards.
pub fn publish_status(dir: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    create_new(dir, STATUS_TMP, bytes)?;
    match std::fs::hard_link(dir.join(STATUS_TMP), dir.join(STATUS)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err("the completion marker already exists");
        }
        Err(_) => create_new(dir, STATUS, bytes)?,
    }
    let back =
        std::fs::read(dir.join(STATUS)).map_err(|_| "the completion marker could not be read")?;
    if back != bytes {
        return Err("the completion marker could not be verified");
    }
    let _ = std::fs::remove_file(dir.join(STATUS_TMP));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambiguous_paths_are_refused_before_touching_anything() {
        for bad in [
            r"\\server\share\x",
            r"\\?\C:\x",
            r"\\.\C:\x",
            r"C:\a\..\b",
            r"C:\a\.\b",
            r"C:\a\b:stream",
            "",
        ] {
            assert!(plain_local(Path::new(bad)).is_err(), "{bad}");
        }
        assert!(plain_local(Path::new(r"C:\a\b")).is_ok());
    }

    #[test]
    fn reserved_and_trailing_names_are_refused() {
        for bad in [
            "CON",
            "nul.txt",
            "COM1",
            "lpt9.json",
            "a.",
            "a ",
            "a:b",
            "a*b",
        ] {
            assert!(!valid_name(bad), "{bad}");
        }
        for ok in ["rapor-1", "output", "COM", "CONSOLE"] {
            assert!(valid_name(ok), "{ok}");
        }
    }

    #[test]
    fn containment_is_case_insensitive_and_component_wise() {
        assert!(within(Path::new(r"C:\Data\Sub"), Path::new(r"c:\data")));
        assert!(within(Path::new(r"C:\Data"), Path::new(r"C:\DATA")));
        assert!(!within(Path::new(r"C:\Data2"), Path::new(r"C:\Data")));
    }

    #[test]
    fn output_is_new_child_outside_input_and_never_overwrites() {
        let root = crate::demo::DemoDir::empty("lean-audit-guard").expect("temporary");
        let input_dir = root.path().join("girdi");
        std::fs::create_dir(&input_dir).unwrap();
        std::fs::write(input_dir.join("a.dcm"), b"x").unwrap();
        let (_, canon) = input(&input_dir).expect("girdi");
        // Inside the input, and the input itself, are rejected; nothing is created.
        assert!(matches!(
            output(&input_dir.join("rapor"), &canon),
            Err(OutError::Usage(_))
        ));
        assert!(!input_dir.join("rapor").exists());
        assert!(matches!(
            output(&input_dir, &canon),
            Err(OutError::Usage(_))
        ));
        // A new sibling folder is accepted; a second call on the same target is rejected.
        let out = output(&root.path().join("rapor"), &canon).expect("output");
        assert!(matches!(output(&out, &canon), Err(OutError::Usage(_))));
        create_new(&out, REPORT, b"1").unwrap();
        assert!(create_new(&out, REPORT, b"2").is_err());
        assert_eq!(std::fs::read(out.join(REPORT)).unwrap(), b"1");
        // A parent folder that does not exist is rejected.
        assert!(output(&root.path().join("yok").join("rapor"), &canon).is_err());
        assert!(!root.path().join("yok").exists());
    }
}
