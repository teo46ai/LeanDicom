//! The MPR interaction state machine: independent of the window, egui and the GPU (the event
//! handler test calls it directly).
//!
//! All points are logical pixels (window client coordinates). Transforms are always made from the
//! geometry of the PUBLISHED frame (`Session::frame`), not from a pending request. Rules of C++
//! `MprCanvas`: wheel = slice in the active plane (no Shift multiplier), Ctrl+wheel = zoom under
//! the pointer, middle-drag = pan, right-drag = W/L, left-drag = slice (8 px = 1), Shift+left =
//! pick a point, axis / center = cursor, ring = rotation. Esc only undoes the operation in progress
//! (the "close the window" of C++ does NOT exist).

use std::sync::Arc;
use std::time::{Duration, Instant};

use lean_mpr::Vec3;
use lean_mpr::measure::{Measurement, Tool as Measure};
use lean_mpr::session::{Frame, Session};
use lean_mpr::triad::{Triad, VIEW_COUNT};
use lean_mpr::view::{
    Hit, Map, Rect, ViewState, guides, hit_test, navigation_area, rotation_angle, zoom_at,
};
use lean_mpr::window::Voi;

use crate::input::{Button, DragScroll, Wheel, WindowDrag};

/// Drag threshold (the Windows system drag distance).
pub const DRAG_START: f64 = 4.0;
/// Double-click interval and position tolerance.
pub const DOUBLE_CLICK: Duration = Duration::from_millis(400);
pub const DOUBLE_CLICK_PX: f64 = 6.0;
/// The smallest screen distance between two points on the area line.
pub const MIN_POINT_GAP: f64 = 2.0;
/// Inside of the slice bar (distances from the edge).
pub const RAIL_RIGHT: f64 = 16.0;
pub const RAIL_WIDTH: f64 = 20.0;

#[derive(Debug, Clone, Copy)]
pub struct Layout {
    pub rects: [Rect; VIEW_COUNT],
    pub visible: [bool; VIEW_COUNT],
    pub rail: bool,
}

impl Layout {
    /// Two equal columns; top / bottom equal on the right. `maximized`: only that view fills the
    /// whole area.
    pub fn split(area: Rect, maximized: Option<usize>, rail: bool) -> Self {
        let gap = 2.0;
        let mid = (area.x0 + area.x1) * 0.5;
        let half = (area.y0 + area.y1) * 0.5;
        let mut rects = [
            Rect::new(area.x0, area.y0, mid - gap * 0.5, area.y1),
            Rect::new(mid + gap * 0.5, area.y0, area.x1, half - gap * 0.5),
            Rect::new(mid + gap * 0.5, half + gap * 0.5, area.x1, area.y1),
        ];
        let mut visible = [true; VIEW_COUNT];
        if let Some(m) = maximized.filter(|m| *m < VIEW_COUNT) {
            for v in 0..VIEW_COUNT {
                visible[v] = v == m;
                if v == m {
                    rects[v] = area;
                }
            }
        }
        Self {
            rects,
            visible,
            rail,
        }
    }

    pub fn view_at(&self, p: (f64, f64)) -> Option<usize> {
        (0..VIEW_COUNT).find(|&v| self.visible[v] && self.rects[v].contains(p))
    }

    pub fn area(&self, view: usize) -> Rect {
        navigation_area(self.rects[view], self.rail)
    }

    /// Slice bar (body).
    pub fn rail_rect(&self, view: usize) -> Rect {
        let w = self.rects[view];
        Rect::new(
            w.x1 - RAIL_RIGHT - RAIL_WIDTH,
            w.y0 + 38.0,
            w.x1 - RAIL_RIGHT,
            w.y1 - 34.0,
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct SavedGeometry {
    cursor: Vec3,
    triad: Triad,
}

enum Drag {
    /// Axis / center: moves the cursor once the threshold is exceeded.
    Cursor {
        view: usize,
        start: (f64, f64),
        /// Difference between the cursor and the point under the mouse at the press (a guide can be
        /// grabbed from the side).
        offset: lean_mpr::Vec3,
        moving: bool,
        saved: SavedGeometry,
    },
    Rotate {
        view: usize,
        last: (f64, f64),
        saved: SavedGeometry,
    },
    Slice {
        view: usize,
        scroll: DragScroll,
        last: f64,
        saved: SavedGeometry,
    },
    Window {
        wl: WindowDrag,
        last: (f64, f64),
        saved: Voi,
    },
    Pan {
        view: usize,
        last: (f64, f64),
        saved: ViewState,
    },
    Measure {
        view: usize,
        last_screen: (f64, f64),
        /// Two-click distance: the place of the first press; the second click is awaited even after
        /// the button is released.
        click: Option<(f64, f64)>,
    },
    Rail {
        view: usize,
        saved: SavedGeometry,
    },
}

/// Test and diagnostic counters.
#[derive(Debug, Default, Clone, Copy)]
pub struct Tally {
    pub presses: u64,
    pub cursor_moves: u64,
    pub rotations: u64,
    pub slice_steps: u64,
    pub window_moves: u64,
    pub zooms: u64,
    pub pans: u64,
    pub picks: u64,
    pub measures_done: u64,
    pub cancelled: u64,
}

pub struct Controller {
    pub tool: Measure,
    pub guides: bool,
    pub maximized: Option<usize>,
    drag: Option<Drag>,
    wheel: Wheel,
    pub hover: Option<(usize, Hit)>,
    /// A short message to the user (for example an area rejection) and when it was shown.
    pub message: Option<(String, Instant)>,
    last_click: Option<(usize, Instant, (f64, f64))>,
    pub tally: Tally,
    /// State of the last frame that was presented successfully. Position-dependent interaction
    /// relies on it; if it is `None` (windowless test), on the published frame.
    pub seen: Option<Seen>,
}

/// The image on screen: frame, view transform and layout together (the frame is an `Arc`; no pixel
/// copy).
pub struct Seen {
    pub frames: [Option<Arc<Frame>>; 3],
    pub views: [ViewState; 3],
    pub layout: Layout,
}

impl Default for Controller {
    fn default() -> Self {
        Self {
            tool: Measure::None,
            // The visibility of the guide lines at opening is a preference (on by default).
            guides: super::paint::look().lines,
            maximized: None,
            drag: None,
            wheel: Wheel::default(),
            hover: None,
            message: None,
            last_click: None,
            tally: Tally::default(),
            seen: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
}

impl Controller {
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    fn saved(s: &Session) -> SavedGeometry {
        SavedGeometry {
            cursor: s.requested().cursor,
            triad: s.requested().triad,
        }
    }

    /// No position-dependent operation is done until the first present.
    pub fn presented_only() -> Self {
        Self {
            seen: Some(Seen {
                frames: [None, None, None],
                views: [ViewState::default(); 3],
                layout: Layout::split(Rect::new(0.0, 0.0, 1.0, 1.0), None, true),
            }),
            ..Self::default()
        }
    }

    /// The frame that interaction relies on.
    fn frame(&self, s: &Session, view: usize) -> Option<Arc<Frame>> {
        match &self.seen {
            Some(p) => p.frames.get(view)?.clone(),
            None => s.frame(view).cloned(),
        }
    }

    fn layout_of(&self, current: &Layout) -> Layout {
        match &self.seen {
            Some(p) if p.frames.iter().any(Option::is_some) => p.layout,
            _ => *current,
        }
    }

    fn map_seen(&self, s: &Session, layout: &Layout, view: usize) -> Option<Map> {
        let frame = self.frame(s, view)?;
        let views = self.seen.as_ref().map_or(&s.views, |p| &p.views);
        Map::new(layout.area(view), &frame.meta.plane, &views[view])
    }

    /// Map of the published frame; `None` if there is no frame.
    #[cfg(test)]
    pub fn map(s: &Session, layout: &Layout, view: usize) -> Option<Map> {
        let frame = s.frame(view)?;
        Map::new(layout.area(view), &frame.meta.plane, &s.views[view])
    }

    fn say(&mut self, text: &str) {
        self.message = Some((text.to_string(), Instant::now()));
    }

    /// A draft that is not in the plane on screen is discarded (the map of that plane cannot be
    /// applied to it).
    fn drop_offscreen_draft(&self, s: &mut Session, view: usize) {
        if let Some(frame) = self.frame(s, view) {
            s.measurements.drop_draft_if_hidden(view, &frame.meta.plane);
        }
    }

    pub fn press(
        &mut self,
        s: &mut Session,
        layout: &Layout,
        pos: (f64, f64),
        button: Button,
        mods: Mods,
        now: Instant,
    ) {
        let layout = &self.layout_of(layout);
        if let Some(Drag::Measure {
            view,
            click: Some(first),
            ..
        }) = self.drag
        {
            // The second click finishes the distance; a click on the first point (a double-click)
            // keeps waiting.
            if button == Button::Left
                && layout.view_at(pos) == Some(view)
                && (first.0 - pos.0).hypot(first.1 - pos.1) > DOUBLE_CLICK_PX
            {
                self.tally.presses += 1;
                self.drag = None;
                self.finish_measure(s, layout, view, pos);
            }
            return;
        }
        if self.drag.is_some() {
            return;
        }
        let Some(view) = layout.view_at(pos) else {
            return;
        };
        self.tally.presses += 1;
        s.set_active(view);
        let Some(frame) = self.frame(s, view) else {
            return;
        };
        // Slice bar.
        if button == Button::Left && layout.rail && layout.rail_rect(view).contains(pos) {
            self.drag = Some(Drag::Rail {
                view,
                saved: Self::saved(s),
            });
            self.rail_to(s, layout, view, pos.1);
            return;
        }
        let Some(map) = self.map_seen(s, layout, view) else {
            return;
        };
        match button {
            Button::Middle => {
                self.drag = Some(Drag::Pan {
                    view,
                    last: pos,
                    saved: s.views[view],
                });
            }
            Button::Right => {
                self.drag = Some(Drag::Window {
                    wl: WindowDrag::new(now),
                    last: pos,
                    saved: s.requested().voi,
                });
            }
            Button::Left => {
                // Double-click: maximize / restore (not while a measurement tool is on).
                if self.tool == Measure::None
                    && let Some((v, t, p)) = self.last_click
                    && v == view
                    && now.duration_since(t) <= DOUBLE_CLICK
                    && (p.0 - pos.0).hypot(p.1 - pos.1) <= DOUBLE_CLICK_PX
                {
                    self.maximized = if self.maximized == Some(view) {
                        None
                    } else {
                        Some(view)
                    };
                    self.last_click = None;
                    return;
                }
                self.last_click = Some((view, now, pos));
                // Shift+left always picks a point (even before the measurement tool).
                if mods.shift {
                    // C++: picks once and starts no drag.
                    if map.rect.contains(pos) {
                        self.pick(s, &map, view, pos);
                    }
                    return;
                }
                if self.tool != Measure::None {
                    if map.rect.contains(pos) {
                        let at = map.patient_at(pos);
                        s.measurements.begin(
                            view,
                            Measurement::new(self.tool, frame.meta.plane.basis, at),
                        );
                        let click =
                            self.tool == Measure::Distance && super::paint::hand().click_length;
                        self.drag = Some(Drag::Measure {
                            view,
                            last_screen: pos,
                            click: click.then_some(pos),
                        });
                    }
                    return;
                }
                let widget = layout.rects[view];
                let gs = if self.guides {
                    guides(
                        &map,
                        view,
                        frame.meta.cursor,
                        &frame.meta.triad,
                        widget,
                        layout.rail,
                    )
                } else {
                    Vec::new()
                };
                let pivot = map.screen_of(frame.meta.cursor);
                match hit_test(&gs, pivot, pos, self.guides) {
                    Hit::Rotate => {
                        self.drag = Some(Drag::Rotate {
                            view,
                            last: pos,
                            saved: Self::saved(s),
                        });
                    }
                    Hit::Cursor => {
                        self.drag = Some(Drag::Cursor {
                            view,
                            start: pos,
                            offset: frame.meta.cursor - map.patient_at(pos),
                            moving: false,
                            saved: Self::saved(s),
                        });
                    }
                    Hit::None => {
                        self.drag = Some(Drag::Slice {
                            view,
                            scroll: DragScroll::default(),
                            last: pos.1,
                            saved: Self::saved(s),
                        });
                    }
                }
            }
        }
    }

    fn pick(&mut self, s: &mut Session, map: &Map, view: usize, pos: (f64, f64)) {
        let _ = view;
        if s.pick_point(map.patient_at(pos)) {
            self.tally.picks += 1;
        } else {
            self.say("The point is outside the volume.");
        }
    }

    fn rail_to(&mut self, s: &mut Session, layout: &Layout, view: usize, y: f64) {
        let r = layout.rail_rect(view);
        if r.height() <= 0.0 {
            return;
        }
        let f = ((y - r.y0) / r.height()).clamp(0.0, 1.0);
        match s.rail(view) {
            Some((_, Some(now), Some(n))) if n > 1 => {
                let target = (f * (n as f64 - 1.0)).round() as i64;
                let steps = target - (now as i64 - 1);
                if steps != 0 {
                    self.tally.slice_steps += 1;
                    s.step(view, steps);
                }
            }
            _ => {
                self.tally.slice_steps += 1;
                s.set_slice_fraction(view, f);
            }
        }
    }

    pub fn motion(&mut self, s: &mut Session, layout: &Layout, pos: (f64, f64), now: Instant) {
        let layout = &self.layout_of(layout);
        let Some(drag) = self.drag.take() else {
            self.hover = self.hover_at(s, layout, pos);
            return;
        };
        // A press that was dragged does not count as the first half of a double-click.
        if let Some((_, _, p)) = self.last_click
            && (p.0 - pos.0).hypot(p.1 - pos.1) > DOUBLE_CLICK_PX
        {
            self.last_click = None;
        }
        let keep = match drag {
            Drag::Cursor {
                view,
                start,
                offset,
                mut moving,
                saved,
            } => {
                if !moving && (pos.0 - start.0).hypot(pos.1 - start.1) >= DRAG_START {
                    moving = true;
                }
                if moving && let Some(map) = self.map_seen(s, layout, view) {
                    // When dragged outside the volume the cursor is clamped to the boundary
                    // (Session::set_cursor).
                    s.set_cursor(map.patient_at(pos) + offset);
                    self.tally.cursor_moves += 1;
                }
                Some(Drag::Cursor {
                    view,
                    start,
                    offset,
                    moving,
                    saved,
                })
            }
            Drag::Rotate { view, last, saved } => {
                let mut last = last;
                if let Some(map) = self.map_seen(s, layout, view)
                    && let Some(frame) = self.frame(s, view)
                {
                    let pivot = map.screen_of(frame.meta.cursor);
                    if let Some(angle) = rotation_angle(pivot, last, pos) {
                        s.rotate(view, angle);
                        self.tally.rotations += 1;
                    }
                    // C++: it advances in the dead zone too; otherwise the angle jumps when the
                    // center is crossed.
                    last = pos;
                }
                Some(Drag::Rotate { view, last, saved })
            }
            Drag::Slice {
                view,
                mut scroll,
                last,
                saved,
            } => {
                let steps = scroll.steps(pos.1 - last);
                if steps != 0 {
                    s.step(view, steps);
                    self.tally.slice_steps += 1;
                }
                Some(Drag::Slice {
                    view,
                    scroll,
                    last: pos.1,
                    saved,
                })
            }
            Drag::Window {
                mut wl,
                last,
                saved,
            } => {
                let v = s.requested().voi;
                // Right is W+, up is L+ (`WindowDrag` converts the screen dy itself). The W/L
                // sensitivity scales the drag difference only.
                let gain = crate::input::gains::window();
                let (c, w) = wl.apply(
                    (v.center, v.width),
                    (pos.0 - last.0) * gain,
                    (pos.1 - last.1) * gain,
                    now,
                );
                s.set_voi(c, w);
                self.tally.window_moves += 1;
                Some(Drag::Window {
                    wl,
                    last: pos,
                    saved,
                })
            }
            Drag::Pan { view, last, saved } => {
                s.views[view].pan.0 += pos.0 - last.0;
                s.views[view].pan.1 += pos.1 - last.1;
                self.tally.pans += 1;
                Some(Drag::Pan {
                    view,
                    last: pos,
                    saved,
                })
            }
            Drag::Measure {
                view,
                last_screen,
                click,
            } => {
                let mut last_screen = last_screen;
                self.drop_offscreen_draft(s, view);
                match (self.map_seen(s, layout, view), s.measurements.draft_mut()) {
                    (Some(map), Some(m)) => {
                        let at = map.patient_at(map.rect.clamp_point(pos));
                        if m.tool == Measure::Distance {
                            m.b = at;
                        } else if (pos.0 - last_screen.0).hypot(pos.1 - last_screen.1)
                            >= MIN_POINT_GAP
                        {
                            let _ = m.push_point(at);
                            m.b = at;
                            last_screen = pos;
                        }
                        Some(Drag::Measure {
                            view,
                            last_screen,
                            click,
                        })
                    }
                    // The draft was dropped (the plane changed): the drag ends.
                    _ => None,
                }
            }
            Drag::Rail { view, saved } => {
                self.rail_to(s, layout, view, pos.1);
                Some(Drag::Rail { view, saved })
            }
        };
        self.drag = keep;
        self.hover = None;
    }

    fn hover_at(&self, s: &Session, layout: &Layout, pos: (f64, f64)) -> Option<(usize, Hit)> {
        if !self.guides || self.tool != Measure::None {
            return None;
        }
        let view = layout.view_at(pos)?;
        let frame = self.frame(s, view)?;
        let map = self.map_seen(s, layout, view)?;
        let gs = guides(
            &map,
            view,
            frame.meta.cursor,
            &frame.meta.triad,
            layout.rects[view],
            layout.rail,
        );
        let hit = hit_test(&gs, map.screen_of(frame.meta.cursor), pos, true);
        (hit != Hit::None).then_some((view, hit))
    }

    pub fn release(&mut self, s: &mut Session, layout: &Layout, pos: (f64, f64), button: Button) {
        let layout = &self.layout_of(layout);
        let Some(drag) = self.drag.take() else {
            return;
        };
        let matches = matches!(
            (&drag, button),
            (Drag::Pan { .. }, Button::Middle)
                | (Drag::Window { .. }, Button::Right)
                | (
                    Drag::Cursor { .. }
                        | Drag::Rotate { .. }
                        | Drag::Slice { .. }
                        | Drag::Measure { .. }
                        | Drag::Rail { .. },
                    Button::Left
                )
        );
        if !matches || matches!(drag, Drag::Measure { click: Some(_), .. }) {
            self.drag = Some(drag);
            return;
        }
        if let Drag::Measure { view, .. } = drag {
            self.finish_measure(s, layout, view, pos);
        }
    }

    fn finish_measure(&mut self, s: &mut Session, layout: &Layout, view: usize, pos: (f64, f64)) {
        self.drop_offscreen_draft(s, view);
        {
            if let (Some(map), Some(m)) =
                (self.map_seen(s, layout, view), s.measurements.draft_mut())
            {
                let at = map.patient_at(map.rect.clamp_point(pos));
                if m.tool == Measure::Distance {
                    m.b = at;
                } else {
                    let _ = m.push_point(at);
                    m.b = at;
                }
            }
            match s.measurements.finish() {
                Ok(()) => {
                    self.tally.measures_done += 1;
                    // C++ `mpr_canvas`: "Return to navigation after a measurement" applies in MPR
                    // too.
                    if super::paint::hand().back {
                        self.tool = Measure::None;
                    }
                }
                Err(r) => self.say(r.message()),
            }
        }
    }

    /// Wheel. `units`: notch units of 1/120. Ctrl: zoom under the pointer, otherwise slice.
    pub fn wheel(
        &mut self,
        s: &mut Session,
        layout: &Layout,
        pos: (f64, f64),
        units: f64,
        ctrl: bool,
    ) {
        let layout = &self.layout_of(layout);
        if self.drag.is_some() {
            return;
        }
        let Some(view) = layout.view_at(pos) else {
            return;
        };
        s.set_active(view);
        if ctrl {
            let Some(frame) = self.frame(s, view) else {
                return;
            };
            let area = layout.area(view);
            if zoom_at(&mut s.views[view], area, &frame.meta.plane, pos, units) {
                self.tally.zooms += 1;
            }
        } else {
            // C++: no Shift multiplier; up = −1 step.
            let steps = self.wheel.slice_delta(units, false);
            if steps != 0 {
                s.step(view, steps);
                self.tally.slice_steps += 1;
            }
        }
    }

    /// Esc: undoes the operation in progress. `true`: something was cancelled.
    pub fn escape(&mut self, s: &mut Session) -> bool {
        let mut did = false;
        if let Some(drag) = self.drag.take() {
            match drag {
                Drag::Cursor { saved, .. }
                | Drag::Rotate { saved, .. }
                | Drag::Slice { saved, .. }
                | Drag::Rail { saved, .. } => s.restore_geometry(saved.cursor, saved.triad),
                Drag::Window { saved, .. } => {
                    s.set_voi(saved.center, saved.width);
                }
                Drag::Pan { view, saved, .. } => s.views[view] = saved,
                Drag::Measure { .. } => {}
            }
            did = true;
        }
        if s.measurements.cancel() {
            did = true;
        }
        if did {
            self.tally.cancelled += 1;
        }
        did
    }

    /// Focus loss, loss of mouse capture: the operation ends; a half-finished measurement is
    /// discarded and the rest of the state is kept.
    pub fn focus_lost(&mut self, s: &mut Session) {
        self.drag = None;
        self.hover = None;
        s.measurements.cancel();
    }

    pub fn set_tool(&mut self, s: &mut Session, tool: Measure) {
        if self.tool != tool {
            s.measurements.cancel();
            self.drag = None;
            self.tool = tool;
        }
    }

    /// Reset the planes.
    pub fn reset_planes(&mut self, s: &mut Session) {
        self.drag = None;
        s.measurements.cancel();
        s.reset_planes();
    }

    /// Fit: zoom / pan.
    pub fn fit(&mut self, s: &mut Session) {
        s.views = [ViewState::default(); VIEW_COUNT];
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use lean_geometry::{ImagePlane, PatientPoint, PixelSpacing};
    use lean_mpr::Vec3;
    use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
    use lean_volume::{Builder, Mapping};

    use super::*;

    const SIZE: (u32, u32, u32) = (48, 40, 30);

    fn session() -> Session {
        let m = ResourceManager::new(ResourceLimits::new(ByteCount::mib(256)));
        let planes: Vec<_> = (0..SIZE.2)
            .map(|k| {
                ImagePlane::new(
                    PatientPoint(Vec3::new(-20.0, -15.0, 2.0 * f64::from(k))),
                    Vec3::new(1.0, 0.0, 0.0),
                    Vec3::new(0.0, 1.0, 0.0),
                    PixelSpacing::new(0.8, 0.8),
                    SIZE.1,
                    SIZE.0,
                )
                .unwrap()
            })
            .collect();
        let mut b = Builder::new(&m, &planes, &|| false).unwrap();
        while let Some(k) = b.next_index() {
            let data: Vec<i16> = (0..SIZE.1 * SIZE.0)
                .map(|n| ((n % SIZE.0) as i16) + 2 * k as i16)
                .collect();
            let map = Mapping {
                signed: true,
                slope: 1.0,
                intercept: 0.0,
                padding: None,
            };
            b.push(k, &data, map, &|| false).unwrap();
        }
        let vol = Arc::new(b.finish().unwrap());
        let g = lean_mpr::plane::Geo(vol.geometry());
        let center = g.world(
            (f64::from(g.nx()) - 1.0) / 2.0,
            (f64::from(g.ny()) - 1.0) / 2.0,
            ((g.nz() as f64 - 1.0) / 2.0).round(),
        );
        let mut s = Session::new(
            vol,
            m,
            1,
            center,
            Voi {
                center: 40.0,
                width: 80.0,
                invert: false,
            },
            2,
            Arc::new(|| {}),
        );
        assert!(s.wait_settled(Duration::from_secs(20)));
        s
    }

    fn layout() -> Layout {
        Layout::split(Rect::new(0.0, 0.0, 1200.0, 760.0), None, true)
    }

    fn settle(s: &mut Session) {
        assert!(s.wait_settled(Duration::from_secs(20)));
    }

    fn at(s: &Session, l: &Layout, view: usize, fx: f64, fy: f64) -> (f64, f64) {
        let m = Controller::map(s, l, view).unwrap();
        m.widget_point((
            fx * f64::from(m.plane.width - 1),
            fy * f64::from(m.plane.height - 1),
        ))
    }

    fn pivot(s: &Session, l: &Layout, view: usize) -> (f64, f64) {
        let m = Controller::map(s, l, view).unwrap();
        m.screen_of(s.frame(view).unwrap().meta.cursor)
    }

    #[test]
    fn layout_is_even_and_non_overlapping_at_every_required_size_and_scale() {
        let sizes = [
            (640.0, 420.0),
            (1024.0, 768.0),
            (1366.0, 768.0),
            (1920.0, 1080.0),
            (2560.0, 1440.0),
            (3840.0, 2160.0),
        ];
        for (w, h) in sizes {
            for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
                // Logical area = physical / scale; the tool / status bars are 62 logical px.
                let (lw, lh) = (w / scale, h / scale - 62.0);
                let l = Layout::split(Rect::new(0.0, 0.0, lw, lh), None, true);
                let [a, s, c] = l.rects;
                assert!(
                    (a.width() - s.width()).abs() <= 2.0,
                    "{w}x{h}@{scale}: the columns are not equal"
                );
                assert!(
                    (s.height() - c.height()).abs() <= 2.0,
                    "{w}x{h}@{scale}: heights on the right"
                );
                assert!(a.x1 <= s.x0 && s.y1 <= c.y0, "overlap");
                assert!((a.height() - lh).abs() < 1e-9, "axial at full height");
                for v in 0..3 {
                    assert!(
                        !l.area(v).is_empty(),
                        "{w}x{h}@{scale}: the area of view {v} is empty"
                    );
                }
            }
        }
    }

    #[test]
    fn wheel_is_one_step_per_notch_with_no_shift_multiplier_and_ctrl_zooms() {
        let mut s = session();
        let l = layout();
        let mut c = Controller::default();
        let p = at(&s, &l, 0, 0.5, 0.5);
        let z0 = s.requested().cursor.z;
        c.wheel(&mut s, &l, p, -120.0, false);
        settle(&mut s);
        assert!(
            (s.requested().cursor.z - z0 - 2.0).abs() < 1e-9,
            "down = +1 slice (2 mm)"
        );
        c.wheel(&mut s, &l, p, 600.0, false);
        settle(&mut s);
        assert!(
            (s.requested().cursor.z - z0 + 8.0).abs() < 1e-9,
            "5 notches = 5 steps (up), no ×5 multiplier"
        );
        c.wheel(&mut s, &l, p, 120.0, true);
        assert!((s.views[0].zoom - (120.0f64 * 0.0015).exp()).abs() < 1e-12);
        assert_eq!(s.active(), 0);
    }

    #[test]
    fn escape_restores_the_state_before_each_drag() {
        let mut s = session();
        let l = layout();
        let mut c = Controller::default();
        let now = Instant::now();
        let base = (
            s.requested().cursor,
            s.requested().triad,
            s.requested().voi,
            s.views[0],
        );
        // Drag the crosshair.
        let p = pivot(&s, &l, 0);
        c.press(&mut s, &l, p, Button::Left, Mods::default(), now);
        c.motion(&mut s, &l, (p.0 + 60.0, p.1 + 40.0), now);
        assert!(s.requested().cursor != base.0);
        assert!(c.escape(&mut s));
        settle(&mut s);
        assert_eq!(s.requested().cursor, base.0);
        // Rotate.
        let m = Controller::map(&s, &l, 0).unwrap();
        let f = s.frame(0).unwrap().clone();
        let gs = guides(&m, 0, f.meta.cursor, &f.meta.triad, l.rects[0], true);
        let g = gs[0];
        c.press(&mut s, &l, g.p1, Button::Left, Mods::default(), now);
        c.motion(&mut s, &l, (g.p1.0 + 5.0, g.p1.1 + 30.0), now);
        assert!(s.requested().triad != base.1);
        assert!(c.escape(&mut s));
        settle(&mut s);
        assert_eq!(s.requested().triad, base.1);
        assert_eq!(s.requested().cursor, base.0);
        // W/L.
        let q = at(&s, &l, 0, 0.5, 0.5);
        c.press(&mut s, &l, q, Button::Right, Mods::default(), now);
        c.motion(
            &mut s,
            &l,
            (q.0 + 50.0, q.1 + 50.0),
            now + Duration::from_millis(30),
        );
        assert!(s.requested().voi != base.2);
        assert!(c.escape(&mut s));
        assert_eq!(s.requested().voi, base.2);
        // Pan.
        c.press(&mut s, &l, q, Button::Middle, Mods::default(), now);
        c.motion(&mut s, &l, (q.0 + 20.0, q.1), now);
        assert!(s.views[0].pan.0 > 0.0);
        assert!(c.escape(&mut s));
        assert_eq!(s.views[0], base.3);
        // Esc is not consumed when no operation is in progress.
        assert!(!c.escape(&mut s));
    }

    #[test]
    fn crosshair_drag_needs_the_system_drag_distance_and_clamps_to_the_volume() {
        let mut s = session();
        let l = layout();
        let mut c = Controller::default();
        let now = Instant::now();
        let start = s.requested().cursor;
        let p = pivot(&s, &l, 0);
        c.press(&mut s, &l, p, Button::Left, Mods::default(), now);
        c.motion(&mut s, &l, (p.0 + 2.0, p.1), now);
        assert_eq!(
            s.requested().cursor,
            start,
            "no movement below the threshold"
        );
        // Drag far outside the window: the cursor stays at the volume boundary.
        c.motion(&mut s, &l, (p.0 + 5000.0, p.1 + 5000.0), now);
        c.release(&mut s, &l, (p.0 + 5000.0, p.1 + 5000.0), Button::Left);
        settle(&mut s);
        assert!(
            lean_mpr::plane::Grid::contains(&s.geo(), s.requested().cursor),
            "the cursor is inside the volume"
        );
        assert!(!c.dragging());
    }

    #[test]
    fn measurement_tool_takes_the_left_button_but_shift_still_picks_a_point() {
        let mut s = session();
        let l = layout();
        let mut c = Controller::default();
        let now = Instant::now();
        c.set_tool(&mut s, Measure::Distance);
        // Pressing the guide center starts a measurement and does not drag the cursor.
        let p = pivot(&s, &l, 0);
        let start = s.requested().cursor;
        c.press(&mut s, &l, p, Button::Left, Mods::default(), now);
        c.motion(&mut s, &l, (p.0 + 40.0, p.1), now);
        assert_eq!(s.requested().cursor, start);
        c.release(&mut s, &l, (p.0 + 40.0, p.1), Button::Left);
        assert_eq!(s.measurements.list(0).len(), 1);
        // Shift+left picks a point.
        let target = at(&s, &l, 0, 0.2, 0.3);
        let shift = Mods {
            shift: true,
            ctrl: false,
        };
        c.press(&mut s, &l, target, Button::Left, shift, now);
        c.release(&mut s, &l, target, Button::Left);
        assert!(s.requested().cursor != start);
        assert_eq!(c.tally.picks, 1);
        // A pick outside the volume is rejected (message).
        let m = Controller::map(&s, &l, 0).unwrap();
        let outside = (m.rect.x1 + 1.0, m.rect.y0 + 5.0);
        let before = s.requested().cursor;
        c.press(&mut s, &l, outside, Button::Left, shift, now);
        assert_eq!(s.requested().cursor, before);
    }

    #[test]
    fn focus_loss_ends_the_drag_and_drops_a_half_measurement() {
        let mut s = session();
        let l = layout();
        let mut c = Controller::default();
        let now = Instant::now();
        c.set_tool(&mut s, Measure::Area);
        let p = at(&s, &l, 0, 0.4, 0.4);
        c.press(&mut s, &l, p, Button::Left, Mods::default(), now);
        c.motion(&mut s, &l, (p.0 + 30.0, p.1 + 5.0), now);
        assert!(s.measurements.draft().is_some() && c.dragging());
        c.focus_lost(&mut s);
        assert!(s.measurements.draft().is_none() && !c.dragging());
        assert_eq!(s.measurements.total(), 0);
    }

    /// C++: Shift+left picks the point ONCE; a drag afterwards does not move the cursor, and Esc
    /// has no operation to undo.
    #[test]
    fn shift_left_picks_once_and_does_not_start_a_drag() {
        let mut s = session();
        let l = layout();
        let mut c = Controller::default();
        let now = Instant::now();
        let shift = Mods {
            shift: true,
            ctrl: false,
        };
        let target = at(&s, &l, 0, 0.2, 0.3);
        c.press(&mut s, &l, target, Button::Left, shift, now);
        let picked = s.requested().cursor;
        assert!(!c.dragging(), "Shift+left starts no drag");
        c.motion(&mut s, &l, (target.0 + 60.0, target.1 + 40.0), now);
        assert_eq!(s.requested().cursor, picked);
        c.release(&mut s, &l, (target.0 + 60.0, target.1 + 40.0), Button::Left);
        assert!(!c.escape(&mut s));
    }

    /// C++: grabbing the guide 5 px from the side and dragging does NOT make the cursor jump to the
    /// mouse; it moves by as much as the mouse.
    #[test]
    fn crosshair_drag_keeps_the_grab_offset() {
        let mut s = session();
        let l = layout();
        let mut c = Controller::default();
        let now = Instant::now();
        let m = Controller::map(&s, &l, 0).unwrap();
        let p = pivot(&s, &l, 0);
        let start = s.requested().cursor;
        let press = (p.0 + 5.0, p.1 + 5.0);
        c.press(&mut s, &l, press, Button::Left, Mods::default(), now);
        c.motion(&mut s, &l, (press.0 + 20.0, press.1), now);
        let moved = s.requested().cursor - start;
        let want = m.patient_at((press.0 + 20.0, press.1)) - m.patient_at(press);
        assert!((moved - want).length() < 1e-9, "{moved:?} != {want:?}");
    }

    /// A drag is not a click: pressing the same place afterwards does not maximize the view.
    #[test]
    fn a_drag_followed_by_a_press_is_not_a_double_click() {
        let mut s = session();
        let l = layout();
        let mut c = Controller::default();
        let now = Instant::now();
        let p = at(&s, &l, 0, 0.2, 0.2);
        c.press(&mut s, &l, p, Button::Left, Mods::default(), now);
        c.motion(&mut s, &l, (p.0, p.1 + 100.0), now);
        c.release(&mut s, &l, (p.0, p.1 + 100.0), Button::Left);
        settle(&mut s);
        c.press(&mut s, &l, p, Button::Left, Mods::default(), now);
        assert_eq!(c.maximized, None);
    }

    /// C++: a rotation drag through the center produces no angle JUMP after crossing the center.
    #[test]
    fn rotation_does_not_jump_after_crossing_the_pivot() {
        let mut s = session();
        let l = layout();
        let mut c = Controller::default();
        let now = Instant::now();
        let p = pivot(&s, &l, 0);
        c.drag = Some(Drag::Rotate {
            view: 0,
            last: (p.0 + 40.0, p.1),
            saved: Controller::saved(&s),
        });
        // Enter the dead zone and leave on the opposite side: the first event on the opposite side
        // must not rotate by 180 degrees.
        let t0 = s.requested().triad;
        c.motion(&mut s, &l, p, now);
        c.motion(&mut s, &l, (p.0 - 40.0, p.1), now);
        assert_eq!(s.requested().triad, t0, "jump when crossing the center");
    }

    #[test]
    fn double_click_maximizes_and_restores_but_not_while_measuring() {
        let mut s = session();
        let l = layout();
        let mut c = Controller::default();
        let t = Instant::now();
        let p = (l.rects[0].x0 + 30.0, l.rects[0].y0 + 60.0);
        for _ in 0..2 {
            c.press(&mut s, &l, p, Button::Left, Mods::default(), t);
            c.release(&mut s, &l, p, Button::Left);
        }
        assert_eq!(c.maximized, Some(0));
        let big = Layout::split(Rect::new(0.0, 0.0, 1200.0, 760.0), c.maximized, true);
        assert!(!big.visible[1] && !big.visible[2] && big.rects[0].width() == 1200.0);
        for _ in 0..2 {
            c.press(&mut s, &big, p, Button::Left, Mods::default(), t);
            c.release(&mut s, &big, p, Button::Left);
        }
        assert_eq!(c.maximized, None);
        c.set_tool(&mut s, Measure::Distance);
        for _ in 0..2 {
            c.press(&mut s, &l, p, Button::Left, Mods::default(), t);
            c.release(&mut s, &l, p, Button::Left);
        }
        assert_eq!(
            c.maximized, None,
            "a double-click does not maximize while a measurement tool is on"
        );
    }

    #[test]
    fn rail_drag_snaps_to_whole_source_slices() {
        let mut s = session();
        let l = layout();
        let mut c = Controller::default();
        let r = l.rail_rect(0);
        let now = Instant::now();
        c.press(
            &mut s,
            &l,
            (r.x0 + 5.0, r.y0),
            Button::Left,
            Mods::default(),
            now,
        );
        c.release(&mut s, &l, (r.x0 + 5.0, r.y0), Button::Left);
        settle(&mut s);
        assert_eq!(s.rail(0).unwrap().1, Some(1), "start of the bar = slice 1");
        c.press(
            &mut s,
            &l,
            (r.x0 + 5.0, r.y1),
            Button::Left,
            Mods::default(),
            now,
        );
        c.release(&mut s, &l, (r.x0 + 5.0, r.y1), Button::Left);
        settle(&mut s);
        assert_eq!(
            s.rail(0).unwrap().1,
            Some(30),
            "end of the bar = last slice"
        );
        assert!(
            s.frame(0).unwrap().meta.title.contains("Source"),
            "exact slice: source"
        );
    }

    #[test]
    fn interaction_without_frames_or_outside_views_is_inert() {
        let mut s = session();
        let l = layout();
        let mut c = Controller::default();
        let now = Instant::now();
        c.press(&mut s, &l, (-5.0, -5.0), Button::Left, Mods::default(), now);
        c.motion(&mut s, &l, (10_000.0, 10_000.0), now);
        c.release(&mut s, &l, (10_000.0, 10_000.0), Button::Left);
        c.wheel(&mut s, &l, (-5.0, -5.0), 120.0, false);
        assert!(!c.dragging());
        assert_eq!(c.tally.presses, 0);
    }
}
