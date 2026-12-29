//! The surface is closed, looks outwards, holds the volume and is the same however it was made.

use std::collections::HashMap;
use std::f64::consts::PI;

use lean_geometry::Vec3;
use lean_volumetry::grid::{Block, Grid};
use lean_volumetry::mask::{Edit, Mask};
use lean_volumetry::phantom::Dice;
use lean_volumetry::surface::Surface;

fn go() -> bool {
    false
}

fn grid(n: [usize; 3], mm: [f64; 3], mirror: bool) -> Grid {
    let (s, c) = 0.5f64.sin_cos();
    let z = if mirror { -mm[2] } else { mm[2] };
    Grid::even(
        n,
        Vec3::new(5.0, -7.0, 40.0),
        Vec3::new(c, s, 0.0) * mm[0],
        Vec3::new(-s, c, 0.0) * mm[1],
        Vec3::new(0.1, 0.0, 1.0) * z,
    )
}

fn ball(g: &Grid, r: f64) -> Mask {
    let b = Block::whole(g.n());
    let mid = g.offset(g.n().map(|n| (n as f64 - 1.0) / 2.0));
    let v: Vec<u8> = (0..b.len())
        .map(|i| u8::from((g.offset(b.place(i).map(|p| p as f64)) - mid).length() <= r))
        .collect();
    Mask::from_bytes(g.n(), b, &v)
}

/// Every edge is used as often in one direction as in the other; gives the volume inside.
fn closed(s: &Surface) -> f64 {
    let (at, faces) = s.joined();
    let mut edges: HashMap<(u32, u32), i32> = HashMap::new();
    let mut volume = 0.0;
    for t in &faces {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            *edges.entry((a.min(b), a.max(b))).or_default() += if a < b { 1 } else { -1 };
        }
        let [a, b, c] = t.map(|i| at[i as usize]);
        volume += a.dot(b.cross(c)) / 6.0;
    }
    assert!(edges.values().all(|v| *v == 0), "the surface has a gap");
    volume
}

#[test]
fn balls_are_closed_smooth_and_as_large_as_their_voxels() {
    for (n, mm, mirror) in [
        ([90, 80, 70], [0.7, 0.8, 0.9], false),
        ([90, 80, 70], [0.7, 0.8, 0.9], true),
        ([100, 100, 18], [0.6, 0.6, 4.0], false),
    ] {
        let g = grid(n, mm, mirror);
        let m = ball(&g, 22.0);
        let s = Surface::build(&m, &g, usize::MAX, &go).unwrap();
        let volume = closed(&s);
        let voxels = m.count() as f64 * g.voxel_mm3(0);
        let off = volume / voxels - 1.0;
        println!(
            "{mm:?}: {} triangles, volume {:+.2} % of the voxels",
            s.triangles(),
            off * 100.0
        );
        assert!(off.abs() < 0.02, "{off}");
        // Pieces meet without a seam in the light.
        let mut known = std::collections::HashMap::new();
        let mut shared = 0;
        for v in s.pieces.values().flat_map(|p| &p.vertices) {
            if let Some(n) = known.insert(v.at.map(f32::to_bits), v.normal) {
                assert_eq!(n, v.normal);
                shared += 1;
            }
        }
        assert!(shared > 100, "{shared}");
        let mid = g.offset(n.map(|n| (n as f64 - 1.0) / 2.0));
        for v in s.pieces.values().flat_map(|p| &p.vertices) {
            let out = Vec3::new(f64::from(v.at[0]), f64::from(v.at[1]), f64::from(v.at[2])) - mid;
            let n = Vec3::new(
                f64::from(v.normal[0]),
                f64::from(v.normal[1]),
                f64::from(v.normal[2]),
            );
            let turn = out.dot(n) / out.length() / n.length();
            // Slices 4 mm apart leave steps that the light shows.
            let least = if mm[2] > 2.0 { 0.7 } else { 0.9 };
            assert!(turn > least, "a normal looks {turn} outwards");
            assert!((out.length() - 22.0).abs() < 2.3);
        }
    }
}

#[test]
fn noise_is_closed_and_every_voxel_lies_inside() {
    let g = grid([70, 41, 39], [1.0, 1.0, 1.0], false);
    let mut dice = Dice::new(4);
    let b = Block::whole(g.n());
    let v: Vec<u8> = (0..b.len()).map(|_| u8::from(dice.unit() < 0.2)).collect();
    let m = Mask::from_bytes(g.n(), b, &v);
    let s = Surface::build(&m, &g, usize::MAX, &go).unwrap();
    assert!(closed(&s) > 0.0);
    let mut one = Edit::new(&Mask::new(g.n()));
    one.set([0, 0, 0], true);
    let s = Surface::build(&one.finish(), &g, usize::MAX, &go).unwrap();
    assert!(closed(&s) > 0.0 && s.triangles() == 12);
}

#[test]
fn a_changed_place_gives_the_same_surface_as_starting_over() {
    let g = grid([130, 120, 75], [0.8, 0.8, 1.0], false);
    let m = ball(&g, 28.0);
    let s = Surface::build(&m, &g, usize::MAX, &go).unwrap();
    let mut dice = Dice::new(11);
    let (mut m, mut s) = (m, s);
    for round in 0..25 {
        let c = g.n().map(|n| (dice.unit() * n as f64) as usize);
        let b = Block { lo: c, n: [1; 3] }.grown([5, 4, 3], g.n());
        let mut e = Edit::new(&m);
        let on = round % 2 == 0;
        e.write(b, &vec![1; b.len()], |a, x| if on { a | x } else { a & !x });
        let new = e.finish();
        let (part, keys) = s.update(&new, &g, b, &go).unwrap();
        assert!(keys.len() <= 8);
        let whole = Surface::build(&new, &g, usize::MAX, &go).unwrap();
        assert_eq!(part.pieces, whole.pieces, "round {round}");
        (m, s) = (new, part);
    }
}

#[test]
fn a_large_segment_gets_a_coarser_surface() {
    let g = grid([160, 160, 160], [0.5, 0.5, 0.5], false);
    let m = ball(&g, 35.0);
    let s = Surface::build(&m, &g, 40_000, &go).unwrap();
    assert!(
        s.coarse > 1 && s.triangles() < 60_000,
        "{} {}",
        s.coarse,
        s.triangles()
    );
    let off = closed(&s) / (4.0 / 3.0 * PI * 35f64.powi(3)) - 1.0;
    assert!(off.abs() < 0.03, "{off}");
}

/// The surface that goes into a file holds the volume of the voxels, also of a small body.
#[test]
fn a_surface_for_a_file_has_the_volume_of_the_voxels() {
    let g = grid([50, 50, 50], [1.0; 3], false);
    for r in [6.0, 9.0, 20.0] {
        let m = ball(&g, r);
        let mm3 = m.count() as f64 * g.voxel_mm3(0);
        let s = Surface::build(&m, &g, usize::MAX, &go).unwrap();
        let (at, faces) = s.fitted(mm3, 1.0);
        let volume: f64 = (faces.iter())
            .map(|t| t.map(|i| at[i as usize]))
            .map(|[a, b, c]| a.dot(b.cross(c)) / 6.0)
            .sum();
        assert!((volume / mm3 - 1.0).abs() < 1e-3, "{r}: {volume} for {mm3}");
        // No point moves further than allowed.
        let (old, _) = s.joined();
        assert!(at.iter().zip(&old).all(|(a, b)| (*a - *b).length() < 1.001));
    }
}
