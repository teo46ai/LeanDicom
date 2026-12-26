//! Validates the folder `tools/08g2/corpus.py` with the production reader
//! (`DicomReader::read_frame`). The folder path comes from the `LEAN_RLE_CORPUS` environment
//! variable; that is why it is skipped in the default run.

use lean_dicom::{DicomError, DicomReader, PixelBuffer, RleDefect};
use std::path::PathBuf;

fn le_bytes(p: &PixelBuffer) -> Vec<u8> {
    match p {
        PixelBuffer::U8(v) => v.clone(),
        PixelBuffer::I8(v) => v.iter().map(|&x| x as u8).collect(),
        PixelBuffer::U16(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        PixelBuffer::I16(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        PixelBuffer::Rgb8(v) => v.clone(),
    }
}

#[test]
#[ignore = "Requires LEAN_RLE_CORPUS: tools/08g2/run.ps1"]
fn corpus_matches_through_production_reader() {
    let root = PathBuf::from(std::env::var_os("LEAN_RLE_CORPUS").expect("LEAN_RLE_CORPUS"));
    let list = std::fs::read_to_string(root.join("list.txt")).unwrap();
    let reader = DicomReader::default();
    let (mut equal, mut rejected, mut native, mut fixed, mut changed, mut same) =
        (0, 0, 0, 0, 0, 0);
    let mut failures = Vec::new();
    for line in list.lines() {
        let [kind, name, expect] = line.split(' ').collect::<Vec<_>>()[..] else {
            panic!("{line}");
        };
        let rle = reader.read_frame(&root.join(format!("{name}.dcm")));
        if expect == "RowCrossing" {
            match rle {
                Err(DicomError::InvalidRle(RleDefect::RowCrossing)) => rejected += 1,
                other => failures.push(format!("{name}: refusal was expected, {:?}", other.err())),
            }
            continue;
        }
        let pixels = match rle {
            Ok((_, frame)) => frame.pixels,
            Err(e) => {
                failures.push(format!("{name}: {e}"));
                continue;
            }
        };
        let expected = std::fs::read(root.join(format!("{name}.raw"))).unwrap();
        if le_bytes(&pixels) != expected {
            failures.push(format!("{name}: pixel difference"));
            continue;
        }
        match kind {
            "case" => {
                equal += 1;
                let (_, plain) = reader
                    .read_frame(&root.join(format!("{name}-native.dcm")))
                    .unwrap();
                if plain.pixels == pixels {
                    native += 1;
                } else {
                    failures.push(format!("{name}: differs from native"));
                }
            }
            "fixed" => fixed += 1,
            "swap-changed" | "swap-same" => {
                let base = name.trim_end_matches("-swap");
                let original = std::fs::read(root.join(format!("{base}.raw"))).unwrap();
                if (le_bytes(&pixels) != original) != (kind == "swap-changed") {
                    failures.push(format!("{name}: swap class did not hold"));
                } else if kind == "swap-changed" {
                    changed += 1;
                } else {
                    same += 1;
                }
            }
            other => panic!("{other}"),
        }
    }
    println!(
        "{{\"rle_beklenen_ile_ayni\":{equal},\"native_ile_ayni\":{native},\"satir_asan_red\":{rejected},\
         \"duzeltilmis_ayni\":{fixed},\"takas_gorulen\":{changed},\"takas_etkisiz\":{same},\"hata\":{}}}",
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "{:?}",
        &failures[..failures.len().min(10)]
    );
    assert!(equal > 0 && native == equal);
}
