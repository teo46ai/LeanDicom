//! The narrow panel: only what belongs to the present step. It reads the state and answers with
//! commands; nothing is changed here.

use egui::{Color32, Panel, RichText, Ui, Vec2};
use lean_volume::vessel::sampler::Slab;
use lean_volume::vessel::search::Doubt;

use super::compare::{Criterion, Ratio, fixed};
use super::doc::Why;
use super::overlay::{self, area_text, mm_text};
use super::state::{Candidate, Page, Seat, Standing, State, Tool, Value};
use super::views::V;
use super::work::{Problem, Stage};
use super::{NAME, Phase, VesselWindow};
use crate::icons::Icon;
use crate::slab::paint::{note, panel_width, row, warn};
use crate::theme::{self, M, P};

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Page(Page),
    Tool(Tool),
    Snap(bool),
    Hand(bool),
    Approve,
    Reverse,
    NewPath,
    DropPath,
    Path(usize),
    Select(usize),
    Remove(usize),
    /// The stretch without a way is drawn by hand.
    HandLeg(usize),
    AutoLeg(usize),
    Again,
    CallOff,
    Undo,
    Redo,
    Go(f64),
    Walk(i64),
    Step(f64),
    Angle(f64),
    Dual,
    Neighbours,
    Contour,
    Graph,
    Source(V),
    Slab(Slab),
    Value(Value),
    AcceptContour,
    Suggestion,
    DropLine,
    /// The outline on screen is approved and its section takes this seat.
    Fix(Seat),
    Live,
    GoSeat(Seat),
    Reselect,
    ClearCompare,
    Criterion(Criterion),
    Narrowest,
    /// To the next (`true`) or the previous stretch that needs a look.
    Problem(bool),
    Suggest,
    Percent,
    Fast(u32),
    Mark,
    ClearMarks,
    Fit,
    ResetWindow,
    Panel,
    Demo,
    Change,
    Keep,
    Save,
    Close,
}

/// Where a button of this name was last drawn: the window tests press what a user would press.
pub(super) fn place_id(name: &str) -> egui::Id {
    egui::Id::unique(("vessel-button", name))
}

fn pressed(ui: &Ui, name: &str, r: egui::Response, tip: &str) -> bool {
    let at = r.rect.center();
    ui.ctx().data_mut(|d| d.insert_temp(place_id(name), at));
    r.on_hover_text(tip).clicked()
}

fn choice(ui: &mut Ui, name: &str, on: bool, width: f32, tip: &str) -> bool {
    let r = ui.add(
        egui::Button::new(RichText::new(name).size(M.font_label))
            .selected(on)
            .min_size(Vec2::new(width, 26.0))
            .truncate(),
    );
    pressed(ui, name, r, tip)
}

/// Buttons of equal width, `across` in a line.
fn grid(ui: &mut Ui, across: usize, items: &[(&str, bool, bool, &str, Act)], acts: &mut Vec<Act>) {
    ui.spacing_mut().item_spacing = Vec2::splat(M.space[1]);
    // In the narrowest panel the names need the room more than the borders do.
    ui.spacing_mut().button_padding.x = 3.0;
    let w = (ui.available_width() - M.space[1] * (across as f32 - 1.0)) / across as f32;
    for line in items.chunks(across) {
        ui.horizontal(|ui| {
            for (name, on, able, tip, act) in line {
                ui.add_enabled_ui(*able, |ui| {
                    if choice(ui, name, *on, w, tip) {
                        acts.push(act.clone());
                    }
                });
            }
        });
    }
}

fn head(ui: &mut Ui, t: &str) {
    ui.add_space(M.space[1]);
    ui.label(RichText::new(t).size(M.font_label).strong().color(P.text));
}

fn wide(ui: &mut Ui, text: &str, tip: &str) -> bool {
    let button = theme::primary(text)
        .min_size(Vec2::new(ui.available_width(), 30.0))
        .truncate();
    // In a row the text of a wide button stands in its middle.
    let r = ui.horizontal(|ui| ui.add(button)).inner;
    pressed(ui, text, r, tip)
}

fn line(ui: &mut Ui, name: &str, value: &str, tip: &str) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(name)
                .size(M.font_label)
                .color(P.text_secondary),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(value).size(M.font_base).color(P.text));
        });
    })
    .response
    .on_hover_text(tip);
}

/// The three steps; the present one is written out.
pub(super) fn step_text(s: &State) -> (usize, String) {
    let n = s.path().guides.len();
    let t = match (s.page, s.tool, n) {
        (_, Tool::AddGuide, _) => (
            2,
            "Click the correct lumen: the waypoint is placed there. Esc: cancel",
        ),
        (_, Tool::Freehand, _) => (
            3,
            "Hold the button and trace the lumen boundary. Esc: cancel",
        ),
        (_, Tool::Ellipse, _) => (3, "Drag from corner to corner. Esc: cancel"),
        (_, Tool::Diameter, _) => (
            3,
            "Drag between the two ends on the cross-section. Esc: cancel",
        ),
        (Page::Way, _, 0) => (1, "Select the vessel: click the start point"),
        (Page::Way, _, 1) => (
            1,
            "Select the vessel: click the end point on the same vessel",
        ),
        _ if !s.path().approved => (2, "Check Path"),
        _ => (3, "Compare"),
    };
    (t.0, t.1.into())
}

fn steps(ui: &mut Ui, s: &State) {
    let (at, text) = step_text(s);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = M.space[1];
        // With all three done the name of the step is short enough to stand beside them.
        let beside = at == 3 && s.tool == Tool::Look;
        if beside {
            ui.label(
                RichText::new(&text)
                    .size(M.font_base)
                    .strong()
                    .color(P.text),
            );
        }
        for k in 1..=3 {
            let on = k == at;
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(20.0), egui::Sense::hover());
            let p = ui.painter();
            let (fill, ink) = if on {
                (P.accent, P.accent_text)
            } else {
                (P.raised, P.text_secondary)
            };
            p.circle_filled(rect.center(), 9.0, fill);
            if k < at {
                // Drawn: the text font has no tick.
                let c = rect.center();
                let tick = [(-4.0, 0.5), (-1.2, 3.4), (4.2, -3.2)];
                p.line(
                    tick.map(|(x, y)| c + egui::vec2(x, y)).to_vec(),
                    egui::Stroke::new(1.8, P.accent),
                );
                continue;
            }
            p.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                k.to_string(),
                egui::FontId::proportional(M.font_small),
                ink,
            );
        }
    });
    if at != 3 || s.tool != Tool::Look {
        ui.label(RichText::new(text).size(M.font_base).strong().color(P.text));
    }
}

fn doubt(d: Doubt) -> (&'static str, &'static str) {
    match d {
        Doubt::Dim => (
            "weak contrast",
            "The vessel hardly stands out from its surroundings here.",
        ),
        Doubt::Neck => (
            "strong narrowing",
            "It may be a real narrowing or two structures touching.",
        ),
        Doubt::Jump => (
            "the diameter changes abruptly",
            "The path may have moved into another vessel or branch.",
        ),
        Doubt::Shade => (
            "the brightness changes abruptly",
            "The path may have moved into another structure.",
        ),
        Doubt::Bend => (
            "very sharp turn",
            "The path may have taken a shortcut between two adjacent vessels.",
        ),
    }
}

fn busy(ui: &mut Ui, s: &State, acts: &mut Vec<Act>) {
    let (text, stop) = match s.stage {
        None => return,
        Some(Stage::Search(i, n)) if n > 1 => (format!("Searching for the path ({i}/{n})…"), true),
        Some(Stage::Search(..)) => ("Searching for a path…".into(), true),
        Some(Stage::Centre) => ("Refining the centerline…".into(), true),
        Some(Stage::Sections) => {
            let part = s.track().map_or(0.0, |t| t.progress());
            (
                format!("Measuring cross-sections… {:.0}%", part * 100.0),
                false,
            )
        }
    };
    ui.horizontal(|ui| {
        note(ui, &text);
        if stop && ui.small_button("Stop").clicked() {
            acts.push(Act::CallOff);
        }
    });
}

fn trouble(ui: &mut Ui, s: &State, acts: &mut Vec<Act>) {
    let Some(p) = s.problem() else { return };
    let path = s.path();
    let text = match p {
        Problem::Apart(leg, a, b) => {
            let far = a.distance(*b);
            format!(
                "The path could not be verified: between {} and {} the bright lumen is \
                 interrupted (about {far:.0} mm, marked with ×). Add an intermediate point in \
                 this segment.",
                path.name(*leg),
                path.name(leg + 1)
            )
        }
        Problem::Budget(leg) => format!(
            "The path could not be verified: between {} and {} the search spread over a very wide \
             bright area. Add an intermediate point in this segment.",
            path.name(*leg),
            path.name(leg + 1)
        ),
        Problem::Memory => {
            "No memory could be reserved for the search. Close another window and search again."
                .into()
        }
        Problem::Short => "Two points are at the same place. Move one of them.".into(),
    };
    warn(ui, &text);
    let mut items = vec![(
        "Add Waypoint",
        s.tool == Tool::AddGuide,
        true,
        "The next click places a point in this segment",
        Act::Tool(Tool::AddGuide),
    )];
    match p.leg() {
        Some(leg) => items.push((
            "Draw This Segment by Hand",
            false,
            true,
            "This segment is bridged with a straight or smooth line between the points; it is not \
             verified against the image",
            Act::HandLeg(leg),
        )),
        None => items.push((
            "Search Again",
            false,
            true,
            "Tries again with the same points",
            Act::Again,
        )),
    }
    grid(ui, 1, &items, acts);
}

fn way(ui: &mut Ui, w: &VesselWindow, s: &State, acts: &mut Vec<Act>) {
    let path = s.path();
    busy(ui, s, acts);
    trouble(ui, s, acts);
    if let Some(t) = s.track() {
        let state = if path.approved {
            "Confirmed path"
        } else {
            "Suggestion"
        };
        line(
            ui,
            state,
            &format!("{:.1} mm", t.line.curve.length()),
            "Length of the centerline",
        );
        if !t.line.manual.is_empty() {
            let mm: f64 = t.line.manual.iter().map(|m| m.1 - m.0).sum();
            warn(
                ui,
                &format!(
                    "{mm:.0} mm of it was drawn by hand and is not verified against the image."
                ),
            );
        }
        if !path.approved {
            if wide(
                ui,
                "Confirm Path",
                "Accepts this path and measures the cross-sections",
            ) {
                acts.push(Act::Approve);
            }
        } else if wide(
            ui,
            "Examine Cross-section",
            "Cross-sections along the vessel",
        ) {
            acts.push(Act::Page(Page::Section));
        }
        if !t.line.doubts.is_empty() {
            head(ui, "Places to check");
            for d in &t.line.doubts {
                let (name, why) = doubt(d.doubt);
                let text = format!("{:.0}–{:.0} mm: {name}", d.from, d.to);
                let r = ui
                    .add(
                        egui::Button::new(
                            RichText::new(format!("! {text}"))
                                .size(M.font_label)
                                .color(P.warning),
                        )
                        .min_size(Vec2::new(ui.available_width(), 24.0))
                        .truncate(),
                    )
                    .on_hover_text(format!(
                        "{why} If this is wrong, add an intermediate point in the correct lumen."
                    ));
                if r.clicked() {
                    acts.push(Act::Go(0.5 * (d.from + d.to)));
                }
            }
        }
    }
    if path.complete() && s.problem().is_none() {
        grid(
            ui,
            1,
            &[(
                "Add Waypoint",
                s.tool == Tool::AddGuide,
                true,
                "The next click places a point in the nearest segment of the path; only that \
                 segment is searched again",
                Act::Tool(Tool::AddGuide),
            )],
            acts,
        );
    }
    if !path.guides.is_empty() {
        head(ui, "Points");
        for i in 0..path.guides.len() {
            ui.horizontal(|ui| {
                let width = ui.available_width() - 34.0;
                let name = match i {
                    0 => "A · start".into(),
                    _ if i + 1 == path.guides.len() => "B · end".into(),
                    _ => format!("{i} · intermediate point"),
                };
                if choice(
                    ui,
                    &name,
                    s.selected == Some(i),
                    width,
                    "Go to this point. Drag it on the image to move it",
                ) {
                    acts.push(Act::Select(i));
                }
                let tip = format!("Delete point {} (Undo brings it back)", path.name(i));
                if choice(ui, "Delete", false, 30.0, &tip) {
                    acts.push(Act::Remove(i));
                }
            });
            if path.manual.get(i) == Some(&true) {
                ui.horizontal(|ui| {
                    note(ui, "   manually drawn segment");
                    let both = path.guides[i].probe.is_some() && path.guides[i + 1].probe.is_some();
                    if s.auto && both && ui.small_button("Search automatically").clicked() {
                        acts.push(Act::AutoLeg(i));
                    }
                });
            }
        }
    }
    if w.demo.is_some() {
        ui.add_space(M.space[1]);
        let name = "Place Sample Points";
        let r = ui.button(name);
        let tip = "Demonstration: makes the two clicks for you; the path is found by the real \
                   algorithm";
        if pressed(ui, name, r, tip) {
            acts.push(Act::Demo);
        }
    }
    let (undo, redo) = s.history.can();
    head(ui, "Path");
    let many = s.history.now.paths.len();
    if many > 1 {
        let names: Vec<(String, bool)> = (0..many)
            .map(|i| (format!("Path {}", i + 1), i == s.history.now.active))
            .collect();
        let items: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(i, (n, on))| (n.as_str(), *on, true, "Switch to this path", Act::Path(i)))
            .collect();
        grid(ui, 3, &items, acts);
    }
    let some = !path.guides.is_empty();
    grid(
        ui,
        2,
        &[
            (
                "Undo",
                false,
                undo,
                "Undo the last step (Ctrl+Z)",
                Act::Undo,
            ),
            (
                "Redo",
                false,
                redo,
                "Redo the undone step (Ctrl+Y)",
                Act::Redo,
            ),
            (
                "Reverse Direction",
                false,
                path.complete(),
                "Swaps A and B; the cross-section markers are removed",
                Act::Reverse,
            ),
            (
                "New Path",
                false,
                some,
                "A separate path for a second vessel or branch; this path stays",
                Act::NewPath,
            ),
        ],
        acts,
    );
    if some
        && ui
            .button("Delete This Path")
            .on_hover_text(
                "The points and contours of the active path are deleted (Undo brings \
                            them back)",
            )
            .clicked()
    {
        acts.push(Act::DropPath);
    }
    egui::CollapsingHeader::new("Advanced")
        .id_salt("vessel-way")
        .show(ui, |ui| {
            let mut snap = s.snap;
            if ui
                .checkbox(&mut snap, "Snap the point to the lumen center")
                .on_hover_text("When off, the point stays exactly where you click")
                .changed()
            {
                acts.push(Act::Snap(snap));
            }
            let mut hand = s.freehand_path;
            ui.add_enabled_ui(s.auto, |ui| {
                if ui
                    .checkbox(&mut hand, "Draw by Hand")
                    .on_hover_text(
                        "The segment between new points is drawn without looking at the image and \
                         is marked as such",
                    )
                    .changed()
                {
                    acts.push(Act::Hand(hand));
                }
            });
            view_buttons(ui, acts);
        });
}

fn view_buttons(ui: &mut Ui, acts: &mut Vec<Act>) {
    grid(
        ui,
        2,
        &[
            (
                "Fit to Window",
                false,
                true,
                "Resets zoom and pan",
                Act::Fit,
            ),
            (
                "Reset Window",
                false,
                true,
                "The brightness and contrast the window opened with",
                Act::ResetWindow,
            ),
        ],
        acts,
    );
}

fn position(ui: &mut Ui, s: &State, acts: &mut Vec<Act>) {
    let length = s.length();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = M.space[0];
        ui.spacing_mut().button_padding.x = 2.0;
        let w = (ui.available_width() - 4.0 * 28.0 - 4.0 * M.space[0]).max(56.0);
        if choice(ui, "|<", false, 28.0, "To the start: point A (Home)") {
            acts.push(Act::Go(0.0));
        }
        if choice(
            ui,
            "<",
            false,
            28.0,
            "One step toward A (left arrow; fast with Shift)",
        ) {
            acts.push(Act::Walk(-1));
        }
        let mut at = s.s();
        let r = ui
            .add_sized(
                Vec2::new(w, 26.0),
                egui::DragValue::new(&mut at)
                    .range(0.0..=length)
                    .speed(0.25)
                    .custom_formatter(|v, _| format!("{} mm", fixed(v, 1)))
                    .custom_parser(|t| {
                        t.trim()
                            .trim_end_matches("mm")
                            .trim()
                            .replace(',', ".")
                            .parse()
                            .ok()
                    })
                    .update_while_editing(false),
            )
            .on_hover_text("Distance from point A along the vessel");
        if r.changed() {
            acts.push(Act::Go(at));
        }
        if choice(
            ui,
            ">",
            false,
            28.0,
            "One step toward B (right arrow; fast with Shift)",
        ) {
            acts.push(Act::Walk(1));
        }
        if choice(ui, ">|", false, 28.0, "To the end: point B (End)") {
            acts.push(Act::Go(f64::MAX));
        }
    });
    let items = [(0.5, "0.5"), (1.0, "1"), (2.0, "2"), (5.0, "5 mm")].map(|(v, n)| {
        (
            n,
            s.step == v,
            true,
            "Step of the wheel and the arrow keys. It is not the measurement accuracy",
            Act::Step(v),
        )
    });
    grid(ui, 4, &items, acts);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = M.space[0];
        ui.spacing_mut().button_padding.x = 2.0;
        ui.label(
            RichText::new("Shift speed")
                .size(M.font_label)
                .color(P.text_secondary),
        )
        .on_hover_text(format!(
            "While Shift is held, the step of the wheel and the arrow keys is multiplied by this \
             factor ({} mm). Dragging with Shift + left button scrubs along the vessel. Total {} \
             mm",
            fixed(s.step_mm(true), 1),
            fixed(length, 1)
        ));
        for k in super::nav::SPEEDS {
            let name = format!("{k}×");
            if choice(
                ui,
                &name,
                s.fast == k,
                34.0,
                "Shift + wheel / arrow key factor",
            ) {
                acts.push(Act::Fast(k));
            }
        }
    });
    // Said until it has been done once.
    if !s.hinted {
        note(ui, "Shift + wheel: fast · Shift + drag: scrub");
    }
    let problems = s.problems();
    if !problems.is_empty() {
        let stations: usize = problems.iter().map(|p| p[1] - p[0] + 1).sum();
        grid(
            ui,
            2,
            &[
                (
                    "Previous Problem",
                    false,
                    true,
                    "Go to the previous part that cannot be measured or has an estimated contour",
                    Act::Problem(false),
                ),
                (
                    "Next Problem",
                    false,
                    true,
                    "Go to the next part that cannot be measured or has an estimated contour",
                    Act::Problem(true),
                ),
            ],
            acts,
        );
        note(
            ui,
            &format!(
                "{stations} cross-sections in {} parts have no measurement or are estimated",
                problems.len()
            ),
        );
    }
}

fn unapproved(ui: &mut Ui, s: &State, acts: &mut Vec<Act>) {
    if !s.path().approved && s.track().is_some() {
        warn(
            ui,
            "The path is still a suggestion; measurements are shown after confirmation.",
        );
        if wide(
            ui,
            "Confirm Path",
            "Accepts this path and measures the cross-sections",
        ) {
            acts.push(Act::Approve);
        }
    }
}

fn section(ui: &mut Ui, s: &State, acts: &mut Vec<Act>) {
    unapproved(ui, s, acts);
    busy(ui, s, acts);
    head(ui, "Position");
    position(ui, s, acts);
    head(ui, "Field of View");
    let quick = [0.0, 45.0, 90.0, 135.0].map(|a: f64| {
        (
            a,
            format!("{a:.0}°"),
            (s.angle.rem_euclid(360.0) - a).abs() < 0.01,
        )
    });
    let items: Vec<_> = quick
        .iter()
        .map(|(a, n, on)| {
            (
                n.as_str(),
                *on,
                true,
                "The straightened image rotates around the centerline",
                Act::Angle(*a),
            )
        })
        .collect();
    grid(ui, 4, &items, acts);
    let mut angle = s.angle;
    ui.spacing_mut().slider_width = (ui.available_width() - 60.0).max(60.0);
    if ui
        .add(
            egui::Slider::new(&mut angle, 0.0..=360.0)
                .fixed_decimals(0)
                .suffix("°"),
        )
        .changed()
    {
        acts.push(Act::Angle(angle));
    }
    head(ui, "Appearance");
    grid(
        ui,
        2,
        &[
            (
                "Contour",
                s.contour,
                true,
                "Show / hide the lumen boundary",
                Act::Contour,
            ),
            (
                "Graph",
                s.plan.graph,
                true,
                "Show / hide the graph below",
                Act::Graph,
            ),
            (
                "Two perpendicular CPRs",
                s.plan.dual,
                true,
                "Two views of the same vessel, 90° apart",
                Act::Dual,
            ),
            (
                "±5 mm",
                s.plan.neighbours,
                true,
                "Cross-sections 5 mm before and after",
                Act::Neighbours,
            ),
        ],
        acts,
    );
    let items = V::SOURCE.map(|v| {
        (
            v.name(),
            s.plan.source == v,
            true,
            "Source view",
            Act::Source(v),
        )
    });
    grid(ui, 3, &items, acts);
    egui::CollapsingHeader::new("Advanced")
        .id_salt("vessel-section")
        .show(ui, |ui| {
            note(
                ui,
                "CPR thickness (measurements always come from the thin section)",
            );
            grid(
                ui,
                3,
                &[
                    (
                        "Thin",
                        s.slab == Slab::Thin,
                        true,
                        "No thickness",
                        Act::Slab(Slab::Thin),
                    ),
                    (
                        "Avg. 3 mm",
                        s.slab == Slab::Mean(3.0),
                        true,
                        "Average",
                        Act::Slab(Slab::Mean(3.0)),
                    ),
                    (
                        "MIP 3 mm",
                        s.slab == Slab::Max(3.0),
                        true,
                        "Maximum value",
                        Act::Slab(Slab::Max(3.0)),
                    ),
                ],
                acts,
            );
            view_buttons(ui, acts);
            note(
                ui,
                "Straightening changes the shape of the surrounding structures; on the CPR \
                      only the length along the vessel can be read.",
            );
        });
}

fn chip(ui: &mut Ui, s: Standing) {
    ui.label(
        RichText::new(s.name())
            .size(M.font_base)
            .strong()
            .color(readable(overlay::colour(s))),
    );
}

/// The colors over the pictures are bright; on a light panel they need more depth.
fn readable(c: Color32) -> Color32 {
    let light = u32::from(P.surface.r()) + u32::from(P.surface.g()) + u32::from(P.surface.b());
    if light > 380 {
        theme::mix(c, Color32::BLACK, 0.55)
    } else {
        c
    }
}

/// One line of a comparison: what changed on the left, by how much on the right, the sizes under.
fn ratio_lines(ui: &mut Ui, r: &Ratio, strong: bool) {
    for text in r.lines() {
        let (head, _) = text.split_once(" · ").unwrap_or((&text, ""));
        let (name, by) = head.rsplit_once(' ').unwrap_or((head, ""));
        ui.horizontal(|ui| {
            ui.label(RichText::new(name).size(M.font_label).color(P.text));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let t = RichText::new(by).size(M.font_heading).color(P.text);
                ui.label(if strong { t.strong() } else { t });
            });
        })
        .response
        .on_hover_text(format!(
            "{text}. 100 × (1 − target / reference), from the unrounded measurements. It is a \
             geometric ratio."
        ));
    }
}

/// Reference, seen section and what lies between them: always in sight on this page.
fn compare(ui: &mut Ui, s: &State, acts: &mut Vec<Act>) {
    let p = s.path();
    let here = s.lumen(s.station);
    let can = here.result.is_ok();
    egui::Frame::new()
        .fill(P.raised)
        .corner_radius(4.0)
        .inner_margin(M.space[1])
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new("Compare")
                    .size(M.font_label)
                    .strong()
                    .color(P.text),
            );
            let Some(r) = p.reference else {
                note(
                    ui,
                    "Select a reference: go to a cross-section that looks healthy.",
                );
                ui.add_enabled_ui(can, |ui| {
                    if wide(
                        ui,
                        "Confirm Contour and Set as Reference",
                        "Confirms the contour on screen and makes this cross-section the \
                         reference (one step)",
                    ) {
                        acts.push(Act::Fix(Seat::Reference));
                    }
                });
                return;
            };
            for (name, at, seat) in [
                ("Reference", Some(r), Seat::Reference),
                ("Target", p.seen, Seat::Seen),
            ] {
                let Some(at) = at else { continue };
                let narrow = ui.available_width() < 236.0;
                let text = match s.trusted(at) {
                    // In the narrowest panel the area is in the line below and in the hint.
                    Ok(m) if narrow => format!("{} mm", fixed(p.criterion.of(&m), 1)),
                    Ok(m) => format!(
                        "{} mm · {} mm²",
                        fixed(p.criterion.of(&m), 1),
                        fixed(m.area, 1)
                    ),
                    Err(_) => "invalid".into(),
                };
                ui.horizontal(|ui| {
                    let place = format!("{name} · {} mm", fixed(s.s_of(at), 1));
                    let b = egui::Button::new(RichText::new(&place).size(M.font_label)).small();
                    let (go, r) = (
                        if seat == Seat::Reference {
                            "Go to Reference"
                        } else {
                            "Go to Target"
                        },
                        ui.add(b),
                    );
                    if pressed(ui, go, r, go) {
                        acts.push(Act::GoSeat(seat));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(text).size(M.font_label).color(P.text))
                            .on_hover_text(format!("{} · area", p.criterion.name()));
                    });
                });
            }
            match (p.seen, s.comparison()) {
                (Some(_), Ok(x)) => ratio_lines(ui, &x, true),
                (Some(_), Err(e)) => warn(ui, e),
                (None, _) => {}
            }
            if p.seen.is_none() || s.live {
                match s.preview() {
                    Ok((x, open)) => {
                        ui.label(
                            RichText::new(if open {
                                "Preview · contour not confirmed"
                            } else {
                                "Preview"
                            })
                            .size(M.font_label)
                            .color(P.warning),
                        )
                        .on_hover_text(
                            "Live comparison with the cross-section on screen; it is \
                                        not saved as a measurement",
                        );
                        ratio_lines(ui, &x, false);
                    }
                    Err(e) => note(ui, e),
                }
            }
            if p.seen.is_none() {
                ui.add_enabled_ui(can && s.station != r, |ui| {
                    if wide(
                        ui,
                        "Confirm Contour and Compare",
                        "Confirms the contour on screen and fixes this cross-section as the \
                         target (one step)",
                    ) {
                        acts.push(Act::Fix(Seat::Seen));
                    }
                });
            }
            grid(
                ui,
                2,
                &[
                    (
                        "Find Narrowest Candidate",
                        false,
                        true,
                        "Goes to the measured cross-section where the graphed measurement is \
                         smallest, within the marked range (or the whole path if there is none). \
                         A candidate is not a diagnosis",
                        Act::Narrowest,
                    ),
                    (
                        "Track Live",
                        s.live,
                        p.seen.is_some(),
                        "A preview with the cross-section on screen next to the fixed result",
                        Act::Live,
                    ),
                    (
                        "Select Again",
                        false,
                        p.seen.is_some(),
                        "Drops the target cross-section; the reference stays",
                        Act::Reselect,
                    ),
                    (
                        "Clear",
                        false,
                        true,
                        "Drops the reference and the target cross-section",
                        Act::ClearCompare,
                    ),
                ],
                acts,
            );
            let items = [Criterion::Equivalent, Criterion::MinFeret].map(|c| {
                (
                    c.name(),
                    p.criterion == c,
                    true,
                    "Diameter criterion: the same one is applied to both cross-sections",
                    Act::Criterion(c),
                )
            });
            grid(ui, 2, &items, acts);
        });
    if let Some(c) = s.candidate() {
        note(ui, &candidate_text(s, c));
    }
    note(
        ui,
        "These are geometric ratios; they are not a diagnosis or a stenosis grade.",
    );
}

pub(super) fn candidate_text(s: &State, c: &Candidate) -> String {
    let mut t = format!(
        "Candidate: {} mm · {} {}.",
        fixed(s.s_of(c.station), 1),
        match c.kind {
            Value::Equivalent => "equivalent diameter",
            Value::Area => "area",
            Value::MinFeret => "min. Feret",
        },
        overlay::value_text(c.kind, c.value),
    );
    t += &if c.chosen {
        format!(
            " Range {}–{} mm.",
            fixed(s.s_of(c.range[0]), 1),
            fixed(s.s_of(c.range[1]), 1)
        )
    } else {
        " Range: the whole path.".to_string()
    };
    if c.missing > 0 {
        t += &format!(
            " {} cross-sections have no measurement or are estimated: the candidate does not \
             cover them.",
            c.missing
        );
    }
    if !c.flags.is_empty() {
        t += &format!(" Note: {}.", c.flags.join(", "));
    }
    t
}

fn measure(ui: &mut Ui, s: &State, acts: &mut Vec<Act>) {
    unapproved(ui, s, acts);
    busy(ui, s, acts);
    position(ui, s, acts);
    if !s.path().approved {
        return;
    }
    let l = s.lumen(s.station);
    ui.separator();
    ui.horizontal(|ui| {
        chip(ui, l.standing);
        if let Ok(m) = &l.result {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(format!(
                        "{} mm · {} mm²",
                        mm_text(m.equivalent),
                        area_text(m.area)
                    ))
                    .size(M.font_base)
                    .color(P.text),
                )
                .on_hover_text("Equivalent diameter 2·√(area/π) · area of the contour");
            });
        }
    });
    match &l.result {
        Ok(_) => {
            if l.coarse {
                warn(
                    ui,
                    "Narrower than four voxels: the measurement is approximate.",
                );
            }
            if l.dense {
                warn(
                    ui,
                    "Part of the boundary rests on calcium or bone; check it.",
                );
            }
        }
        Err(Why::Estimated) => note(
            ui,
            "No measurement is given: correct it by hand, then confirm.",
        ),
        Err(e) => warn(ui, &format!("Why? {}", e.text())),
    }
    compare(ui, s, acts);
    head(ui, "Contour");
    let (undo, redo) = s.history.can();
    let own = s.path().edits.contains_key(&s.station);
    let ok = l.result.is_ok() && l.standing != Standing::Approved;
    let tool = |t: Tool| {
        if s.tool == t {
            Act::Tool(Tool::Look)
        } else {
            Act::Tool(t)
        }
    };
    grid(
        ui,
        2,
        &[
            (
                "Confirm",
                false,
                ok,
                "Accept the contour of this cross-section",
                Act::AcceptContour,
            ),
            (
                "Back to Suggestion",
                false,
                own,
                "Remove the correction or the estimate on this cross-section. You can also \
                 correct the contour by dragging it",
                Act::Suggestion,
            ),
            (
                "Draw Freehand",
                s.tool == Tool::Freehand,
                true,
                "Draw the contour from scratch, or start and end on the contour to redraw only \
                 that part",
                tool(Tool::Freehand),
            ),
            (
                "Ellipse",
                s.tool == Tool::Ellipse,
                true,
                "Start with an ellipse, then correct it by dragging",
                tool(Tool::Ellipse),
            ),
            (
                "Suggest Boundary",
                false,
                l.result.is_err() && !own,
                "Places an estimated boundary on a cross-section that cannot be measured, from \
                 the measured cross-sections on both sides and from the image. An estimate does \
                 not count as a measurement",
                Act::Suggest,
            ),
            (
                "Show",
                s.contour,
                true,
                "Show / hide the contour (H)",
                Act::Contour,
            ),
            (
                "Undo",
                false,
                undo,
                "Undo the last step (Ctrl+Z)",
                Act::Undo,
            ),
            (
                "Redo",
                false,
                redo,
                "Redo the undone step (Ctrl+Y)",
                Act::Redo,
            ),
        ],
        acts,
    );
    let p = s.path();
    let more = egui::CollapsingHeader::new("Advanced")
        .id_salt("vessel-measure")
        .show(ui, |ui| {
            if let Ok(m) = &l.result {
                line(
                    ui,
                    "Feret min – max",
                    &format!("{} – {} mm", mm_text(m.feret_min), mm_text(m.feret_max)),
                    "The smallest width and the distance between the two farthest points",
                );
            }
            if let Some([a, b]) = p.lines.get(&s.station) {
                let d = (a[0] - b[0]).hypot(a[1] - b[1]);
                line(
                    ui,
                    "Manual diameter",
                    &format!("{} mm", mm_text(d)),
                    "The two points you drew",
                );
                if ui.small_button("Delete Manual Diameter").clicked() {
                    acts.push(Act::DropLine);
                }
            }
            grid(
                ui,
                2,
                &[
                    (
                        "Draw Diameter",
                        s.tool == Tool::Diameter,
                        true,
                        "Manual diameter between two points",
                        tool(Tool::Diameter),
                    ),
                    (
                        "Percent Graph",
                        s.percent,
                        p.reference.is_some(),
                        "Shows the graph as the percent change relative to the reference; one \
                         click brings the raw profile back",
                        Act::Percent,
                    ),
                    (
                        "Mark Here",
                        false,
                        true,
                        "End of a range. A range can also be selected by dragging with the right \
                         button on the graph",
                        Act::Mark,
                    ),
                    (
                        "Delete Markers",
                        false,
                        p.marks[0].is_some(),
                        "Removes the two markers",
                        Act::ClearMarks,
                    ),
                ],
                acts,
            );
            match s.marked_length() {
                Some(mm) => line(
                    ui,
                    "Between 1–2",
                    &format!("{} mm", fixed(mm, 1)),
                    "Length along the vessel (arc)",
                ),
                None if p.marks[0].is_some() => {
                    note(ui, "Go to the second place and mark again.");
                }
                None => {}
            }
            let items = [
                ("Diameter", Value::Equivalent),
                ("Area", Value::Area),
                ("Min.F", Value::MinFeret),
            ]
            .map(|(n, v)| (n, s.value == v, true, v.name(), Act::Value(v)));
            grid(ui, 3, &items, acts);
        });
    let at = more.header_response.rect.left_center() + egui::vec2(8.0, 0.0);
    ui.ctx()
        .data_mut(|d| d.insert_temp(place_id("Advanced"), at));
}

fn body(ui: &mut Ui, w: &VesselWindow, s: &State, acts: &mut Vec<Act>) {
    steps(ui, s);
    if !s.note.is_empty() {
        warn(ui, &s.note);
    }
    match s.page {
        Page::Way => way(ui, w, s, acts),
        Page::Section => section(ui, s, acts),
        Page::Measure => measure(ui, s, acts),
    }
}

pub(super) fn side(w: &VesselWindow, root: &mut Ui, acts: &mut Vec<Act>) {
    let frame = |margin| egui::Frame::new().fill(P.surface).inner_margin(margin);
    if w.bare {
        Panel::left("vessel-rail")
            .exact_size(30.0)
            .resizable(false)
            .frame(frame(M.space[0]))
            .show(root, |ui| {
                let state = theme::State::on(false);
                let r = theme::button(ui, None, Some("»"), Vec2::new(26.0, 30.0), state);
                if r.on_hover_text("Show panel (P)").clicked() {
                    acts.push(Act::Panel);
                }
            });
        return;
    }
    Panel::left("vessel-controls")
        .exact_size(panel_width(root.available_width()))
        .resizable(false)
        .frame(frame(M.space[3]))
        .show(root, |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(NAME)
                            .size(M.font_heading)
                            .strong()
                            .color(P.text),
                    )
                    .truncate(),
                );
                ui.label(
                    RichText::new("experimental")
                        .size(M.font_small)
                        .color(P.warning),
                )
                .on_hover_text(crate::usage::MODULE);
            });
            ui.add(
                egui::Label::new(
                    RichText::new(&w.label)
                        .size(M.font_label)
                        .color(P.text_secondary),
                )
                .truncate(),
            )
            .on_hover_text(&w.label);
            if let Some(next) = &w.offered {
                warn(
                    ui,
                    &format!(
                        "Another series is selected in the main window: {}",
                        next.label
                    ),
                );
                grid(
                    ui,
                    2,
                    &[
                        (
                            "Switch Series",
                            false,
                            true,
                            "This window opens with the other series; the paths here are kept for \
                             the session",
                            Act::Change,
                        ),
                        (
                            "Keep This Series",
                            false,
                            true,
                            "Continue with this series",
                            Act::Keep,
                        ),
                    ],
                    acts,
                );
            }
            if let (Phase::Ready, Some(s)) = (&w.phase, &w.state) {
                if s.auto {
                    note(ui, "Optimized for contrast-enhanced CT");
                } else {
                    warn(
                        ui,
                        "Not a CT with verified HU values: the path and the contours are drawn by \
                         hand.",
                    );
                }
                ui.add_space(M.space[1]);
                let has = s.track().is_some();
                grid(
                    ui,
                    3,
                    &[
                        (
                            "Path",
                            s.page == Page::Way,
                            true,
                            "Points and centerline",
                            Act::Page(Page::Way),
                        ),
                        (
                            "Compare",
                            s.page == Page::Measure,
                            has,
                            "Navigation, contour, reference and ratios",
                            Act::Page(Page::Measure),
                        ),
                        (
                            "Appearance",
                            s.page == Page::Section,
                            has,
                            "Viewing angle, CPR, source view",
                            Act::Page(Page::Section),
                        ),
                    ],
                    acts,
                );
                ui.add_space(M.space[1]);
                egui::ScrollArea::vertical()
                    .id_salt(s.page as u8)
                    .max_height((ui.available_height() - 46.0).max(40.0))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        // Room for the bar, so that it never lies on a number.
                        ui.set_max_width(ui.available_width() - 8.0);
                        body(ui, w, s, acts);
                        if !w.save.note.is_empty() {
                            ui.separator();
                            note(ui, &w.save.note);
                        }
                    });
            } else {
                note(ui, "You can start as soon as the volume is ready.");
                ui.add_space((ui.available_height() - 46.0).max(0.0));
            }
            ui.separator();
            let able = theme::State {
                enabled: w.state.is_some(),
                selected: false,
            };
            match row(
                ui,
                &[
                    (
                        Some(Icon::ImageFile),
                        "PNG",
                        able,
                        "Save the active view or the whole view as PNG (Ctrl+Shift+S)",
                    ),
                    (
                        Some(Icon::Close),
                        "Close",
                        theme::State::on(false),
                        "Close the window (Esc, Ctrl+W). The paths are kept as long as the study \
                         stays open",
                    ),
                ],
            ) {
                Some(0) => acts.push(Act::Save),
                Some(_) => acts.push(Act::Close),
                None => {}
            }
        });
}

/// Why a section has no numbers, over the picture itself.
pub(super) fn why(s: &State) -> Option<&'static str> {
    if !s.path().approved || !s.plan.inspect {
        return None;
    }
    match s.lumen(s.station).result {
        // A guess says what it is beside its own outline.
        Err(Why::Waiting | Why::Estimated) | Ok(_) => None,
        Err(e) => Some(e.text()),
    }
}
