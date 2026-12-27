//! What the index makes of a folder and what the reader decodes, one line per stack and per frame,
//! for a comparison with another reader (`tools/14c1/compare.py`). Prints file names and geometry:
//! public or synthetic files only.

use lean_dicom::{DecodeControl, DicomReader, PixelBuffer};
use lean_index::{IndexEngine, ScanOptions, ScanRequest};

fn sums(p: &PixelBuffer) -> (i64, i64) {
    fn go(v: impl Iterator<Item = i64>) -> (i64, i64) {
        v.zip(1i64..).fold((0, 0), |(a, b), (x, i)| {
            (a + x, b.wrapping_add(x.wrapping_mul(i)))
        })
    }
    match p {
        PixelBuffer::U8(v) | PixelBuffer::Rgb8(v) => go(v.iter().map(|&x| x.into())),
        PixelBuffer::I8(v) => go(v.iter().map(|&x| x.into())),
        PixelBuffer::U16(v) => go(v.iter().map(|&x| x.into())),
        PixelBuffer::I16(v) => go(v.iter().map(|&x| x.into())),
    }
}

fn main() {
    let dir = std::env::args().nth(1).expect("folder");
    let dir = std::fs::canonicalize(dir).expect("folder");
    let report = IndexEngine::new(ScanOptions::default())
        .expect("engine")
        .scan(ScanRequest::directory(&dir, true))
        .expect("scan");
    let x = report.index;
    for (n, c) in x.candidates().enumerate() {
        let axes: Vec<_> = c
            .group
            .iter()
            .flat_map(|g| g.axes.iter())
            .map(|a| format!("{:?}={}", a.kind, a.values.len()))
            .collect();
        println!(
            "stack|{n}|{:?}|{}|{}|{}|{:?}",
            c.class,
            c.instances.len(),
            c.volume.is_some(),
            axes.join(","),
            c.geometry_error
        );
        for i in &c.instances {
            let path =
                std::fs::canonicalize(&x.source(i.source).expect("source").path).expect("path");
            let name = path.strip_prefix(&dir).expect("inside").display();
            let at = i.plane.as_ref().map(|p| p.origin());
            println!("in|{n}|{name}|{}|{at:?}|{:?}", i.frame, i.calibration);
        }
    }
    let reader = DicomReader::default();
    let mut names = Vec::new();
    let mut folders = vec![dir.clone()];
    while let Some(d) = folders.pop() {
        for e in std::fs::read_dir(d).expect("folder") {
            let p = e.expect("entry").path();
            if p.is_dir() {
                folders.push(p);
            } else {
                names.push(p);
            }
        }
    }
    names.sort();
    for path in names {
        let name = path.strip_prefix(&dir).expect("inside").display();
        let bytes = std::fs::read(&path).expect("file");
        let meta = match reader.read_metadata(&path) {
            Ok(m) => m,
            Err(e) => {
                println!("error|{name}|{e}");
                continue;
            }
        };
        let frames = meta.image.as_ref().map_or(0, |i| i.number_of_frames);
        for f in 0..frames {
            let control = DecodeControl::new(&|| false);
            let source = std::io::Cursor::new(&bytes);
            match reader.decode_frame_at_controlled(source, bytes.len() as u64, &meta, f, &control)
            {
                Ok((d, _)) => {
                    let (a, b) = sums(&d.pixels);
                    println!("px|{name}|{f}|{a}|{b}");
                }
                Err(e) => {
                    println!("error|{name}|frame {f}: {e}");
                    break;
                }
            }
        }
    }
}
