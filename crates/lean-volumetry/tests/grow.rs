//! Growing: from one point, between limits, and several structures against each other.

use lean_volumetry::grid::Block;
use lean_volumetry::grow::{self, Limits};
use lean_volumetry::mask::Mask;
use lean_volumetry::phantom::scenes;
use lean_volumetry::score::score;
use lean_volumetry::seeds::Growth;

fn go() -> bool {
    false
}

#[test]
fn threshold_is_exact_and_never_takes_padding() {
    let s = &scenes(|n, _| n.starts_with("kidney"))[0];
    let mut stored = s.stored();
    // One slice with another slope, and a padding number that would fit the range.
    stored.1[7].slope = 2.0;
    for m in &mut stored.1 {
        m.padding = Some((150, 150));
    }
    let i = s.image(&stored);
    let b = Block {
        lo: [3, 5, 2],
        n: [90, 80, 40],
    };
    let m = grow::threshold(i, 100.0, 250.0, b, &go).unwrap();
    let bytes = m.read(Block::whole(m.n()));
    let whole = Block::whole(m.n());
    for (k, on) in bytes.iter().enumerate() {
        let p = whole.place(k);
        let v = f64::from(s.values[k]) * if p[2] == 7 { 2.0 } else { 1.0 };
        let want = b.contains(p) && s.values[k] != 150 && (100.0..=250.0).contains(&v);
        assert_eq!(*on != 0, want, "{p:?} {v}");
    }
}

#[test]
fn a_seed_finds_its_body() {
    println!("| Scene | Dice | HD95 | runs out |\n|---|---|---|---|");
    for (name, least) in [
        ("cyst", 0.93),
        ("contrast-filled", 0.93),
        ("thin branching", 0.8),
        ("thick slices", 0.92),
        ("kidney", 0.85),
        ("nodule with", 0.8),
    ] {
        let s = &scenes(|n, _| n.starts_with(name))[0];
        let stored = s.stored();
        let mid = s.grid.n().map(|n| n / 2);
        let near = Block { lo: mid, n: [1; 3] }.grown([20, 20, 3], s.grid.n());
        // The body voxel nearest to the middle that lies well inside.
        let inner = lean_volumetry::edit::shrink(&s.truth, &s.grid, 1.2, None, &go).unwrap();
        let seed = (0..near.len())
            .map(|k| near.place(k))
            .filter(|p| inner.get(*p))
            .min_by_key(|p| {
                (0..3)
                    .map(|a| (p[a] as i64 - mid[a] as i64).pow(2))
                    .sum::<i64>()
            })
            .unwrap();
        // Two tissues, two marks: one alone finds the medulla only.
        let mut seeds = vec![seed];
        if name == "kidney" {
            let one = grow::grow(
                s.image(&stored),
                &s.grid,
                &seeds,
                Limits::default(),
                None,
                &go,
            );
            let one = one.unwrap().unwrap().mask;
            assert!(one.count() * 2 < s.truth.count());
            let cortex = s.truth.minus(&one);
            let cortex = lean_volumetry::edit::shrink(&cortex, &s.grid, 1.5, None, &go).unwrap();
            let b = cortex.bounds();
            seeds.extend(
                (0..b.len())
                    .map(|k| b.place(k))
                    .find(|p| cortex.get(*p) && p[2] == mid[2]),
            );
            assert_eq!(seeds.len(), 2);
        }
        let limits = Limits {
            reach_mm: 80.0,
            ..Limits::default()
        };
        let g = grow::grow(s.image(&stored), &s.grid, &seeds, limits, None, &go)
            .unwrap()
            .unwrap();
        let r = score(&g.mask, &s.truth, &s.grid, &go).unwrap().unwrap();
        println!(
            "| {} | {:.3} | {:.1} | {} |",
            s.name, r.dice, r.hd95, g.at_limit
        );
        assert!(r.dice > least, "{name}: {r:?} with {:?}", g.range);
    }
}

#[test]
fn limits_and_walls_hold() {
    let s = &scenes(|n, _| n.starts_with("cyst"))[0];
    let stored = s.stored();
    let seed = [45, 45, 25];
    let limits = Limits {
        range: Some((-2000.0, 2000.0)),
        edge: 0.0,
        reach_mm: 9.0,
        ..Limits::default()
    };
    let g = grow::grow(s.image(&stored), &s.grid, &[seed], limits, None, &go)
        .unwrap()
        .unwrap();
    let ball = 4.0 / 3.0 * std::f64::consts::PI * 729.0 / s.grid.voxel_mm3(0);
    assert!(g.at_limit && (g.mask.count() as f64 / ball - 1.0).abs() < 0.05);
    let mut wall = Block::whole(s.grid.n());
    (wall.lo[0], wall.n[0]) = (47, 1);
    let wall = Mask::from_bytes(s.grid.n(), wall, &vec![1; wall.len()]);
    let g = grow::grow(s.image(&stored), &s.grid, &[seed], limits, Some(&wall), &go)
        .unwrap()
        .unwrap();
    assert_eq!(g.mask.bounds().end()[0], 47);
    let flat = Limits {
        flat: Some(2),
        ..limits
    };
    let g = grow::grow(s.image(&stored), &s.grid, &[seed], flat, None, &go)
        .unwrap()
        .unwrap();
    assert_eq!((g.mask.bounds().lo[2], g.mask.bounds().n[2]), (25, 1));
}

/// A few strokes in each structure and in the background divide the picture between them.
#[test]
fn marks_divide_touching_structures() {
    println!("| Scene | Dice | HD95 |\n|---|---|---|");
    for (name, least) in [
        ("organs that touch", 0.93),
        ("two muscles", 0.93),
        ("MR with", 0.93),
        ("lesion with little", 0.7),
    ] {
        let s = &scenes(|n, _| n.starts_with(name))[0];
        let stored = s.stored();
        let n = s.grid.n();
        let b = Block::whole(n);
        let mut g = Growth::new(s.image(&stored), &s.grid, b, 0.5, None);
        // Marks: a ball inside, and voxels well outside on a coarse lattice (what a user's strokes
        // around the body give).
        let inner = lean_volumetry::edit::shrink(&s.truth, &s.grid, 5.0, None, &go).unwrap();
        let outer = lean_volumetry::edit::expand(&s.truth, &s.grid, 5.0, None, &go).unwrap();
        let mut marks = Vec::new();
        for k in (0..b.len()).step_by(7) {
            let p = b.place(k);
            if p[2] % 6 != 2 {
                continue;
            }
            if inner.get(p) && p[1].is_multiple_of(4) {
                marks.push((1, k));
            } else if !outer.get(p) && p[1].is_multiple_of(4) {
                marks.push((2, k));
            }
        }
        g.add(&marks, None, &go).unwrap();
        let set: Vec<u8> = g.label.iter().map(|l| u8::from(*l == 1)).collect();
        let r = score(&Mask::from_bytes(n, b, &set), &s.truth, &s.grid, &go)
            .unwrap()
            .unwrap();
        println!("| {} | {:.3} | {:.1} |", s.name, r.dice, r.hd95);
        assert!(r.dice > least, "{name}: {r:?}");
        // Marks added later give the same as all of them at once.
        let mut h = Growth::new(s.image(&stored), &s.grid, b, 0.5, None);
        let (x, y) = marks.split_at(marks.len() / 2);
        h.add(x, None, &go).unwrap();
        h.add(y, None, &go).unwrap();
        assert_eq!(g.cost(), h.cost());
    }
}
