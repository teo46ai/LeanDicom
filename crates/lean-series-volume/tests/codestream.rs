//! JPEG-LS and JPEG 2000 series: a lossless one gives the volume, the MPR planes and the
//! projections of its Native twin, bit by bit; `.81` and `.91` are refused.
#![cfg(all(feature = "jpeg-ls", feature = "jpeg-2000"))]

mod common;

use std::sync::atomic::AtomicBool;

use common::synth::streams::{J2K, J2K_LOSSLESS, JLS, JLS_NEAR, gray, streams};
use common::synth::{Synth, clip_items, pad};
use common::*;
use lean_mpr::plane::{Geo, fitted_plane};
use lean_mpr::reslice::reslice;
use lean_mpr::triad::Triad;
use lean_series_volume::{BuildOptions, PIXELS_LOSSY, Rejection, assess, build_volume};

const SLICES: usize = 6;

fn compress(name: &str, uid: &str, k: usize, s: &mut Synth) {
    s.ts = uid.into();
    s.pixel_items(clip_items(
        &[vec![pad(streams(name)[k].data.clone(), 0)]],
        false,
    ));
}

fn spec(tag: &'static str, tweak: Option<fn(usize, &mut Synth)>) -> Spec {
    let mut s = Spec::ct(SLICES);
    s.rows = 32;
    s.cols = 40;
    s.values = Some(|_, k| gray(40, 32, 12, true, k));
    s.tweak = tweak;
    s.tag = tag;
    s
}

/// The planes and the slab extremes of a series as bits.
fn images(spec: &Spec) -> Vec<Vec<u64>> {
    let dir = TempDir::new(spec.tag);
    spec.write(dir.path());
    let index = scan(dir.path());
    let plan = assess(&index, &only_key(&index, spec.study, spec.series)).expect("volume");
    let m = manager(256);
    let stop = AtomicBool::new(false);
    let volume = build_volume(&m, &plan, &BuildOptions::default(), &stop, &|_| {}).expect("volume");
    let g = Geo(volume.geometry());
    let mut t = Triad::new();
    t.rotate_in_view(0, 0.35);
    t.planes
        .iter()
        .chain(&Triad::new().planes)
        .map(|basis| {
            let p = fitted_plane(&g, *basis, g.center(), 128);
            let got = reslice(&volume, &m, p, true, 3, &|| false).expect("mpr");
            got.values.as_slice().iter().map(|v| v.to_bits()).collect()
        })
        .collect()
}

#[test]
fn lossless_series_equal_the_native_volume_in_every_plane() {
    let native = images(&spec("cs-native", None));
    assert!(
        native
            .iter()
            .all(|p| p.iter().any(|v| !f64::from_bits(*v).is_nan()))
    );
    let jls = spec("cs-jls", Some(|k, s| compress("stack-jls", JLS, k, s)));
    assert!(images(&jls) == native, "JPEG-LS");
    let j2k = spec(
        "cs-j2k",
        Some(|k, s| compress("stack-j2k", J2K_LOSSLESS, k, s)),
    );
    assert!(images(&j2k) == native, "JPEG 2000");
    // One slice from another place must be visible.
    let wrong = spec(
        "cs-wrong",
        Some(|k, s| compress("stack-jls", JLS, k.max(1), s)),
    );
    assert!(images(&wrong) != native);
}

#[test]
fn lossy_and_uncertain_series_give_no_volume() {
    for (tag, tweak) in [
        (
            "cs-81",
            (|k, s| compress("stack-jls", JLS_NEAR, k, s)) as fn(usize, &mut Synth),
        ),
        ("cs-91", |k, s| compress("stack-j2k", J2K, k, s)),
    ] {
        let s = spec(tag, Some(tweak));
        let dir = TempDir::new(tag);
        s.write(dir.path());
        let index = scan(dir.path());
        let refused = assess(&index, &only_key(&index, s.study, s.series)).unwrap_err();
        assert_eq!(refused, Rejection::UnsupportedPixels(PIXELS_LOSSY), "{tag}");
    }
}
