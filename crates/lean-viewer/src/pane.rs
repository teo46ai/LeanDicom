//! Pane state, grid geometry and the pane rules taken from the original LeanDicom (no interface).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::app::Shown;
use crate::input::Wheel;
use crate::job::Request;
use crate::view::{Rect, View};

/// At most 3 rows × 3 columns.
pub const MAX: usize = 3;

/// The time after Area Zoom finishes during which a double-click does not count as maximize
/// (`viewer_canvas.cpp`).
pub const BOX_ZOOM_GUARD: Duration = Duration::from_millis(800);
/// The Windows default double-click time; the user setting is not read.
pub const DOUBLE_CLICK: Duration = Duration::from_millis(500);
const DOUBLE_CLICK_SLOP: f64 = 4.0;

/// Equal logical shares; leftover pixels go one by one to the first panes
/// (`LayoutMath::equalSizes`).
pub fn equal_sizes(extent: i64, count: usize, handle: i64) -> Vec<i64> {
    if count == 0 {
        return Vec::new();
    }
    let n = count as i64;
    let available = (extent - handle.max(0) * (n - 1)).max(0);
    (0..n)
        .map(|i| available / n + i64::from(i < available % n))
        .collect()
}

/// Equal if `shares` is `None`; otherwise scaled while preserving the shares.
pub fn sizes(extent: i64, count: usize, handle: i64, shares: Option<&[f64]>) -> Vec<i64> {
    let Some(shares) = shares.filter(|s| s.len() == count) else {
        return equal_sizes(extent, count, handle);
    };
    let available = (extent - handle * (count as i64 - 1)).max(0);
    let total: f64 = shares.iter().sum();
    let (mut at, mut sum, mut out) = (0, 0.0, Vec::with_capacity(count));
    for share in shares {
        sum += share;
        let end = (available as f64 * sum / total).round() as i64;
        out.push(end - at);
        at = end;
    }
    out
}

/// New shares of the two neighbors when the splitter is dragged; panes do not shrink below `min`
/// pixels.
pub fn move_divider(current: &[i64], index: usize, delta: i64, min: i64) -> Vec<f64> {
    let mut next = current.to_vec();
    if index + 1 < next.len() {
        let pair = next[index] + next[index + 1];
        let low = min.min(pair / 2);
        next[index] = (next[index] + delta).clamp(low, pair - low);
        next[index + 1] = pair - next[index];
    }
    next.into_iter().map(|v| v as f64).collect()
}

/// Rows share the column boundaries; the result is in row order.
pub fn cells(area: Rect, widths: &[i64], heights: &[i64], handle: i64) -> Vec<Rect> {
    let mut out = Vec::with_capacity(widths.len() * heights.len());
    let mut y = area.y;
    for &h in heights {
        let mut x = area.x;
        for &w in widths {
            out.push(Rect {
                x,
                y,
                w: w as f64,
                h: h as f64,
            });
            x += (w + handle) as f64;
        }
        y += (h + handle) as f64;
    }
    out
}

/// Ctrl+1…9: 1×1, 1×2, 1×3, 2×1, …, 3×3.
pub fn layout_of(digit: u32) -> Option<(usize, usize)> {
    (1..=9).contains(&digit).then(|| {
        let d = digit as usize - 1;
        (d / MAX + 1, d % MAX + 1)
    })
}

/// The smallest grid that takes `n` series (never more rows than columns).
pub fn grid_for(n: usize) -> (usize, usize) {
    (1..=MAX)
        .flat_map(|r| (r..=MAX).map(move |c| (r, c)))
        .filter(|(r, c)| r * c >= n)
        .min_by_key(|(r, c)| (r * c, c - r))
        .unwrap_or((MAX, MAX))
}

/// A single click in the list: the first empty pane, starting from the active pane and wrapping
/// around; the active pane if there is none.
pub fn click_target(active: usize, empty: &[bool]) -> usize {
    (0..empty.len())
        .map(|i| (active + i) % empty.len())
        .find(|&i| empty[i])
        .unwrap_or(active)
}

/// The original double-click rule: only the left button without modifiers, in the same pane.
#[derive(Debug, Default)]
pub struct DoubleClick {
    last: Option<(u64, Instant, (f64, f64))>,
    box_done: Option<Instant>,
    measured: Option<Instant>,
}

impl DoubleClick {
    /// Is this press a double-click with the previous one? Does not change the state.
    pub fn is_double(&self, pane: u64, at: (f64, f64), now: Instant) -> bool {
        self.last.is_some_and(|(p, t, a)| {
            p == pane
                && now.duration_since(t) <= DOUBLE_CLICK
                && (a.0 - at.0).abs() <= DOUBLE_CLICK_SLOP
                && (a.1 - at.1).abs() <= DOUBLE_CLICK_SLOP
        })
    }

    /// A double-click right after a measurement is finished does not maximize (C++
    /// `measurementFinishedClock_`).
    pub fn measurement_done(&mut self, now: Instant) {
        self.measured = Some(now);
    }

    /// `plain`: left button, no Ctrl or Shift, Area Zoom not armed. `true`: maximize / restore.
    pub fn press(&mut self, pane: u64, at: (f64, f64), now: Instant, plain: bool) -> bool {
        let double = self.is_double(pane, at, now);
        self.last = None;
        if !plain {
            return false;
        }
        if !double {
            self.last = Some((pane, now, at));
            return false;
        }
        self.box_done
            .is_none_or(|t| now.duration_since(t) >= BOX_ZOOM_GUARD)
            && self
                .measured
                .is_none_or(|t| now.duration_since(t) >= DOUBLE_CLICK)
    }

    pub fn box_zoom_done(&mut self, now: Instant) {
        self.box_done = Some(now);
    }

    pub fn forget(&mut self) {
        self.last = None;
    }
}

/// Scaling of new views (a preference; pixel scaling if off).
static SMOOTH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// `true` if the value changed.
pub fn smooth() -> bool {
    SMOOTH.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_smooth(on: bool) -> bool {
    SMOOTH.swap(on, std::sync::atomic::Ordering::Relaxed) != on
}

/// The view of a series that is stored when it leaves the pane (`savePaneView`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Look {
    pub view: View,
    /// Rotation / flip (C++ `ViewState.orientation`, `fineRotationDegrees`).
    pub turn: crate::view::Turn,
    /// Pixel scaling (smoothing off); C++ `ViewState.smooth`, which Reset does not touch.
    pub sharp: bool,
    pub window_level: Option<(f64, f64)>,
    pub invert: bool,
    pub preset: crate::presets::PresetRef,
}

impl Look {
    /// The first view of a series: scaling from the preference, the rest default.
    pub fn fresh() -> Self {
        Self {
            sharp: !smooth(),
            ..Self::default()
        }
    }
}

/// The state a grid cell holds for its lifetime.
pub struct Pane {
    /// Lifetime identity: when a cell is removed and set up again, an old result is not accepted.
    pub id: u64,
    pub assigned: bool,
    pub series: usize,
    pub slice: usize,
    /// Navigation scope. `true`: only the plane or clip shown; `false`: the whole card.
    pub single: bool,
    /// Where a change of phase, echo and so on started (`app::groups`).
    pub anchor: Option<crate::app::groups::Anchor>,
    /// In the tiled view the cells change places; the slot in the request queue moves with the
    /// pane.
    pub slot: Option<usize>,
    pub look: Look,
    pub wanted: Option<Request>,
    pub shown: Option<Shown>,
    /// Results with this sequence number or an earlier one are not published (`job::accept`).
    pub floor: u64,
    /// Sequence number of the image whose text was drawn in the last interface pass.
    pub drawn: Option<u64>,
    pub wheel: Wheel,
    /// The whole cell and the image area (physical px), from the last interface pass.
    pub cell: Rect,
    pub viewport: Rect,
    /// The image frame including the corner text (physical px); the PNG export crops to it.
    pub frame: Rect,
    pub error: String,
}

impl Pane {
    pub fn new(id: u64) -> Self {
        let none = Rect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        };
        Self {
            id,
            assigned: false,
            series: 0,
            slice: 0,
            single: false,
            anchor: None,
            slot: None,
            look: Look::default(),
            wanted: None,
            shown: None,
            floor: 0,
            drawn: None,
            wheel: Wheel::default(),
            cell: none,
            viewport: none,
            frame: none,
            error: String::new(),
        }
    }

    /// Assigns a stack to the pane; for the same stack it only returns to the first slice. Returns:
    /// must the image be cleared.
    pub fn assign(&mut self, series: usize, saved: &mut HashMap<usize, Look>) -> bool {
        let changed = !self.assigned || self.series != series;
        if changed {
            if self.assigned {
                saved.insert(self.series, self.look);
            }
            self.look = saved.get(&series).copied().unwrap_or_else(Look::fresh);
            self.series = series;
            self.assigned = true;
            self.error.clear();
        }
        self.slice = 0;
        self.single = false;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_smallest_grid_that_holds_the_series_is_chosen() {
        let got: Vec<_> = (1..=10).map(grid_for).collect();
        let want = [
            (1, 1),
            (1, 2),
            (1, 3),
            (2, 2),
            (2, 3),
            (2, 3),
            (3, 3),
            (3, 3),
            (3, 3),
            (3, 3),
        ];
        assert_eq!(got, want);
    }

    #[test]
    fn equal_panes_differ_by_at_most_one_pixel() {
        for extent in 300..320 {
            for count in 1..=3 {
                let s = equal_sizes(extent, count, 4);
                assert_eq!(s.iter().sum::<i64>(), extent - 4 * (count as i64 - 1));
                assert!(s.iter().max().unwrap() - s.iter().min().unwrap() <= 1);
                assert!(
                    s.windows(2).all(|w| w[0] >= w[1]),
                    "leftover pixels first: {s:?}"
                );
            }
        }
        // 1000 px, 3 columns, 4 px handles: 992 = 331 + 331 + 330.
        assert_eq!(equal_sizes(1000, 3, 4), [331, 331, 330]);
    }

    #[test]
    fn dragged_dividers_keep_the_total_and_the_minimum() {
        let shares = move_divider(&[300, 300, 300], 0, 500, 50);
        assert_eq!(shares, [550.0, 50.0, 300.0]);
        assert_eq!(sizes(908, 3, 4, Some(&shares)), [550, 50, 300]);
        let half = sizes(458, 3, 4, Some(&shares));
        assert_eq!(
            half.iter().sum::<i64>(),
            450,
            "shares are preserved on resize"
        );
    }

    #[test]
    fn rows_share_column_boundaries() {
        let area = Rect {
            x: 10.0,
            y: 20.0,
            w: 204.0,
            h: 104.0,
        };
        let c = cells(area, &[120, 80], &[50, 50], 4);
        assert_eq!((c[0].x, c[1].x, c[2].x, c[3].x), (10.0, 134.0, 10.0, 134.0));
        assert_eq!((c[2].y, c[3].w), (74.0, 80.0));
    }

    #[test]
    fn shortcut_order_and_click_target() {
        let all: Vec<_> = (1..=9).filter_map(layout_of).collect();
        assert_eq!(
            all,
            [
                (1, 1),
                (1, 2),
                (1, 3),
                (2, 1),
                (2, 2),
                (2, 3),
                (3, 1),
                (3, 2),
                (3, 3)
            ]
        );
        assert_eq!(layout_of(0), None);
        assert_eq!(
            click_target(2, &[true, false, false, false]),
            0,
            "wrap-around"
        );
        assert_eq!(click_target(1, &[false, false, true]), 2);
        assert_eq!(click_target(1, &[false, false, false]), 1);
    }

    #[test]
    fn double_click_rules() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut d = DoubleClick::default();
        assert!(!d.press(1, (5.0, 5.0), ms(0), true));
        assert!(d.press(1, (7.0, 6.0), ms(200), true));
        assert!(
            !d.press(1, (7.0, 6.0), ms(300), true),
            "the third click is a new sequence"
        );
        d.forget();
        assert!(!d.press(1, (0.0, 0.0), ms(1000), true));
        assert!(!d.press(2, (0.0, 0.0), ms(1100), true), "another pane");
        assert!(!d.press(2, (0.0, 0.0), ms(1800), true), "timeout");
        assert!(
            !d.press(2, (0.0, 0.0), ms(1900), false),
            "Ctrl/Shift/right/middle"
        );
        assert!(
            !d.press(2, (0.0, 0.0), ms(2000), true),
            "a click with a modifier in between"
        );
        d.box_zoom_done(ms(3000));
        d.press(1, (0.0, 0.0), ms(3500), true);
        assert!(!d.press(1, (0.0, 0.0), ms(3799), true), "within 800 ms");
        d.press(1, (0.0, 0.0), ms(3800), true);
        assert!(
            d.press(1, (0.0, 0.0), ms(3800), true),
            "when 800 ms have passed"
        );
    }

    #[test]
    fn series_keeps_its_own_look_and_opens_at_the_first_slice() {
        let mut saved = HashMap::new();
        let mut p = Pane::new(1);
        assert!(p.assign(0, &mut saved));
        (p.slice, p.look.invert) = (7, true);
        assert!(!p.assign(0, &mut saved), "the same series does not clear");
        assert_eq!((p.slice, p.look.invert), (0, true));
        assert!(p.assign(1, &mut saved));
        assert!(
            !p.look.invert,
            "the setting of another series is not carried over"
        );
        assert!(p.assign(0, &mut saved));
        assert!(p.look.invert && p.slice == 0);
    }

    /// Below / above the threshold and the guard after a measurement is finished, with a fake
    /// clock.
    #[test]
    fn double_click_threshold_and_measurement_guard() {
        let start = Instant::now();
        let at = (10.0, 10.0);
        let ms = Duration::from_millis(1);
        for (gap, double) in [
            (DOUBLE_CLICK - ms, true),
            (DOUBLE_CLICK, true),
            (DOUBLE_CLICK + ms, false),
        ] {
            let mut d = DoubleClick::default();
            assert!(!d.press(1, at, start, true));
            assert_eq!(d.is_double(1, at, start + gap), double);
            assert_eq!(d.press(1, at, start + gap, true), double);
        }
        // A double-click that arrives before the threshold has passed after a measurement is
        // finished does not maximize.
        for (since, maximize) in [
            (DOUBLE_CLICK - ms, false),
            (DOUBLE_CLICK, true),
            (DOUBLE_CLICK + ms, true),
        ] {
            let mut d = DoubleClick::default();
            d.measurement_done(start);
            assert!(!d.press(1, at, start + since - ms, true));
            assert_eq!(d.press(1, at, start + since, true), maximize);
        }
    }
}
