//! Unpacks exactly the files a signed list names from a ZIP archive. The archive is already known
//! to be the signed one; still nothing in it chooses a path or a size: names, sizes and digests come
//! from the list, and any entry that is not in it is an error.

use crate::manifest::Entry;
use crate::{Error, Result};
pub use lean_deflate::inflate;

fn u16_at(d: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_le_bytes(
        d.get(at..at + 2)?.try_into().ok()?,
    )))
}

fn u32_at(d: &[u8], at: usize) -> Option<usize> {
    usize::try_from(u32::from_le_bytes(d.get(at..at + 4)?.try_into().ok()?)).ok()
}

/// The raw data of every entry: (name, method, data).
fn entries(zip: &[u8]) -> Option<Vec<(&str, usize, &[u8])>> {
    // The end record with its comment of at most 65535 bytes.
    let from = zip.len().checked_sub(22)?;
    let end = (from.saturating_sub(65535)..=from)
        .rev()
        .find(|&i| zip[i..].starts_with(b"PK\x05\x06") && u16_at(zip, i + 20) == Some(from - i))?;
    // One disk only.
    if u32_at(zip, end + 4)? != 0 || u16_at(zip, end + 8)? != u16_at(zip, end + 10)? {
        return None;
    }
    let mut at = u32_at(zip, end + 16)?;
    let mut out = Vec::new();
    for _ in 0..u16_at(zip, end + 10)? {
        if !zip.get(at..end)?.starts_with(b"PK\x01\x02") {
            return None;
        }
        // Encrypted entries, or sizes behind the data, are not used by our own packer; bit 11 (UTF-8)
        // is harmless.
        if u16_at(zip, at + 8)? & !0x0800 != 0 {
            return None;
        }
        let (method, packed) = (u16_at(zip, at + 10)?, u32_at(zip, at + 20)?);
        let (name, extra, comment) = (
            u16_at(zip, at + 28)?,
            u16_at(zip, at + 30)?,
            u16_at(zip, at + 32)?,
        );
        let local = u32_at(zip, at + 42)?;
        let text = std::str::from_utf8(zip.get(at + 46..at + 46 + name)?).ok()?;
        if !zip.get(local..)?.starts_with(b"PK\x03\x04") {
            return None;
        }
        let data = local + 30 + u16_at(zip, local + 26)? + u16_at(zip, local + 28)?;
        out.push((text, method, zip.get(data..data.checked_add(packed)?)?));
        at += 46 + name + extra + comment;
    }
    Some(out)
}

/// Hands every file of `files` to `put` with its content. Size is checked here, the digest by the
/// caller.
pub fn unpack(
    zip: &[u8],
    files: &[Entry],
    put: &mut dyn FnMut(&Entry, &[u8]) -> Result<()>,
) -> Result<()> {
    let found = entries(zip).ok_or(Error::Form("archive"))?;
    if found.len() != files.len() {
        return Err(Error::Form("files in the archive"));
    }
    for file in files {
        let mut same = found.iter().filter(|e| e.0 == file.name);
        let (Some(entry), None) = (same.next(), same.next()) else {
            return Err(Error::Form("files in the archive"));
        };
        let size = usize::try_from(file.size).map_err(|_| Error::Form("size"))?;
        let unpacked;
        let content = match entry.1 {
            0 => entry.2,
            8 => {
                unpacked = inflate(entry.2, size).ok_or(Error::Form("compressed data"))?;
                &unpacked
            }
            _ => return Err(Error::Form("compression")),
        };
        if content.len() != size {
            return Err(Error::Mismatch("size"));
        }
        put(file, content)?;
    }
    Ok(())
}
