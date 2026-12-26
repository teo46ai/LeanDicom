//! Bulk verification with the real product reader. The scripts in `tools/08g3c` and `tools/08g3d`
//! speak the SAME protocol as `sv1-compare verify`:
//!   `jpeg_verify verify <folder> <output> [path-name]`
//! One line per `.dcm`: `name<TAB>ok` or `name<TAB>bozuk:reason | desteklenmiyor:reason |
//! dicom:text` (the words before the colon are fixed protocol tokens).
//! On success the stored values (little-endian, at the BitsAllocated width) are written to
//! `<output>/<name>.raw`.
//! Built only with the `jpeg-lossless` feature. NOT for patient data; for synthetic folders.
use std::path::Path;

use lean_dicom::{DicomError, DicomReader, PixelBuffer};

fn raw(p: PixelBuffer) -> Vec<u8> {
    match p {
        PixelBuffer::U8(v) => v,
        PixelBuffer::I8(v) => v.into_iter().map(|x| x as u8).collect(),
        PixelBuffer::U16(v) => v.into_iter().flat_map(u16::to_le_bytes).collect(),
        PixelBuffer::I16(v) => v.into_iter().flat_map(i16::to_le_bytes).collect(),
        PixelBuffer::Rgb8(v) => v,
    }
}

fn class(e: &DicomError) -> String {
    match e {
        DicomError::InvalidJpegLossless(r) => format!("bozuk:{r}"),
        DicomError::UnsupportedJpegLossless(r) => format!("desteklenmiyor:{r}"),
        other => format!("dicom:{other}"),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    assert!(
        args.len() >= 3 && args[0] == "verify",
        "usage: jpeg_verify verify <folder> <output>"
    );
    let (dir, out) = (Path::new(&args[1]), Path::new(&args[2]));
    std::fs::create_dir_all(out).expect("output folder");
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .expect("input folder")
        .map(|e| e.expect("girdi").path())
        .filter(|p| p.extension().is_some_and(|e| e == "dcm"))
        .collect();
    names.sort();
    let reader = DicomReader::default();
    for path in names {
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        match reader.read_frame(&path) {
            Ok((_, frame)) => {
                std::fs::write(out.join(format!("{name}.raw")), raw(frame.pixels)).expect("yaz");
                println!("{name}\tok");
            }
            Err(e) => println!("{name}\t{}", class(&e)),
        }
    }
}
