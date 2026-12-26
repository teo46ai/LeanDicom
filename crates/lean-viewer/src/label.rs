//! Measurement label placement. A pure calculation: logical screen units; neither pixels nor
//! measurements change.
//!
//! The natural position is the same as C++ `measurementLabelRect` (last point + 8,8; clamped to the
//! pane with a margin of 2 units) and is kept if it is free. If it is taken, nearby places are
//! tried in a fixed order. A label the user has moved is never displaced. If no room is left, the
//! box shrinks to a small chip (`CHIP`); the value does not count as hidden: the full box is shown
//! when the chip is hovered or selected.

use egui::{Pos2, Rect, Vec2};

/// The chip of a label for which no place was found.
pub const CHIP: Vec2 = Vec2::new(20.0, 16.0);
const OFFSET: f32 = 8.0;
const MARGIN: f32 = 2.0;
/// The farthest ring of the nearby search, as a multiple of the label height.
const RINGS: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ask {
    /// The last point of the measurement plus the label offset, on screen.
    pub anchor: Pos2,
    pub size: Vec2,
    /// Moved by the user: only the visibility clamp is applied.
    pub manual: bool,
    /// Being dragged or selected: it is placed first.
    pub first: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub rect: Rect,
    /// `false`: there was no room; `rect` is only the chip.
    pub full: bool,
}

/// Keeps the top-left corner inside the pane (C++ `std::clamp` order: a large box is aligned to the
/// left / top).
fn clamp(at: Pos2, size: Vec2, area: Rect) -> Rect {
    let x =
        at.x.min(area.right() - size.x - MARGIN)
            .max(area.left() + MARGIN);
    let y =
        at.y.min(area.bottom() - size.y - MARGIN)
            .max(area.top() + MARGIN);
    Rect::from_min_size(Pos2::new(x, y), size)
}

/// Touching edges are not an overlap.
pub fn overlaps(a: Rect, b: Rect) -> bool {
    a.left() < b.right() && b.left() < a.right() && a.top() < b.bottom() && b.top() < a.bottom()
}

fn free(r: Rect, taken: &[Rect]) -> bool {
    !taken.iter().any(|t| overlaps(r, *t))
}

fn find(anchor: Pos2, size: Vec2, area: Rect, taken: &[Rect]) -> Option<Rect> {
    let natural = clamp(anchor + Vec2::splat(OFFSET), size, area);
    if free(natural, taken) {
        return Some(natural);
    }
    let (w, h) = (size.x, size.y);
    let (right, left, mid) = (OFFSET, -w - OFFSET, -w / 2.0);
    let (below, above, level) = (OFFSET, -h - OFFSET, -h / 2.0);
    let near = [
        (right, above),
        (left, below),
        (left, above),
        (mid, below),
        (mid, above),
        (right, level),
        (left, level),
    ];
    for ring in 0..=RINGS {
        let r = ring as f32;
        for (dx, dy) in [(right, below)].into_iter().chain(near) {
            // The ring opens outward by the size of the box.
            let push = |d: f32, step: f32| {
                if d >= OFFSET {
                    d + r * step
                } else if d <= -step {
                    d - r * step
                } else {
                    d
                }
            };
            let c = clamp(
                anchor + Vec2::new(push(dx, w / 2.0), push(dy, h + 2.0)),
                size,
                area,
            );
            if free(c, taken) {
                return Some(c);
            }
        }
    }
    nearest(anchor, size, area, taken)
}

/// Last resort: the free place nearest to the anchor anywhere in the pane. Rows are scanned outward
/// from the anchor; in each row the occupied horizontal intervals are removed, so there is no need
/// to try cell by cell.
fn nearest(anchor: Pos2, size: Vec2, area: Rect, taken: &[Rect]) -> Option<Rect> {
    const GAP: f32 = 0.01;
    let (w, h) = (size.x, size.y);
    let (left, right) = (area.left() + MARGIN, area.right() - MARGIN - w);
    let (top, bottom) = (area.top() + MARGIN, area.bottom() - MARGIN - h);
    if right < left || bottom < top {
        return None;
    }
    let step = (h / 3.0).max(8.0);
    let wanted = ((anchor.x - w / 2.0).clamp(left, right) * 4.0).floor() / 4.0;
    let start = (((anchor.y - h / 2.0).clamp(top, bottom) - top) / step) as i32;
    let last = ((bottom - top) / step) as i32;
    let mut best: Option<(f32, Rect)> = None;
    let mut blocked: Vec<(f32, f32)> = Vec::new();
    for k in 0..=last {
        for row in [start - k, start + k + 1] {
            if row < 0 || row > last {
                continue;
            }
            // Rounding to a quarter unit: the box size must not vary in floating point.
            let y = ((top + row as f32 * step) * 4.0).floor() / 4.0;
            let dy = y + h / 2.0 - anchor.y;
            if best.is_some_and(|b| dy * dy >= b.0) {
                continue;
            }
            blocked.clear();
            blocked.extend(
                taken
                    .iter()
                    .filter(|t| y < t.bottom() && t.top() < y + h)
                    .map(|t| {
                        let from = ((t.left() - w - GAP) * 4.0).floor() / 4.0;
                        (from, ((t.right() + GAP) * 4.0).ceil() / 4.0)
                    }),
            );
            blocked.sort_by(|a, b| a.0.total_cmp(&b.0));
            // If the requested x is inside an occupied interval, both ends of the interval are
            // candidates.
            let mut run: Option<(f32, f32)> = None;
            let mut around = None;
            for &(from, to) in &blocked {
                match &mut run {
                    Some(r) if from < r.1 => r.1 = r.1.max(to),
                    _ => {
                        if let Some(r) = run.filter(|r| r.0 < wanted && wanted < r.1) {
                            around = Some(r);
                        }
                        run = Some((from, to));
                    }
                }
            }
            if let Some(r) = run.filter(|r| r.0 < wanted && wanted < r.1) {
                around = Some(r);
            }
            let candidates = match around {
                Some((from, to)) => [from, to],
                None => [wanted, wanted],
            };
            for x in candidates {
                if x < left || x > right {
                    continue;
                }
                let c = Rect::from_min_size(Pos2::new(x, y), size);
                let d = c.center().distance_sq(anchor);
                if best.is_none_or(|b| d < b.0) {
                    best = Some((d, c));
                }
            }
        }
        if best.is_some_and(|b| {
            let reach = k as f32 * step - h;
            reach > 0.0 && reach * reach >= b.0
        }) {
            break;
        }
    }
    best.map(|b| b.1)
}

/// The result is in the order of `asks`. Priority: `first`, then the manually placed ones, then
/// list order.
pub fn place(asks: &[Ask], area: Rect, obstacles: &[Rect]) -> Vec<Placed> {
    let mut order: Vec<usize> = (0..asks.len()).collect();
    order.sort_by_key(|&i| (!asks[i].first, !asks[i].manual));
    let mut taken = obstacles.to_vec();
    let mut out = vec![
        Placed {
            rect: Rect::NOTHING,
            full: false
        };
        asks.len()
    ];
    let mut crowded = Vec::new();
    // If there is no room left for this size, a larger one does not fit either: the boxes only
    // grow.
    let mut full_up: Option<Vec2> = None;
    for i in order {
        let a = asks[i];
        let rect = if a.manual {
            Some(clamp(a.anchor + Vec2::splat(OFFSET), a.size, area))
        } else if full_up.is_some_and(|s| a.size.x >= s.x && a.size.y >= s.y) {
            None
        } else {
            let found = find(a.anchor, a.size, area, &taken);
            if found.is_none() {
                full_up = Some(a.size);
            }
            found
        };
        match rect {
            Some(rect) => {
                taken.push(rect);
                out[i] = Placed { rect, full: true };
            }
            None => crowded.push(i),
        }
    }
    // Chips after the full boxes: a free place if there is one, otherwise the natural point.
    for i in crowded {
        let a = asks[i];
        let rect = find(a.anchor, CHIP, area, &taken)
            .unwrap_or_else(|| clamp(a.anchor + Vec2::splat(OFFSET), CHIP, area));
        taken.push(rect);
        out[i] = Placed { rect, full: false };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(w: f32, h: f32) -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h))
    }

    fn ask(x: f32, y: f32) -> Ask {
        Ask {
            anchor: Pos2::new(x, y),
            size: Vec2::new(90.0, 22.0),
            manual: false,
            first: false,
        }
    }

    fn collisions(out: &[Placed], obstacles: &[Rect]) -> usize {
        let mut n = 0;
        for (i, a) in out.iter().enumerate() {
            n += obstacles.iter().filter(|o| overlaps(a.rect, **o)).count();
            n += out[i + 1..]
                .iter()
                .filter(|b| overlaps(a.rect, b.rect))
                .count();
        }
        n
    }

    #[test]
    fn natural_position_is_kept_when_free_and_is_the_cpp_rect() {
        let out = place(&[ask(100.0, 100.0)], area(600.0, 400.0), &[]);
        assert_eq!(out[0].rect.min, Pos2::new(108.0, 108.0));
        let edge = place(&[ask(590.0, 395.0)], area(600.0, 400.0), &[]);
        assert_eq!(edge[0].rect.min, Pos2::new(508.0, 376.0));
    }

    #[test]
    fn crowded_anchors_do_not_overlap_each_other_or_obstacles() {
        let bounds = area(600.0, 400.0);
        let corner = Rect::from_min_size(Pos2::new(108.0, 108.0), Vec2::new(80.0, 30.0));
        for n in [1, 4, 12] {
            let asks: Vec<Ask> = (0..n).map(|i| ask(100.0 + i as f32, 100.0)).collect();
            let out = place(&asks, bounds, &[corner]);
            assert!(out.iter().all(|p| p.full && bounds.contains_rect(p.rect)));
            assert_eq!(collisions(&out, &[corner]), 0, "{n}");
            assert_eq!(
                out,
                place(&asks, bounds, &[corner]),
                "same input, same place"
            );
        }
    }

    #[test]
    fn manual_and_selected_labels_have_priority() {
        let mut asks = [ask(100.0, 100.0), ask(100.0, 100.0), ask(100.0, 100.0)];
        asks[2].manual = true;
        let out = place(&asks, area(600.0, 400.0), &[]);
        assert_eq!(
            out[2].rect.min,
            Pos2::new(108.0, 108.0),
            "a manually placed label does not move"
        );
        assert_ne!(out[0].rect.min, out[2].rect.min);
        asks[2].manual = false;
        asks[1].first = true;
        let out = place(&asks, area(600.0, 400.0), &[]);
        assert_eq!(out[1].rect.min, Pos2::new(108.0, 108.0));
    }

    #[test]
    fn no_room_leaves_a_visible_marker_not_a_shrunken_label() {
        let asks: Vec<Ask> = (0..256).map(|_| ask(100.0, 60.0)).collect();
        let out = place(&asks, area(320.0, 200.0), &[]);
        let full: Vec<_> = out.iter().filter(|p| p.full).copied().collect();
        assert!(full.len() > 4 && full.len() < 256);
        assert_eq!(collisions(&full, &[]), 0);
        assert!(full.iter().all(|p| p.rect.size() == asks[0].size));
        assert!(
            out.iter()
                .filter(|p| !p.full)
                .all(|p| p.rect.size() == CHIP)
        );
    }

    /// `--ignored --nocapture`: placement time in a crowd.
    #[test]
    #[ignore = "measurement output"]
    fn crowded_layout_cost() {
        for (w, h) in [(640.0, 420.0), (1180.0, 800.0), (2400.0, 1300.0)] {
            for n in [1usize, 4, 12, 64, 256] {
                let asks: Vec<Ask> = (0..n)
                    .map(|i| {
                        ask(
                            w / 2.0 + (i % 16) as f32 * 3.0,
                            h / 2.0 + (i / 16) as f32 * 3.0,
                        )
                    })
                    .collect();
                let start = std::time::Instant::now();
                let out = place(&asks, area(w, h), &[]);
                let ms = start.elapsed().as_secs_f64() * 1000.0;
                let full: Vec<Rect> = out.iter().filter(|p| p.full).map(|p| p.rect).collect();
                let bad = full
                    .iter()
                    .enumerate()
                    .map(|(i, a)| full[i + 1..].iter().filter(|b| overlaps(*a, **b)).count())
                    .sum::<usize>();
                println!(
                    "{w}x{h} n={n} tam={} isaret={} cakisma={bad} ms={ms:.2}",
                    full.len(),
                    n - full.len()
                );
            }
        }
    }
}
