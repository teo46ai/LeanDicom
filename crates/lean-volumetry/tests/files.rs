//! Files come back as they were, damaged and foreign ones are refused.
//!
//! With `LEAN_SEG_OUT` set to a folder the files are left there, for `tools/14d/check_files.py`
//! and for other programs.

use std::collections::BTreeMap;

use lean_geometry::Vec3;
use lean_volumetry::dicomseg::{self, Part, Source, Stamp};
use lean_volumetry::doc::{Change, Document, Mode, Origin, Outline, Overlap};
use lean_volumetry::export::{self, Row, Solid};
use lean_volumetry::grid::{Block, Grid};
use lean_volumetry::mask::Mask;
use lean_volumetry::phantom::Dice;
use lean_volumetry::place::{Fit, Plane, Planes};
use lean_volumetry::project::{self, Fault, Foreign, Key};
use lean_volumetry::surface::Surface;
use lean_volumetry::{measure, nifti};

fn go() -> bool {
    false
}

fn grids() -> Vec<(&'static str, Grid)> {
    let (s, c) = 0.35f64.sin_cos();
    let x = Vec3::new(c, s, 0.0);
    let y = Vec3::new(-s * 0.9, c * 0.9, 19f64.sqrt() / 10.0);
    let z = x.cross(y);
    let n = [70, 61, 23];
    let o = Vec3::new(-81.25, -120.5, 712.75);
    let up = Vec3::new(0.0, 0.0, 1.0);
    let ax = (Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0));
    let mut heights = vec![0.0];
    for k in 0..22 {
        heights.push(heights[k] + [1.0, 2.5, 1.5][k % 3]);
    }
    vec![
        ("axial", Grid::even(n, o, ax.0 * 0.8, ax.1 * 0.7, up * 2.5)),
        ("turned", Grid::even(n, o, x * 0.8, y * 0.7, z * 2.5)),
        ("mirrored", Grid::even(n, o, x * 0.8, y * 0.7, z * -2.5)),
        (
            "tilted",
            Grid::even(n, o, ax.0 * 0.8, ax.1 * 0.7, (up + ax.1 * 0.3) * 2.5),
        ),
        (
            "uneven",
            Grid::uneven(n, o, ax.0 * 0.8, ax.1 * 0.7, up, heights),
        ),
    ]
}

/// Two bodies without a symmetry, so that a mirrored axis would show.
fn masks(g: &Grid) -> [Mask; 2] {
    let b = Block::whole(g.n());
    let make = |f: &dyn Fn([usize; 3]) -> bool| {
        let v: Vec<u8> = (0..b.len()).map(|i| u8::from(f(b.place(i)))).collect();
        Mask::from_bytes(g.n(), b, &v)
    };
    [
        make(&|[x, y, z]| x + 2 * y + 3 * z < 90 && x > 4 && y > 7 && z > 1),
        make(&|[x, y, z]| x > 40 && y > 30 + z && z > 3 && z != 9),
    ]
}

fn source(g: &Grid, frames: bool) -> Source {
    Source {
        class: if frames {
            "1.2.840.10008.5.1.4.1.1.2.1"
        } else {
            "1.2.840.10008.5.1.4.1.1.2"
        }
        .into(),
        study: "2.25.1001".into(),
        series: "2.25.1002".into(),
        frame_of_reference: "2.25.1003".into(),
        patient_name: "SYNTHETIC^ŞEKİL".into(),
        patient_id: "PHANTOM-1".into(),
        study_date: "20260101".into(),
        study_time: "101500".into(),
        images: (0..g.n()[2])
            .map(|z| {
                if frames {
                    ("2.25.2000".into(), Some(z as u32 + 1))
                } else {
                    (format!("2.25.{}", 3000 + z), None)
                }
            })
            .collect(),
        ..Source::default()
    }
}

fn stamp() -> Stamp {
    Stamp {
        date: "20260102".into(),
        time: "120000".into(),
        uids: [1, 2, 3].map(|k| dicomseg::uid(0x1234_5678_9ABC_DEF0_1122_3344_5566_7788 + k)),
        version: "0.0".into(),
    }
}

fn keep(name: &str, bytes: &[u8]) {
    if let Some(d) = std::env::var_os("LEAN_SEG_OUT") {
        let d = std::path::PathBuf::from(d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(name), bytes).unwrap();
    }
}

#[test]
fn dicom_segmentations_come_back_voxel_for_voxel() {
    for (name, g) in grids() {
        for frames in [false, true] {
            let [a, b] = masks(&g);
            let empty = Mask::new(g.n());
            let parts = [
                Part {
                    name: "Lésion, 1\\2",
                    color: [226, 72, 72],
                    mask: &a,
                    by_hand: false,
                },
                Part {
                    name: "empty",
                    color: [0, 0, 0],
                    mask: &empty,
                    by_hand: true,
                },
                Part {
                    name: "Organ",
                    color: [40, 190, 190],
                    mask: &b,
                    by_hand: true,
                },
            ];
            let mut file = Vec::new();
            let count =
                dicomseg::write(&mut file, &parts, &g, &source(&g, frames), &stamp(), |_| {
                    true
                })
                .unwrap();
            assert_eq!(count, 2);
            keep(
                &format!("{name}{}.dcm", if frames { "_frames" } else { "" }),
                &file,
            );
            let r = dicomseg::read(&file, 1 << 28).unwrap();
            assert_eq!(
                (r.series.as_slice(), r.study.as_str()),
                (&["2.25.1002".to_owned()][..], "2.25.1001")
            );
            assert_eq!(r.segments.len(), 2);
            for (s, (mask, color)) in r
                .segments
                .iter()
                .zip([(&a, [226, 72, 72]), (&b, [40, 190, 190])])
            {
                assert_eq!(s.planes.fit(&g), Fit::Exact { outside: 0 }, "{name}");
                assert_eq!(&s.planes.exact(&g).unwrap(), mask, "{name}");
                assert_eq!(&s.planes.sampled(&g, &go).unwrap().unwrap(), mask, "{name}");
                let c = s.color.unwrap();
                assert!((0..3).all(|k| c[k].abs_diff(color[k]) <= 1), "{c:?}");
            }
            assert_eq!(r.segments[0].name, "Lésion, 12");
            // Cut and changed files are refused or read, never a crash.
            let mut dice = Dice::new(5);
            for _ in 0..300 {
                let at = (dice.unit() * file.len() as f64) as usize;
                assert!(dicomseg::read(&file[..at], 1 << 28).is_err());
                let mut bad = file.clone();
                for _ in 0..4 {
                    bad[132 + (dice.unit() * 6000.0) as usize] = (dice.unit() * 256.0) as u8;
                }
                let _ = dicomseg::read(&bad, 1 << 28);
            }
        }
    }
}

#[test]
fn nifti_comes_back_voxel_for_voxel() {
    for (name, g) in grids() {
        let [a, b] = masks(&g);
        let b = b.minus(&a);
        for packed in [false, true] {
            let mut file = Vec::new();
            let r = nifti::write(&mut file, &[&a, &b], &g, packed, |_| true);
            if name == "uneven" {
                assert!(r.is_err() && nifti::refusal(&g).is_some());
                continue;
            }
            assert_eq!(r.unwrap(), 0);
            keep(
                &format!("{name}.nii{}", if packed { ".gz" } else { "" }),
                &file,
            );
            let l = nifti::read(&file, 1 << 28).unwrap();
            assert!(l.placed);
            for ((id, p), (want, m)) in l.labels.iter().zip([(1, &a), (2, &b)]) {
                assert_eq!(*id, want);
                assert_eq!(
                    &p.exact(&g)
                        .unwrap_or_else(|| panic!("{name} {:?}", p.fit(&g))),
                    m,
                    "{name}"
                );
            }
            // The rotation alone says the same as the full affine.
            if !packed && name != "tilted" {
                file[254] = 0;
                let l = nifti::read(&file, 1 << 28).unwrap();
                assert_eq!(
                    l.labels[0].1.exact(&g).as_ref(),
                    Some(&a),
                    "{name} by rotation"
                );
            }
            for at in (0..file.len()).step_by(1 + file.len() / 200) {
                assert!(nifti::read(&file[..at], 1 << 28).is_err());
            }
        }
    }
}

/// The number of a label is the stored one times the slope of the header.
#[test]
fn nifti_labels_follow_the_slope() {
    let g = &grids()[0].1;
    let [a, b] = masks(g);
    let mut file = Vec::new();
    nifti::write(&mut file, &[&a, &b.minus(&a)], g, false, |_| true).unwrap();
    file[112..116].copy_from_slice(&3f32.to_le_bytes());
    let l = nifti::read(&file, 1 << 28).unwrap();
    let ids: Vec<_> = l.labels.iter().map(|x| x.0).collect();
    assert_eq!(ids, [3, 6]);
    assert_eq!(l.labels[0].1.exact(g), Some(a));
}

/// The same voxels with the axes in another order are found; shifted ones are not taken silently.
#[test]
fn other_axes_fit_and_other_places_do_not() {
    let g = &grids()[1].1;
    let [a, _] = masks(g);
    let n = g.n();
    // Sagittal slices that run from right to left and bottom to top.
    let planes = |shift: Vec3| Planes {
        n: [n[1], n[2]],
        x: g.step(1),
        y: g.step(2) * -1.0,
        gap: Some(0.8),
        planes: (0..n[0])
            .rev()
            .map(|x| Plane {
                at: g.world([x as f64, 0.0, n[2] as f64 - 1.0]) + shift,
                set: (0..n[1] * n[2])
                    .map(|k| u8::from(a.get([x, k % n[1], n[2] - 1 - k / n[1]])))
                    .collect(),
            })
            .collect(),
    };
    let p = planes(Vec3::new(0.0, 0.0, 0.0));
    assert_eq!(p.fit(g), Fit::Exact { outside: 0 });
    assert_eq!(p.exact(g).unwrap(), a);
    assert_eq!(p.sampled(g, &go).unwrap().unwrap(), a);
    let p = planes(g.step(0) * 0.3);
    assert!(p.exact(g).is_none());
    assert!(matches!(p.fit(g), Fit::Different { off_mm } if (off_mm - 0.24).abs() < 0.01));
    assert_eq!(p.sampled(g, &go).unwrap().unwrap(), a);
    let p = planes(g.step(0) * 40.0);
    assert!(matches!(p.fit(g), Fit::Exact { outside } if outside > 1000));
}

fn document(g: &Grid) -> Document {
    let [a, b] = masks(g);
    let mut d = Document::new(g.n());
    for (k, m) in [a, b].iter().enumerate() {
        let id = d.create(Some(["Tümör", "=Organ"][k]));
        let c = Change {
            voxels: m,
            mode: Mode::Add,
            overlap: Overlap::Allow,
            origin: [Origin::Automatic, Origin::Manual][k],
            scope: None,
            slice: None,
        };
        d.apply(id, &c).unwrap();
        let s = d.get_mut(id).unwrap();
        s.group = "Group, A".into();
        s.locked = k == 1;
        let line = Outline {
            points: vec![[1.5, 2.25], [9.0, 3.0], [4.0, 8.125]],
            curved: k == 0,
        };
        s.outlines.insert((2, 5), vec![line]);
    }
    d
}

#[test]
fn projects_come_back_and_belong_to_one_series() {
    for (_, g) in grids() {
        let mut key = Key::new(&g);
        (key.study, key.series) = ("2.25.1".into(), "2.25.2".into());
        key.images = (0..g.n()[2])
            .map(|z| (format!("2.25.{}", z + 10), 0))
            .collect();
        let d = document(&g);
        let notes = BTreeMap::from([("program".to_owned(), "LeanDicom 0.0".to_owned())]);
        let file = project::write(&key, &d, &notes);
        let p = project::read(&file, 1 << 28).unwrap();
        assert_eq!((&p.key, &p.document, &p.notes), (&key, &d, &notes));
        assert_eq!(p.key.check(&key), Ok(()));
        let change = |f: &dyn Fn(&mut Key)| {
            let mut k = key.clone();
            f(&mut k);
            p.key.check(&k)
        };
        assert_eq!(change(&|k| k.study.push('1')), Err(Foreign::Study));
        assert_eq!(change(&|k| k.series.push('1')), Err(Foreign::Series));
        assert_eq!(change(&|k| k.n[0] += 1), Err(Foreign::Size));
        assert_eq!(
            change(&|k| k.images[3].0.push('1')),
            Err(Foreign::Images(1))
        );
        assert_eq!(change(&|k| k.at[7][2] += 0.02), Err(Foreign::Place));
        assert_eq!(change(&|k| k.x[1] += 0.001), Err(Foreign::Place));
        for at in (0..file.len()).step_by(1 + file.len() / 300) {
            assert!(project::read(&file[..at], 1 << 28).is_err());
            let mut bad = file.clone();
            bad[at] ^= 0x41;
            // Names of blocks have no checksum: an unknown block is passed over.
            if let Ok(p) = project::read(&bad, 1 << 28) {
                assert!(p.document.segments.len() < 2 || p.notes.is_empty(), "{at}");
            }
        }
        let mut newer = file.clone();
        newer[5] = 2;
        assert_eq!(project::read(&newer, 1 << 28).err(), Some(Fault::Newer));
        assert_eq!(
            project::read(b"PK\x03\x04 other", 1 << 28).err(),
            Some(Fault::NotAProject)
        );
    }
}

#[test]
fn surfaces_and_tables() {
    let g = &grids()[1].1;
    let [a, b] = masks(g);
    let solids: Vec<Solid<'_>> = [("Tümör 1", &a, [226, 72, 72]), ("b", &b, [1, 2, 3])]
        .into_iter()
        .map(|(name, m, color)| {
            let (at, faces) = Surface::build(m, g, usize::MAX, &go).unwrap().joined();
            Solid {
                name,
                color,
                at,
                faces,
            }
        })
        .collect();
    let mut stl = Vec::new();
    export::stl(&mut stl, &solids[0], g.origin()).unwrap();
    assert_eq!(stl.len(), 84 + 50 * solids[0].faces.len());
    // Not the word that starts an STL made of text.
    assert!(!stl.starts_with(b"solid"));
    let (mut obj, mut ply) = (Vec::new(), Vec::new());
    export::obj(&mut obj, &solids, g.origin()).unwrap();
    export::ply(&mut ply, &solids, g.origin()).unwrap();
    keep("a.stl", &stl);
    keep("both.obj", &obj);
    keep("both.ply", &ply);
    let text = String::from_utf8(obj).unwrap();
    let highest = text
        .lines()
        .filter(|l| l.starts_with("f "))
        .flat_map(|l| {
            l[2..]
                .split(' ')
                .map(|v| v.parse::<usize>().unwrap())
                .collect::<Vec<_>>()
        })
        .max();
    assert_eq!(
        highest,
        Some(text.lines().filter(|l| l.starts_with("v ")).count())
    );
    let s = measure::shape(&a, g, &go).unwrap().unwrap();
    let rows = [
        Row {
            name: "=1+1, \"x\"",
            group: "",
            label: 1,
            shape: Ok(&s),
            values: None,
        },
        Row {
            name: "b\n",
            group: "g",
            label: 2,
            shape: Err("uneven, slices"),
            values: None,
        },
    ];
    let csv = export::csv(&rows, "HU");
    keep("table.csv", csv.as_bytes());
    let json = export::json(&rows, "HU", &[("program", "LeanDicom \\ \"x\"".into())]);
    keep("table.json", json.as_bytes());
    assert!(csv.contains("1,\"'=1+1, \"\"x\"\"\",,"));
}
