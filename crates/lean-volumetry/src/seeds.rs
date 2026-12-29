//! Growing several marked structures against each other.
//!
//! Every voxel goes to the mark from which it is reached most cheaply, where a step costs its
//! length and the jump of the value (a shortest-path form of GrowCut, after Zhu et al.). More
//! marks only change what they reach, so adding one is quick.

use crate::grid::{Block, Grid};
use crate::image::Image;
use crate::{Cancel, Cancelled, grow};

/// Dearest step; a jump of the value beyond it counts no more.
const MOST: usize = 1023;

pub struct Growth {
    pub block: Block,
    /// The label that owns each voxel, 0 where nothing was reached.
    pub label: Vec<u8>,
    cost: Vec<u32>,
    values: Vec<f32>,
    /// Cost of one unit of the value, and of the length of the three steps.
    jump: f32,
    length: [u32; 3],
}

impl Growth {
    /// Prepares a region. `edge` 0..1: how much a jump of the value weighs against distance.
    pub fn new(i: Image<'_>, g: &Grid, block: Block, edge: f64, flat: Option<usize>) -> Self {
        let mut values = i.read(block);
        let sigma = grow::noise(&values, block);
        grow::soften(&mut values, block, flat);
        // What is left of the noise after softening costs about as much as a step.
        let spread = {
            let mut some: Vec<f32> = values.iter().step_by(7).copied().collect();
            grow::robust(&mut some).map_or(1.0, |r| r.1)
        };
        let unit = (sigma * 0.5).max(spread * 0.02).max(1e-6);
        let small = g.spacing().iter().copied().fold(f64::INFINITY, f64::min);
        Self {
            block,
            label: vec![0; block.len()],
            cost: vec![u32::MAX; block.len()],
            jump: (16.0 * 2f64.powf(edge * 6.0 - 3.0) / unit) as f32,
            length: std::array::from_fn(|a| {
                if flat == Some(a) {
                    0
                } else {
                    ((g.step(a).length() / small * 4.0) as u32).clamp(1, 64)
                }
            }),
            values,
        }
    }

    /// Adds marks (`label`, index in the block) and lets them grow. `wall` voxels are not entered.
    pub fn add(
        &mut self,
        marks: &[(u8, usize)],
        wall: Option<&[u8]>,
        cancel: Cancel<'_>,
    ) -> Result<(), Cancelled> {
        // Costs are whole and bounded: a ring of buckets is an exact queue.
        let mut ring: Vec<Vec<u32>> = vec![Vec::new(); MOST + 65];
        let size = ring.len();
        for &(l, i) in marks {
            self.label[i] = l;
            self.cost[i] = 0;
            ring[0].push(i as u32);
        }
        let mut open = marks.len();
        let mut now = 0u32;
        let b = self.block;
        let step = [1usize, b.n[0], b.n[0] * b.n[1]];
        let mut done = 0usize;
        while open > 0 {
            let mut here = std::mem::take(&mut ring[now as usize % size]);
            open -= here.len();
            for &i in &here {
                let i = i as usize;
                if self.cost[i] != now {
                    continue;
                }
                done += 1;
                if done.is_multiple_of(1 << 18) && cancel() {
                    return Err(Cancelled);
                }
                let (l, v) = (self.label[i], self.values[i]);
                let p = [i % b.n[0], i / b.n[0] % b.n[1], i / step[2]];
                for a in 0..3 {
                    if self.length[a] == 0 {
                        continue;
                    }
                    let mut to = |j: usize| {
                        let d = (self.values[j] - v).abs() * self.jump;
                        // Padding is entered only at the highest cost.
                        let d = if d.is_finite() { d as usize } else { MOST };
                        let new = now + d.min(MOST) as u32 + self.length[a];
                        if new < self.cost[j] && wall.is_none_or(|w| w[j] == 0) {
                            self.cost[j] = new;
                            self.label[j] = l;
                            ring[new as usize % size].push(j as u32);
                            open += 1;
                        }
                    };
                    if p[a] > 0 {
                        to(i - step[a]);
                    }
                    if p[a] + 1 < b.n[a] {
                        to(i + step[a]);
                    }
                }
            }
            here.clear();
            // The emptied bucket keeps its memory.
            ring[now as usize % size] = here;
            now += 1;
        }
        Ok(())
    }

    pub fn cost(&self) -> &[u32] {
        &self.cost
    }
}
