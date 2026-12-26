//! Synthetic DICOM demo data: written to a temporary folder and deleted at shutdown. It contains no
//! patient data.

use std::collections::hash_map::DefaultHasher;
use std::hash::Hasher;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

// The existing fixture generator of the repository (test support) is reused.
#[path = "../../lean-dicom/tests/support/mod.rs"]
pub(crate) mod support;

pub const SLICES: usize = 40;
pub const SMALL: u16 = 512;
pub const LARGE: u16 = 2048;

/// Stored values: HU = stored − 1024.
fn pixel(x: u32, y: u32, n: u32, slice: u32) -> u16 {
    let (fx, fy) = (x * 512 / n, y * 512 / n);
    let hu: i32 = if (fx < 24 && fy < 24) || (fx >= 488 && fy < 12) {
        3000 // white corner markers: a square at the top left, a horizontal bar at the top right
    } else if fx < 12 && fy >= 488 {
        -1024 + 2000 // bottom left: mid gray
    } else if (440..472).contains(&fy) && (64..448).contains(&fx) {
        -1024 + ((fx - 64) / 48) as i32 * 300 // 8 gray steps
    } else if (400..424).contains(&fy) && (64..448).contains(&fx) {
        if x.is_multiple_of(2) { 1000 } else { -1000 } // 1-pixel lines
    } else {
        let (dx, dy) = (i64::from(fx) - 256, i64::from(fy) - 220);
        let radius = 90 + i64::from((slice * 3) % 60);
        let square = (170..210).contains(&fx) && (150..190 + slice % 20).contains(&fy);
        if square {
            700
        } else if (i64::from(fx) - 310).pow(2) + (i64::from(fy) - 260).pow(2) < 24 * 24 {
            -800
        } else if dx * dx + dy * dy < radius * radius {
            40
        } else {
            -1000
        }
    };
    (hu + 1024).clamp(0, 4095) as u16
}

fn file(series: u8, slice: u32, n: u16) -> Vec<u8> {
    let mut s = support::Synth::ct();
    s.shape(n, n, 16, 16, 0);
    let root = "1.2.826.0.1.3680043.10.999.8";
    s.ui(0x0008, 0x0018, &format!("{root}.{series}.{}", slice + 1))
        .ui(0x0020, 0x000D, root)
        .ui(0x0020, 0x000E, &format!("{root}.{series}"))
        .ui(0x0020, 0x0052, &format!("{root}.0"))
        .is(0x0020, 0x0011, &series.to_string())
        .is(0x0020, 0x0013, &(slice + 1).to_string())
        .ds(0x0020, 0x0032, &format!("-100\\-100\\{}", slice * 2))
        .ds(0x0028, 0x0030, "0.5\\0.5")
        .ds(0x0028, 0x1050, "40")
        .ds(0x0028, 0x1051, "400");
    let n32 = u32::from(n);
    let pixels = (0..n32)
        .flat_map(|y| (0..n32).flat_map(move |x| pixel(x, y, n32, slice).to_le_bytes()))
        .collect();
    s.pixel_ow(pixels);
    s.build()
}

/// Deletes only the files it created itself and whose content has not changed. The only
/// constructors are `create` / `create_in`: a user folder cannot be given to this type.
pub struct DemoDir {
    dir: PathBuf,
    /// Created files: (name, length, content digest).
    owned: Vec<(String, u64, u64)>,
    /// Created subfolders.
    dirs: Vec<String>,
}

/// For telling apart accidental collisions and changes; not cryptographic.
fn digest(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    h.write(bytes);
    h.finish()
}

/// Maximum number of names to try on a collision.
const ATTEMPTS: u32 = 32;

impl DemoDir {
    pub fn create() -> std::io::Result<Self> {
        let mut this = Self::claim(&std::env::temp_dir(), "lean-viewer-demo")?;
        for i in 0..SLICES as u32 {
            this.add(&format!("a{i:03}.dcm"), &file(1, i, SMALL))?;
        }
        for i in 0..3 {
            this.add(&format!("b{i:03}.dcm"), &file(2, i, LARGE))?;
        }
        Ok(this)
    }

    /// A new folder that belongs only to us: no existing folder is ever adopted.
    fn claim(base: &Path, prefix: &str) -> std::io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let mut last = None;
        for _ in 0..ATTEMPTS {
            let dir = base.join(format!(
                "{prefix}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&dir) {
                Ok(()) => {
                    return Ok(Self {
                        dir,
                        owned: Vec::new(),
                        dirs: Vec::new(),
                    });
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => last = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last.unwrap_or_else(|| ErrorKind::AlreadyExists.into()))
    }

    /// A new, empty temporary folder that belongs only to us.
    pub fn empty(prefix: &str) -> std::io::Result<Self> {
        Self::claim(&std::env::temp_dir(), prefix)
    }

    pub fn subdir(&mut self, name: &str) -> std::io::Result<()> {
        std::fs::create_dir(self.dir.join(name))?;
        self.dirs.push(name.to_string());
        Ok(())
    }

    /// Writes the file with `create_new`; never overwrites an existing one. A write that was cut
    /// short is rolled back.
    pub fn add(&mut self, name: &str, bytes: &[u8]) -> std::io::Result<()> {
        let path = self.dir.join(name);
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        if let Err(e) = f.write_all(bytes) {
            drop(f);
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        self.owned
            .push((name.to_string(), bytes.len() as u64, digest(bytes)));
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for DemoDir {
    fn drop(&mut self) {
        // Reads files: must not be dropped on the UI thread.
        for (name, len, sum) in &self.owned {
            let path = self.dir.join(name);
            // An object that has become a link, or whose size or content has changed, is left
            // alone.
            let ours = std::fs::symlink_metadata(&path)
                .is_ok_and(|m| m.file_type().is_file() && m.len() == *len)
                && std::fs::read(&path).is_ok_and(|b| digest(&b) == *sum);
            if ours {
                let _ = std::fs::remove_file(&path);
            }
        }
        for name in &self.dirs {
            let _ = std::fs::remove_dir(self.dir.join(name));
        }
        // Fails if the folder is not empty (foreign content), and the folder stays.
        let _ = std::fs::remove_dir(&self.dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_one_instance_leaves_the_others_files() {
        let first = DemoDir::create().expect("ilk");
        let second = DemoDir::create().expect("ikinci");
        assert_ne!(first.path(), second.path());
        let gone = first.path().to_path_buf();
        drop(first);
        assert!(!gone.exists());
        let kept = std::fs::read_dir(second.path()).expect("folder").count();
        assert_eq!(kept, SLICES + 3);
    }

    #[test]
    fn drop_keeps_foreign_and_modified_files() {
        let demo = DemoDir::create().expect("demo");
        let dir = demo.path().to_path_buf();
        let foreign = dir.join("yabanci.dcm");
        let changed = dir.join("a000.dcm");
        std::fs::write(&foreign, b"baskasinin").expect("yabanci");
        std::fs::write(&changed, b"changed later").expect("degisen");
        drop(demo);
        let kept = (
            foreign.exists(),
            changed.exists(),
            dir.join("a001.dcm").exists(),
        );
        let _ = (
            std::fs::remove_file(&foreign),
            std::fs::remove_file(&changed),
        );
        let _ = std::fs::remove_dir(&dir);
        assert_eq!(kept, (true, true, false), "(foreign, changing, own)");
    }

    #[test]
    fn existing_directory_is_not_claimed_and_collisions_are_bounded() {
        let base = DemoDir::claim(&std::env::temp_dir(), "lean-viewer-demo-test").expect("taban");
        let first = DemoDir::claim(base.path(), "x").expect("ilk");
        // Take the next name in advance: the new folder must get a different name.
        let name = first
            .path()
            .file_name()
            .and_then(|n| n.to_str())
            .expect("ad");
        let (stem, n) = name.rsplit_once('-').expect("counter");
        let taken = base
            .path()
            .join(format!("{stem}-{}", n.parse::<u32>().expect("number") + 1));
        std::fs::create_dir(&taken).expect("already exists");
        std::fs::write(taken.join("yabanci.dcm"), b"x").expect("yabanci");
        let second = DemoDir::claim(base.path(), "x").expect("ikinci");
        assert_ne!(second.path(), taken);
        drop(second);
        assert!(taken.join("yabanci.dcm").exists());
        std::fs::remove_file(taken.join("yabanci.dcm")).expect("temizlik");
        std::fs::remove_dir(&taken).expect("temizlik");
    }

    #[test]
    fn add_never_overwrites() {
        let mut dir = DemoDir::claim(&std::env::temp_dir(), "lean-viewer-demo-test").expect("yeni");
        let there = dir.path().join("a.dcm");
        std::fs::write(&there, b"once").expect("once");
        assert!(dir.add("a.dcm", b"sonra").is_err());
        let path = dir.path().to_path_buf();
        drop(dir);
        assert_eq!(std::fs::read(&there).expect("duruyor"), b"once");
        std::fs::remove_file(&there).expect("temizlik");
        std::fs::remove_dir(&path).expect("temizlik");
    }
}
