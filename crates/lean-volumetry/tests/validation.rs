//! The errors of a volume, each on its own: the arithmetic, the size of the voxels, the slices
//! between drawn ones, the surface, and the tools that find a border. `--nocapture` prints the
//! tables of `docs/VOLUMETRY_VALIDATION.md`.

use lean_geometry::Vec3;
use lean_volumetry::brush::{self, Settings, Solver};
use lean_volumetry::grid::{Block, Grid};
use lean_volumetry::grow::{self, Limits};
use lean_volumetry::mask::{Edit, Mask};
use lean_volumetry::phantom::{Dice, Scene, scenes};
use lean_volumetry::score::{Score, score};
use lean_volumetry::seeds::Growth;
use lean_volumetry::surface::Surface;
use lean_volumetry::{contour, distance, edit, interpolate, measure};
use std::f64::consts::PI;
use std::time::Instant;

fn go() -> bool {
    false
}

fn v(x: f64, y: f64, z: f64) -> Vec3 {
    Vec3::new(x, y, z)
}

fn even(n: [usize; 3], mm: [f64; 3]) -> Grid {
    let o = v(0.0, 0.0, 0.0);
    Grid::even(
        n,
        o,
        v(mm[0], 0.0, 0.0),
        v(0.0, mm[1], 0.0),
        v(0.0, 0.0, mm[2]),
    )
}

/// Voxels whose center lies inside; places are given from the middle of the grid.
fn draw(g: &Grid, shift: Vec3, inside: impl Fn(Vec3) -> bool) -> Mask {
    let b = Block::whole(g.n());
    let mid = g.world(g.n().map(|n| (n as f64 - 1.0) / 2.0)) + shift;
    let bytes: Vec<u8> = (0..b.len())
        .map(|i| u8::from(inside(g.world(b.place(i).map(|p| p as f64)) - mid)))
        .collect();
    Mask::from_bytes(g.n(), b, &bytes)
}

fn ball(r: f64) -> f64 {
    4.0 / 3.0 * PI * r.powi(3)
}

/// The surface on the screen, and the one that goes into a file.
fn mesh_volumes(m: &Mask, g: &Grid) -> [f64; 2] {
    let s = Surface::build(m, g, 4_000_000, &go).unwrap();
    let small = g.spacing().into_iter().fold(f64::INFINITY, f64::min);
    [s.joined(), s.fitted(measure::volume_mm3(m, g), small)].map(|(at, faces)| {
        let sum: f64 = (faces.iter())
            .map(|t| t.map(|i| at[i as usize]))
            .map(|[a, b, c]| a.dot(b.cross(c)) / 6.0)
            .sum();
        sum.abs()
    })
}

#[test]
fn how_much_the_size_of_the_voxels_costs() {
    println!(
        "| Radius | Voxel | Volume, mean ± SD | Worst of 12 | Surface shown | Surface in a file, against the voxels |"
    );
    println!("|---|---|---|---|---|---|");
    let mut dice = Dice::new(3);
    for r in [3.0, 6.0, 12.0, 20.0] {
        for mm in [[0.5; 3], [1.0; 3], [0.7, 0.7, 2.0], [0.8, 0.8, 5.0]] {
            let n = mm.map(|m| (2.0 * r / m) as usize + 8);
            let g = even(n, mm);
            let (mut errors, mut meshes, mut files) = (Vec::new(), Vec::new(), Vec::new());
            for _ in 0..12 {
                let shift = v(
                    dice.unit() * mm[0],
                    dice.unit() * mm[1],
                    dice.unit() * mm[2],
                );
                let m = draw(&g, shift, |p| p.length() <= r);
                errors.push((measure::volume_mm3(&m, &g) / ball(r) - 1.0) * 100.0);
                let [shown, file] = mesh_volumes(&m, &g);
                meshes.push((shown / ball(r) - 1.0) * 100.0);
                files.push((file / measure::volume_mm3(&m, &g) - 1.0) * 100.0);
            }
            let mean = |e: &[f64]| e.iter().sum::<f64>() / e.len() as f64;
            let m = mean(&errors);
            let sd = mean(&errors.iter().map(|e| (e - m).powi(2)).collect::<Vec<_>>()).sqrt();
            let worst = errors.iter().fold(0.0f64, |a, e| a.max(e.abs()));
            println!(
                "| {r} mm | {} × {} × {} mm | {m:+.2} ± {sd:.2} % | {worst:.2} % | {:+.2} % | {:+.2} % |",
                mm[0],
                mm[1],
                mm[2],
                mean(&meshes),
                mean(&files)
            );
            if r > 5.0 && mm[2] < 5.0 {
                assert!(files.iter().all(|e| e.abs() < 0.1), "{r} {mm:?}: {files:?}");
            }
            // Counting centers has no error of its own: what is left is chance, and it shrinks
            // with the number of voxels on the border.
            let voxels = ball(r) / mm.iter().product::<f64>();
            let border = 4.0 * PI * r * r / (mm.iter().product::<f64>()).powf(2.0 / 3.0);
            let chance = border.sqrt() / voxels * 100.0;
            assert!(
                m.abs() < 1.5 * chance + 0.1,
                "{r} {mm:?}: {m:.2} % of {chance:.2} %"
            );
        }
    }
}

/// Bodies made of several parts. The last column is the answer of a formula, or of a much finer
/// lattice that knows nothing of voxels.
#[test]
fn bodies_of_several_parts() {
    let g = even([120, 110, 70], [0.7, 0.7, 1.2]);
    let rod = |p: Vec3, a: Vec3, b: Vec3, r: f64| {
        let d = b - a;
        let t = ((p - a).dot(d) / d.length_squared()).clamp(0.0, 1.0);
        (p - a - d * t).length() <= r
    };
    let o = v(0.0, 0.0, 0.0);
    let tree = move |p: Vec3| {
        rod(p, v(-30.0, -8.0, -20.0), o, 5.0)
            || rod(p, o, v(26.0, 16.0, 18.0), 3.5)
            || rod(p, o, v(24.0, -18.0, 8.0), 2.5)
    };
    let fine = |inside: &dyn Fn(Vec3) -> bool| {
        let step = 0.23;
        let axis = |half: f64| (0..(2.0 * half / step) as i32).map(move |i| i as f64 * step - half);
        let mut hits = 0u64;
        for z in axis(30.0) {
            for y in axis(28.0) {
                hits += axis(40.0).filter(|x| inside(v(*x, y, z))).count() as u64;
            }
        }
        hits as f64 * step.powi(3)
    };
    let (a, b) = (v(-9.0, 0.0, 0.0), v(9.0, 4.0, 3.0));
    let (r, s, d) = (14.0, 11.0, a.distance(b));
    // The lens two balls share.
    let lens =
        PI * (r + s - d).powi(2) * (d * d + 2.0 * d * (r + s) - 3.0 * (r - s).powi(2)) / (12.0 * d);
    let first = draw(&g, o, |p| p.distance(a) <= r);
    let second = draw(&g, o, |p| p.distance(b) <= s);
    let apart = [
        v(-28.0, 0.0, 0.0),
        v(0.0, 22.0, 10.0),
        v(24.0, -12.0, -14.0),
    ];
    let radii = [9.0, 7.0, 5.0];
    let islands = draw(&g, o, |p| (0..3).any(|i| p.distance(apart[i]) <= radii[i]));
    let shell = draw(&g, o, |p| (12.0..=20.0).contains(&p.length()));
    let core = draw(&g, o, |p| p.length() < 12.0);
    let rows: Vec<(&str, Mask, f64)> = vec![
        (
            "two overlapping balls, together",
            first.or(&second),
            ball(r) + ball(s) - lens,
        ),
        ("what they share", first.and(&second), lens),
        (
            "one without the other",
            first.minus(&second),
            ball(r) - lens,
        ),
        (
            "three separate balls",
            islands.clone(),
            radii.map(ball).iter().sum(),
        ),
        (
            "shell around a core",
            shell.clone(),
            ball(20.0) - ball(12.0),
        ),
        ("shell and core together", shell.or(&core), ball(20.0)),
        ("branching rods", draw(&g, o, tree), fine(&tree)),
        (
            "thin plate, 1.5 mm",
            draw(&g, o, |p| {
                let q = p.dot(v(0.48, 0.6, 0.64));
                q.abs() <= 0.75 && (p - v(0.48, 0.6, 0.64) * q).length() <= 18.0
            }),
            PI * 324.0 * 1.5,
        ),
    ];
    println!("| Body | Volume error | Reference |\n|---|---|---|");
    for (name, m, mm3) in rows {
        let error = (measure::volume_mm3(&m, &g) / mm3 - 1.0) * 100.0;
        println!("| {name} | {error:+.2} % | {:.2} mL |", mm3 / 1000.0);
        assert!(error.abs() < 2.0, "{name}: {error:.2} %");
    }
    assert!(shell.and(&core).is_empty());
    let parts = edit::choose(&islands, &g, None, &go, |i, _| i == 0).unwrap();
    let largest = measure::volume_mm3(&parts, &g) / ball(9.0) - 1.0;
    assert!(largest.abs() < 0.02, "the largest part is the largest ball");
}

#[test]
fn how_much_the_slices_between_cost() {
    let g = even([90, 90, 61], [0.8, 0.8, 1.0]);
    println!("| Body | Every | Dice | HD95 | Volume error |\n|---|---|---|---|---|");
    type Body = (&'static str, fn(Vec3) -> bool);
    let bodies: [Body; 3] = [
        ("ball, 20 mm", |p| p.length() <= 20.0),
        ("leaning ellipsoid", |p| {
            let q = v(p.x - 0.4 * p.z, p.y, p.z);
            (q.x / 12.0).powi(2) + (q.y / 18.0).powi(2) + (q.z / 24.0).powi(2) <= 1.0
        }),
        ("lumpy body", |p| {
            let w = 0.5 * ((p.x * 0.4).sin() + (p.y * 0.35 + 1.0).sin() + (p.z * 0.45).sin());
            p.length() <= 19.0 + 2.5 * w
        }),
    ];
    for (name, inside) in bodies {
        let truth = draw(&g, v(0.0, 0.0, 0.0), inside);
        let b = truth.bounds();
        let mut before = 1.0;
        for every in [2, 4, 8, 12] {
            let end = b.end()[2] - 1;
            let mut keys: Vec<usize> = (b.lo[2]..end).step_by(every).collect();
            keys.push(end);
            let mut drawn = Mask::new(g.n());
            for k in &keys {
                drawn = drawn.or(&truth.within(contour::slice(g.n(), 2, *k)));
            }
            let all = interpolate::between(&drawn, &g, 2, &keys, &go)
                .unwrap()
                .or(&drawn);
            let r = score(&all, &truth, &g, &go).unwrap().unwrap();
            println!(
                "| {name} | {every} slices | {:.3} | {:.1} mm | {:+.1} % |",
                r.dice, r.hd95, r.volume_error
            );
            assert!(
                r.dice <= before + 0.004,
                "fewer drawn slices are not better"
            );
            before = r.dice;
            assert!(
                r.dice
                    > [0.985, 0.97, 0.94, 0.88]
                        [[2, 4, 8, 12].iter().position(|e| *e == every).unwrap()],
                "{name} {every}: {r:?}"
            );
        }
    }
}

/// The deepest place of what is missing (or too much), and how deep it is.
fn deepest(part: &Mask, g: &Grid) -> Option<([usize; 3], f64)> {
    if part.is_empty() {
        return None;
    }
    let b = part.bounds().grown([1; 3], g.n());
    let not: Vec<u8> = part.read(b).iter().map(|x| 1 - x).collect();
    let d = distance::squared(&not, b, g, None, &go).unwrap();
    let k = (0..d.len()).max_by(|x, y| d[*x].total_cmp(&d[*y]))?;
    Some((b.place(k), f64::from(d[k]).sqrt()))
}

/// A user who always goes to the largest mistake that is left: adds with the brush where something
/// is missing, erases with a plain brush of the right size where there is too much. Touches until
/// a Dice of `want`, and the best that was reached.
fn effort(s: &Scene, solver: Solver, radius: f64, want: f64) -> (Option<usize>, f64) {
    let stored = s.stored();
    let mut m = Mask::new(s.grid.n());
    let (mut best, mut reached) = (0.0f64, None);
    for touch in 1..=40 {
        let missing = deepest(&s.truth.minus(&m), &s.grid);
        let extra = deepest(&m.minus(&s.truth), &s.grid);
        let depth = |x: &Option<([usize; 3], f64)>| x.map_or(0.0, |x| x.1);
        let add = depth(&missing) >= depth(&extra);
        let Some((at, deep)) = (if add { missing } else { extra }) else {
            break;
        };
        let set = Settings {
            // A plain brush must not reach over the border; the user makes it smaller.
            radius_mm: if add && solver != Solver::Plain {
                radius
            } else {
                deep.clamp(0.8, radius)
            },
            solver: if add { solver } else { Solver::Plain },
            ..Settings::default()
        };
        let at = s.grid.world(at.map(|x| x as f64));
        let dab = brush::dab(s.image(&stored), &s.grid, at, &set, None, |_| None, &go).unwrap();
        if let Some(d) = dab {
            let mut e = Edit::new(&m);
            e.write(
                d.block,
                &d.set,
                |old, new| if add { old | new } else { old & !new },
            );
            m = e.finish();
        }
        let r = score(&m, &s.truth, &s.grid, &go)
            .unwrap()
            .unwrap_or_default();
        best = best.max(r.dice);
        if r.dice >= want && reached.is_none() {
            reached = Some(touch);
            break;
        }
    }
    (reached, best)
}

fn row(tool: &str, s: &Scene, r: Option<Score>, clicks: usize, ms: f64) {
    let kind = if s.tuning { "tuning" } else { "judging" };
    match r {
        Some(r) => println!(
            "| {tool} | {} | {kind} | {:.3} | {:.3} | {:.1} | {:.2} | {:+.1} % | {:.2} | {:.2} | {:.1} | {clicks} | {ms:.0} |",
            s.name,
            r.dice,
            r.iou,
            r.hd95,
            r.assd,
            r.volume_error,
            r.false_positive_ml,
            r.false_negative_ml,
            r.centroid_mm
        ),
        None => println!(
            "| {tool} | {} | {kind} | nothing found | | | | | | | | {clicks} | {ms:.0} |",
            s.name
        ),
    }
}

/// One click, marks of two kinds, and a range of values on every scene, the ones they cannot solve
/// included.
#[test]
fn every_tool_on_every_scene() {
    println!(
        "| Tool | Scene | Use | Dice | IoU | HD95 mm | ASSD mm | Volume | FP mL | FN mL | Center mm | Clicks | ms |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|");
    let mut sums = [0.0; 3];
    let all = scenes(|_, _| true);
    for s in &all {
        let stored = s.stored();
        let image = s.image(&stored);
        let g = &s.grid;
        let (seed, deep) = deepest(&s.truth, g).unwrap();
        let limits = Limits {
            reach_mm: 80.0,
            ..Limits::default()
        };
        let began = Instant::now();
        let grown = grow::grow(image, g, &[seed], limits, None, &go).unwrap();
        let ms = began.elapsed().as_secs_f64() * 1000.0;
        let r = grown.and_then(|x| score(&x.mask, &s.truth, g, &go).unwrap());
        sums[0] += r.map_or(0.0, |r| r.dice);
        row("Region growing", s, r, 1, ms);

        // Strokes in every sixth slice, well inside and well outside.
        let b = Block::whole(g.n());
        let inner = edit::shrink(&s.truth, g, (deep * 0.4).min(5.0), None, &go).unwrap();
        let outer = edit::expand(&s.truth, g, 5.0, None, &go).unwrap();
        let mut marks = Vec::new();
        for k in 0..b.len() {
            let p = b.place(k);
            if p[2] % 6 != 2 || !p[1].is_multiple_of(4) {
                continue;
            }
            if inner.get(p) {
                marks.push((1, k));
            } else if !outer.get(p) {
                marks.push((2, k));
            }
        }
        let slices = g.n()[2].div_ceil(6);
        let began = Instant::now();
        let mut growth = Growth::new(image, g, b, 0.5, None);
        growth.add(&marks, None, &go).unwrap();
        let ms = began.elapsed().as_secs_f64() * 1000.0;
        let set: Vec<u8> = growth.label.iter().map(|l| u8::from(*l == 1)).collect();
        let r = score(&Mask::from_bytes(g.n(), b, &set), &s.truth, g, &go).unwrap();
        sums[1] += r.map_or(0.0, |r| r.dice);
        row("Grow from seeds", s, r, slices * 2, ms);

        // The range that a user reads off a few voxels in the middle.
        let near = Block {
            lo: seed,
            n: [1; 3],
        }
        .grown(g.reach((deep * 0.5).max(1.0)), g.n());
        let mut some: Vec<f32> = image.read(near);
        some.sort_unstable_by(f32::total_cmp);
        let (lo, hi) = (
            some[some.len() / 50],
            some[some.len() - 1 - some.len() / 50],
        );
        let began = Instant::now();
        let m = grow::threshold(image, f64::from(lo), f64::from(hi), b, &go).unwrap();
        let ms = began.elapsed().as_secs_f64() * 1000.0;
        let r = score(&m, &s.truth, g, &go).unwrap();
        sums[2] += r.map_or(0.0, |r| r.dice);
        row("Threshold alone", s, r, 1, ms);
    }
    let means = sums.map(|x| x / all.len() as f64);
    println!(
        "\nMean Dice: region growing {:.3}, seeds {:.3}, threshold {:.3}",
        means[0], means[1], means[2]
    );
    assert!(
        means[1] > 0.93,
        "marks of two kinds solve nearly everything: {means:?}"
    );
    assert!(means[1] > means[0] && means[0] > means[2], "{means:?}");
}

#[test]
fn how_many_touches_a_user_needs() {
    println!(
        "| Scene | Use | Plain, touches to 0.90 | Smart, touches to 0.90 | Best plain | Best smart |"
    );
    println!("|---|---|---|---|---|---|");
    let text = |t: Option<usize>| t.map_or("more than 40".into(), |t| t.to_string());
    let (mut plain, mut smart, mut done) = (0, 0, 0);
    let all = scenes(|_, _| true);
    for s in &all {
        let radius = 10.0;
        let a = effort(s, Solver::Plain, radius, 0.9);
        let b = effort(s, Solver::Hybrid, radius, 0.9);
        println!(
            "| {} | {} | {} | {} | {:.3} | {:.3} |",
            s.name,
            if s.tuning { "tuning" } else { "judging" },
            text(a.0),
            text(b.0),
            a.1,
            b.1
        );
        plain += a.0.unwrap_or(41);
        smart += b.0.unwrap_or(41);
        done += usize::from(b.0.is_some());
    }
    println!(
        "\nTogether: plain {plain}, smart {smart} touches; smart reached it in {done} of {}",
        all.len()
    );
    assert!(smart * 2 < plain, "smart {smart}, plain {plain}");
}

/// Mistakes that a program could make. Each must be far outside of what the tests above allow:
/// otherwise the tests would not notice it either.
#[test]
fn wrong_results_are_noticed() {
    let mm = [0.7, 0.7, 2.0];
    let g = even([90, 90, 34], mm);
    let truth = draw(&g, v(0.1, 0.2, 0.3), |p| {
        p.distance(v(4.0, 0.0, 0.0)) <= 20.0 && p.x + p.y < 14.0
    });
    let mm3 = measure::volume_mm3(&truth, &g);
    println!("| Mistake | Volume | Dice | HD95 mm | Center mm |\n|---|---|---|---|---|");
    let b = Block::whole(g.n());
    let bytes = truth.read(b);
    let moved = |f: &dyn Fn([usize; 3]) -> [usize; 3]| {
        let out: Vec<u8> = (0..b.len())
            .map(|i| bytes[b.index(f(b.place(i)))])
            .collect();
        Mask::from_bytes(g.n(), b, &out)
    };
    let leak = truth.or(&draw(&g, v(0.0, 0.0, 0.0), |p| {
        (p.y + 22.0).abs() < 3.0 && p.z.abs() < 4.0
    }));
    let cases: Vec<(&str, Mask, Grid)> = vec![
        (
            "spacing of the slices taken for that of the pixels",
            truth.clone(),
            even(g.n(), [0.7; 3]),
        ),
        (
            "one voxel to the side",
            moved(&|p| [p[0].saturating_sub(1), p[1], p[2]]),
            g.clone(),
        ),
        (
            "mirrored left to right",
            moved(&|p| [89 - p[0], p[1], p[2]]),
            g.clone(),
        ),
        (
            "slices in the opposite order",
            moved(&|p| [p[0], p[1], 33 - p[2]]),
            g.clone(),
        ),
        (
            "one layer of voxels too much",
            edit::expand(&truth, &g, 0.75, None, &go).unwrap(),
            g.clone(),
        ),
        ("a leak", leak, g.clone()),
        (
            "every fourth slice empty",
            moved(&|p| if p[2] % 4 == 3 { [0; 3] } else { p }),
            g.clone(),
        ),
    ];
    for (name, m, h) in cases {
        let r = score(&m, &truth, &g, &go).unwrap().unwrap();
        let error = (measure::volume_mm3(&m, &h) / mm3 - 1.0) * 100.0;
        println!(
            "| {name} | {error:+.1} % | {:.3} | {:.1} | {:.2} |",
            r.dice, r.hd95, r.centroid_mm
        );
        // The limits of this file and of `shapes.rs`: 2 % of volume, 0.35 mm of the center.
        let seen = error.abs() > 2.0 || r.centroid_mm > 0.35;
        assert!(seen, "{name} would not be noticed: {error:.2} %, {r:?}");
    }
    let r = score(&truth, &truth, &g, &go).unwrap().unwrap();
    assert!(r.dice == 1.0 && r.hausdorff == 0.0 && r.volume_error == 0.0);
}

/// Images of people with a border drawn by experts, when a folder of them is named in
/// `LEAN_OPEN_DATA` (see `docs/VOLUMETRY_VALIDATION.md`). Judges nothing: the table is the result.
#[test]
#[ignore = "needs a downloaded open dataset"]
fn open_data_with_a_reference() {
    let dir = std::env::var("LEAN_OPEN_DATA").expect("the folder of the cases");
    let mut files: Vec<_> = (std::fs::read_dir(dir).unwrap())
        .map(|f| f.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "case"))
        .collect();
    files.sort();
    println!(
        "| Tool | Case | Use | Dice | IoU | HD95 mm | ASSD mm | Volume | FP mL | FN mL | Center mm | Clicks | ms |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|");
    for f in files {
        let bytes = std::fs::read(&f).unwrap();
        let line = bytes.iter().position(|b| *b == b'\n').unwrap();
        let head: Vec<f64> = (std::str::from_utf8(&bytes[..line]).unwrap())
            .split(' ')
            .map(|x| x.parse().unwrap())
            .collect();
        let n = [0, 1, 2].map(|i| head[i] as usize);
        let count = n[0] * n[1] * n[2];
        let (voxels, label) = bytes[line + 1..].split_at(count * 2);
        let name: &'static str = f.file_stem().unwrap().to_string_lossy().into_owned().leak();
        let s = Scene {
            name,
            grid: even(n, [head[3], head[4], head[5]]),
            values: (voxels.as_chunks::<2>().0.iter())
                .map(|b| i16::from_le_bytes(*b))
                .collect(),
            truth: Mask::from_bytes(n, Block::whole(n), label),
            ct: true,
            tuning: false,
        };
        let stored = s.stored();
        let g = &s.grid;
        let (seed, deep) = deepest(&s.truth, g).unwrap();
        let began = Instant::now();
        let limits = Limits {
            reach_mm: 120.0,
            ..Limits::default()
        };
        let grown = grow::grow(s.image(&stored), g, &[seed], limits, None, &go).unwrap();
        let ms = began.elapsed().as_secs_f64() * 1000.0;
        let r = grown.and_then(|x| score(&x.mask, &s.truth, g, &go).unwrap());
        row("Region growing", &s, r, 1, ms);

        // The middle of the structure and a ring around it, in every eighth of its slices.
        let b = s.truth.bounds().grown(g.reach(20.0), n);
        let inner = edit::shrink(&s.truth, g, (deep * 0.4).min(6.0), None, &go).unwrap();
        let outer = edit::expand(&s.truth, g, 6.0, None, &go).unwrap();
        let far = edit::expand(&s.truth, g, 10.0, None, &go).unwrap();
        let every = (s.truth.bounds().n[2] / 8).max(1);
        let mut marks = Vec::new();
        for k in 0..b.len() {
            let p = b.place(k);
            if !(p[2] - b.lo[2]).is_multiple_of(every) {
                continue;
            }
            if inner.get(p) && p[1].is_multiple_of(4) {
                marks.push((1, k));
            } else if far.get(p) && !outer.get(p) && p[1].is_multiple_of(4) {
                marks.push((2, k));
            }
        }
        let began = Instant::now();
        let mut growth = Growth::new(s.image(&stored), g, b, 0.5, None);
        growth.add(&marks, None, &go).unwrap();
        let ms = began.elapsed().as_secs_f64() * 1000.0;
        let set: Vec<u8> = growth.label.iter().map(|l| u8::from(*l == 1)).collect();
        let r = score(&Mask::from_bytes(n, b, &set), &s.truth, g, &go).unwrap();
        row("Grow from seeds", &s, r, b.n[2].div_ceil(every) * 2, ms);
        for (solver, name) in [
            (Solver::Plain, "Plain brush"),
            (Solver::Hybrid, "Smart Brush"),
        ] {
            let (touches, best) = effort(&s, solver, (deep * 0.8).clamp(4.0, 20.0), 0.9);
            println!(
                "| {name} | {} | touches to 0.90: {touches:?} | best {best:.3} |",
                s.name
            );
        }
    }
}
