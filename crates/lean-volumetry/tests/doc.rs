//! Rules between segments, and the way back.

use lean_volumetry::doc::{Change, Document, History, Mode, Origin, Overlap, Refusal};
use lean_volumetry::grid::Block;
use lean_volumetry::mask::Mask;
use lean_volumetry::phantom::Dice;

const N: [usize; 3] = [150, 90, 30];

fn cube(lo: [usize; 3], n: [usize; 3]) -> Mask {
    let b = Block { lo, n };
    Mask::from_bytes(N, b, &vec![1; b.len()])
}

fn change(m: &Mask, mode: Mode, overlap: Overlap, origin: Origin) -> Change<'_> {
    Change {
        voxels: m,
        mode,
        overlap,
        origin,
        scope: None,
        slice: None,
    }
}

#[test]
fn other_segments_are_protected_taken_from_or_shared() {
    let (a, b) = (
        cube([10; 3], [20, 20, 10]),
        cube([20, 10, 10], [20, 20, 10]),
    );
    for (overlap, own, other, refused, taken) in [
        (Overlap::Protect, 2000, 4000, 2000, 0),
        (Overlap::Take, 4000, 2000, 0, 2000),
        (Overlap::Allow, 4000, 4000, 0, 0),
    ] {
        let mut d = Document::new(N);
        let x = d.create(None);
        d.apply(x, &change(&a, Mode::Add, overlap, Origin::Manual))
            .unwrap();
        let y = d.create(None);
        let e = d
            .apply(y, &change(&b, Mode::Add, overlap, Origin::Manual))
            .unwrap();
        assert_eq!((e.added, e.refused, e.taken), (own, refused, taken));
        assert_eq!(d.get(x).unwrap().mask.count(), other);
        let (any, twice) = d.together(&[x, y]);
        assert_eq!(any.count(), 6000);
        assert_eq!(
            twice.count(),
            if overlap == Overlap::Allow { 2000 } else { 0 }
        );
    }
}

#[test]
fn a_locked_segment_never_changes() {
    let mut d = Document::new(N);
    let x = d.create(None);
    let a = cube([10; 3], [20, 20, 10]);
    d.apply(x, &change(&a, Mode::Add, Overlap::Protect, Origin::Manual))
        .unwrap();
    d.get_mut(x).unwrap().locked = true;
    let before = d.get(x).unwrap().clone();
    assert_eq!(
        d.apply(
            x,
            &change(&a, Mode::Subtract, Overlap::Take, Origin::Manual)
        ),
        Err(Refusal::Locked)
    );
    assert_eq!(d.remove(x), Err(Refusal::Locked));
    let y = d.create(None);
    let e = d
        .apply(y, &change(&a, Mode::Add, Overlap::Take, Origin::Manual))
        .unwrap();
    assert_eq!((e.added, e.refused, e.taken), (0, 4000, 0));
    assert_eq!(d.merge(&[y, x]), Err(Refusal::Locked));
    assert_eq!(d.get(x).unwrap(), &before);
}

/// An automatic result comes back over hand work: what was painted stays, what was erased too.
#[test]
fn a_machine_leaves_hand_work_alone() {
    let mut d = Document::new(N);
    let x = d.create(None);
    let auto = cube([10, 10, 5], [40, 40, 20]);
    let painted = cube([60, 60, 10], [5, 5, 5]);
    let erased = cube([20, 20, 10], [6, 6, 6]);
    d.apply(
        x,
        &change(&auto, Mode::Add, Overlap::Protect, Origin::Automatic),
    )
    .unwrap();
    d.apply(
        x,
        &change(&painted, Mode::Add, Overlap::Protect, Origin::Manual),
    )
    .unwrap();
    d.apply(
        x,
        &change(&erased, Mode::Subtract, Overlap::Protect, Origin::Manual),
    )
    .unwrap();
    let corrected = d.get(x).unwrap().mask.clone();
    for mode in [Mode::Replace, Mode::Add] {
        d.apply(x, &change(&auto, mode, Overlap::Protect, Origin::Automatic))
            .unwrap();
        assert_eq!(d.get(x).unwrap().mask, corrected);
    }
    // By hand it can be changed again.
    d.apply(
        x,
        &change(&erased, Mode::Add, Overlap::Protect, Origin::Manual),
    )
    .unwrap();
    assert_eq!(d.get(x).unwrap().mask, auto.or(&painted));
    assert_eq!(d.get(x).unwrap().open(), 20 - 6);
}

#[test]
fn replace_and_intersect_stay_inside_their_scope() {
    let mut d = Document::new(N);
    let x = d.create(None);
    let a = cube([10, 10, 5], [40, 40, 20]);
    d.apply(x, &change(&a, Mode::Add, Overlap::Protect, Origin::Manual))
        .unwrap();
    let small = cube([12, 12, 0], [10, 10, 30]);
    let mut scope = Block::whole(N);
    (scope.lo[2], scope.n[2]) = (8, 1);
    let one = Change {
        scope: Some(scope),
        ..change(&small, Mode::Intersect, Overlap::Protect, Origin::Manual)
    };
    let e = d.apply(x, &one).unwrap();
    assert_eq!((e.removed, e.changed.lo[2], e.changed.n[2]), (1500, 8, 1));
    let one = Change {
        scope: Some(scope),
        ..change(&a, Mode::Replace, Overlap::Protect, Origin::Manual)
    };
    d.apply(x, &one).unwrap();
    assert_eq!(d.get(x).unwrap().mask, a);
}

#[test]
fn every_step_back_and_forth_gives_the_same_voxels() {
    let mut dice = Dice::new(8);
    let mut d = Document::new(N);
    let ids = [d.create(None), d.create(None), d.create(None)];
    let mut h = History::new(d, 64 << 20);
    let mut states = vec![h.doc().clone()];
    for k in 0..60 {
        let mut d = h.doc().clone();
        let lo = [120.0, 60.0, 20.0].map(|v| (dice.unit() * v) as usize);
        let m = cube(lo, [25, 25, 8]);
        let mode = [Mode::Add, Mode::Add, Mode::Subtract, Mode::Intersect][k % 4];
        let overlap = [Overlap::Take, Overlap::Protect, Overlap::Allow][k % 3];
        let origin = [Origin::Manual, Origin::Automatic][k / 2 % 2];
        d.apply(ids[k % 3], &change(&m, mode, overlap, origin))
            .unwrap();
        if d != *states.last().unwrap() {
            h.commit("Edit", d.clone());
            states.push(d);
        }
    }
    assert!(states.len() > 30);
    let last = h.revision();
    for s in states.iter().rev().skip(1) {
        assert!(h.undo().is_some());
        assert_eq!(h.doc(), s);
    }
    assert!(h.undo().is_none() && h.is_saved());
    for s in &states[1..] {
        assert!(h.redo().is_some());
        assert_eq!(h.doc(), s);
    }
    assert!(h.redo().is_none() && h.revision() == last && !h.is_saved());
    // Other work after a step back ends the way forward.
    h.undo();
    let mut d = h.doc().clone();
    d.create(None);
    h.commit("New", d);
    assert!(h.can_redo().is_none());
}

#[test]
fn the_past_stays_within_its_budget() {
    let mut d = Document::new([512, 512, 300]);
    let x = d.create(None);
    let mut h = History::new(d, 16 << 20);
    for k in 0..300 {
        let mut d = h.doc().clone();
        let b = Block {
            lo: [k, k, k / 2],
            n: [120, 120, 60],
        };
        let m = Mask::from_bytes(d.n, b, &vec![1; b.len()]);
        d.apply(
            x,
            &change(
                &m,
                if k % 2 == 0 {
                    Mode::Add
                } else {
                    Mode::Subtract
                },
                Overlap::Protect,
                Origin::Manual,
            ),
        )
        .unwrap();
        h.commit("Edit", d);
        assert!(h.bytes() <= 16 << 20 || h.steps() == 1);
    }
    println!("{} steps, {} KB", h.steps(), h.bytes() / 1024);
    assert!(h.steps() > 5);
}

/// Voxels, names and colors that are not in the file yet count; nothing at all does not.
#[test]
fn what_is_not_saved_is_known() {
    let mut d = Document::new(N);
    let id = d.create(None);
    let mut h = History::new(d.clone(), 1 << 20);
    assert!(h.is_saved(), "an empty segment is no work");
    let a = cube([10; 3], [5; 3]);
    d.apply(id, &change(&a, Mode::Add, Overlap::Protect, Origin::Manual))
        .unwrap();
    h.commit("Paint", d.clone());
    assert!(!h.is_saved());
    h.mark_saved(h.revision(), &d);
    assert!(h.is_saved());
    h.quietly(|x| x.get_mut(id).unwrap().name = "Other".into());
    assert!(!h.is_saved(), "a new name");
    h.quietly(|x| x.get_mut(id).unwrap().name = d.get(id).unwrap().name.clone());
    assert!(h.is_saved(), "the old name again");
    h.quietly(|x| x.get_mut(id).unwrap().color = [1, 2, 3]);
    assert!(!h.is_saved(), "a new color");
    h.quietly(|x| x.get_mut(id).unwrap().color = d.get(id).unwrap().color);
    h.undo();
    assert!(!h.is_saved(), "one step back is not what the file holds");
    h.redo();
    assert!(h.is_saved());
}
