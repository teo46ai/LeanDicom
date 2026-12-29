//! Bodies whose volume, area and place are known from a formula.
//!
//! What is compared here is the measurement: the voxels of a body are those whose center lies in
//! it, so what is left is the error of sampling a smooth body with voxels, not of an algorithm.

use lean_geometry::Vec3;
use lean_volumetry::grid::{Block, Grid};
use lean_volumetry::mask::Mask;
use lean_volumetry::{contour, cut, distance, edit, interpolate, measure, score, walk};
use std::f64::consts::PI;

fn go() -> bool {
    false
}

fn v(x: f64, y: f64, z: f64) -> Vec3 {
    Vec3::new(x, y, z)
}

/// Turned about two axes, so that no step lies along an axis of the patient.
fn turned(n: [usize; 3], mm: [f64; 3], tilt: f64) -> Grid {
    let (s, c) = 0.4f64.sin_cos();
    let x = v(c, s, 0.0);
    let y = v(-s * 0.8, c * 0.8, 0.6);
    let z = x.cross(y);
    Grid::even(
        n,
        v(-40.0, 12.5, 300.0),
        x * mm[0],
        y * mm[1],
        (z + y * tilt.tan()) * mm[2],
    )
}

fn draw(g: &Grid, inside: impl Fn(Vec3) -> bool) -> Mask {
    let b = Block::whole(g.n());
    let mid = g.world(g.n().map(|n| (n as f64 - 1.0) / 2.0 + 0.137));
    let bytes: Vec<u8> = (0..b.len())
        .map(|i| u8::from(inside(g.world(b.place(i).map(|p| p as f64)) - mid)))
        .collect();
    Mask::from_bytes(g.n(), b, &bytes)
}

fn grids() -> Vec<(&'static str, Grid)> {
    let x = v(1.0, 0.0, 0.0);
    let y = v(0.0, 1.0, 0.0);
    let mut heights = vec![0.0];
    for k in 0..59 {
        heights.push(heights[k] + 0.8 + 0.7 * ((k * 7) % 5) as f64 / 4.0);
    }
    vec![
        (
            "even",
            Grid::even([90, 90, 90], v(0.0, 0.0, 0.0), x, y, v(0.0, 0.0, 1.0)),
        ),
        ("anisotropic", turned([110, 110, 30], [0.7, 0.8, 2.5], 0.0)),
        ("tilted", turned([100, 120, 45], [0.8, 0.8, 1.7], 0.35)),
        (
            "uneven",
            Grid::uneven(
                [90, 90, 60],
                v(1.0, 2.0, 3.0),
                x,
                y,
                v(0.0, 0.0, 1.0),
                heights,
            ),
        ),
    ]
}

/// Name, volume, area, whether a point (from the center) is inside.
type Body = (&'static str, f64, Option<f64>, Box<dyn Fn(Vec3) -> bool>);

fn bodies() -> Vec<Body> {
    let axis = v(0.36, 0.48, 0.8);
    let along = move |p: Vec3| {
        let h = p.dot(axis);
        (h, (p - axis * h).length())
    };
    vec![
        (
            "sphere",
            4.0 / 3.0 * PI * 20f64.powi(3),
            Some(4.0 * PI * 400.0),
            Box::new(|p: Vec3| p.length() <= 20.0),
        ),
        (
            "ellipsoid",
            4.0 / 3.0 * PI * 24.0 * 15.0 * 10.0,
            None,
            Box::new(|p: Vec3| {
                (p.x / 24.0).powi(2) + (p.y / 15.0).powi(2) + (p.z / 10.0).powi(2) <= 1.0
            }),
        ),
        (
            "inclined cylinder",
            PI * 100.0 * 40.0,
            Some(2.0 * PI * 100.0 + 2.0 * PI * 10.0 * 40.0),
            Box::new(move |p| {
                let (h, r) = along(p);
                h.abs() <= 20.0 && r <= 10.0
            }),
        ),
        (
            "inclined cone",
            PI * 225.0 * 30.0 / 3.0,
            None,
            Box::new(move |p| {
                let (h, r) = along(p);
                (-15.0..=15.0).contains(&h) && r <= (15.0 - h) / 2.0
            }),
        ),
        (
            "torus",
            2.0 * PI * PI * 16.0 * 36.0,
            Some(4.0 * PI * PI * 16.0 * 6.0),
            Box::new(move |p| {
                let (h, r) = along(p);
                (r - 16.0).hypot(h) <= 6.0
            }),
        ),
        (
            "cuboid",
            30.0 * 20.0 * 25.0,
            None,
            Box::new(|p: Vec3| {
                (p.x + 0.01).abs() <= 15.0 && (p.y + 0.01).abs() <= 10.0 && p.z.abs() <= 12.5
            }),
        ),
        (
            "hollow sphere",
            4.0 / 3.0 * PI * (22f64.powi(3) - 14f64.powi(3)),
            Some(4.0 * PI * (484.0 + 196.0)),
            Box::new(|p: Vec3| (14.0..=22.0).contains(&p.length())),
        ),
    ]
}

#[test]
fn volumes_areas_and_centers_follow_the_formulas() {
    println!("| Grid | Body | Volume error | Area error | Center |\n|---|---|---|---|---|");
    for (grid, g) in grids() {
        let mid = g.world(g.n().map(|n| (n as f64 - 1.0) / 2.0 + 0.137));
        for (name, mm3, area, inside) in bodies() {
            let m = draw(&g, &inside);
            let s = measure::shape(&m, &g, &go).unwrap().unwrap();
            let error = (s.mm3 / mm3 - 1.0) * 100.0;
            let surface = area.map(|a| (s.area_mm2 / a - 1.0) * 100.0);
            let off = s.center.distance(mid);
            println!(
                "| {grid} | {name} | {error:+.2} % | {} | {off:.2} mm |",
                surface.map_or("–".into(), |a| format!("{a:+.1} %"))
            );
            assert!(error.abs() < 1.6, "{grid} {name}: volume {error:.2} %");
            assert!(
                surface.is_none_or(|a| a.abs() < 5.0),
                "{grid} {name}: area {surface:?} %"
            );
            if name != "inclined cone" {
                // The faces of the box lie on whole voxels: it may sit half a voxel off.
                let most = if name == "cuboid" { 1.3 } else { 0.35 };
                assert!(off < most, "{grid} {name}: center {off:.2} mm");
            }
        }
    }
}

#[test]
fn a_box_of_voxels_is_exact() {
    for (name, g) in grids().into_iter().take(3) {
        let b = Block {
            lo: [60, 3, 5],
            n: [9, 7, 6],
        };
        let m = Mask::from_bytes(g.n(), b, &vec![1; b.len()]);
        let one = g.step(0).cross(g.step(1)).dot(g.step(2)).abs();
        let s = measure::shape(&m, &g, &go).unwrap().unwrap();
        assert_eq!(s.voxels, 378);
        assert!((s.mm3 - 378.0 * one).abs() < 1e-9 * s.mm3, "{name}");
        assert_eq!(s.block, b);
        let middle = g.world([64.0, 6.0, 7.5]);
        assert!(s.center.distance(middle) < 1e-9, "{name}");
        let far = g.offset([8.0, 6.0, 5.0]).length();
        assert!(s.longest_mm >= far - 1e-9, "{name}");
    }
}

/// The slice thickness of a header is not what a slice stands for.
#[test]
fn uneven_slices_count_with_their_own_thickness() {
    let (x, y) = (v(1.0, 0.0, 0.0), v(0.0, 1.0, 0.0));
    let g = Grid::uneven(
        [4, 4, 4],
        v(0.0, 0.0, 0.0),
        x,
        y,
        v(0.0, 0.0, 1.0),
        vec![0.0, 2.0, 3.0, 7.0],
    );
    let at = |z| {
        let b = Block {
            lo: [0, 0, z],
            n: [1, 1, 1],
        };
        measure::volume_mm3(&Mask::from_bytes([4; 3], b, &[1]), &g)
    };
    assert_eq!([at(0), at(1), at(2), at(3)], [2.0, 1.5, 2.5, 4.0]);
    assert_eq!(g.voxel(g.world([1.0, 2.0, 2.25])), [1.0, 2.0, 2.25]);
}

fn noise(seed: &mut u64) -> f64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    (*seed >> 11) as f64 / (1u64 << 53) as f64
}

#[test]
fn masks_edit_read_and_compare_like_plain_arrays() {
    let n = [131, 70, 19];
    let mut seed = 77;
    let b = Block::whole(n);
    let mut plain = |p: f64| -> Vec<u8> {
        (0..b.len())
            .map(|_| u8::from(noise(&mut seed) < p))
            .collect()
    };
    let (x, y) = (plain(0.3), plain(0.02));
    let (p, q) = (Mask::from_bytes(n, b, &x), Mask::from_bytes(n, b, &y));
    assert_eq!(p.read(b), x);
    let zip =
        |f: fn(u8, u8) -> u8| -> Vec<u8> { x.iter().zip(&y).map(|(a, b)| f(*a, *b)).collect() };
    assert_eq!(p.or(&q).read(b), zip(|a, b| a | b));
    assert_eq!(p.and(&q).read(b), zip(|a, b| a & b));
    assert_eq!(p.minus(&q).read(b), zip(|a, b| a & (1 - b)));
    assert_eq!(p.xor(&q).read(b), zip(|a, b| a ^ b));
    assert_eq!(
        p.inverted().read(b),
        x.iter().map(|a| 1 - a).collect::<Vec<_>>()
    );
    assert_eq!(p.inverted().inverted(), p);
    assert_eq!(p.count(), x.iter().map(|a| u64::from(*a)).sum::<u64>());
    let part = Block {
        lo: [60, 9, 3],
        n: [66, 40, 11],
    };
    assert_eq!(p.within(part).read(part), p.read(part));
    for (yy, z) in [(0, 0), (69, 18), (33, 9)] {
        let mut row = vec![0; n[0]];
        p.runs(yy, z, |a, e| row[a..e].fill(1));
        let at = b.index([0, yy, z]);
        assert_eq!(row, x[at..at + n[0]]);
    }
    // An untouched tile stays the same tile: that is what an undo step does not have to keep.
    let mut e = lean_volumetry::mask::Edit::new(&p);
    e.set([130, 69, 18], !p.get([130, 69, 18]));
    let changed = e.finish();
    assert!(changed != p && changed.own_bytes(&p) < 5000);
    assert_eq!(p.changed(&changed).lo, [128, 64, 16]);
    let mut e = lean_volumetry::mask::Edit::new(&changed);
    e.set([130, 69, 18], p.get([130, 69, 18]));
    assert_eq!(e.finish(), p);
}

#[test]
fn distances_agree_with_a_search_over_all_voxels() {
    let mut seed = 5;
    for (name, g) in [
        (
            "even",
            Grid::even(
                [14, 11, 9],
                v(0.0, 0.0, 0.0),
                v(0.7, 0.0, 0.0),
                v(0.0, 0.9, 0.0),
                v(0.0, 0.0, 2.5),
            ),
        ),
        ("leaning", turned([14, 11, 9], [0.7, 0.9, 1.5], 0.3)),
        (
            "uneven",
            Grid::uneven(
                [14, 11, 5],
                v(0.0, 0.0, 0.0),
                v(0.7, 0.0, 0.0),
                v(0.0, 0.9, 0.0),
                v(0.0, 0.0, 1.0),
                vec![0.0, 1.0, 1.5, 4.0, 6.0],
            ),
        ),
    ] {
        let b = Block::whole(g.n());
        for flat in [None, Some(2), Some(0)] {
            let set: Vec<u8> = (0..b.len())
                .map(|_| u8::from(noise(&mut seed) < 0.02))
                .collect();
            let d = distance::squared(&set, b, &g, flat, &go).unwrap();
            for (i, d) in d.iter().enumerate() {
                let p = b.place(i);
                let best = (0..b.len())
                    .filter(|j| set[*j] != 0)
                    .map(|j| b.place(j))
                    .filter(|q| flat.is_none_or(|a| p[a] == q[a]))
                    .map(|q| {
                        (g.offset(p.map(|v| v as f64)) - g.offset(q.map(|v| v as f64))).length()
                    })
                    .fold(f64::INFINITY, f64::min);
                let got = f64::from(*d).sqrt();
                assert!(
                    (got - best).abs() < 2e-3 || got == best,
                    "{name} {flat:?} {p:?}: {got} for {best}"
                );
            }
        }
    }
}

#[test]
fn margins_are_millimeters_in_every_direction() {
    for (name, g) in grids() {
        let ball = |r: f64| draw(&g, move |p| p.length() <= r);
        let m = ball(14.0);
        let ml = |m: &Mask| measure::volume_mm3(m, &g) / 1000.0;
        let want = |r: f64| 4.0 / 3.0 * PI * r.powi(3) / 1000.0;
        let wide = edit::expand(&m, &g, 4.0, None, &go).unwrap();
        let thin = edit::shrink(&m, &g, 4.0, None, &go).unwrap();
        println!(
            "{name}: +4 mm {:.2} for {:.2} ml, -4 mm {:.2} for {:.2} ml",
            ml(&wide),
            want(18.0),
            ml(&thin),
            want(10.0)
        );
        // Half a voxel of doubt at the border on either side.
        let near = |a: f64, r: f64| a > want(r - 0.75) && a < want(r + 0.75);
        assert!(near(ml(&wide), 18.0) && near(ml(&thin), 10.0), "{name}");
        assert!(m.minus(&wide).is_empty() && thin.minus(&m).is_empty());
    }
}

#[test]
fn holes_islands_necks_and_leaks() {
    let g = &grids()[0].1;
    let ball = |c: Vec3, r: f64| draw(g, move |p| (p - c).length() <= r);
    let o = v(0.0, 0.0, 0.0);
    let shell = ball(o, 20.0).minus(&ball(o, 12.0));
    assert_eq!(
        edit::fill_holes(&shell, g, None, None, &go).unwrap(),
        ball(o, 20.0)
    );
    assert_eq!(
        edit::fill_holes(&shell, g, Some(100.0), None, &go).unwrap(),
        shell
    );
    // An open bowl is a hole on the slices that go around it, not in space.
    let bowl = shell.minus(&draw(g, |p| p.z > 10.0));
    assert_eq!(edit::fill_holes(&bowl, g, None, None, &go).unwrap(), bowl);
    assert!(
        edit::fill_holes(&bowl, g, None, Some(2), &go)
            .unwrap()
            .count()
            > bowl.count()
    );

    let (a, b, c) = (
        ball(v(-22.0, 0.0, 0.0), 12.0),
        ball(v(18.0, 0.0, 0.0), 9.0),
        ball(v(0.0, 30.0, 0.0), 2.0),
    );
    let three = a.or(&b).or(&c);
    let (_, _, parts) = edit::parts(&three, g, None, &go).unwrap();
    assert_eq!(
        parts.iter().map(|p| p.voxels).collect::<Vec<_>>(),
        [a.count(), b.count(), c.count()]
    );
    assert_eq!(
        edit::choose(&three, g, None, &go, |rank, _| rank == 0).unwrap(),
        a
    );
    assert_eq!(
        edit::choose(&three, g, None, &go, |_, p| p.mm3 > 500.0).unwrap(),
        a.or(&b)
    );
    assert_eq!(
        edit::part_at(&three, g, [62, 45, 45], 3, &go)
            .unwrap()
            .unwrap(),
        b
    );

    // Two balls that run into each other, and a thin neck to a third.
    let touching = ball(v(-10.0, 0.0, 0.0), 13.0).or(&ball(v(10.0, 0.0, 0.0), 11.0));
    let two = edit::split(&touching, g, &go).unwrap();
    assert_eq!(two.len(), 2);
    assert_eq!(two[0].or(&two[1]), touching);
    assert!(two[0].and(&two[1]).is_empty());
    let truth = draw(g, |p| {
        (p - v(-10.0, 0.0, 0.0)).length() <= 13.0 && p.x < 1.2
    });
    let best = two
        .iter()
        .map(|m| score::score(m, &truth, g, &go).unwrap().unwrap().dice)
        .fold(0.0, f64::max);
    assert!(best > 0.96, "{best}");
    assert_eq!(edit::split(&ball(o, 15.0), g, &go).unwrap().len(), 1);

    let neck = draw(g, |p| p.y.hypot(p.z) <= 1.6 && p.x > 0.0 && p.x < 40.0);
    let leaked = ball(v(-10.0, 0.0, 0.0), 14.0)
        .or(&neck)
        .or(&ball(v(30.0, 0.0, 0.0), 8.0));
    let clean = edit::cut_leaks(&leaked, g, 3.0, None, &go).unwrap();
    let s = score::score(&clean, &ball(v(-10.0, 0.0, 0.0), 14.0), g, &go)
        .unwrap()
        .unwrap();
    assert!(
        s.dice > 0.98 && clean.get([10, 45, 45]) == leaked.get([10, 45, 45]),
        "{s:?}"
    );
}

#[test]
fn smoothing_keeps_the_volume_when_asked() {
    let g = &grids()[1].1;
    let mut seed = 9;
    let b = Block::whole(g.n());
    let ball = draw(g, |p| p.length() <= 18.0);
    // A ragged border: every voxel near it is thrown anew.
    let ragged: Vec<u8> = (0..b.len())
        .map(|i| {
            let p = g.world(b.place(i).map(|v| v as f64))
                - g.world(g.n().map(|n| (n as f64 - 1.0) / 2.0 + 0.137));
            u8::from(p.length() + (noise(&mut seed) - 0.5) * 5.0 <= 18.0)
        })
        .collect();
    let rough = Mask::from_bytes(g.n(), b, &ragged);
    let smooth = edit::smooth(&rough, g, 1.5, edit::Level::KeepVolume, None, &go).unwrap();
    let off = (smooth.count() as f64 / rough.count() as f64 - 1.0).abs();
    assert!(off < 0.002, "{off}");
    let dice = |m: &Mask| score::score(m, &ball, g, &go).unwrap().unwrap();
    println!("rough {:?}\nsmooth {:?}", dice(&rough), dice(&smooth));
    assert!(dice(&smooth).dice > dice(&rough).dice && dice(&smooth).dice > 0.98);
}

#[test]
fn outlines_go_around_and_come_back() {
    let mut seed = 3;
    let n = [40, 31];
    for density in [0.1, 0.5, 0.9] {
        let set: Vec<u8> = (0..n[0] * n[1])
            .map(|_| u8::from(noise(&mut seed) < density))
            .collect();
        let lines = contour::trace(&set, n);
        // All lines together enclose exactly the set voxels.
        let mut back = vec![0u8; set.len()];
        for l in &lines {
            for (b, f) in back.iter_mut().zip(contour::fill(l, n)) {
                *b ^= f;
            }
        }
        assert_eq!(back, set, "density {density}");
    }
    let circle: Vec<[f64; 2]> = (0..90)
        .map(|i| (i as f64 * PI / 45.0).sin_cos())
        .map(|(s, c)| [20.0 + 12.0 * c, 15.0 + 12.0 * s])
        .collect();
    let few = contour::thin(&circle, 0.15);
    assert!(few.len() < 40, "{}", few.len());
    let area = |p: &[[f64; 2]]| contour::doubled_area(p).abs() / 2.0;
    let curve = contour::spline(&few, 0.5);
    assert!((area(&curve) / (PI * 144.0) - 1.0).abs() < 0.01);
    assert!((area(&contour::offset(&circle, 2.0, 1.0)) / (PI * 196.0) - 1.0).abs() < 0.01);
    assert!((area(&contour::offset(&circle, -2.0, 1.0)) / (PI * 100.0) - 1.0).abs() < 0.01);
    assert!((area(&contour::relax(&circle, 20)) / area(&circle) - 1.0).abs() < 0.02);
    // A stroke from border to border pushes that side out.
    let bulge: Vec<[f64; 2]> = (0..20)
        .map(|i| (i as f64 / 19.0 - 0.5) * 1.2)
        .map(|a| [20.0 + 16.0 * a.cos(), 15.0 + 16.0 * a.sin()])
        .collect();
    let bulge = [
        vec![[20.0 + 12.0 * 0.6f64.cos(), 15.0 - 12.0 * 0.6f64.sin()]],
        bulge,
        vec![[20.0 + 12.0 * 0.6f64.cos(), 15.0 + 12.0 * 0.6f64.sin()]],
    ]
    .concat();
    let new = contour::redraw(&circle, &bulge, 1.0).unwrap();
    assert!(
        area(&new) > area(&circle) + 50.0 && area(&new) < area(&circle) + 120.0,
        "{}",
        area(&new)
    );
    assert!(contour::redraw(&circle, &[[0.0, 0.0], [5.0, 5.0]], 1.0).is_none());
}

/// The magnetic line follows the rim of a disc although the clicks lie beside the straight way.
#[test]
fn the_magnetic_line_stays_on_the_border() {
    let n = [80, 80];
    let mut seed = 21;
    let image: Vec<f32> = (0..6400)
        .map(|i| {
            let r = ((i % 80) as f64 - 40.0).hypot((i / 80) as f64 - 40.0);
            (if r < 25.0 { 100.0 } else { 0.0 }) as f32 + (noise(&mut seed) * 30.0) as f32
        })
        .collect();
    let wire = contour::Wire::new(&image, n, [65.0, 40.0], 70, 1.0);
    let way = wire.to([40.0, 65.0]);
    let worst = way
        .iter()
        .map(|p| ((p[0] - 40.0).hypot(p[1] - 40.0) - 25.0).abs())
        .fold(0.0, f64::max);
    assert!(way.len() > 20 && worst <= 1.8, "{worst}");
}

/// Conic, moving, forking and closing bodies between drawn slices, against the body itself.
#[test]
fn slices_between_follow_the_body() {
    let x = v(0.8, 0.0, 0.0);
    let y = v(0.0, 0.8, 0.0);
    let g = Grid::even([100, 100, 41], v(0.0, 0.0, 0.0), x, y, v(0.0, 0.0, 1.5));
    type Drawn = (&'static str, Vec<usize>, Box<dyn Fn(Vec3) -> bool>, f64);
    let bodies: Vec<Drawn> = vec![
        (
            "sphere",
            vec![4, 12, 20, 28, 36],
            Box::new(|p: Vec3| p.length() <= 25.0),
            0.98,
        ),
        (
            "aslant cylinder",
            vec![5, 20, 35],
            Box::new(|p: Vec3| (p.x - 0.8 * p.z).hypot(p.y) <= 7.0),
            0.97,
        ),
        (
            "fork",
            vec![2, 12, 20, 28, 38],
            Box::new(|p: Vec3| {
                let apart = (p.z + 8.0).max(0.0) * 0.5;
                (p.x - apart).hypot(p.y) <= 7.0 || (p.x + apart).hypot(p.y) <= 7.0
            }),
            0.96,
        ),
        (
            "tube",
            vec![3, 15, 27, 38],
            Box::new(|p: Vec3| (8.0..=15.0).contains(&(p.x - 3.0 * (p.z / 12.0).sin()).hypot(p.y))),
            0.95,
        ),
        (
            "sudden width",
            vec![4, 16, 24, 36],
            Box::new(|p: Vec3| p.x.hypot(p.y) <= 10.0 + 8.0 / (1.0 + (-p.z / 1.5).exp())),
            // The step lies between two drawn slices: where, nobody can tell.
            0.94,
        ),
    ];
    println!(
        "| Body | Drawn of slices | Dice of the new slices | HD95 mm | Volume error |\n|---|---|---|---|---|"
    );
    for (name, keys, inside, least) in bodies {
        let truth = draw(&g, &inside);
        let mut drawn = Mask::new(g.n());
        for k in &keys {
            drawn = drawn.or(&truth.within(contour::slice(g.n(), 2, *k)));
        }
        let new = interpolate::between(&drawn, &g, 2, &keys, &go).unwrap();
        for k in &keys {
            assert!(
                new.within(contour::slice(g.n(), 2, *k)).is_empty(),
                "{name}: drawn slice {k} changed"
            );
        }
        let (first, last) = (keys[0], keys[keys.len() - 1]);
        let mut b = Block::whole(g.n());
        b.lo[2] = first;
        b.n[2] = last - first + 1;
        assert!(
            new.minus(&new.within(b)).is_empty(),
            "{name}: outside of the drawn slices"
        );
        let want = truth.within(b).minus(&drawn);
        let s = score::score(&new, &want, &g, &go).unwrap().unwrap();
        println!(
            "| {name} | {} of {} | {:.3} | {:.2} | {:+.1} % |",
            keys.len(),
            b.n[2],
            s.dice,
            s.hd95,
            s.volume_error
        );
        assert!(s.dice >= least, "{name}: {s:?}");
    }
}

/// The blend uses the heights of the slices, not their numbers.
#[test]
fn uneven_slices_are_blended_at_their_heights() {
    let (x, y) = (v(1.0, 0.0, 0.0), v(0.0, 1.0, 0.0));
    let g = Grid::uneven(
        [80, 80, 3],
        v(0.0, 0.0, 0.0),
        x,
        y,
        v(0.0, 0.0, 1.0),
        vec![0.0, 9.0, 10.0],
    );
    let disc = |z, r: f64| {
        let b = contour::slice(g.n(), 2, z);
        let bytes: Vec<u8> = (0..b.len())
            .map(|i| b.place(i))
            .map(|p| u8::from((p[0] as f64 - 40.0).hypot(p[1] as f64 - 40.0) <= r))
            .collect();
        Mask::from_bytes(g.n(), b, &bytes)
    };
    let drawn = disc(0, 30.5).or(&disc(2, 10.5));
    let new = interpolate::between(&drawn, &g, 2, &[0, 2], &go).unwrap();
    let r = (new.count() as f64 / PI).sqrt();
    assert!((r - 12.5).abs() < 0.3, "{r}");
}

/// A cut found with growing trees costs what the plainest algorithm finds.
#[test]
fn the_cut_is_the_smallest() {
    let mut seed = 1234;
    for round in 0..60 {
        let b = Block {
            lo: [0; 3],
            n: [5, 4, 1 + round % 3],
        };
        let n = b.len();
        let mut any = |k: f64| (noise(&mut seed) * k) as i32;
        let terminal: Vec<i32> = (0..n).map(|_| any(40.0) - 20).collect();
        let link: Vec<[i32; 3]> = (0..n).map(|_| [any(15.0), any(15.0), any(15.0)]).collect();
        let step = [1, b.n[0], b.n[0] * b.n[1]];
        let cost = |side: &[u8]| -> i64 {
            let mut c = 0i64;
            for i in 0..n {
                let t = i64::from(terminal[i]);
                c += if side[i] == 1 { (-t).max(0) } else { t.max(0) };
                for a in 0..3 {
                    if b.place(i)[a] + 1 < b.n[a] && side[i] != side[i + step[a]] {
                        c += i64::from(link[i][a]);
                    }
                }
            }
            c
        };
        let side = cut::solve(
            cut::Graph {
                terminal: terminal.clone(),
                link: link.clone(),
            },
            b,
            &go,
        )
        .unwrap();
        // Edmonds and Karp on a full matrix.
        let (s, t) = (n, n + 1);
        let mut cap = vec![vec![0i64; n + 2]; n + 2];
        for i in 0..n {
            cap[s][i] = i64::from(terminal[i].max(0));
            cap[i][t] = i64::from((-terminal[i]).max(0));
            for a in 0..3 {
                if b.place(i)[a] + 1 < b.n[a] {
                    cap[i][i + step[a]] = i64::from(link[i][a]);
                    cap[i + step[a]][i] = i64::from(link[i][a]);
                }
            }
        }
        let mut flow = 0;
        loop {
            let mut from = vec![usize::MAX; n + 2];
            from[s] = s;
            let mut queue = std::collections::VecDeque::from([s]);
            while let Some(i) = queue.pop_front() {
                for j in 0..n + 2 {
                    if cap[i][j] > 0 && from[j] == usize::MAX {
                        from[j] = i;
                        queue.push_back(j);
                    }
                }
            }
            if from[t] == usize::MAX {
                break;
            }
            let (mut j, mut least) = (t, i64::MAX);
            while j != s {
                least = least.min(cap[from[j]][j]);
                j = from[j];
            }
            let mut j = t;
            while j != s {
                cap[from[j]][j] -= least;
                cap[j][from[j]] += least;
                j = from[j];
            }
            flow += least;
        }
        assert_eq!(cost(&side), flow, "round {round}");
    }
}

/// Between two marks on a plain line the chance falls evenly.
#[test]
fn a_walk_on_a_plain_line_falls_evenly() {
    let b = Block {
        lo: [0; 3],
        n: [11, 1, 1],
    };
    let mut mark = vec![0u8; 11];
    (mark[0], mark[10]) = (1, 2);
    let x = walk::solve(&[[1.0; 3]; 11], &mark, b, 200, &go).unwrap();
    for (i, v) in x.iter().enumerate() {
        assert!((v - (1.0 - i as f32 / 10.0)).abs() < 1e-3, "{x:?}");
    }
}

#[test]
fn the_areas_of_all_sections_agree_with_the_single_ones_and_with_the_volume() {
    let v = lean_geometry::Vec3::new;
    let even = Grid::even(
        [40, 36, 20],
        v(3.0, -4.0, 9.0),
        v(0.7, 0.0, 0.0),
        v(0.0, 0.9, 0.0),
        v(0.0, 0.3, 2.0),
    );
    let heights: Vec<f64> = (0..20)
        .map(|z| f64::from(z) * 1.5 + f64::from(z % 3) * 0.4)
        .collect();
    let uneven = Grid::uneven(
        [40, 36, 20],
        v(0.0, 0.0, 0.0),
        v(0.7, 0.0, 0.0),
        v(0.0, 0.9, 0.0),
        v(0.0, 0.0, 1.0),
        heights,
    );
    for g in [even, uneven] {
        let mut e = lean_volumetry::mask::Edit::new(&Mask::new(g.n()));
        let at = g.world([18.0, 17.0, 9.0]);
        lean_volumetry::stroke::sweep(&mut e, &g, at, g.world([25.0, 20.0, 11.0]), 9.0, None);
        let m = e.finish();
        let all = measure::sections(&m, &g, &|| false).unwrap();
        for (axis, all) in all.iter().enumerate() {
            for (at, area) in all.iter().enumerate() {
                assert!((area - measure::section_mm2(&m, &g, axis, at)).abs() < 1e-6);
            }
            if axis < 2 {
                let sum: f64 = all.iter().sum::<f64>() * g.plane_gap(axis);
                assert!((sum / measure::volume_mm3(&m, &g) - 1.0).abs() < 1e-9);
            }
        }
    }
}

#[test]
fn a_block_cuts_a_mask_like_a_plain_array() {
    let mut seed = 77;
    let mut pick = |most: usize| (noise(&mut seed).abs() * 1e6) as usize % most;
    for n in [[131, 70, 19], [64, 64, 8], [63, 129, 1], [200, 65, 17]] {
        let mut plain = vec![0u8; n[0] * n[1] * n[2]];
        for _ in 0..12 {
            let lo: [usize; 3] = std::array::from_fn(|a| pick(n[a]));
            let hi: [usize; 3] = std::array::from_fn(|a| lo[a] + 1 + pick(n[a] - lo[a]));
            for z in lo[2]..hi[2] {
                for y in lo[1]..hi[1] {
                    let at = (z * n[1] + y) * n[0];
                    plain[at + lo[0]..at + hi[0]]
                        .iter_mut()
                        .for_each(|v| *v ^= 1);
                }
            }
        }
        let whole = Block::whole(n);
        let m = Mask::from_bytes(n, whole, &plain);
        assert_eq!(Mask::full(n).count(), plain.len() as u64);
        assert_eq!(Mask::full(n).read(whole), vec![1; plain.len()]);
        let not: Vec<u8> = plain.iter().map(|v| 1 - v).collect();
        assert!(m.inverted().read(whole) == not);
        assert!(m.within(whole) == m && m.without(whole).is_empty());
        for _ in 0..60 {
            // Blocks may be empty and may reach beyond the grid.
            let lo: [usize; 3] = std::array::from_fn(|a| pick(n[a] + 3));
            let size: [usize; 3] = std::array::from_fn(|a| pick(n[a] + 9));
            let b = Block { lo, n: size };
            let (inside, outside) = (m.within(b), m.without(b));
            let (x, y) = (inside.read(whole), outside.read(whole));
            for (i, v) in plain.iter().enumerate() {
                let p = [i % n[0], i / n[0] % n[1], i / n[0] / n[1]];
                let on = (0..3).all(|a| p[a] >= lo[a] && p[a] < lo[a] + size[a]);
                assert_eq!(
                    (x[i], y[i]),
                    if on { (*v, 0) } else { (0, *v) },
                    "{p:?} {b:?}"
                );
            }
            let count = x.iter().map(|v| u64::from(*v)).sum::<u64>();
            assert_eq!(inside.count(), count, "the stored numbers fit");
            assert!(inside.or(&outside) == m && inside.and(&outside).is_empty());
            assert!(m.minus(&inside) == outside && m.xor(&outside) == inside);
        }
    }
}
