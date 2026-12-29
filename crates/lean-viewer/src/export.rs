//! Local export (the counterpart of C++ `ImageExport::saveView` and `DicomExport::saveStudy`,
//! written from reading the source).
//!
//! Safe target rules (shared by both kinds of export):
//! - The user chooses the target folder; it must be an absolute, existing path on a local drive.
//!   UNC / network paths and anything inside the open source roots are rejected (links and
//!   junctions are resolved with `canonicalize`).
//! - No file or folder is ever overwritten. A file is first written under a temporary name in the
//!   same folder with `create_new`, then published with `hard_link` after `sync_all` (the link
//!   fails if the target exists; in a race at most one writer wins). A DICOM folder is copied to a
//!   temporary folder and published with `rename` (moving onto an existing folder is an error on
//!   Windows).
//! - Cancellation and errors delete, one by one, only the files this job created; there is no
//!   recursive delete.
//! - Messages contain no paths, names or patient information.
//!
//! Limitation: this layer cannot prove that a mapped network drive is physically local (querying
//! the drive type would need new FFI); only the UNC form is rejected.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use lean_decode::SourceRevision;

/// Reserved device names on Windows.
const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// A name typed by the user: a single component, no invalid characters and no reserved name; the
/// extension is appended.
pub fn file_name(text: &str, extension: &str) -> Result<String, &'static str> {
    let t = text.trim();
    if t.is_empty() {
        return Err("The file name is empty.");
    }
    if t.chars().count() > 120 {
        return Err("The file name is too long (at most 120 characters).");
    }
    if t.chars().any(|c| {
        c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
    }) {
        return Err("The file name contains an invalid character (< > : \" / \\ | ? *).");
    }
    if t.ends_with('.') || t.ends_with(' ') || t == "." || t == ".." {
        return Err("A file name cannot end with a period or a space.");
    }
    let stem = t
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        return Err("This name is a reserved device name on Windows.");
    }
    let dot = format!(".{extension}");
    Ok(
        if t.to_ascii_lowercase().ends_with(&dot) || extension.is_empty() {
            t.to_string()
        } else {
            format!("{t}{dot}")
        },
    )
}

/// A neutral default name without identity: `LeanDicom_YYYYMMDD_HHMMSS` (UTC; no time zone
/// dependency).
pub fn neutral_name(prefix: &str) -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (y, m, d) = crate::info::civil_date((secs / 86_400) as i64);
    let s = secs % 86_400;
    format!(
        "{prefix}_{y:04}{m:02}{d:02}_{:02}{:02}{:02}",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

fn under(path: &Path, root: &Path) -> bool {
    let low = |p: &Path| p.to_string_lossy().to_lowercase().replace('/', "\\");
    let (p, r) = (low(path), low(root));
    let r = r.trim_end_matches('\\');
    p == r || p.starts_with(&format!("{r}\\"))
}

/// Target folder check. The returned path is the canonical folder (links resolved).
pub fn check_target(dir: &Path, sources: &[PathBuf]) -> Result<PathBuf, String> {
    if !dir.is_absolute() {
        return Err("The target folder must be a full path.".into());
    }
    let text = dir.to_string_lossy();
    if text.starts_with("\\\\") && !text.starts_with("\\\\?\\") {
        return Err("Saving to a network path is disabled: choose a local folder.".into());
    }
    let real =
        std::fs::canonicalize(dir).map_err(|_| "The target folder was not found.".to_string())?;
    if !real.is_dir() {
        return Err("The target is not a folder.".into());
    }
    if real
        .to_string_lossy()
        .to_ascii_uppercase()
        .starts_with("\\\\?\\UNC\\")
    {
        return Err("Saving to a network path is disabled: choose a local folder.".into());
    }
    for s in sources {
        let root = std::fs::canonicalize(s).unwrap_or_else(|_| s.clone());
        if under(&real, &root) {
            return Err(
                "The target is inside the source folder of the open images: choose another folder."
                    .into(),
            );
        }
    }
    Ok(real)
}

fn unique_suffix() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// Publishes the bytes as `dir/name`; if the target exists, returns an error without touching it.
/// The temporary file is deleted in every case.
pub fn publish_file(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let target = dir.join(name);
    if target.parent() != Some(dir) {
        return Err("Invalid file name.".into());
    }
    let temp = dir.join(format!(".{name}.{}.part", unique_suffix()));
    let written = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        f.write_all(bytes)?;
        f.sync_all()
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
        return Err("The file could not be written (space, permission or drive error).".into());
    }
    let linked = std::fs::hard_link(&temp, &target);
    let result = match linked {
        Ok(()) => Ok(target.clone()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists || target.exists() => Err(
            "A file with the same name exists in the target; it was not overwritten.".to_string(),
        ),
        // A file system without link support: direct creation that does not overwrite.
        Err(_) => (|| {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)?;
            let ok = f.write_all(bytes).and_then(|()| f.sync_all());
            if ok.is_err() {
                drop(f);
                let _ = std::fs::remove_file(&target);
            }
            ok
        })()
        .map(|()| target.clone())
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                "A file with the same name exists in the target; it was not overwritten."
                    .to_string()
            } else {
                "The file could not be written (space, permission or drive error).".to_string()
            }
        }),
    };
    let _ = std::fs::remove_file(&temp);
    result
}

/// Access denied, or a sharing violation: another program has the file open.
fn held(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

/// Puts new contents in the place of an own earlier file, whole or not at all.
pub fn replace_file(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
        return Err("Invalid file name.".into());
    };
    let name = name.to_string_lossy();
    let temp = dir.join(format!(".{name}.{}.part", unique_suffix()));
    let done = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        // A virus scanner or a sync program may hold the earlier version for a moment.
        let mut tries = 0;
        loop {
            match std::fs::rename(&temp, target) {
                Err(e) if tries < 40 && held(&e) => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                done => return done,
            }
        }
    })();
    done.map_err(|_: std::io::Error| {
        let _ = std::fs::remove_file(&temp);
        "The file could not be written (space, permission or drive error). The earlier version is \
         unchanged."
            .to_string()
    })
}

/// Lossless RGB PNG. Each row uses the smallest of the none / sub / up filters, and the result is
/// written as deflate with the fixed Huffman tables (no dependency). `None` if cancelled.
pub fn png_rgb(width: u32, height: u32, rgb: Vec<u8>, cancel: &AtomicBool) -> Option<Vec<u8>> {
    let stride = width as usize * 3;
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    let blank = vec![0u8; stride];
    for y in 0..height as usize {
        if y % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        let row = &rgb[y * stride..(y + 1) * stride];
        let up = if y == 0 {
            &blank[..]
        } else {
            &rgb[(y - 1) * stride..y * stride]
        };
        let left = |i: usize| if i < 3 { 0 } else { row[i - 3] };
        let cost = |v: u8| u64::from(v.min(v.wrapping_neg()));
        let mut sums = [0u64; 3];
        for i in 0..stride {
            sums[0] += cost(row[i]);
            sums[1] += cost(row[i].wrapping_sub(left(i)));
            sums[2] += cost(row[i].wrapping_sub(up[i]));
        }
        let kind = (0..3).min_by_key(|&k| sums[k]).unwrap_or(0);
        raw.push(kind as u8);
        match kind {
            0 => raw.extend_from_slice(row),
            1 => raw.extend((0..stride).map(|i| row[i].wrapping_sub(left(i)))),
            _ => raw.extend(row.iter().zip(up).map(|(a, b)| a.wrapping_sub(*b))),
        }
    }
    drop(rgb);
    let z = zlib(&raw, cancel)?;
    drop(raw);
    let mut table = [0u32; 256];
    for (n, t) in table.iter_mut().enumerate() {
        *t = (0..8).fold(n as u32, |c, _| {
            (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg())
        });
    }
    let chunk = |out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let c = !out[start..].iter().fold(!0u32, |c, &b| {
            table[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8)
        });
        out.extend_from_slice(&c.to_be_bytes());
    };
    let mut out = Vec::with_capacity(z.len() + 64);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    Some(out)
}

/// RFC 1950/1951: a single fixed Huffman block, with a single-candidate match search within the
/// last 32 KiB.
fn zlib(raw: &[u8], cancel: &AtomicBool) -> Option<Vec<u8>> {
    struct Bits {
        out: Vec<u8>,
        hold: u64,
        n: u32,
    }
    impl Bits {
        /// Low bit first.
        fn put(&mut self, v: u32, n: u32) {
            self.hold |= u64::from(v) << self.n;
            self.n += n;
            while self.n >= 8 {
                self.out.push(self.hold as u8);
                self.hold >>= 8;
                self.n -= 8;
            }
        }
        /// Huffman code: high bit first.
        fn code(&mut self, v: u32, n: u32) {
            self.put(v.reverse_bits() >> (32 - n), n);
        }
        fn symbol(&mut self, s: u32) {
            match s {
                0..=143 => self.code(0x30 + s, 8),
                144..=255 => self.code(0x190 + s - 144, 9),
                256..=279 => self.code(s - 256, 7),
                _ => self.code(0xC0 + s - 280, 8),
            }
        }
    }
    const WINDOW: usize = 32_768;
    let mut b = Bits {
        out: Vec::with_capacity(raw.len() / 8 + 64),
        hold: 0,
        n: 0,
    };
    b.out.extend_from_slice(&[0x78, 0x01]);
    b.put(0b011, 3);
    let mut seen = vec![u32::MAX; 1 << 15];
    let word = |i: usize| u32::from_le_bytes([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]);
    let slot = |v: u32| (v.wrapping_mul(0x9E37_79B1) >> 17) as usize;
    let mut i = 0;
    let mut check = 0;
    while i < raw.len() {
        if i >= check {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            check = i + (1 << 20);
        }
        let mut len = 0;
        let mut from = 0;
        if i + 4 <= raw.len() {
            let v = word(i);
            let h = slot(v);
            let old = seen[h] as usize;
            seen[h] = i as u32;
            if old < i && i - old <= WINDOW && word(old) == v {
                let most = (raw.len() - i).min(258);
                len = 4;
                while len < most && raw[old + len] == raw[i + len] {
                    len += 1;
                }
                from = i - old;
            }
        }
        if len < 4 {
            b.symbol(u32::from(raw[i]));
            i += 1;
            continue;
        }
        // Length and distance codes by formula (no table).
        if len == 258 {
            b.symbol(285);
        } else {
            let l = (len - 3) as u32;
            if l < 8 {
                b.symbol(257 + l);
            } else {
                let e = 31 - l.leading_zeros() - 2;
                b.symbol(257 + 4 * e + (l >> e));
                b.put(l & ((1 << e) - 1), e);
            }
        }
        let d = (from - 1) as u32;
        if d < 4 {
            b.code(d, 5);
        } else {
            let e = 31 - d.leading_zeros() - 1;
            b.code(2 * e + (d >> e), 5);
            b.put(d & ((1 << e) - 1), e);
        }
        i += len;
    }
    b.symbol(256);
    if b.n > 0 {
        b.put(0, 8 - b.n);
    }
    let (mut x, mut y) = (1u32, 0u32);
    for part in raw.chunks(5552) {
        for &v in part {
            x += u32::from(v);
            y += x;
        }
        x %= 65_521;
        y %= 65_521;
    }
    b.out.extend_from_slice(&((y << 16) | x).to_be_bytes());
    Some(b.out)
}

/// A single source to copy: path, the revision in the index, and the relative name in the target.
#[derive(Clone)]
pub struct Source {
    pub path: Arc<Path>,
    pub revision: SourceRevision,
    pub relative: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Copied {
    Done { files: u64, bytes: u64 },
    Cancelled,
}

/// Progress (files copied) and the cancel flag; shared with the UI thread.
#[derive(Default)]
pub struct Progress {
    pub files: AtomicU64,
    pub cancel: AtomicBool,
}

/// Copies the original files byte for byte under `dir/folder`. A temporary folder first, then a
/// publish that does not overwrite. If a source changed or disappeared after indexing, an explicit
/// error; source files are never written to.
pub fn copy_sources(
    dir: &Path,
    folder: &str,
    sources: &[Source],
    progress: &Progress,
) -> Result<Copied, String> {
    let target = dir.join(folder);
    if target.parent() != Some(dir) {
        return Err("Invalid folder name.".into());
    }
    if target.exists() {
        return Err(
            "A folder with the same name exists in the target; it was not overwritten.".into(),
        );
    }
    let temp = dir.join(format!(".{folder}.{}.part", unique_suffix()));
    std::fs::create_dir(&temp)
        .map_err(|_| "The folder could not be created in the target.".to_string())?;
    // Only the entries this job created (deletion order: files, then subfolders, the root last).
    let mut made_files: Vec<PathBuf> = Vec::new();
    let mut made_dirs: Vec<PathBuf> = Vec::new();
    let cleanup = |files: &[PathBuf], dirs: &[PathBuf]| {
        for f in files {
            let _ = std::fs::remove_file(f);
        }
        for d in dirs.iter().rev() {
            let _ = std::fs::remove_dir(d);
        }
        let _ = std::fs::remove_dir(&temp);
    };
    let mut buffer = vec![0u8; 1 << 20];
    let mut bytes = 0u64;
    for s in sources {
        if progress.cancel.load(Ordering::Relaxed) {
            cleanup(&made_files, &made_dirs);
            return Ok(Copied::Cancelled);
        }
        let out = temp.join(&s.relative);
        if !out.starts_with(&temp) || s.relative.components().count() == 0 {
            cleanup(&made_files, &made_dirs);
            return Err("Invalid target name.".into());
        }
        if let Some(parent) = out.parent()
            && !parent.exists()
        {
            if std::fs::create_dir(parent).is_err() {
                cleanup(&made_files, &made_dirs);
                return Err("The folder could not be created in the target.".into());
            }
            made_dirs.push(parent.to_path_buf());
        }
        let copied = (|| -> Result<u64, String> {
            let before = SourceRevision::probe(&s.path)
                .map_err(|_| "A source file was not found (moved or deleted after indexing).")?;
            if !s.revision.matches(&before) {
                return Err("A source file changed after indexing; the export was stopped.".into());
            }
            let mut input = std::fs::File::open(&s.path)
                .map_err(|_| "A source file could not be read.".to_string())?;
            let mut output = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&out)
                .map_err(|_| "The target file could not be created.".to_string())?;
            made_files.push(out.clone());
            let mut n = 0u64;
            loop {
                if progress.cancel.load(Ordering::Relaxed) {
                    return Ok(u64::MAX);
                }
                let k = input
                    .read(&mut buffer)
                    .map_err(|_| "A source file could not be read.".to_string())?;
                if k == 0 {
                    break;
                }
                output.write_all(&buffer[..k]).map_err(|_| {
                    "Writing to the target failed (space, permission or drive error).".to_string()
                })?;
                n += k as u64;
            }
            output.sync_all().map_err(|_| {
                "Writing to the target failed (space, permission or drive error).".to_string()
            })?;
            let after = SourceRevision::probe(&s.path)
                .map_err(|_| "A source file disappeared during copying.".to_string())?;
            if !s.revision.matches(&after) || n != after.size {
                return Err("A source file changed during copying; the export was stopped.".into());
            }
            Ok(n)
        })();
        match copied {
            Ok(u64::MAX) => {
                cleanup(&made_files, &made_dirs);
                return Ok(Copied::Cancelled);
            }
            Ok(n) => {
                bytes += n;
                progress.files.fetch_add(1, Ordering::Relaxed);
            }
            Err(e) => {
                cleanup(&made_files, &made_dirs);
                return Err(e);
            }
        }
    }
    // Publish: moving onto an existing folder fails (no overwrite); in a race one of them wins.
    if std::fs::rename(&temp, &target).is_err() {
        cleanup(&made_files, &made_dirs);
        return Err(if target.exists() {
            "A folder with the same name exists in the target; it was not overwritten.".into()
        } else {
            "The export folder could not be published.".into()
        });
    }
    Ok(Copied::Done {
        files: sources.len() as u64,
        bytes,
    })
}

/// An independent PNG reader (tests and smoke runs): it shares no function with the writer code.
pub(crate) mod check {
    /// Independent test reader: signature, IHDR, CRC, zlib (stored and fixed Huffman), Adler-32,
    /// filters 0–2.
    pub fn read_png(bytes: &[u8]) -> Result<(u32, u32, u8, Vec<u8>), String> {
        if bytes.get(..8) != Some(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
            return Err("imza".into());
        }
        let crc = |b: &[u8]| {
            let mut table = [0u32; 256];
            for (n, t) in table.iter_mut().enumerate() {
                let mut c = n as u32;
                for _ in 0..8 {
                    c = if c & 1 == 1 {
                        0xEDB8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
                }
                *t = c;
            }
            let mut c = 0xFFFF_FFFFu32;
            for &x in b {
                c = table[((c ^ u32::from(x)) & 0xFF) as usize] ^ (c >> 8);
            }
            c ^ 0xFFFF_FFFF
        };
        let mut at = 8;
        let (mut w, mut h, mut kind) = (0, 0, 0);
        let mut idat = Vec::new();
        while at + 12 <= bytes.len() {
            let len = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
            let tag = &bytes[at + 4..at + 8];
            let data = &bytes[at + 8..at + 8 + len];
            let sum = u32::from_be_bytes(bytes[at + 8 + len..at + 12 + len].try_into().unwrap());
            if crc(&bytes[at + 4..at + 8 + len]) != sum {
                return Err("crc".into());
            }
            match tag {
                b"IHDR" => {
                    w = u32::from_be_bytes(data[0..4].try_into().unwrap());
                    h = u32::from_be_bytes(data[4..8].try_into().unwrap());
                    if data[8] != 8 {
                        return Err("bit depth".into());
                    }
                    kind = data[9];
                }
                b"IDAT" => idat.extend_from_slice(data),
                b"IEND" => break,
                _ => {}
            }
            at += 12 + len;
        }
        let (raw, p) = inflate(&idat)?;
        let (mut a, mut b) = (1u32, 0u32);
        for &x in &raw {
            a = (a + u32::from(x)) % 65521;
            b = (b + a) % 65521;
        }
        if u32::from_be_bytes(idat[p..p + 4].try_into().unwrap()) != (b << 16) | a {
            return Err("adler".into());
        }
        let channels = match kind {
            2 => 3,
            6 => 4,
            _ => return Err("color type".into()),
        };
        let stride = w as usize * channels + 1;
        if raw.len() != stride * h as usize {
            return Err("row count".into());
        }
        let mut px: Vec<u8> = Vec::new();
        for (y, row) in raw.chunks_exact(stride).enumerate() {
            let line = stride - 1;
            for i in 0..line {
                let before = match row[0] {
                    0 => 0,
                    1 if i < channels => 0,
                    1 => px[y * line + i - channels],
                    2 if y == 0 => 0,
                    2 => px[(y - 1) * line + i],
                    _ => return Err("filter".into()),
                };
                px.push(row[1 + i].wrapping_add(before));
            }
        }
        Ok((w, h, kind, px))
    }

    /// A bit-by-bit, table-based decoder (does not use the writer's formulas). Also returns the
    /// position of the Adler checksum.
    fn inflate(z: &[u8]) -> Result<(Vec<u8>, usize), String> {
        const LEN: [(usize, u32); 29] = [
            (3, 0),
            (4, 0),
            (5, 0),
            (6, 0),
            (7, 0),
            (8, 0),
            (9, 0),
            (10, 0),
            (11, 1),
            (13, 1),
            (15, 1),
            (17, 1),
            (19, 2),
            (23, 2),
            (27, 2),
            (31, 2),
            (35, 3),
            (43, 3),
            (51, 3),
            (59, 3),
            (67, 4),
            (83, 4),
            (99, 4),
            (115, 4),
            (131, 5),
            (163, 5),
            (195, 5),
            (227, 5),
            (258, 0),
        ];
        const DIST: [(usize, u32); 30] = [
            (1, 0),
            (2, 0),
            (3, 0),
            (4, 0),
            (5, 1),
            (7, 1),
            (9, 2),
            (13, 2),
            (17, 3),
            (25, 3),
            (33, 4),
            (49, 4),
            (65, 5),
            (97, 5),
            (129, 6),
            (193, 6),
            (257, 7),
            (385, 7),
            (513, 8),
            (769, 8),
            (1025, 9),
            (1537, 9),
            (2049, 10),
            (3073, 10),
            (4097, 11),
            (6145, 11),
            (8193, 12),
            (12289, 12),
            (16385, 13),
            (24577, 13),
        ];
        let mut at = 16usize;
        let mut bit = || -> Result<usize, String> {
            let v = z.get(at / 8).ok_or("short data")? >> (at % 8) & 1;
            at += 1;
            Ok(usize::from(v))
        };
        let mut out = Vec::new();
        loop {
            let last = bit()?;
            let kind = bit()? | bit()? << 1;
            if kind != 1 {
                return Err("block type".into());
            }
            loop {
                let mut code = 0;
                for _ in 0..7 {
                    code = code << 1 | bit()?;
                }
                let symbol = if code <= 0b001_0111 {
                    256 + code
                } else {
                    code = code << 1 | bit()?;
                    match code {
                        0x30..=0xBF => code - 0x30,
                        0xC0..=0xC7 => 280 + code - 0xC0,
                        _ => 144 + (code << 1 | bit()?) - 0x190,
                    }
                };
                if symbol < 256 {
                    out.push(symbol as u8);
                    continue;
                }
                if symbol == 256 {
                    break;
                }
                let mut extra = |(base, n): (usize, u32)| -> Result<usize, String> {
                    let mut v = 0;
                    for k in 0..n {
                        v |= bit()? << k;
                    }
                    Ok(base + v)
                };
                let len = extra(*LEN.get(symbol - 257).ok_or("uzunluk")?)?;
                let mut code = 0;
                for _ in 0..5 {
                    code = code << 1 | extra((0, 1))?;
                }
                let from = extra(*DIST.get(code).ok_or("distance")?)?;
                if from > out.len() {
                    return Err("distance before the start".into());
                }
                for _ in 0..len {
                    out.push(out[out.len() - from]);
                }
            }
            if last == 1 {
                break;
            }
        }
        Ok((out, at.div_ceil(8)))
    }
}

#[cfg(test)]
mod tests {
    use super::check::read_png;
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lean-export-{tag}-{}", unique_suffix()));
        std::fs::create_dir(&d).unwrap();
        d
    }

    fn remove(d: &Path) {
        // Only the test's own temporary folder.
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn file_names_are_validated_and_neutral() {
        assert_eq!(file_name("goruntu", "png"), Ok("goruntu.png".into()));
        assert_eq!(file_name("a.PNG", "png"), Ok("a.PNG".into()));
        assert!(file_name("..\\x", "png").is_err());
        assert!(file_name("a/b", "png").is_err());
        assert!(file_name("CON", "png").is_err());
        assert!(file_name("nul.txt", "png").is_err());
        assert!(file_name("ad.", "png").is_err());
        assert!(file_name("", "png").is_err());
        assert!(neutral_name("LeanDicom").starts_with("LeanDicom_"));
    }

    fn never() -> std::sync::atomic::AtomicBool {
        std::sync::atomic::AtomicBool::new(false)
    }

    #[test]
    fn png_round_trips_through_the_independent_reader() {
        let (w, h) = (3u32, 2u32);
        let rgb: Vec<u8> = (0..w * h * 3).map(|i| (i * 7) as u8).collect();
        let bytes = png_rgb(w, h, rgb.clone(), &never()).unwrap();
        let (rw, rh, kind, px) = read_png(&bytes).unwrap();
        assert_eq!((rw, rh, kind), (3, 2, 2));
        assert_eq!(px, rgb);
        let mut broken = bytes;
        broken[40] ^= 1;
        assert!(read_png(&broken).is_err());
    }

    /// A flat area, noise, a long repetition and repetitions near the window limit (32 768) are
    /// read back exactly.
    #[test]
    fn compressed_png_keeps_every_pixel() {
        let mut seed = 0x1234_5678u32;
        let mut noise = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as u8
        };
        let size = |w: u32, h: u32| (w * h * 3) as usize;
        let random: Vec<u8> = (0..size(97, 61)).map(|_| noise()).collect();
        let row: Vec<u8> = (0..size(3641, 1)).map(|_| noise()).collect();
        let cases = [
            (1, 1, vec![9, 8, 7]),
            (640, 480, vec![0; size(640, 480)]),
            (97, 61, random),
            // A row is 10 923 bytes: the same row three below is 32 769 bytes back, two below 21
            // 846 bytes back.
            (3641, 7, row.repeat(7)),
            (
                300,
                200,
                (0..size(300, 200))
                    .map(|i| (i / 3 % 300 / 2) as u8)
                    .collect(),
            ),
        ];
        for (w, h, rgb) in cases {
            let bytes = png_rgb(w, h, rgb.clone(), &never()).unwrap();
            let (rw, rh, _, px) = read_png(&bytes).unwrap();
            assert_eq!((rw, rh), (w, h));
            assert!(px == rgb, "{w}×{h} pixel difference");
        }
    }

    #[test]
    fn cancelled_png_is_not_produced() {
        let cancel = std::sync::atomic::AtomicBool::new(true);
        assert!(png_rgb(64, 64, vec![1; 64 * 64 * 3], &cancel).is_none());
    }

    #[test]
    fn publish_never_overwrites_and_one_racer_wins() {
        let d = temp_dir("png");
        assert!(publish_file(&d, "a.png", b"bir").is_ok());
        assert_eq!(
            publish_file(&d, "a.png", b"iki"),
            Err("A file with the same name exists in the target; it was not overwritten.".into())
        );
        assert_eq!(std::fs::read(d.join("a.png")).unwrap(), b"bir");
        let wins: Vec<bool> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..4)
                .map(|i| {
                    let d = &d;
                    s.spawn(move || publish_file(d, "yaris.png", format!("{i}").as_bytes()).is_ok())
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(wins.iter().filter(|w| **w).count(), 1);
        // No temporary file remains.
        let names: Vec<String> = std::fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|n| !n.ends_with(".part")), "{names:?}");
        assert_eq!(names.len(), 2);
        // Write error: the target is not a folder.
        assert!(publish_file(&d.join("a.png"), "b.png", b"x").is_err());
        remove(&d);
    }

    #[test]
    fn target_checks_reject_sources_network_and_missing() {
        let d = temp_dir("hedef");
        let inner = d.join("alt");
        std::fs::create_dir(&inner).unwrap();
        assert!(check_target(&d, &[]).is_ok());
        assert!(check_target(&inner, std::slice::from_ref(&d)).is_err());
        assert!(check_target(&d, std::slice::from_ref(&d)).is_err());
        assert!(check_target(Path::new("\\\\server\\share"), &[]).is_err());
        assert!(check_target(&d.join("yok"), &[]).is_err());
        assert!(check_target(Path::new("goreli"), &[]).is_err());
        remove(&d);
    }

    fn source(path: &Path, relative: &str) -> Source {
        Source {
            path: Arc::from(path),
            revision: SourceRevision::probe(path).unwrap(),
            relative: PathBuf::from(relative),
        }
    }

    #[test]
    fn copy_is_byte_exact_non_overwriting_cancellable_and_detects_changes() {
        let src = temp_dir("kaynak");
        let dst = temp_dir("hedef");
        std::fs::create_dir(src.join("x")).unwrap();
        // The same name in two different folders: it is not lost in the target (neutral relative
        // names).
        std::fs::write(src.join("a.dcm"), vec![1u8; 3_000_000]).unwrap();
        std::fs::write(src.join("x").join("a.dcm"), b"ikinci").unwrap();
        let list = vec![
            source(&src.join("a.dcm"), "S001/I00001.dcm"),
            source(&src.join("x").join("a.dcm"), "S001/I00002.dcm"),
        ];
        let p = Progress::default();
        assert_eq!(
            copy_sources(&dst, "kayit", &list, &p),
            Ok(Copied::Done {
                files: 2,
                bytes: 3_000_006
            })
        );
        assert_eq!(
            std::fs::read(dst.join("kayit/S001/I00001.dcm")).unwrap(),
            std::fs::read(src.join("a.dcm")).unwrap()
        );
        assert_eq!(
            std::fs::read(dst.join("kayit/S001/I00002.dcm")).unwrap(),
            b"ikinci"
        );
        // An existing folder is not overwritten.
        assert!(copy_sources(&dst, "kayit", &list, &Progress::default()).is_err());
        // Cancel: nothing remains.
        let cancelled = Progress::default();
        cancelled.cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            copy_sources(&dst, "iptal", &list, &cancelled),
            Ok(Copied::Cancelled)
        );
        // A changed source: an explicit error and no partial folder.
        std::fs::write(src.join("x").join("a.dcm"), b"changed!").unwrap();
        assert!(copy_sources(&dst, "degisen", &list, &Progress::default()).is_err());
        let left: Vec<String> = std::fs::read_dir(&dst)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, ["kayit"]);
        // Two writers on the same target: at most one wins.
        std::fs::write(src.join("x").join("a.dcm"), b"ikinci").unwrap();
        let list = vec![source(&src.join("x").join("a.dcm"), "S001/I00001.dcm")];
        let wins = std::thread::scope(|s| {
            let hs: Vec<_> = (0..3)
                .map(|_| {
                    let (d, l) = (&dst, &list);
                    s.spawn(move || copy_sources(d, "yaris", l, &Progress::default()).is_ok())
                })
                .collect();
            hs.into_iter()
                .map(|h| h.join().unwrap())
                .filter(|w| *w)
                .count()
        });
        assert_eq!(wins, 1);
        // The source files did not change.
        assert_eq!(
            std::fs::read(src.join("a.dcm")).unwrap(),
            vec![1u8; 3_000_000]
        );
        remove(&src);
        remove(&dst);
    }

    #[test]
    #[cfg(windows)]
    fn a_file_that_is_held_for_a_moment_is_still_replaced() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("lean-replace-{}", unique_suffix()));
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("own.bin");
        std::fs::write(&file, b"one").unwrap();
        // Others may read it, but not delete or replace it, as a scanner does.
        let hold = |ms| {
            let f = (std::fs::OpenOptions::new().read(true).share_mode(1))
                .open(&file)
                .unwrap();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(ms));
                drop(f);
            })
        };
        let t = hold(200);
        assert_eq!(replace_file(&file, b"two"), Ok(()));
        t.join().unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"two");
        // Held for good: refused, the earlier version stays, and no rest is left.
        let t = hold(3500);
        assert!(replace_file(&file, b"three").is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"two");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        t.join().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
