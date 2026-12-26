//! The signed list of a release: what the package is and what is in it. Plain text, one entry per
//! line, in this order:
//!
//! ```text
//! lean-dicom-update 1
//! product LeanDicom
//! version 0.1.1
//! target windows-x86_64
//! package LeanDicom-v0.1.1-windows-x86_64.zip
//! size 12345678
//! sha256 <64 hexadecimal digits>
//! file <size> <64 hexadecimal digits> LeanDicom.exe
//! file ...
//! ```
//!
//! The signature covers these bytes as they are (ECDSA with P-256 and SHA-256, R and S as 128
//! hexadecimal digits). It is checked before the text is read.

use crate::keys::PublicKey;
use crate::platform::{sha256, verify_p256};
use crate::{Error, PRODUCT, Result, TARGET, Version, package_name};

pub const LIMIT: u64 = 64 * 1024;
pub const SIGNATURE_LIMIT: u64 = 256;
/// The program itself; it takes the name of the running file.
pub const PROGRAM: &str = "LeanDicom.exe";
const PACKAGE_LIMIT: u64 = 256 * 1024 * 1024;
const FILES_LIMIT: u64 = 512 * 1024 * 1024;
const MOST_FILES: usize = 32;

pub type Digest = [u8; 32];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub sha256: Digest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub version: Version,
    pub size: u64,
    pub sha256: Digest,
    pub files: Vec<Entry>,
}

pub(crate) fn hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != N * 2 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// One plain file name: no folder, no drive or stream, no reserved device, nothing Windows would
/// change (a dot or space at the end), nothing that hides a file.
pub fn plain_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")));
    (1..=80).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !device
}

/// Checks the signature over the raw bytes, then reads them.
pub fn verify(raw: &[u8], signature: &[u8], keys: &[PublicKey]) -> Result<Manifest> {
    let signature = std::str::from_utf8(signature)
        .ok()
        .and_then(|t| hex::<64>(t.trim_end()))
        .ok_or(Error::Signature)?;
    let digest = sha256(raw).ok_or(Error::Signature)?;
    if !keys.iter().any(|k| verify_p256(k, &digest, &signature)) {
        return Err(Error::Signature);
    }
    parse(raw)
}

fn parse(raw: &[u8]) -> Result<Manifest> {
    let text = std::str::from_utf8(raw).map_err(|_| Error::Form("list"))?;
    let mut lines = text.lines();
    let mut value = |key: &'static str| {
        lines
            .next()
            .and_then(|l| l.strip_prefix(key)?.strip_prefix(' '))
            .ok_or(Error::Form(key))
    };
    let exact = |got: &str, want: &str, key| {
        if got == want {
            Ok(())
        } else {
            Err(Error::Form(key))
        }
    };
    exact(value("lean-dicom-update")?, "1", "format")?;
    exact(value("product")?, PRODUCT, "product")?;
    let version = Version::parse(value("version")?).ok_or(Error::Form("version"))?;
    exact(value("target")?, TARGET, "target")?;
    exact(value("package")?, &package_name(version), "package")?;
    let number = |t: &str| t.parse::<u64>().ok();
    let size = number(value("size")?)
        .filter(|s| (1..=PACKAGE_LIMIT).contains(s))
        .ok_or(Error::Form("size"))?;
    let sha256 = hex(value("sha256")?).ok_or(Error::Form("sha256"))?;
    let mut files: Vec<Entry> = Vec::new();
    let mut total = 0u64;
    for line in lines {
        let entry = line
            .strip_prefix("file ")
            .and_then(|l| {
                let mut words = l.split(' ');
                let entry = Entry {
                    size: number(words.next()?)?,
                    sha256: hex(words.next()?)?,
                    name: words.next().filter(|n| plain_name(n))?.into(),
                };
                words.next().is_none().then_some(entry)
            })
            .ok_or(Error::Form("file"))?;
        total = total.saturating_add(entry.size);
        if total > FILES_LIMIT
            || files.len() == MOST_FILES
            || files
                .iter()
                .any(|f| f.name.eq_ignore_ascii_case(&entry.name))
        {
            return Err(Error::Form("files"));
        }
        files.push(entry);
    }
    if !files.iter().any(|f| f.name == PROGRAM && f.size > 0) {
        return Err(Error::Form("program"));
    }
    Ok(Manifest {
        version,
        size,
        sha256,
        files,
    })
}

impl Manifest {
    pub fn unpacked(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}
