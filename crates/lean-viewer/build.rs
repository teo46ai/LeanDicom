//! Puts the application icon into the Windows executable as real icon resources, so the file
//! shows it in Explorer, on the task bar and in the window switcher without any file beside it.
//! Beside the icon goes the version resource: the name, version and copyright line that Explorer
//! shows under "Details".
//!
//! The resource file is written here from `assets/LeanDicom.ico` and the fields of `Cargo.toml`;
//! no tool outside Cargo runs.
//! Only the `lean-viewer` binary gets it, and only for Windows with the MSVC linker. Other
//! targets are built as before.

use std::path::PathBuf;
use std::{env, fs};

/// The icon, beside `Cargo.toml`. Its editable drawing is `assets/LeanDicom.svg`.
const ICON: &str = "assets/LeanDicom.ico";
/// Resource kinds of Windows.
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
/// The name of the icon group. Windows shows the group with the lowest name for the file.
const GROUP: u16 = 1;
/// The language of the resources: neutral.
const LANGUAGE: u16 = 0;
/// Memory flags as the resource compiler writes them: moveable, pure (and discardable).
const ICON_FLAGS: u16 = 0x1010;
const GROUP_FLAGS: u16 = 0x1030;
/// The version resource: its kind, its name, its flags (moveable, pure) and its language, US
/// English with the Unicode code page.
const RT_VERSION: u16 = 16;
const VERSION_NAME: u16 = 1;
const VERSION_FLAGS: u16 = 0x0030;
const ENGLISH: u16 = 0x0409;
const UNICODE: u16 = 0x04B0;

/// The name of the product and of the file that is handed out. Cargo still builds
/// `lean-viewer.exe`; the release script gives the copy its public name.
const PRODUCT: &str = "LeanDicom";
const DELIVERED_AS: &str = "LeanDicom.exe";
const YEAR: &str = "2026";
const COMMENT: &str = "For education, research, and software development. Not for clinical use.";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICON}");
    let target = |name: &str| env::var(name).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") != "windows" || target("CARGO_CFG_TARGET_ENV") != "msvc" {
        return;
    }
    let ico = fs::read(ICON).unwrap_or_else(|e| panic!("{ICON}: {e}"));
    let mut res = resources(&ico).unwrap_or_else(|e| panic!("{ICON}: {e}"));
    let package = |name: &str| env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
    entry(
        &mut res,
        RT_VERSION,
        VERSION_NAME,
        VERSION_FLAGS,
        ENGLISH,
        &version(&package("CARGO_PKG_VERSION"), &package("CARGO_PKG_AUTHORS")),
    );
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR")).join("icon.res");
    fs::write(&out, res).unwrap_or_else(|e| panic!("{}: {e}", out.display()));
    // One argument, whatever the path contains; binaries only, not tests or examples.
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

/// The compiled resource file (`.res`, 32 bit format) of an icon file: one RT_ICON for each
/// picture and one RT_GROUP_ICON that lists them.
fn resources(ico: &[u8]) -> Result<Vec<u8>, String> {
    let short = |at: usize| -> Result<u16, String> {
        let b = ico.get(at..at + 2).ok_or("the file ends early")?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    };
    let long = |at: usize| -> Result<usize, String> {
        let b = ico.get(at..at + 4).ok_or("the file ends early")?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    if short(0)? != 0 || short(2)? != 1 {
        return Err("not an icon file".into());
    }
    let count = short(4)?;
    if count == 0 {
        return Err("no pictures".into());
    }
    let mut out = Vec::with_capacity(ico.len() + 64 * usize::from(count));
    // A file of 32 bit resources begins with an empty entry.
    entry(&mut out, 0, 0, 0, 0, &[]);
    // The group: the directory of the file, with the place of each picture replaced by its name.
    let mut group = Vec::with_capacity(6 + 14 * usize::from(count));
    group.extend_from_slice(&ico[..6]);
    for i in 0..count {
        let at = 6 + 16 * usize::from(i);
        let (size, offset) = (long(at + 8)?, long(at + 12)?);
        let picture = offset
            .checked_add(size)
            .and_then(|end| ico.get(offset..end))
            .filter(|p| !p.is_empty())
            .ok_or(format!("picture {} lies outside the file", i + 1))?;
        let name = i + 1;
        entry(&mut out, RT_ICON, name, ICON_FLAGS, LANGUAGE, picture);
        group.extend_from_slice(&ico[at..at + 12]);
        group.extend_from_slice(&name.to_le_bytes());
    }
    entry(
        &mut out,
        RT_GROUP_ICON,
        GROUP,
        GROUP_FLAGS,
        LANGUAGE,
        &group,
    );
    Ok(out)
}

/// The version resource (`VS_VERSIONINFO`): the fixed numeric part, one table of texts and the
/// language the table is in. `holder` is the copyright holder, the `authors` field of the package.
fn version(number: &str, holder: &str) -> Vec<u8> {
    let mut parts = number
        .split(['.', '-', '+'])
        .map(|p| p.parse::<u16>().unwrap_or(0));
    let mut part = || u32::from(parts.next().unwrap_or(0));
    let (major, minor, patch) = (part(), part(), part());
    let (high, low) = (major << 16 | minor, patch << 16);
    let fixed: Vec<u8> = [
        0xFEEF_04BD, // signature
        0x0001_0000, // structure version
        high,
        low,
        high,
        low,
        0x3F,        // flags that are valid
        0,           // flags: a normal release
        0x0004_0004, // made for 32 and 64 bit Windows NT
        1,           // an application
        0,
        0,
        0,
    ]
    .iter()
    .flat_map(|v: &u32| v.to_le_bytes())
    .collect();
    let text = |key: &str, value: &str| {
        let units: Vec<u16> = value.encode_utf16().chain([0]).collect();
        let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
        node(key, &bytes, units.len() as u16, true, &[])
    };
    let texts = [
        text("Comments", COMMENT),
        text("CompanyName", holder),
        text("FileDescription", PRODUCT),
        text("FileVersion", number),
        text("InternalName", "lean-viewer"),
        text("LegalCopyright", &format!("Copyright {YEAR} {holder}")),
        text("OriginalFilename", DELIVERED_AS),
        text("ProductName", PRODUCT),
        text("ProductVersion", number),
    ];
    let table = node(&format!("{ENGLISH:04X}{UNICODE:04X}"), &[], 0, true, &texts);
    let strings = node("StringFileInfo", &[], 0, true, &[table]);
    let language: Vec<u8> = [ENGLISH, UNICODE]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    let var = node("Translation", &language, 4, false, &[]);
    let vars = node("VarFileInfo", &[], 0, true, &[var]);
    node("VS_VERSION_INFO", &fixed, 52, false, &[strings, vars])
}

/// One block of the version resource: its length, the length of its value (bytes, or UTF-16 units
/// for a text), its kind, its name, the value and the blocks inside it. Every part starts at a
/// multiple of four bytes; the length does not count the filling after the last part.
fn node(key: &str, value: &[u8], value_len: u16, text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    fn fill(n: &mut Vec<u8>) {
        while !n.len().is_multiple_of(4) {
            n.push(0);
        }
    }
    let mut n = vec![0u8; 2];
    n.extend_from_slice(&value_len.to_le_bytes());
    n.extend_from_slice(&u16::from(text).to_le_bytes());
    for unit in key.encode_utf16().chain([0]) {
        n.extend_from_slice(&unit.to_le_bytes());
    }
    if !value.is_empty() {
        fill(&mut n);
        n.extend_from_slice(value);
    }
    for child in children {
        fill(&mut n);
        n.extend_from_slice(child);
    }
    let len = n.len() as u16;
    n[..2].copy_from_slice(&len.to_le_bytes());
    n
}

/// One resource with a numbered kind and a numbered name: a header of 32 bytes, then the data,
/// filled up to a multiple of four bytes.
fn entry(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, language: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    out.extend_from_slice(&[0xFF, 0xFF]);
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&[0xFF, 0xFF]);
    out.extend_from_slice(&name.to_le_bytes());
    // Data version.
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&language.to_le_bytes());
    // Version and characteristics.
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}
