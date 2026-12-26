//! Enhanced CT/MR grouping. The truth is in the pixels of the synthetic frames (slice, group), so
//! no expectation is computed with the code under test.
mod common;
#[path = "../../lean-dicom/tests/support/enhanced.rs"]
mod enh;

use common::{StackCandidate, StackClass, TempDir, scan_dir};
use enh::*;
use lean_index::{AxisKind, StudyIndex};

fn index(files: &[(&str, &Object)]) -> StudyIndex {
    let d = TempDir::new("enh");
    for (name, o) in files {
        d.write(name, &o.build());
    }
    scan_dir(&d, 2).index
}

/// (slice, group) of every frame of a candidate, read from the pixels.
fn marks(files: &[&Object], x: &StudyIndex, c: &StackCandidate) -> Vec<(u16, u16)> {
    let one = |i: &lean_index::InstanceRecord| {
        let name = x.source(i.source).unwrap().path.clone();
        let n: usize = name.file_stem().unwrap().to_str().unwrap().parse().unwrap();
        let f = &files[n].frames[i.frame as usize];
        (f.pixels[0], f.pixels[1])
    };
    c.instances.iter().map(one).collect()
}

fn all(x: &StudyIndex) -> Vec<&StackCandidate> {
    x.candidates().collect()
}

/// Every group holds one `group` mark, all its slices in order (top to bottom), and is a volume.
fn expect_grid(o: &Object, slices: u16, groups: u16) -> StudyIndex {
    let x = index(&[("0.dcm", o)]);
    let c = all(&x);
    assert_eq!(c.len(), usize::from(groups));
    for (g, c) in c.iter().enumerate() {
        let want: Vec<_> = (0..slices).rev().map(|s| (s, g as u16)).collect();
        assert_eq!(marks(&[o], &x, c), want, "group {g}");
        assert_eq!(c.class, StackClass::RegularVolumeCandidate);
        let v = c.volume.as_ref().unwrap();
        // The volume runs along the normal: ascending z.
        let z: Vec<_> = v
            .order
            .iter()
            .map(|&i| marks(&[o], &x, c)[i as usize].0)
            .collect();
        assert_eq!(z, (0..slices).collect::<Vec<_>>());
        assert_eq!(v.order.len(), usize::from(slices));
    }
    x
}

fn axes(c: &StackCandidate) -> Vec<(AxisKind, usize)> {
    let g = c.group.as_ref().unwrap();
    g.axes.iter().map(|a| (a.kind, a.values.len())).collect()
}

#[test]
fn one_file_with_300_slices_is_one_stack_in_any_frame_order() {
    for seed in [0, 5, 99] {
        let mut f: Vec<_> = (0..300)
            .map(|k| frame(8, k, 0, f64::from(k) * 1.5))
            .collect();
        if seed != 0 {
            shuffle(&mut f, seed);
        }
        let x = expect_grid(&Object::ct(1, f, 8), 300, 1);
        assert_eq!(axes(all(&x)[0]), []);
        assert_eq!(x.sources.len(), 1);
    }
}

#[test]
fn thirty_slices_in_four_mixed_phases_are_four_stacks() {
    for seed in [0, 1, 77] {
        // With and without dimension indices: the temporal index of the frame is enough.
        let plain = Object::ct(1, dynamic(8, 30, 4, seed), 8);
        for o in [plain.clone().dimensions(&DYNAMIC_DIMENSIONS), plain] {
            let x = expect_grid(&o, 30, 4);
            let c = all(&x);
            assert_eq!(axes(c[0]), [(AxisKind::Phase, 4)]);
            let times: Vec<f64> = c[0].group.as_ref().unwrap().axes[0]
                .values
                .iter()
                .map(|v| v.time_ms.unwrap().1)
                .collect();
            assert!(times.windows(2).all(|w| w[1] - w[0] == 60_000.0));
        }
    }
}

fn grid(slices: u16, groups: u16, f: impl Fn(Frame, u16, u16) -> Frame) -> Vec<Frame> {
    let mut v: Vec<Frame> = (0..slices)
        .flat_map(|s| (0..groups).map(move |g| (s, g)))
        .map(|(s, g)| f(frame(8, s, g, f64::from(s) * 3.0), s, g))
        .collect();
    shuffle(&mut v, 42);
    v
}

#[test]
fn echoes_b_values_and_directions_do_not_mix() {
    let echo = grid(6, 2, |f, _, g| f.echo(10.0 + 20.0 * f64::from(g)));
    let x = expect_grid(&Object::mr(1, echo, 8), 6, 2);
    let c = all(&x);
    assert_eq!(axes(c[0]), [(AxisKind::Echo, 2)]);
    assert_eq!(c[0].group.as_ref().unwrap().axes[0].values[1].text, "30 ms");

    // b = 0 without a direction, then three directions at one b-value; two of them opposite.
    let dirs = [[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]];
    let dwi = grid(5, 4, |f, _, g| match g {
        0 => f.diffusion(0.0, "NONE", None),
        g => f.diffusion(1000.0, "DIRECTIONAL", Some(dirs[usize::from(g) - 1])),
    });
    let x = expect_grid(&Object::mr(1, dwi, 8), 5, 4);
    let c = all(&x);
    assert_eq!(
        axes(c[0]),
        [(AxisKind::BValue, 2), (AxisKind::Direction, 4)]
    );
    assert!(
        c.iter()
            .all(|c| c.group.as_ref().unwrap().refused.is_none())
    );
    let two = grid(5, 2, |f, _, g| {
        f.diffusion(
            800.0,
            "DIRECTIONAL",
            Some([0.0, 0.0, f64::from(g) * 2.0 - 1.0]),
        )
    });
    expect_grid(&Object::mr(1, two, 8), 5, 2);
}

#[test]
fn a_derived_map_is_not_part_of_the_original_stack() {
    let v = grid(5, 2, |f, _, g| {
        f.kind(
            true,
            [
                "ORIGINAL\\PRIMARY\\DIFFUSION\\NONE",
                "DERIVED\\PRIMARY\\DIFFUSION\\ADC",
            ][usize::from(g)],
        )
    });
    let x = expect_grid(&Object::mr(1, v, 8), 5, 2);
    assert_eq!(all(&x)[1].role, lean_index::ImageRole::Derived);
}

/// Cardiac phases without a temporal index; the trigger delay is a little different per slice.
#[test]
fn trigger_delays_that_differ_from_slice_to_slice_still_give_phases() {
    let v = grid(6, 5, |f, s, g| {
        f.trigger(f64::from(g) * 100.0 + f64::from(s) * 7.0)
    });
    let x = expect_grid(&Object::mr(1, v, 8), 6, 5);
    assert_eq!(axes(all(&x)[0]), [(AxisKind::Phase, 5)]);
    // Without repeated positions the delay describes the slice and separates nothing.
    let v = grid(6, 1, |f, s, _| f.trigger(f64::from(s) * 50.0));
    expect_grid(&Object::mr(1, v, 8), 6, 1);
}

#[test]
fn stacks_with_their_own_orientation_are_separate() {
    let v = grid(4, 2, |f, s, g| {
        let f = f.stack(["AX", "SAG"][usize::from(g)], u32::from(s) + 1);
        if g == 0 {
            f.turned([1.0, 0.0, 0.0, 0.0, 1.0, 0.0])
        } else {
            f.turned([0.0, 1.0, 0.0, 0.0, 0.0, -1.0])
                .at([f64::from(s) * 4.0, 0.0, 0.0])
        }
    });
    let mut o = Object::mr(1, v, 8);
    o.shared[0].remove(&ORIENTATION);
    let x = index(&[("0.dcm", &o)]);
    let c = all(&x);
    assert_eq!(c.len(), 2);
    for (g, c) in c.iter().enumerate() {
        assert_eq!(c.class, StackClass::RegularVolumeCandidate);
        assert!(marks(&[&o], &x, c).iter().all(|m| m.1 == g as u16));
    }
}

#[test]
fn an_unknown_dimension_is_kept_apart_and_gives_no_volume() {
    let private = ((0x0019, 0x1001), CONTENT);
    let place = ((0x20, 0x9057), CONTENT);
    let v = grid(5, 3, |f, s, g| {
        f.index(&[u32::from(s) + 1, u32::from(g) + 1])
    });
    let o = Object::mr(1, v, 8).dimensions(&[place, private]);
    let x = index(&[("0.dcm", &o)]);
    let c = all(&x);
    assert_eq!(c.len(), 3);
    for (g, c) in c.iter().enumerate() {
        assert_eq!(axes(c), [(AxisKind::Unknown, 3)]);
        assert_eq!(
            (c.class, c.volume.is_some()),
            (StackClass::AmbiguousStack, false)
        );
        assert!(c.group.as_ref().unwrap().refused.is_some());
        let want: Vec<_> = (0..5).rev().map(|s| (s, g as u16)).collect();
        assert_eq!(marks(&[&o], &x, c), want);
    }
    // An unknown dimension that only counts the slices changes nothing.
    let v = grid(5, 1, |f, s, _| {
        f.index(&[u32::from(s) + 1, 50 - u32::from(s)])
    });
    expect_grid(&Object::mr(1, v, 8).dimensions(&[place, private]), 5, 1);
}

#[test]
fn repeated_positions_without_a_reason_stay_visible_and_give_no_volume() {
    let mut v = grid(5, 1, |f, _, _| f);
    v.push(frame(8, 2, 9, 6.0));
    let o = Object::ct(1, v, 8);
    let x = index(&[("0.dcm", &o)]);
    let c = all(&x);
    assert_eq!(
        (c.len(), c[0].class, c[0].instances.len()),
        (1, StackClass::AmbiguousStack, 6)
    );
    assert!(c[0].volume.is_none());
}

/// 30 x 4 with one frame missing: that phase has a gap, the others are not affected.
#[test]
fn a_missing_cell_only_affects_its_own_phase() {
    let mut v = dynamic(8, 10, 4, 3);
    v.retain(|f| (f.pixels[0], f.pixels[1]) != (4, 2));
    let o = Object::ct(1, v, 8);
    let x = index(&[("0.dcm", &o)]);
    let c = all(&x);
    let class: Vec<_> = c.iter().map(|c| c.class).collect();
    use StackClass::{IrregularStack, RegularVolumeCandidate as Volume};
    assert_eq!(class, [Volume, Volume, IrregularStack, Volume]);
    assert_eq!(c[2].instances.len(), 9);
}

#[test]
fn frames_without_usable_geometry_can_be_browsed_but_give_no_volume() {
    let mut v = grid(5, 1, |f, _, _| f);
    v[2] = v[2].clone().without(POSITION);
    let o = Object::ct(1, v, 8);
    let x = index(&[("0.dcm", &o)]);
    assert_eq!(all(&x)[0].class, StackClass::IncompleteGeometry);
    assert_eq!(all(&x)[0].instances.len(), 5);
}

#[test]
fn units_come_from_the_rescale_type_only() {
    let v = |t: &str| grid(3, 1, |f, _, _| f.rescale(1.0, -1024.0, t));
    let make = |t: &str, mr: bool| {
        let mut o = if mr {
            Object::mr(1, v(t), 8)
        } else {
            Object::ct(1, v(t), 8)
        };
        o.shared[0].remove(&TRANSFORM);
        index(&[("0.dcm", &o)])
    };
    let hu = |x: &StudyIndex| all(x)[0].instances.iter().all(|i| i.hu_units);
    assert!(hu(&make("HU", false)));
    assert!(!hu(&make("US", false)));
    assert!(!hu(&make("", false)));
    assert!(!hu(&make("HU", true)));
}

/// 12 slices in three files, the files in the wrong order.
fn parts() -> Vec<Object> {
    let v: Vec<Frame> = (0..12)
        .map(|s| frame(8, s, 0, f64::from(s) * 2.0))
        .collect();
    [2usize, 0, 1]
        .into_iter()
        .map(|p| {
            Object::ct(10 + p as u32, v[p * 4..p * 4 + 4].to_vec(), 8).concatenation(
                77,
                p as u16 + 1,
                3,
                p as u32 * 4,
                12,
            )
        })
        .collect()
}

#[test]
fn a_complete_concatenation_is_one_stack_and_an_incomplete_one_gives_no_volume() {
    let p = parts();
    let x = index(&[("0.dcm", &p[0]), ("1.dcm", &p[1]), ("2.dcm", &p[2])]);
    let c = all(&x);
    assert_eq!(
        (c.len(), c[0].class),
        (1, StackClass::RegularVolumeCandidate)
    );
    let refs: Vec<&Object> = p.iter().collect();
    let want: Vec<_> = (0..12).rev().map(|s| (s, 0)).collect();
    assert_eq!(marks(&refs, &x, c[0]), want);

    // The last part is missing: nothing in the geometry shows it.
    let x = index(&[("1.dcm", &p[1]), ("2.dcm", &p[2])]);
    let c = all(&x);
    assert_eq!((c.len(), c[0].instances.len()), (1, 8));
    assert_eq!(
        (c[0].class, c[0].volume.is_some()),
        (StackClass::AmbiguousStack, false)
    );

    // Overlapping parts are not joined.
    let mut q = parts();
    q[0] = q[0].clone().set((0x20, 0x9228), ul(&[6]));
    let x = index(&[("0.dcm", &q[0]), ("1.dcm", &q[1]), ("2.dcm", &q[2])]);
    assert_eq!(all(&x).len(), 3);
    assert!(all(&x).iter().all(|c| c.volume.is_none()));
}

#[test]
fn a_copy_of_the_file_adds_no_frames() {
    let o = Object::ct(1, dynamic(8, 4, 2, 1), 8);
    let x = index(&[("0.dcm", &o), ("1.dcm", &o)]);
    let c = all(&x);
    assert_eq!(c.len(), 2);
    for c in c {
        assert_eq!((c.instances.len(), c.excluded_duplicates.len()), (4, 4));
        assert_eq!(c.class, StackClass::RegularVolumeCandidate);
    }
}

#[test]
fn single_frame_objects_of_a_series_form_a_stack() {
    let files: Vec<Object> = (0..6)
        .map(|s| Object::ct(20 + u32::from(s), vec![frame(8, s, 0, f64::from(s))], 8))
        .collect();
    let d = TempDir::new("enh1");
    for (i, o) in files.iter().enumerate() {
        d.write(&format!("{i}.dcm"), &o.build());
    }
    let x = scan_dir(&d, 2).index;
    let c = all(&x);
    assert_eq!(
        (c.len(), c[0].class),
        (1, StackClass::RegularVolumeCandidate)
    );
    let refs: Vec<&Object> = files.iter().collect();
    assert_eq!(marks(&refs, &x, c[0])[0], (5, 0));
}

/// Two objects with one SeriesNumber and one SeriesInstanceUID stay two objects.
#[test]
fn objects_of_one_series_are_not_merged() {
    let a = Object::ct(1, grid(4, 1, |f, _, _| f), 8);
    let b = Object::ct(2, grid(4, 1, |f, _, _| f), 8);
    let x = index(&[("0.dcm", &a), ("1.dcm", &b)]);
    let c = all(&x);
    assert_eq!(c.len(), 2);
    let id = |c: &StackCandidate| c.group.as_ref().unwrap().object;
    assert_ne!(id(c[0]), id(c[1]));
}
