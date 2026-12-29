//! Random walker (Grady): the chance that a walk from a voxel meets an object mark before a
//! background mark, when steps across borders are unlikely. Solved with conjugate gradients.

use crate::grid::Block;
use crate::{Cancel, Cancelled};

/// `link[i][a]`: how easily a walk goes from voxel `i` to the next along axis `a`.
/// `mark`: 1 object, 2 background, 0 open. Gives the chance of every voxel.
pub fn solve(
    link: &[[f32; 3]],
    mark: &[u8],
    b: Block,
    rounds: usize,
    cancel: Cancel<'_>,
) -> Result<Vec<f32>, Cancelled> {
    let n = b.len();
    let step = [1usize, b.n[0], b.n[0] * b.n[1]];
    let mut x: Vec<f32> = mark
        .iter()
        .map(|m| match m {
            1 => 1.0,
            2 => 0.0,
            _ => 0.5,
        })
        .collect();
    let inner = |a: usize, i: usize| i / step[a] % b.n[a] + 1 < b.n[a];
    let mut diag = vec![1e-6f32; n];
    for i in 0..n {
        for a in 0..3 {
            if inner(a, i) {
                diag[i] += link[i][a];
                diag[i + step[a]] += link[i][a];
            }
        }
    }
    // y = L x over the open voxels.
    let times = |x: &[f32], y: &mut [f32]| {
        for i in 0..n {
            y[i] = diag[i] * x[i];
        }
        for a in 0..3 {
            for i in 0..n - step[a].min(n) {
                if inner(a, i) {
                    let w = link[i][a];
                    let j = i + step[a];
                    y[i] -= w * x[j];
                    y[j] -= w * x[i];
                }
            }
        }
        for i in 0..n {
            if mark[i] != 0 {
                y[i] = 0.0;
            }
        }
    };
    let mut y = vec![0.0; n];
    times(&x, &mut y);
    let mut r: Vec<f32> = y.iter().map(|v| -v).collect();
    let mut z: Vec<f32> = r.iter().zip(&diag).map(|(r, d)| r / d).collect();
    let mut p = z.clone();
    let dot =
        |a: &[f32], b: &[f32]| -> f64 { a.iter().zip(b).map(|(x, y)| f64::from(x * y)).sum() };
    let mut rz = dot(&r, &z);
    let first = rz;
    for _ in 0..rounds {
        if rz <= first * 1e-6 || rz <= 0.0 {
            break;
        }
        if cancel() {
            return Err(Cancelled);
        }
        times(&p, &mut y);
        let py = dot(&p, &y);
        if py <= 0.0 {
            break;
        }
        let alpha = (rz / py) as f32;
        for i in 0..n {
            x[i] += alpha * p[i];
            r[i] -= alpha * y[i];
        }
        for i in 0..n {
            z[i] = r[i] / diag[i];
        }
        let new = dot(&r, &z);
        let beta = (new / rz) as f32;
        rz = new;
        for i in 0..n {
            p[i] = z[i] + beta * p[i];
        }
    }
    Ok(x)
}
