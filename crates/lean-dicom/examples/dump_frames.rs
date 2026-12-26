//! Writes every decoded color frame of every `NAME.dcm` in a folder to `NAME.lean` (RGB, frames one
//! after another), for a comparison with other readers (`tools/14a/compare.py`). Synthetic files only.

use lean_dicom::{DecodeControl, DicomReader, PixelBuffer};

fn main() {
    let dir = std::env::args().nth(1).expect("folder");
    let reader = DicomReader::default();
    for entry in std::fs::read_dir(dir).expect("folder") {
        let path = entry.expect("entry").path();
        if path.extension().is_none_or(|e| e != "dcm") {
            continue;
        }
        let bytes = std::fs::read(&path).expect("file");
        let len = bytes.len() as u64;
        let meta = reader.read_metadata(&path).expect("metadata");
        let frames = meta.image.expect("image").number_of_frames;
        let mut out = Vec::new();
        for f in 0..frames {
            let control = DecodeControl::new(&|| false);
            let source = std::io::Cursor::new(&bytes);
            match reader.decode_frame_at_controlled(source, len, &meta, f, &control) {
                Ok((d, _)) => match d.pixels {
                    PixelBuffer::Rgb8(v) => out.extend(v),
                    _ => println!("{} not color", path.display()),
                },
                Err(e) => println!("{} {f} {e}", path.display()),
            }
        }
        std::fs::write(path.with_extension("lean"), out).expect("write");
    }
}
