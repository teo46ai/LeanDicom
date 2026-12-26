//! Writes the decoded components (`c0 c1 c2` per pixel, no color conversion) of every `NAME.jpg` in a
//! folder to `NAME.lean`, for a comparison with other decoders (`tools/14a/compare.py`).

fn main() {
    let dir = std::env::args().nth(1).expect("folder");
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .expect("folder")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "jpg"))
        .collect();
    paths.sort();
    for path in paths {
        let data = std::fs::read(&path).expect("file");
        let go = || false;
        let result = lean_jpeg_baseline::color_header(&data, &go).and_then(|i| {
            let mut out = vec![0; usize::from(i.width) * usize::from(i.height) * 3];
            lean_jpeg_baseline::decode_color(&data, i.width, i.height, &mut out, &go).map(|_| out)
        });
        match result {
            Ok(out) => std::fs::write(path.with_extension("lean"), out).expect("write"),
            Err(e) => println!("{} {e:?}", path.display()),
        }
    }
}
