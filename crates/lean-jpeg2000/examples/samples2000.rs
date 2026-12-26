//! Writes the samples of a JPEG 2000 stream as little-endian 32-bit integers, for `tools/14b/compare.py`.
//! `samples2000 IN OUT [IN OUT ...]`; prints one line per stream.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    for pair in args.as_chunks::<2>().0 {
        let data = std::fs::read(&pair[0]).expect("input");
        let run = || {
            let i = lean_jpeg2000::info(&data)?;
            let n = i.width as usize * i.height as usize * usize::from(i.components);
            let mut out = vec![0i32; n];
            let start = std::time::Instant::now();
            let i = lean_jpeg2000::decode(&data, &mut out, &|| false)?;
            Ok::<_, lean_jpeg2000::Reject>((i, out, start.elapsed()))
        };
        match run() {
            Ok((i, out, time)) => {
                let raw: Vec<u8> = out.iter().flat_map(|v| v.to_le_bytes()).collect();
                std::fs::write(&pair[1], raw).expect("output");
                println!(
                    "ok reversible={} {:.2}ms",
                    i.reversible,
                    time.as_secs_f64() * 1e3
                );
            }
            Err(e) => println!("{e:?}"),
        }
    }
}
