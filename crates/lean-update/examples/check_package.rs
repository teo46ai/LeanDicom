//! Checks a finished package exactly as an installed program would: signature, list, archive and
//! every file. `cargo run -p lean-update --example check_package -- FOLDER VERSION`

use lean_update::{Version, keys, manifest, manifest_name, package_name, platform, zip};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(dir), Some(version)) = (args.next(), args.next().and_then(|v| Version::parse(&v)))
    else {
        return Err("usage: check_package FOLDER VERSION".into());
    };
    let read = |name: String| std::fs::read(std::path::Path::new(&dir).join(name));
    let list = manifest_name(version);
    let m = manifest::verify(
        &read(list.clone())?,
        &read(format!("{list}.sig"))?,
        &keys::trusted(),
    )
    .map_err(|e| e.to_string())?;
    let archive = read(package_name(version))?;
    if m.version != version
        || m.size != archive.len() as u64
        || platform::sha256(&archive) != Some(m.sha256)
    {
        return Err("the package is not the one in the signed list".into());
    }
    zip::unpack(
        &archive,
        &m.files,
        &mut |entry, content| match platform::sha256(content) == Some(entry.sha256) {
            true => Ok(()),
            false => Err(lean_update::Error::Mismatch("file")),
        },
    )
    .map_err(|e| e.to_string())?;
    println!(
        "package {version}: signature, archive and {} files are right",
        m.files.len()
    );
    Ok(())
}
