//! The best border between marked object and marked background: a minimum cut (Boykov and Jolly)
//! over the voxels of a block, found with the two growing trees of Boykov and Kolmogorov.

use std::collections::VecDeque;

use crate::grid::Block;
use crate::{Cancel, Cancelled};

/// Capacities are whole numbers; this one cannot be cut.
pub const HARD: i32 = 1 << 24;
const NONE: u8 = 7;
const ROOT: u8 = 6;

/// Costs of a cut. `terminal[i] > 0` ties a voxel to the object, `< 0` to the background;
/// `link[i][a]` is what separating voxel `i` from the next one along axis `a` costs.
pub struct Graph {
    pub terminal: Vec<i32>,
    pub link: Vec<[i32; 3]>,
}

/// 1 for voxels on the object side.
pub fn solve(g: Graph, b: Block, cancel: Cancel<'_>) -> Result<Vec<u8>, Cancelled> {
    let n = b.len();
    let step = [1usize, b.n[0], b.n[0] * b.n[1]];
    // Directions 0..3 up along the axes, 3..6 down.
    let mut cap: Vec<[i32; 6]> = vec![[0; 6]; n];
    for i in 0..n {
        let p = [i % b.n[0], i / b.n[0] % b.n[1], i / step[2]];
        for a in 0..3 {
            if p[a] + 1 < b.n[a] {
                cap[i][a] = g.link[i][a];
                cap[i + step[a]][a + 3] = g.link[i][a];
            }
        }
    }
    let to = |i: usize, d: usize| if d < 3 { i + step[d] } else { i - step[d - 3] };
    let back = |d: usize| (d + 3) % 6;
    let mut rest = g.terminal;
    // 0 free, 1 object tree, 2 background tree. A link of capacity 0 also stands for the border of
    // the block, so it is never followed.
    let mut tree: Vec<u8> = rest
        .iter()
        .map(|t| match t.signum() {
            1 => 1,
            -1 => 2,
            _ => 0,
        })
        .collect();
    let mut parent: Vec<u8> = tree
        .iter()
        .map(|t| if *t == 0 { NONE } else { ROOT })
        .collect();
    let mut stamp = vec![0u32; n];
    let mut depth: Vec<u32> = tree.iter().map(|t| u32::from(*t != 0)).collect();
    let mut active: VecDeque<usize> = (0..n).filter(|&i| tree[i] != 0).collect();
    let mut queued: Vec<bool> = tree.iter().map(|t| *t != 0).collect();
    let mut time = 0u32;
    let mut orphans: Vec<usize> = Vec::new();
    let mut rounds = 0usize;
    'grow: while let Some(&p) = active.front() {
        rounds += 1;
        if rounds.is_multiple_of(1 << 14) && cancel() {
            return Err(Cancelled);
        }
        if tree[p] == 0 {
            active.pop_front();
            queued[p] = false;
            continue;
        }
        // Along which link the two trees meet.
        let mut meet = None;
        for d in 0..6 {
            let from_object = tree[p] == 1;
            // What can still flow towards the background along this link.
            let room = if from_object {
                cap[p][d]
            } else if inside(p, d, &b, &step) {
                cap[to(p, d)][back(d)]
            } else {
                0
            };
            if room <= 0 {
                continue;
            }
            let q = to(p, d);
            if tree[q] == 0 {
                tree[q] = tree[p];
                parent[q] = back(d) as u8;
                stamp[q] = stamp[p];
                depth[q] = depth[p] + 1;
                if !queued[q] {
                    queued[q] = true;
                    active.push_back(q);
                }
            } else if tree[q] != tree[p] {
                meet = Some(if from_object { (p, d) } else { (q, back(d)) });
                break;
            } else if stamp[q] <= stamp[p] && depth[q] > depth[p] {
                parent[q] = back(d) as u8;
                stamp[q] = stamp[p];
                depth[q] = depth[p] + 1;
            }
        }
        let Some((s, d)) = meet else {
            active.pop_front();
            queued[p] = false;
            continue 'grow;
        };
        time += 1;
        // The narrowest place of the way object … s → t … background.
        let t = to(s, d);
        let mut flow = cap[s][d];
        let mut i = s;
        while parent[i] != ROOT {
            let up = usize::from(parent[i]);
            let q = to(i, up);
            flow = flow.min(cap[q][back(up)]);
            i = q;
        }
        flow = flow.min(rest[i]);
        let mut i = t;
        while parent[i] != ROOT {
            let up = usize::from(parent[i]);
            flow = flow.min(cap[i][up]);
            i = to(i, up);
        }
        flow = flow.min(-rest[i]);
        cap[s][d] -= flow;
        cap[t][back(d)] += flow;
        let mut i = s;
        while parent[i] != ROOT {
            let up = usize::from(parent[i]);
            let q = to(i, up);
            cap[q][back(up)] -= flow;
            cap[i][up] += flow;
            if cap[q][back(up)] == 0 {
                parent[i] = NONE;
                orphans.push(i);
            }
            i = q;
        }
        rest[i] -= flow;
        if rest[i] == 0 {
            parent[i] = NONE;
            orphans.push(i);
        }
        let mut i = t;
        while parent[i] != ROOT {
            let up = usize::from(parent[i]);
            let q = to(i, up);
            cap[i][up] -= flow;
            cap[q][back(up)] += flow;
            if cap[i][up] == 0 {
                parent[i] = NONE;
                orphans.push(i);
            }
            i = q;
        }
        rest[i] += flow;
        if rest[i] == 0 {
            parent[i] = NONE;
            orphans.push(i);
        }
        // Voxels that lost their way to a terminal look for another one.
        while let Some(o) = orphans.pop() {
            let side = tree[o];
            let mut best: Option<(u32, usize)> = None;
            for d in 0..6 {
                if !inside(o, d, &b, &step) {
                    continue;
                }
                let q = to(o, d);
                let room = if side == 1 {
                    cap[q][back(d)]
                } else {
                    cap[o][d]
                };
                if room <= 0 || tree[q] != side || parent[q] == NONE {
                    continue;
                }
                // Does `q` really lead to a terminal?
                let (mut j, mut far) = (q, 0u32);
                let found = loop {
                    if stamp[j] == time {
                        break Some(far + depth[j]);
                    }
                    match parent[j] {
                        NONE => break None,
                        ROOT => {
                            stamp[j] = time;
                            depth[j] = 1;
                            break Some(far + 1);
                        }
                        up => {
                            far += 1;
                            j = to(j, usize::from(up));
                        }
                    }
                };
                let Some(total) = found else { continue };
                if best.is_none_or(|x| total < x.0) {
                    best = Some((total, d));
                }
                let (mut j, mut left) = (q, total);
                while stamp[j] != time {
                    stamp[j] = time;
                    depth[j] = left;
                    left = left.saturating_sub(1);
                    j = to(j, usize::from(parent[j]));
                }
            }
            if let Some((far, d)) = best {
                parent[o] = d as u8;
                stamp[o] = time;
                depth[o] = far + 1;
                continue;
            }
            stamp[o] = 0;
            depth[o] = 0;
            for d in 0..6 {
                if !inside(o, d, &b, &step) {
                    continue;
                }
                let q = to(o, d);
                if tree[q] != side || parent[q] == NONE {
                    continue;
                }
                let room = if side == 1 {
                    cap[q][back(d)]
                } else {
                    cap[o][d]
                };
                if room > 0 && !queued[q] {
                    queued[q] = true;
                    active.push_back(q);
                }
                if parent[q] != ROOT && to(q, usize::from(parent[q])) == o {
                    parent[q] = NONE;
                    orphans.push(q);
                }
            }
            tree[o] = 0;
        }
    }
    Ok(tree.iter().map(|t| u8::from(*t == 1)).collect())
}

/// The voxel has a neighbour in this direction.
#[inline]
fn inside(i: usize, d: usize, b: &Block, step: &[usize; 3]) -> bool {
    let a = d % 3;
    let p = i / step[a] % b.n[a];
    if d < 3 { p + 1 < b.n[a] } else { p > 0 }
}
