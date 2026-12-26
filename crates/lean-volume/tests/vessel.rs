//! 12G: the whole way from two clicks to numbers, on analytic vessels. The algorithm gets the
//! voxels and two points a little beside the middle; the formulas are only used to judge it.
//!
//! Limits, written before the first run. Easy scenes: distance to the true line median 0.3 mm,
//! p95 0.6 mm, largest 1.2 mm; length 1.5 %; error of the equivalent diameter p95 0.6 mm; at most
//! 5 % of the sections without numbers; no doubt raised about the way except for what is there.
//! Hard scenes: never a silent way through another structure.

use std::f64::consts::PI;
use std::time::Instant;

use lean_geometry::Vec3;
use lean_volume::vessel::Sampler;
use lean_volume::vessel::curve::{Curve, Frame, STATION};
use lean_volume::vessel::phantom::{Scene, Shape, Tube, manager};
use lean_volume::vessel::search::{self, Chain, Doubt, Fail, Leg, Line, Probe};
use lean_volume::vessel::section::{self, Issue};

const GROUND: f64 = 45.0;

fn scene(mm: [f64; 3], spacing: [f64; 3], noise: f64, shapes: Vec<Shape>) -> Scene {
    Scene {
        size: std::array::from_fn(|a| (mm[a] / spacing[a]).round() as usize),
        spacing,
        background: GROUND,
        noise,
        shapes,
    }
}

/// A click: off the middle by a third of the radius.
fn click(t: &Tube, s: f64) -> Vec3 {
    let (p, d) = t.at(s);
    let side = d.cross(Vec3::new(0.3, 0.5, 0.8)).try_normalize().unwrap();
    p + side * (t.half(s)[0].min(t.half(s)[1]) / 3.0)
}

struct Way {
    probes: Vec<Probe>,
    chains: Vec<Chain>,
    line: Line,
    ms: f64,
}

fn way(s: &Sampler, clicks: &[Vec3]) -> Result<Way, String> {
    let t = Instant::now();
    let probes: Vec<Probe> = clicks
        .iter()
        .map(|p| search::probe(s, *p, true).map_err(|e| format!("tick: {e:?}")))
        .collect::<Result<_, _>>()?;
    let m = manager();
    let mut chains = Vec::new();
    for w in probes.windows(2) {
        chains.push(
            search::chain(s, &m, &w[0], &w[1], &|| false).map_err(|e| match e {
                Fail::Apart(a, b) => format!("disconnected, {:.1} mm", a.distance(b)),
                e => format!("{e:?}"),
            })?,
        );
    }
    let legs: Vec<Leg> = chains
        .iter()
        .map(|c| Leg {
            points: c.points.clone(),
            radius: c.radius.clone(),
            auto: true,
            weak: c.weak,
        })
        .collect();
    let level = probes[0].level;
    let line =
        search::refine(s, &legs, &vec![false; clicks.len()], &level, &|| false).ok_or("no line")?;
    assert_eq!(m.snapshot().reserved.as_bytes(), 0);
    Ok(Way {
        probes,
        chains,
        line,
        ms: t.elapsed().as_secs_f64() * 1000.0,
    })
}

struct Score {
    middle: [f64; 3],
    length: f64,
    diameter: [f64; 3],
    area: f64,
    missing: usize,
    stations: usize,
    /// Points farther from the true line than the lumen's own radius.
    outside: usize,
    issues: Vec<Issue>,
}

fn pick(v: &mut [f64], q: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * q).round() as usize]
}

fn judge(s: &Sampler, w: &Way, t: &Tube) -> Score {
    let c = &w.line.curve;
    let mut off: Vec<f64> = c.points().map(|p| t.nearest(p).1).collect();
    let outside = c
        .points()
        .filter(|p| {
            let (at, d) = t.nearest(*p);
            d > t.half(at)[0].max(t.half(at)[1])
        })
        .count();
    let (a, b) = (t.nearest(c.at(0.0).p).0, t.nearest(c.at(c.length()).p).0);
    let truth = (b - a).abs();
    let (mut d, mut areas, mut issues) = (Vec::new(), Vec::new(), Vec::new());
    for k in 0..c.stations() {
        let f = c.at(k as f64 * STATION);
        match section::find(
            s,
            &f,
            w.line.radius_at(k as f64 * STATION),
            &w.probes[0].level,
        ) {
            Ok(x) => {
                let [a, b] = t.half(t.nearest(f.p).0);
                d.push((x.measures.equivalent - 2.0 * (a * b).sqrt()).abs());
                areas.push(100.0 * (x.measures.area / (PI * a * b) - 1.0).abs());
            }
            Err(e) => issues.push(e),
        }
    }
    Score {
        middle: [
            pick(&mut off, 0.5),
            pick(&mut off, 0.95),
            pick(&mut off, 1.0),
        ],
        length: 100.0 * (c.length() / truth - 1.0),
        diameter: [pick(&mut d, 0.5), pick(&mut d, 0.95), pick(&mut d, 1.0)],
        area: pick(&mut areas, 0.95),
        missing: issues.len(),
        stations: c.stations(),
        outside,
        issues,
    }
}

fn row(name: &str, w: &Way, x: &Score) {
    println!(
        "{name:<26}| {:.2} / {:.2} / {:.2} | {:+.2} | {:.2} / {:.2} / {:.2} | {:.1} | {}/{} | {} \
         | {:.0} ms, {} voxels | {:?}",
        x.middle[0],
        x.middle[1],
        x.middle[2],
        x.length,
        x.diameter[0],
        x.diameter[1],
        x.diameter[2],
        x.area,
        x.missing,
        x.stations,
        x.outside,
        w.ms,
        w.chains.iter().map(|c| c.voxels).sum::<usize>(),
        w.line
            .doubts
            .iter()
            .map(|d| (d.doubt, d.from as i32, d.to as i32))
            .collect::<Vec<_>>(),
    );
}

fn straight(from: Vec3, t: Vec3, len: f64) -> Tube {
    Tube::new(from, t, len, Vec3::Y, 350.0)
}

fn easy() -> Vec<(&'static str, Scene, f64)> {
    let iso = [0.6, 0.6, 0.8];
    let oblique = Vec3::new(0.6, 0.4, 0.9).try_normalize().unwrap();
    let u = |r: f64| {
        straight(Vec3::new(-14.0, 1.0, -30.0), Vec3::Z, 38.0)
            .arc(14.0, PI)
            .line(38.0)
            .round(r)
    };
    let bow = straight(Vec3::new(-20.0, 0.0, -35.0), Vec3::new(0.2, 0.0, 1.0), 15.0)
        .arc(30.0, 1.3)
        .line(15.0);
    let s_shape = || {
        straight(Vec3::new(-8.0, 2.0, -40.0), Vec3::Z, 12.0)
            .arc(16.0, 1.2)
            .arc(16.0, -1.8)
            .line(14.0)
    };
    let narrow = |depth: f64, r: f64| {
        move |s: f64| {
            let x = r * (1.0 - depth * (-((s - 40.0) / 5.0).powi(2)).exp());
            [x, x]
        }
    };
    let box_ = [80.0, 70.0, 100.0];
    let one = |t: Tube, sp: [f64; 3], noise: f64| scene(box_, sp, noise, vec![Shape::Tube(t)]);
    vec![
        (
            "straight oblique 8 mm",
            one(
                straight(oblique * -40.0, oblique, 80.0).round(4.0),
                iso,
                20.0,
            ),
            1.0,
        ),
        ("arc 7 mm", one(bow.round(3.5), iso, 20.0), 1.0),
        ("U 6 mm", one(u(3.0), iso, 20.0), 1.0),
        (
            "S elliptical 7x4.4",
            one(s_shape().radii(|_| [3.5, 2.2]), iso, 20.0),
            1.0,
        ),
        (
            "S 50% tapering 8 mm",
            one(s_shape().radii(narrow(0.5, 4.0)), iso, 20.0),
            1.0,
        ),
        (
            "widening 6→13 mm",
            one(
                straight(oblique * -40.0, oblique, 80.0).radii(narrow(-1.17, 3.0)),
                iso,
                20.0,
            ),
            1.0,
        ),
        (
            "thick slice 2.5 mm, 6 mm",
            one(
                straight(oblique * -40.0, oblique, 80.0).round(3.0),
                [0.6, 0.6, 2.5],
                15.0,
            ),
            2.0,
        ),
        (
            "thin 2.6 mm, voxel 0.45",
            scene(
                [50.0, 45.0, 60.0],
                [0.45, 0.45, 0.5],
                20.0,
                vec![Shape::Tube(
                    straight(Vec3::new(-6.0, 1.0, -26.0), Vec3::new(0.3, 0.2, 1.0), 8.0)
                        .arc(15.0, 1.2)
                        .arc(12.0, -1.6)
                        .line(8.0)
                        .round(1.3),
                )],
            ),
            1.0,
        ),
    ]
}

#[test]
fn easy_vessels_are_followed_and_measured() {
    println!(
        "scene | center med/p95/max mm | length % | diameter med/p95/max mm | area p95 % | \
         unmeasurable | outside | time | warning"
    );
    let mut bad = Vec::new();
    for (name, scene, slack) in easy() {
        let v = scene.volume();
        let s = Sampler::new(&v);
        let t = scene.tube(0);
        let ends = [6.0, t.length() - 6.0];
        for (tag, clicks) in [("", ends), (" (reverse)", [ends[1], ends[0]])] {
            let name = format!("{name}{tag}");
            let w = match way(&s, &clicks.map(|at| click(t, at))) {
                Ok(w) => w,
                Err(e) => {
                    println!("{name:<26}| {e}");
                    bad.push(format!("{name}: {e}"));
                    continue;
                }
            };
            let x = judge(&s, &w, t);
            row(&name, &w, &x);
            let ok = x.middle[0] <= 0.3 * slack
                && x.middle[1] <= 0.6 * slack
                && x.middle[2] <= 1.2 * slack
                && x.length.abs() <= 1.5
                && x.diameter[1] <= 0.6 * slack
                && x.missing * 20 <= x.stations
                && x.outside == 0
                && (w.line.doubts.is_empty() || name.contains("daralan"));
            if !ok {
                bad.push(name);
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

fn trunk() -> Tube {
    straight(Vec3::new(0.0, 0.0, -46.0), Vec3::Z, 92.0).round(4.0)
}

/// Leaves the trunk at its middle and bends away.
fn branch() -> Tube {
    straight(Vec3::ZERO, Vec3::new(0.7, 0.0, 0.7), 10.0)
        .arc(30.0, 0.5)
        .line(20.0)
        .round(2.5)
}

const BOX: [f64; 3] = [90.0, 60.0, 96.0];
const ISO: [f64; 3] = [0.6, 0.6, 0.8];

#[test]
fn a_fork_is_taken_where_the_second_point_says() {
    let sc = scene(
        BOX,
        ISO,
        20.0,
        vec![Shape::Tube(trunk()), Shape::Tube(branch())],
    );
    let v = sc.volume();
    let s = Sampler::new(&v);
    let (t, b) = (sc.tube(0), sc.tube(1));
    let straight_on = way(&s, &[click(t, 6.0), click(t, 86.0)]).unwrap();
    let x = judge(&s, &straight_on, t);
    row("fork: main branch", &straight_on, &x);
    assert!(x.outside == 0 && x.middle[1] < 1.2);
    // The sections at the fork have no numbers instead of the numbers of two vessels.
    assert!(x.missing > 0 && x.issues.contains(&Issue::Open));
    assert!(x.diameter[1] < 1.0, "{:?}", x.diameter);
    let aside = way(&s, &[click(t, 6.0), click(b, b.length() - 6.0)]).unwrap();
    // Its first half lies on the trunk, its second on the branch.
    let away = aside
        .line
        .curve
        .points()
        .filter(|p| t.nearest(*p).1 > 4.0 && b.nearest(*p).1 > 2.5)
        .count();
    println!(
        "fork: side branch, outside {away}, warning {:?}",
        aside.line.doubts
    );
    assert_eq!(away, 0);
    // Taking the branch must not leave a loop in the line: 6 mm along it are never less than half
    // that far apart, though the vessel turns by 45 degrees here.
    let c = &aside.line.curve;
    let tight = (0..=((c.length() - 6.0) / 0.5) as usize)
        .map(|k| f64::from(k as u32) * 0.5)
        .map(|s| c.at(s).p.distance(c.at(s + 6.0).p))
        .fold(f64::MAX, f64::min);
    println!("fork: shortest chord over 6 mm arc {tight:.2} mm");
    assert!(tight > 3.0, "{tight}");
}

type Beside = (&'static str, Vec<Shape>, f64);

fn beside() -> Vec<Beside> {
    let vein = |gap: f64| straight(Vec3::new(8.0 + gap, 0.0, -46.0), Vec3::Z, 92.0).round(5.0);
    let bone = |x: f64| Shape::Bone {
        from: Vec3::new(x, 0.0, 0.0),
        t: Vec3::Z,
        r: 10.0,
        shell: 2.0,
        hard: 1200.0,
        soft: 330.0,
    };
    let artery = || straight(Vec3::new(0.0, 0.0, -46.0), Vec3::Z, 92.0).round(3.0);
    let lime = |z: f64| Shape::Ball {
        centre: Vec3::new(2.6, 0.0, z),
        r: 1.8,
        value: 1100.0,
    };
    vec![
        (
            "vein, 1.2 mm spacing",
            vec![Shape::Tube(artery()), Shape::Tube(vein(1.2))],
            0.6,
        ),
        (
            "vein, adjacent",
            vec![Shape::Tube(artery()), Shape::Tube(vein(0.0))],
            3.0,
        ),
        (
            "bone, 1 mm spacing",
            vec![Shape::Tube(artery()), bone(14.0)],
            0.6,
        ),
        (
            "x2(vessel.rs:391) bone, adjacent",
            vec![Shape::Tube(artery()), bone(13.0)],
            0.8,
        ),
        (
            "calcification",
            vec![Shape::Tube(artery()), lime(-10.0), lime(8.0)],
            1.0,
        ),
    ]
}

#[test]
fn what_lies_beside_the_vessel_does_not_take_the_way_over() {
    for (name, shapes, limit) in beside() {
        let sc = scene(BOX, ISO, 20.0, shapes);
        let v = sc.volume();
        let s = Sampler::new(&v);
        let t = sc.tube(0);
        let w = way(&s, &[click(t, 6.0), click(t, 86.0)]).unwrap();
        let x = judge(&s, &w, t);
        row(name, &w, &x);
        assert!(x.outside == 0 && x.middle[1] <= limit, "{name}");
    }
}

#[test]
fn where_there_is_no_lumen_there_is_no_way() {
    // Cut right through: 12 mm in the middle, 9 mm at the wall.
    let ball = Shape::Ball {
        centre: Vec3::ZERO,
        r: 6.0,
        value: GROUND,
    };
    let sc = scene(BOX, ISO, 20.0, vec![Shape::Tube(trunk()), ball]);
    let v = sc.volume();
    let s = Sampler::new(&v);
    let t = sc.tube(0);
    let (a, b) = (click(t, 6.0), click(t, 86.0));
    let (pa, pb) = (
        search::probe(&s, a, true).unwrap(),
        search::probe(&s, b, true).unwrap(),
    );
    match search::chain(&s, &manager(), &pa, &pb, &|| false) {
        Err(Fail::Apart(x, y)) => {
            println!("interruption: between {:.1} and {:.1}", x.z, y.z);
            // The two places lie at the two faces of the gap.
            assert!(
                (-7.0..-3.5).contains(&x.z) && (3.5..7.0).contains(&y.z),
                "{x:?} {y:?}"
            );
        }
        r => panic!("{r:?}"),
    }
    // Two vessels that never meet.
    let other = straight(Vec3::new(14.0, 0.0, -46.0), Vec3::Z, 92.0).round(4.0);
    let sc = scene(
        BOX,
        ISO,
        20.0,
        vec![Shape::Tube(trunk()), Shape::Tube(other)],
    );
    let v = sc.volume();
    let s = Sampler::new(&v);
    let e = way(&s, &[click(sc.tube(0), 6.0), click(sc.tube(1), 86.0)])
        .err()
        .unwrap();
    println!("two separate vessels: {e}");
    assert!(e.starts_with("disconnected"));
    // Little contrast, and a click beside the vessel.
    let mut dim = trunk();
    dim.value = 95.0;
    let sc = scene(BOX, ISO, 20.0, vec![Shape::Tube(dim)]);
    let v = sc.volume();
    let e = way(
        &Sampler::new(&v),
        &[click(sc.tube(0), 6.0), click(sc.tube(0), 86.0)],
    )
    .err()
    .unwrap();
    println!("weak contrast (+50 HU): {e}");
    assert!(e.contains("Contrast"));
    let e = way(&s, &[Vec3::new(-25.0, 9.0, 0.0), Vec3::ZERO])
        .err()
        .unwrap();
    assert!(e.contains("Contrast"), "{e}");
}

#[test]
fn a_shortcut_through_a_touching_loop_is_told_and_a_guide_puts_it_right() {
    // A hairpin whose two legs touch near its open end: the short way skips the loop.
    let pin = straight(Vec3::new(-3.4, 0.0, -34.0), Vec3::Z, 52.0)
        .arc(3.4, PI)
        .line(52.0)
        .round(3.0);
    let bridge = straight(Vec3::new(-3.4, 0.0, -14.0), Vec3::X, 6.8).round(1.6);
    let sc = scene(
        [60.0, 50.0, 90.0],
        [0.5, 0.5, 0.6],
        15.0,
        vec![Shape::Tube(pin), Shape::Tube(bridge)],
    );
    let v = sc.volume();
    let s = Sampler::new(&v);
    let t = sc.tube(0);
    let (a, b) = (click(t, 5.0), click(t, t.length() - 5.0));
    let w = way(&s, &[a, b]).unwrap();
    println!(
        "shortcut: {:.0} mm (expected {:.0}), warning {:?}",
        w.line.curve.length(),
        t.length() - 10.0,
        w.line.doubts
    );
    assert!(w.line.curve.length() < 0.6 * t.length());
    assert!(
        w.line
            .doubts
            .iter()
            .any(|d| matches!(d.doubt, Doubt::Bend | Doubt::Neck)),
        "a wrong way without a word"
    );
    let w = way(&s, &[a, click(t, t.length() / 2.0), b]).unwrap();
    let x = judge(&s, &w, t);
    row("corrected with a midpoint", &w, &x);
    assert!(
        x.length.abs() < 4.0 && x.outside == 0,
        "{} {}",
        x.length,
        x.outside
    );
}

#[test]
fn a_cancelled_search_leaves_nothing_reserved() {
    let sc = scene(BOX, ISO, 0.0, vec![Shape::Tube(trunk())]);
    let v = sc.volume();
    let s = Sampler::new(&v);
    let t = sc.tube(0);
    let (a, b) = (
        search::probe(&s, click(t, 6.0), true).unwrap(),
        search::probe(&s, click(t, 86.0), true).unwrap(),
    );
    let m = manager();
    let asked = std::cell::Cell::new(0);
    let r = search::chain(&s, &m, &a, &b, &|| {
        asked.set(asked.get() + 1);
        asked.get() > 3
    });
    assert_eq!(r.unwrap_err(), Fail::Cancelled);
    assert_eq!(m.snapshot().reserved.as_bytes(), 0);
}

/// One section against the true lumen in its own plane.
#[derive(Default)]
struct Paired {
    /// Relative area error in percent of the sections that got numbers.
    errors: Vec<f64>,
    refused: usize,
    /// Refused where the lumen really hangs together with another one in that plane.
    rightly: usize,
    /// Numbers more than 15 % from the true area.
    wrong: usize,
}

impl Paired {
    fn add(&mut self, sc: &Scene, s: &Sampler, f: &Frame, guess: f64, level: &section::Level) {
        let Some((area, _, joined)) = sc.lumen(f, 0) else {
            return;
        };
        match section::find(s, f, guess, level) {
            Ok(x) => {
                let e = 100.0 * (x.measures.area / area - 1.0).abs();
                if e > 6.0 && std::env::var("ROWS").is_ok() {
                    println!(
                        "  z {:.1} found {:.1} actual {:.1} mm² dense {} bridge {}",
                        f.p.z, x.measures.area, area, x.dense, x.bridged
                    );
                }
                self.wrong += usize::from(e > 15.0);
                self.errors.push(e);
            }
            Err(e) => {
                if std::env::var("ROWS").is_ok() {
                    println!(
                        "  z {:.1} rejected {e:?} actual {area:.1} joined {joined:.1}",
                        f.p.z
                    );
                }
                self.refused += 1;
                self.rightly += usize::from(joined > 1.2 * area);
            }
        }
    }
    fn text(&mut self) -> String {
        format!(
            "{:.1} / {:.1} / {:.1} | {} | {} ({}) | {}",
            pick(&mut self.errors, 0.5),
            pick(&mut self.errors, 0.95),
            pick(&mut self.errors, 1.0),
            self.errors.len(),
            self.refused,
            self.rightly,
            self.wrong
        )
    }
}

/// 12G.1: where the error of a hard section comes from. The same contour search runs in the plane
/// of the found line and in the plane of the true line; both are judged against the true lumen of
/// that plane, which is smaller where calcium lies in the vessel.
#[test]
fn hard_sections_against_the_true_lumen() {
    println!(
        "scene | found line: area error % med/p95/max | measured | rejected (correct) | false \
         accept || true line: same columns || plane difference p95 %"
    );
    let mut scenes = beside();
    scenes.push((
        "fork, main branch",
        vec![Shape::Tube(trunk()), Shape::Tube(branch())],
        0.0,
    ));
    let mut scenes: Vec<(&str, Vec<Shape>, [f64; 3])> =
        scenes.into_iter().map(|s| (s.0, s.1, ISO)).collect();
    // Not used while the rules were set: another size, contrast, voxel and place of the calcium,
    // and a soft plaque that narrows the lumen from one side.
    let small = |value: f64| {
        let mut t = straight(Vec3::new(1.0, -2.0, -46.0), Vec3::Z, 92.0).round(2.2);
        t.value = value;
        Shape::Tube(t)
    };
    let ball = |x: f64, y: f64, z: f64, r: f64, value: f64| Shape::Ball {
        centre: Vec3::new(1.0 + x, -2.0 + y, z),
        r,
        value,
    };
    scenes.push((
        "verification: calcification",
        vec![
            small(280.0),
            ball(0.0, 2.1, -20.0, 1.2, 800.0),
            ball(-1.6, -1.2, 0.0, 1.0, 1400.0),
            ball(2.4, 0.0, 22.0, 0.9, 650.0),
        ],
        [0.5, 0.5, 1.0],
    ));
    scenes.push((
        "verification: soft plaque",
        vec![
            small(320.0),
            ball(1.9, 0.6, -15.0, 1.5, 60.0),
            ball(0.0, -2.3, 12.0, 1.6, 90.0),
        ],
        [0.5, 0.5, 1.0],
    ));
    for (name, shapes, spacing) in scenes {
        let sc = scene(BOX, spacing, 20.0, shapes);
        let v = sc.volume();
        let s = Sampler::new(&v);
        let t = sc.tube(0);
        let w = way(&s, &[click(t, 6.0), click(t, 86.0)]).unwrap();
        let level = &w.probes[0].level;
        let c = &w.line.curve;
        let (mut found, mut exact, mut plane) = (Paired::default(), Paired::default(), Vec::new());
        for k in 0..c.stations() {
            let at = k as f64 * STATION;
            let f = c.at(at);
            found.add(&sc, &s, &f, w.line.radius_at(at), level);
            let (p, d) = t.at(t.nearest(f.p).0);
            let line = Curve::new(&[p - d, p + d]).unwrap();
            let g = Frame { p, ..line.at(1.0) };
            let [a, b] = t.half(t.nearest(f.p).0);
            exact.add(&sc, &s, &g, (a * b).sqrt(), level);
            if let (Some(x), Some(y)) = (sc.lumen(&f, 0), sc.lumen(&g, 0)) {
                plane.push(100.0 * (x.0 / y.0 - 1.0).abs());
            }
        }
        println!(
            "{name:<22}| {} || {} || {:.1}",
            found.text(),
            exact.text(),
            pick(&mut plane, 0.95)
        );
    }
}
