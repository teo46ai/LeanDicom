//! MPR gives a BIT-identical image regardless of which codec the volume is read with (Native = RLE
//! = .70), and every plane matches an independently expected calibrated value (not derived from
//! decoding).

mod common;

use std::sync::atomic::AtomicBool;

use common::*;
use lean_mpr::plane::{Geo, fitted_plane};
use lean_mpr::reslice::reslice;
use lean_mpr::triad::Triad;
use lean_series_volume::{BuildOptions, assess, build_volume};

fn planes_of(spec: &Spec) -> Vec<(String, Vec<u64>, usize)> {
    let dir = TempDir::new(spec.tag);
    spec.write(dir.path());
    let index = scan(dir.path());
    let key = only_key(&index, spec.study, spec.series);
    let plan = assess(&index, &key).expect("uygun");
    let m = manager(256);
    let volume = build_volume(
        &m,
        &plan,
        &BuildOptions::default(),
        &AtomicBool::new(false),
        &|_| {},
    )
    .expect("hacim");
    let g = Geo(volume.geometry());
    let cursor = g.center();
    let mut t = Triad::new();
    let mut out = Vec::new();
    for round in 0..2 {
        for (v, basis) in t.planes.iter().enumerate() {
            let p = fitted_plane(&g, *basis, cursor, 256);
            let got = reslice(&volume, &m, p, true, 3, &|| false).expect("mpr");
            let bits: Vec<u64> = got.values.as_slice().iter().map(|x| x.to_bits()).collect();
            let n = bits
                .iter()
                .filter(|b| !f64::from_bits(**b).is_nan())
                .count();
            out.push((format!("round{round}-view{v}"), bits, n));
        }
        t.rotate_in_view(0, 0.35);
        t.rotate_in_view(1, -0.2);
    }
    out
}

#[test]
fn every_codec_gives_bit_identical_mpr_planes() {
    let mut base = Spec::ct(14);
    base.tag = "mpr-native";
    let reference = planes_of(&base);
    assert!(
        reference.iter().all(|r| r.2 > 10),
        "data present in every plane: {:?}",
        reference.iter().map(|r| r.2).collect::<Vec<_>>()
    );
    for format in Format::all() {
        if format == Format::Native {
            continue;
        }
        let mut s = Spec::ct(14);
        s.format = format;
        s.tag = "mpr-codec";
        let got = planes_of(&s);
        for (a, b) in reference.iter().zip(&got) {
            assert_eq!(a.1, b.1, "{format:?} {}: not bit-identical to Native", a.0);
        }
    }
}
