//! 12H: from chosen places to a camera way through analytic airways. The algorithm gets the voxels
//! and places a little beside the middle; the formulas are only used to judge it.
//!
//! Limits, written before the first run. Open tubes: distance to the true line median 0.4 mm,
//! largest 1.2 mm; length 2 %; depth of the first wall 0.6 mm. Hard scenes: never a way through
//! a wall, a plug or the open air; where the air ends the answer is a refusal with the place.

use std::time::Instant;

use lean_geometry::Vec3;
use lean_volume::endo::air::{self, Refusal, Seed, Sense};
use lean_volume::endo::look::{self, Path, Pose};
use lean_volume::endo::phantom::{self, Airways};
use lean_volume::endo::picture::{self, Hit, Look};
use lean_volume::endo::route::{self, Fail, Leg};
use lean_volume::vessel::Sampler;
use lean_volume::vessel::phantom::{Tube, manager};

/// A click: off the middle by a third of the radius.
fn click(t: &Tube, s: f64) -> Vec3 {
    let (p, d) = t.at(s);
    let side = d.cross(Vec3::new(0.3, 0.5, 0.8)).try_normalize().unwrap();
    p + side * (t.half(s)[0] / 3.0)
}

fn seed(s: &Sampler, p: Vec3) -> Seed {
    air::probe(s, p, Sense::Normal, true).unwrap_or_else(|e| panic!("{p:?}: {e:?}"))
}

fn plan(s: &Sampler, a: &Seed, b: &Seed) -> Result<Leg, Fail> {
    route::plan(
        s,
        &manager(),
        a.level.max(b.level),
        Sense::Normal.wall(),
        a.p,
        b.p,
        &|| false,
    )
}

/// Distance of every point to the closest true line: (median, largest), and how many points lie
/// outside every true lumen.
fn off(w: &Airways, points: &[Vec3]) -> (f64, f64, usize) {
    let mut d: Vec<f64> = Vec::new();
    let mut out = 0;
    for p in points {
        let near = (0..w.count())
            .map(|n| {
                let (s, d) = w.line(n).nearest(*p);
                (d, d - w.line(n).half(s)[0])
            })
            .fold((f64::MAX, f64::MAX), |m, x| (m.0.min(x.0), m.1.min(x.1)));
        d.push(near.0);
        out += usize::from(near.1 > 0.0);
    }
    d.sort_by(f64::total_cmp);
    (d[d.len() / 2], d[d.len() - 1], out)
}

#[test]
fn open_tubes_give_a_line_in_the_middle_and_true_depths() {
    println!(
        "scene | length error % | center med/max mm | radius error mm | wall depth error max mm | \
         ms"
    );
    for (name, spacing, tilt) in [
        ("straight, 0.7 mm", [0.7; 3], 0.0),
        ("oblique, 0.7 mm", [0.7; 3], 0.5),
        ("straight, 0.7×0.7×1.5", [0.7, 0.7, 1.5], 0.0),
        ("oblique, 0.7×0.7×1.5", [0.7, 0.7, 1.5], 0.5),
    ] {
        let w = phantom::tube(spacing, tilt, 5.0);
        let v = w.scene.volume();
        let s = Sampler::new(&v);
        let t = w.line(0);
        let began = Instant::now();
        let (a, b) = (seed(&s, click(t, 15.0)), seed(&s, click(t, 75.0)));
        let leg = plan(&s, &a, &b).expect("a way");
        let ms = began.elapsed().as_secs_f64() * 1000.0;
        let (med, most, out) = off(&w, &leg.points);
        let length = leg.length();
        // Along the lumen a chosen place stays about where it was pointed at.
        let truth = t.nearest(b.p).0 - t.nearest(a.p).0;
        assert!((truth - 60.0).abs() < 1.5, "{name}: {truth}");
        let radius = leg
            .radius
            .iter()
            .map(|r| (r - 5.0).abs())
            .fold(0.0, f64::max);
        // Depth of the first wall: across the line it is the radius, obliquely radius / sin.
        let path = Path::new(&leg.points, &leg.radius).expect("a path");
        let pose = path.pose(path.length() / 2.0);
        let look = Look {
            wall: Sense::Normal.wall(),
            fov: look::FOV,
            light: 1.0,
            base: picture::WARM,
        };
        let (_, d0) = t.nearest(pose.eye);
        let mut worst: f64 = 0.0;
        for k in 0..24 {
            let turn = std::f64::consts::TAU * f64::from(k) / 24.0;
            for lean in [0.5f64, 0.9, 1.4] {
                let d = pose.forward * lean.cos()
                    + (pose.right() * turn.cos() + pose.up * turn.sin()) * lean.sin();
                let Hit::Wall { t: depth, n } =
                    picture::trace(&s, look.wall as f32, pose.eye, d, 300.0)
                else {
                    panic!("{name}: no wall beside the camera");
                };
                let p = pose.eye + d * depth;
                let (at, away) = t.nearest(p);
                let _ = at;
                worst = worst.max((away - 5.0).abs());
                assert!(n.dot(d) < 0.0, "{name}: the normal looks at the camera");
            }
        }
        assert!(
            matches!(
                picture::trace(&s, look.wall as f32, pose.eye, pose.forward, 12.0),
                Hit::Far
            ),
            "{name}: ahead is open"
        );
        println!(
            "{name:20} | {:+.2} | {med:.2} / {most:.2} | {radius:.2} | {worst:.2} | {ms:.0}",
            (length / truth - 1.0) * 100.0
        );
        assert!(
            out == 0 && med < 0.4 && most < 1.2,
            "{name}: {med} {most} {out}"
        );
        assert!((length / truth - 1.0).abs() < 0.02, "{name}: {length}");
        assert!(worst < 0.6 && d0 < 1.0, "{name}: wall {worst}, camera {d0}");
    }
}

#[test]
fn a_fork_right_is_right_and_both_branches_are_seen() {
    for spacing in [[0.7; 3], [0.7, 0.7, 1.4]] {
        let w = phantom::fork(spacing);
        let v = w.scene.volume();
        let s = Sampler::new(&v);
        let top = seed(&s, click(w.line(0), 12.0));
        let mut lengths = Vec::new();
        for n in [1, 2] {
            let end = seed(&s, click(w.line(n), w.line(n).length() - 6.0));
            let leg = plan(&s, &top, &end).expect("a way into the branch");
            let (med, most, out) = off(&w, &leg.points);
            // The line may round the corner, or swing a little wide in the junction: within −7 … +2 % of
            // the two straight pieces.
            let straight = 45.0 - w.line(0).nearest(top.p).0 + w.line(n).nearest(end.p).0;
            lengths.push((leg.length(), straight));
            assert!(
                out == 0 && med < 0.6 && most < 3.5,
                "{n}: {med} {most} {out}"
            );
            assert!(
                leg.length() < 1.02 * straight && leg.length() > 0.93 * straight,
                "{n}: {} {straight} {med} {most}",
                leg.length()
            );
        }
        // From the stem, front at the top: the patient's right branch (towards −x) is on the
        // picture's right.
        let pose = Pose::upright(phantom::FORK_AT + Vec3::Z * 18.0, -Vec3::Z).unwrap();
        let tan = (0.5 * look::FOV.to_radians()).tan();
        let right = pose.project(w.line(1).at(25.0).0, tan, 1.0).unwrap();
        let left = pose.project(w.line(2).at(25.0).0, tan, 1.0).unwrap();
        assert!(right.0 > 0.1 && left.0 < -0.1, "{right:?} {left:?}");
        let level = top.level as f32;
        let ahead = look::ahead(&s, level, &pose, 7.0);
        assert_eq!(ahead.openings.len(), 2, "{ahead:?}");
        let side = |d: Vec3| d.dot(pose.right());
        let mut sides: Vec<f64> = ahead.openings.iter().map(|o| side(o.dir)).collect();
        sides.sort_by(f64::total_cmp);
        assert!(sides[0] < -0.2 && sides[1] > 0.15, "{sides:?}");
        let (_, ridge) = ahead.ridge.expect("a ridge between two openings");
        assert!(ridge > 18.0 && ridge < 30.0, "ridge {ridge}");
        // Up the stem there is one way, and it ends where the data ends, not at a wall.
        let up = Pose::upright(phantom::FORK_AT + Vec3::Z * 15.0, Vec3::Z).unwrap();
        let above = look::ahead(&s, level, &up, 7.0).openings;
        assert!(above.len() == 1 && above[0].edge, "{above:?}");
        println!(
            "fork {spacing:?}: length (found, two straight segments) {lengths:.1?}, ridge \
             {ridge:.1} mm"
        );
    }
}

#[test]
fn a_bend_with_a_narrowing_is_followed_and_measured() {
    let w = phantom::bend(1.3);
    let v = w.scene.volume();
    let s = Sampler::new(&v);
    let t = w.line(0);
    let (a, b) = (
        seed(&s, click(t, 5.0)),
        seed(&s, click(t, t.length() - 5.0)),
    );
    let leg = plan(&s, &a, &b).expect("a way through the narrowing");
    let (med, most, out) = off(&w, &leg.points);
    let least = leg.radius.iter().copied().fold(f64::MAX, f64::min);
    let truth = t.nearest(b.p).0 - t.nearest(a.p).0;
    let path = Path::new(&leg.points, &leg.radius).unwrap();
    // The camera never rolls or flips: neighboring views differ little.
    let mut turn: f64 = 0.0;
    let mut s0 = 0.0;
    while s0 + 0.5 <= path.length() {
        let (p, q) = (path.pose(s0), path.pose(s0 + 0.5));
        turn = turn.max(
            p.forward
                .dot(q.forward)
                .min(p.up.dot(q.up))
                .acos()
                .to_degrees(),
        );
        s0 += 0.5;
    }
    println!(
        "bend+narrowing: length {:.1} (expected {:.1}), center {med:.2}/{most:.2}, narrowest \
         radius {least:.2} (expected 1.30), most turn per half mm {turn:.1}°",
        leg.length(),
        truth
    );
    assert!(out == 0 && med < 0.4 && most < 1.2);
    assert!((leg.length() / truth - 1.0).abs() < 0.02);
    assert!((least - 1.3).abs() < 0.45, "{least}");
    assert!(turn < 6.0, "{turn}");
    assert_eq!(path.pose(20.0), path.pose(20.0));
}

#[test]
fn no_way_through_a_wall_a_plug_or_the_open_air() {
    // Two airways side by side: no way from one into the other, however thin the wall.
    for between in [1.0, 0.5] {
        let w = phantom::twins(between);
        let v = w.scene.volume();
        let s = Sampler::new(&v);
        let (a, b) = (
            seed(&s, click(w.line(0), 20.0)),
            seed(&s, click(w.line(1), 70.0)),
        );
        let level = a.level.max(b.level);
        match plan(&s, &a, &b) {
            Err(Fail::Apart(..)) => {}
            other => panic!("twins {between}: {:?}", other.map(|l| l.length())),
        }
        // The check itself: a straight line across is seen as leaving the air.
        assert!(!air::clear(&s, level as f32, a.p, b.p));
        assert!(!route::sound(
            &s,
            level as f32,
            &[a.p, Vec3::new(0.0, 0.0, a.p.z), b.p]
        ));
        // A place on the wall between them is no place to stand.
        let on_wall = air::probe(&s, Vec3::new(0.0, 0.0, 0.0), Sense::Normal, true);
        if between >= 1.0 {
            assert!(on_wall.is_err() || on_wall.unwrap().p.x.abs() > 1.0);
        }
        println!("twin tubes, {between} mm wall: no path (correct)");
    }
    // A hairpin: the way goes round the turn, not through the wall between the arms.
    let w = phantom::hairpin(1.0);
    let v = w.scene.volume();
    let s = Sampler::new(&v);
    let t = w.line(0);
    let (a, b) = (
        seed(&s, click(t, 8.0)),
        seed(&s, click(t, t.length() - 8.0)),
    );
    let leg = plan(&s, &a, &b).expect("a way round the turn");
    let (_, most, out) = off(&w, &leg.points);
    println!(
        "adjacent U: {:.1} mm (expected {:.1}), max from center {most:.2}, outside lumen {out}",
        leg.length(),
        t.length() - 16.0
    );
    assert!(out == 0 && leg.length() > 0.93 * (t.length() - 16.0));
    // A plug: the answer is where the air ends, on both sides of the plug.
    let w = phantom::blocked();
    let v = w.scene.volume();
    let s = Sampler::new(&v);
    let (a, b) = (
        seed(&s, click(w.line(0), 15.0)),
        seed(&s, click(w.line(0), 75.0)),
    );
    match plan(&s, &a, &b) {
        Err(Fail::Apart(x, y)) => {
            println!(
                "plug: path ended at {:.1} and {:.1} mm (plug ±5.5)",
                x.z, y.z
            );
            assert!(
                x.z < -3.0 && x.z > -9.0 && y.z > 3.0 && y.z < 9.0,
                "{x:?} {y:?}"
            );
        }
        other => panic!("plug: {:?}", other.map(|l| l.length())),
    }
    let pose = Pose::upright(Vec3::new(0.0, 0.0, -25.0), Vec3::Z).unwrap();
    assert!(
        look::ahead(&s, a.level as f32, &pose, 4.0)
            .openings
            .iter()
            .all(|o| o.depth < 24.0)
    );
    // A hole to the outside: the way along the airway holds, the outside is no place.
    let w = phantom::leak();
    let v = w.scene.volume();
    let s = Sampler::new(&v);
    let (a, b) = (
        seed(&s, click(w.line(0), 15.0)),
        seed(&s, click(w.line(0), 85.0)),
    );
    let leg = plan(&s, &a, &b).expect("a way past the hole");
    let (_, most, out) = off(&w, &leg.points);
    assert!(out == 0 && most < 1.5, "{most} {out}");
    let outside = air::probe(&s, Vec3::new(34.0, 0.0, 0.0), Sense::Normal, true);
    assert_eq!(outside.unwrap_err(), Refusal::Open);
    println!(
        "hole opening to the outside: path {:.1} mm, {} voxels, outside air rejected",
        leg.length(),
        leg.voxels
    );
    assert!(leg.voxels < 400_000, "{}", leg.voxels);
    // A wall too thin to be seen everywhere: the way stays in the airway, lung is no place.
    let w = phantom::weak(0.3);
    let v = w.scene.volume();
    let s = Sampler::new(&v);
    let (a, b) = (
        seed(&s, click(w.line(0), 15.0)),
        seed(&s, click(w.line(0), 75.0)),
    );
    let leg = plan(&s, &a, &b).expect("a way along the weak wall");
    let (_, most, out) = off(&w, &leg.points);
    assert!(out == 0 && most < 1.2, "{most} {out}");
    assert_eq!(
        air::probe(&s, Vec3::new(15.0, 0.0, 0.0), Sense::Normal, true).unwrap_err(),
        Refusal::NotAir
    );
    println!(
        "weak wall: path in lumen ({} voxels), lung tissue rejected",
        leg.voxels
    );
}

#[test]
fn the_small_chest_from_the_trachea_into_a_narrowed_branch() {
    let w = phantom::thorax([256, 256, 280], [1.0; 3], 12.0);
    let v = w.scene.volume();
    let s = Sampler::new(&v);
    let [from, to] = phantom::thorax_places();
    let began = Instant::now();
    let (a, b) = (seed(&s, from), seed(&s, to));
    let leg = plan(&s, &a, &b).expect("a way");
    let ms = began.elapsed().as_secs_f64() * 1000.0;
    let (med, most, out) = off(&w, &leg.points);
    let least = leg.radius.iter().copied().fold(f64::MAX, f64::min);
    println!(
        "chest: {:.1} mm, center {med:.2}/{most:.2}, outside lumen {out}, narrowest {least:.2}, \
         {} voxels, {ms:.0} ms",
        leg.length(),
        leg.voxels
    );
    assert!(out == 0 && med < 0.8 && most < 5.0);
    // The way passes the right main bronchus, the stem and the bent lower branch.
    for n in [
        phantom::RIGHT_MAIN,
        phantom::RIGHT_STEM,
        phantom::RIGHT_LOWER,
    ] {
        let mid = w.line(n).at(w.line(n).length() / 2.0).0;
        let near = leg
            .points
            .iter()
            .map(|p| p.distance(mid))
            .fold(f64::MAX, f64::min);
        assert!(near < 2.5, "{n}: {near}");
    }
    // The closed branch: no way beyond the plug.
    let closed = w.line(phantom::LEFT_UPPER);
    let beyond = air::probe(&s, closed.at(closed.length() - 3.0).0, Sense::Normal, true);
    if let Ok(end) = beyond {
        assert!(matches!(plan(&s, &a, &end), Err(Fail::Apart(..))));
    }
    // From the trachea the two main bronchi are seen as two openings.
    let pose = Pose::upright(phantom::CARINA + Vec3::Z * 25.0, -Vec3::Z).unwrap();
    let ahead = look::ahead(&s, a.level as f32, &pose, 8.5);
    assert_eq!(ahead.openings.len(), 2, "{ahead:?}");
}

/// The main fork of the chest is seen as two ways from 40 mm above it, as one way from far, and
/// right is right. A way on is never further than this before the next look.
#[test]
fn the_fork_of_the_chest_is_seen_in_time() {
    let w = phantom::thorax([320, 320, 280], [0.8, 0.8, 1.0], 12.0);
    let v = w.scene.volume();
    let s = Sampler::new(&v);
    for (z, ways) in [
        (118.0, 1),
        (90.0, 1),
        (60.0, 2),
        (50.0, 2),
        (40.0, 2),
        (30.0, 2),
    ] {
        let sd = air::probe(&s, Vec3::new(0.0, -10.0, z), Sense::Normal, true).expect("air");
        let pose = Pose::new(sd.p, -Vec3::Z, Vec3::Y).unwrap();
        let a = look::ahead(&s, sd.level as f32, &pose, sd.radius);
        println!(
            "{:.0} mm above the carina: {} paths, ridge {:?}",
            z - phantom::CARINA.z,
            a.openings.len(),
            a.ridge.map(|r| (r.1 * 10.0).round() / 10.0)
        );
        assert_eq!(a.openings.len(), ways, "z {z}");
        if ways == 2 {
            let x: Vec<f64> = a.openings.iter().map(|o| o.dir.x).collect();
            assert!(x[0] * x[1] < 0.0, "one way to each side");
            let ridge = a.ridge.expect("a ridge").1;
            assert!(
                (ridge - (z - phantom::CARINA.z)).abs() < 12.0,
                "ridge {ridge}"
            );
        }
    }
}
