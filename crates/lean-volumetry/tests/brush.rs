//! How well a brush finds a body whose border is known.
//!
//! The hand of the user: strokes that stay inside of the body, half a brush away from its border,
//! so that the brush itself reaches well over the border everywhere. What is judged is only what
//! the brush went over; a plain brush shows what the overshoot alone would cost.

use lean_geometry::Vec3;
use lean_volumetry::brush::{self, Settings, Solver, Tissue};
use lean_volumetry::distance;
use lean_volumetry::grid::Block;
use lean_volumetry::mask::{Edit, Mask};
use lean_volumetry::phantom::{Scene, scenes};
use lean_volumetry::score::{Score, score};
use std::time::Instant;

fn go() -> bool {
    false
}

/// Places inside, about half a radius from the border where the body is wide enough, so far apart
/// that together they go over the whole body.
fn places(s: &Scene, radius: f64) -> Vec<[usize; 3]> {
    let b = s.truth.bounds().grown([1; 3], s.grid.n());
    let not: Vec<u8> = s.truth.read(b).iter().map(|v| 1 - v).collect();
    let deep = distance::squared(&not, b, &s.grid, None, &go).unwrap();
    // Every body voxel is reached from the deepest place near it.
    let mut open = s.truth.read(b);
    let mut order: Vec<usize> = (0..b.len()).filter(|k| open[*k] != 0).collect();
    let want = radius * 0.5;
    order.sort_by_key(|k| {
        let d = f64::from(deep[*k]).sqrt();
        ((d.min(want) - d.max(want) + d.min(want)) * -1000.0) as i64
    });
    let mut out = Vec::new();
    for k in order {
        if open[k] == 0 {
            continue;
        }
        let at = b.place(k);
        out.push(at);
        let here = s.grid.world(at.map(|v| v as f64));
        let near = Block { lo: at, n: [1; 3] }
            .grown(s.grid.reach(radius), s.grid.n())
            .intersection(&b);
        for m in 0..near.len() {
            let p = near.place(m);
            if s.grid.world(p.map(|v| v as f64)).distance(here) <= radius * 0.9 {
                open[b.index(p)] = 0;
            }
        }
    }
    out
}

struct Run {
    score: Score,
    ms: Vec<f64>,
}

/// Paints the whole body. `learn`: every touch is a new press; otherwise all belong to strokes
/// of up to eight touches with the tissue of their start.
fn paint(s: &Scene, set: &Settings, learn: bool) -> Run {
    let stored = s.stored();
    let image = s.image(&stored);
    let mut edit = Edit::new(&Mask::new(s.grid.n()));
    let mut over = Edit::new(&Mask::new(s.grid.n()));
    let mut tissue: Option<Tissue> = None;
    let mut ms = Vec::new();
    for (k, at) in places(s, set.radius_mm).into_iter().enumerate() {
        if learn || k % 8 == 0 {
            tissue = None;
        }
        let place = s.grid.world(at.map(|v| v as f64));
        let began = Instant::now();
        let dab = brush::dab(image, &s.grid, place, set, tissue, |_| None, &go).unwrap();
        ms.push(began.elapsed().as_secs_f64() * 1000.0);
        if let Some(d) = dab {
            tissue = Some(d.tissue);
            edit.write(d.block, &d.set, |old, new| old | new);
        }
        let plain = Settings {
            solver: Solver::Plain,
            ..*set
        };
        let all = brush::dab(image, &s.grid, place, &plain, None, |_| None, &go)
            .unwrap()
            .unwrap();
        over.write(all.block, &all.set, |old, new| old | new);
    }
    let (found, over) = (edit.finish(), over.finish());
    Run {
        score: score(&found, &s.truth.and(&over), &s.grid, &go)
            .unwrap()
            .unwrap_or_default(),
        ms,
    }
}

const ALL: [Solver; 6] = [
    Solver::Plain,
    Solver::Tolerance,
    Solver::Geodesic,
    Solver::Walker,
    Solver::Cut,
    Solver::Hybrid,
];

/// Mean Dice of each solver. Presses (P) learn the tissue at every touch, strokes (S) keep it.
fn table(tuning: bool, solvers: &[Solver]) -> Vec<f64> {
    let all = scenes(|_, t| t == tuning);
    let names: Vec<String> = solvers.iter().map(|s| format!("{s:?}")).collect();
    println!("| Scene | {} |", names.join(" | "));
    let jobs: Vec<(usize, bool, usize)> = (0..all.len())
        .flat_map(|s| [true, false].map(|l| (s, l)))
        .flat_map(|(s, l)| (0..solvers.len()).map(move |k| (s, l, k)))
        .collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done = std::sync::Mutex::new(std::collections::BTreeMap::new());
    std::thread::scope(|t| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get() / 2) {
            t.spawn(|| {
                while let Some(&(s, l, k)) =
                    jobs.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    let set = Settings {
                        radius_mm: 8.0,
                        solver: solvers[k],
                        ..Settings::default()
                    };
                    let r = paint(&all[s], &set, l);
                    done.lock().unwrap().insert((s, !l, k), r);
                }
            });
        }
    });
    let done = done.into_inner().unwrap();
    let mut sums = vec![0.0; solvers.len()];
    let mut slow = vec![Vec::new(); solvers.len()];
    for (s, scene) in all.iter().enumerate() {
        for l in [false, true] {
            let cells: Vec<String> = (0..solvers.len())
                .map(|k| {
                    let r = &done[&(s, l, k)];
                    sums[k] += r.score.dice / all.len() as f64 / 2.0;
                    slow[k].extend(&r.ms);
                    format!("{:.3} {:.1}", r.score.dice, r.score.hd95)
                })
                .collect();
            let how = if l { "S" } else { "P" };
            println!("| {:.34} {how} | {} |", scene.name, cells.join(" | "));
        }
    }
    let line: Vec<String> = sums.iter().map(|s| format!("{s:.3}")).collect();
    println!("| mean | {} |", line.join(" | "));
    let line: Vec<String> = slow
        .iter_mut()
        .map(|v| {
            v.sort_by(f64::total_cmp);
            format!("{:.0}", v[v.len() * 95 / 100])
        })
        .collect();
    println!("| p95 ms | {} |", line.join(" | "));
    sums
}

#[test]
fn compare_on_tuning_scenes() {
    table(true, &ALL);
}

#[test]
#[ignore = "judges the finished parameters"]
fn compare_on_scenes_never_tuned_on() {
    table(false, &ALL);
}

#[test]
fn walls_are_never_crossed() {
    let s = &scenes(|n, _| n.starts_with("cyst"))[0];
    let stored = s.stored();
    let at = s.grid.world([45.0, 45.0, 25.0]);
    let wall = |b: Block| {
        Some(
            (0..b.len())
                .map(|i| u8::from(b.place(i)[0] == 48))
                .collect(),
        )
    };
    let set = Settings {
        radius_mm: 14.0,
        ..Settings::default()
    };
    let d = brush::dab(s.image(&stored), &s.grid, at, &set, None, wall, &go)
        .unwrap()
        .unwrap();
    let m = Mask::from_bytes(s.grid.n(), d.block, &d.set);
    assert!(
        m.count() > 500 && m.bounds().end()[0] == 48,
        "{} {:?}",
        m.count(),
        m.bounds()
    );
}

#[test]
#[ignore = "for looking at single scenes"]
fn details() {
    for s in &scenes(|_, t| t) {
        let stored = s.stored();
        for at in places(s, 8.0).into_iter().step_by(4).take(6) {
            let place = s.grid.world(at.map(|v| v as f64));
            let one = |solver| {
                let set = Settings {
                    radius_mm: 8.0,
                    solver,
                    ..Settings::default()
                };
                let d = brush::dab(s.image(&stored), &s.grid, place, &set, None, |_| None, &go)
                    .unwrap()?;
                Some((d.tissue, Mask::from_bytes(s.grid.n(), d.block, &d.set)))
            };
            let all = one(Solver::Plain).unwrap().1;
            let Some((t, m)) = one(Solver::Hybrid) else {
                println!("| {:.20} {at:?} nothing |", s.name);
                continue;
            };
            let r = score(&m, &s.truth.and(&all), &s.grid, &go)
                .unwrap()
                .unwrap_or_default();
            println!(
                "| {:.20} {at:?} {:.0}±{:.1} noise {:.1} | dice {:.3} fp {:.2} fn {:.2} of {:.2} ml |",
                s.name,
                t.middle,
                t.spread,
                t.noise,
                r.dice,
                r.false_positive_ml,
                r.false_negative_ml,
                all.count() as f64 * s.grid.voxel_mm3(0) / 1000.0
            );
        }
    }
}

/// Large brushes on fine voxels are solved between merged voxels. On the usual scenes, where that
/// would never be needed, it may cost only a little; on fine voxels it has to keep up with the hand.
#[test]
fn merged_voxels_find_the_same_body() {
    let mean = |voxels: usize| {
        let all = scenes(|_, tuning| tuning);
        let dice: Vec<f64> = std::thread::scope(|t| {
            let runs: Vec<_> = (all.iter())
                .map(|s| {
                    t.spawn(move || {
                        let set = Settings {
                            radius_mm: 8.0,
                            voxels,
                            ..Settings::default()
                        };
                        let d = paint(s, &set, false).score.dice;
                        println!("{voxels} {}: {d:.3}", s.name);
                        d
                    })
                })
                .collect();
            runs.into_iter().map(|r| r.join().unwrap()).collect()
        });
        dice.iter().sum::<f64>() / dice.len() as f64
    };
    let (full, eighth) = (mean(usize::MAX), mean(2000));
    println!("mean Dice: every voxel {full:.3}, merged {eighth:.3}");
    assert!(eighth > full - 0.03, "{eighth} for {full}");
}

/// A ball with a soft border and noise in voxels of a third of a millimeter.
#[test]
fn a_large_brush_on_fine_voxels() {
    use lean_volumetry::grid::Grid;
    use lean_volumetry::phantom::Dice;
    let n = [150, 150, 150];
    let mm = 0.35;
    let g = Grid::even(
        n,
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(mm, 0.0, 0.0),
        Vec3::new(0.0, mm, 0.0),
        Vec3::new(0.0, 0.0, mm),
    );
    let b = Block::whole(n);
    let mid = Vec3::new(26.0, 26.0, 26.0);
    let far = |k: usize| g.world(b.place(k).map(|v| v as f64)).distance(mid);
    let mut dice = Dice::new(5);
    let values: Vec<i16> = (0..b.len())
        .map(|k| {
            let inside = ((14.0 - far(k)) / 0.7 + 0.5).clamp(0.0, 1.0);
            (inside * 100.0 + dice.normal() * 15.0) as i16
        })
        .collect();
    let truth: Vec<u8> = (0..b.len()).map(|k| u8::from(far(k) <= 14.0)).collect();
    let s = Scene {
        name: "ball in fine voxels",
        grid: g,
        values,
        truth: Mask::from_bytes(n, b, &truth),
        ct: true,
        tuning: false,
    };
    let stored = s.stored();
    // The pointer is off the middle; the brush reaches over the border on one side.
    let at = mid + Vec3::new(6.0, 3.0, 0.0);
    let mut found = Vec::new();
    for voxels in [usize::MAX, Settings::default().voxels] {
        let set = Settings {
            radius_mm: 12.0,
            voxels,
            ..Settings::default()
        };
        let began = Instant::now();
        let d = brush::dab(s.image(&stored), &s.grid, at, &set, None, |_| None, &go)
            .unwrap()
            .unwrap();
        let ms = began.elapsed().as_secs_f64() * 1000.0;
        let (mut both, mut sum) = (0, 0);
        for (k, set) in d.set.iter().enumerate() {
            let p = d.block.place(k);
            let under = s.grid.world(p.map(|v| v as f64)).distance(at) <= 12.0;
            let want = under && s.truth.get(p);
            both += usize::from(want && *set != 0);
            sum += usize::from(want) + usize::from(*set != 0);
        }
        let dice = 2.0 * both as f64 / sum as f64;
        println!(
            "{} voxels, merged above {voxels}: Dice {dice:.4}, {ms:.1} ms",
            d.set.len()
        );
        found.push(dice);
    }
    assert!(found[0] > 0.97 && found[1] > 0.97, "{found:?}");
}
