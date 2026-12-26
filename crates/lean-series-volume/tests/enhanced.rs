//! A volume of an Enhanced object against its classic twin (one file per slice) and against values
//! written out here: `stored * slope + intercept` at `origin + index * spacing`.
mod common;
#[path = "../../lean-dicom/tests/support/enhanced.rs"]
mod enh;

use std::sync::atomic::AtomicBool;

use common::{Synth, TempDir, manager, scan};
use enh::*;
use lean_geometry::{PatientPoint, Vec3};
use lean_mpr::plane::{Geo, fitted_plane};
use lean_mpr::reslice::reslice;
use lean_mpr::triad::Triad;
use lean_series_volume::{BuildOptions, Rejection, SeriesRef, assess, build_volume, candidates};
use lean_volume::{Filter, Volume};

const N: u16 = 12;
const SLICES: u16 = 9;
const PHASES: u16 = 3;

fn z(s: u16) -> f64 {
    f64::from(s) * 2.5 - 7.0
}
/// Every slice of every phase has its own calibration.
fn calibration(s: u16, p: u16) -> (f64, f64) {
    (1.0 + f64::from(s) * 0.25, -1000.0 - f64::from(p) * 100.0)
}

fn enhanced(ts: &str) -> Object {
    let mut v: Vec<Frame> = (0..SLICES)
        .flat_map(|s| (0..PHASES).map(move |p| (s, p)))
        .map(|(s, p)| {
            let (slope, intercept) = calibration(s, p);
            frame(N, s, p, z(s))
                .phase(u32::from(p) + 1)
                .rescale(slope, intercept, "HU")
        })
        .collect();
    shuffle(&mut v, 11);
    let mut o = Object::ct(1, v, N);
    o.shared[0].remove(&TRANSFORM);
    o.transfer_syntax = ts.into();
    o
}

fn classic(dir: &TempDir, phase: u16) {
    for s in 0..SLICES {
        let (slope, intercept) = calibration(s, phase);
        let mut f = Synth::ct();
        f.shape(N, N, 16, 16, 0)
            .ui(0x08, 0x18, &format!("{ROOT}.5.{phase}.{s}"))
            .ui(0x20, 0x0E, &format!("{ROOT}.6.{phase}"))
            .is(0x20, 0x13, &format!("{}", s + 1))
            .ds(0x20, 0x32, &format!("-10\\-20\\{}", z(s)))
            .ds(0x28, 0x30, "0.5\\0.5")
            .ds(0x28, 0x1053, &slope.to_string())
            .ds(0x28, 0x1052, &intercept.to_string())
            .cs(0x28, 0x1054, "HU");
        f.pixel_ow(
            mark(N, s, phase)
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect(),
        );
        std::fs::write(dir.path().join(format!("{phase}-{s}.dcm")), f.build()).unwrap();
    }
}

fn volumes(dir: &TempDir) -> Vec<Volume> {
    let index = scan(dir.path());
    let keys: Vec<SeriesRef> = candidates(&index);
    let m = manager(256);
    let stop = AtomicBool::new(false);
    keys.iter()
        .map(|k| {
            let plan = assess(&index, k).expect("volume");
            assert!(plan.slices.iter().all(|s| s.plane.origin().0.x == -10.0));
            build_volume(&m, &plan, &BuildOptions::default(), &stop, &|_| {}).expect("built")
        })
        .collect()
}

fn planes(v: &Volume) -> Vec<Vec<u64>> {
    let m = manager(256);
    let g = Geo(v.geometry());
    let mut t = Triad::new();
    t.rotate_in_view(0, 0.3);
    t.rotate_in_view(1, -0.2);
    let one = |b| {
        let p = fitted_plane(&g, b, g.center(), 64);
        let r = reslice(v, &m, p, true, 2, &|| false).expect("mpr");
        r.values
            .as_slice()
            .iter()
            .map(|x: &f64| x.to_bits())
            .collect()
    };
    t.planes.iter().map(|b| one(*b)).collect()
}

#[test]
fn every_phase_gives_the_volume_of_its_classic_twin_and_the_expected_values() {
    let twins = TempDir::new("enh-twin");
    (0..PHASES).for_each(|p| classic(&twins, p));
    let want = volumes(&twins);
    for ts in [EXPLICIT, IMPLICIT] {
        let d = TempDir::new("enh-vol");
        std::fs::write(d.path().join("a.dcm"), enhanced(ts).build()).unwrap();
        let got = volumes(&d);
        assert_eq!(got.len(), usize::from(PHASES));
        for (p, v) in got.iter().enumerate() {
            let p = p as u16;
            for s in 0..SLICES {
                let (slope, intercept) = calibration(s, p);
                for (i, stored) in mark(N, s, p).into_iter().enumerate() {
                    let (x, y) = (i % usize::from(N), i / usize::from(N));
                    let at = Vec3::new(-10.0 + x as f64 * 0.5, -20.0 + y as f64 * 0.5, z(s));
                    let v = v.sample(PatientPoint(at), Filter::Nearest).expect("inside");
                    assert!((v - (f64::from(stored) * slope + intercept)).abs() < 1e-9);
                }
            }
            assert_eq!(planes(v), planes(&want[usize::from(p)]), "phase {p}");
        }
    }
}

#[test]
fn an_uncertain_group_is_refused_for_its_own_reason() {
    let mut o = enhanced(EXPLICIT);
    for f in &mut o.frames {
        // Marks the frame with an index of a dimension nobody declared, different in each half.
        let half = u32::from(f.pixels[0] > 4) + 1;
        *f = f.clone().index(&[half]);
    }
    let d = TempDir::new("enh-ref");
    std::fs::write(d.path().join("a.dcm"), o.build()).unwrap();
    let index = scan(d.path());
    let keys = candidates(&index);
    assert_eq!(keys.len(), 6);
    for k in &keys {
        assert!(matches!(
            assess(&index, k),
            Err(Rejection::UncertainGroup(_))
        ));
    }
}

/// One frame of phase 2 contradicts the shared calibration: only that phase loses its volume.
#[test]
fn a_broken_calibration_costs_only_the_volume_it_is_in() {
    let mut o = enhanced(EXPLICIT);
    let bad = o
        .frames
        .iter_mut()
        .find(|f| f.pixels[..2] == [4, 1])
        .unwrap();
    *bad = bad.clone().rescale(f64::NAN, 0.0, "HU");
    let d = TempDir::new("enh-bad");
    std::fs::write(d.path().join("a.dcm"), o.build()).unwrap();
    let index = scan(d.path());
    let ok: Vec<bool> = candidates(&index)
        .iter()
        .map(|k| assess(&index, k).is_ok())
        .collect();
    assert_eq!(ok, [true, false, true]);
}
