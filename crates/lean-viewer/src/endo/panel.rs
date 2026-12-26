//! The narrow panel and the bar of the flight. They read the state and answer with commands;
//! nothing is changed here.

use egui::{Panel, RichText, Ui, Vec2};
use lean_volume::endo::Sense;
use lean_volume::endo::look::{FOV, FOV_RANGE};

use super::overlay;
use super::state::{Kind, LUNG, MEDIASTINUM, SPEEDS, State, Tip, Tool, V};
use super::work::Trouble;
use super::{EndoWindow, NAME, Phase};
use crate::icons::Icon;
use crate::slab::paint::{note, panel_width, row, warn};
use crate::theme::{self, M, P};

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Tool(Tool),
    Flip,
    Approve,
    Play(bool),
    /// Back to the start, the flight ends.
    Stop,
    Go(f64),
    /// To the next (`1`) or the previous stop or fork.
    Mark(i64),
    Speed(f64),
    Choose(usize),
    BackFork,
    Face,
    Back,
    Fov(f64),
    Light(f64),
    Warm(bool),
    Line,
    Sense(Sense),
    Window((f64, f64)),
    Follow,
    ShowTrouble,
    Undo,
    Redo,
    ClearRoute,
    Remove(usize),
    /// The view a narrow window shows.
    Tab(V),
    Panel,
    Demo,
    Change,
    Keep,
    Save,
    Close,
}

/// Where a button of this name was last drawn: the window tests press what a user would press.
pub(super) fn place_id(name: &str) -> egui::Id {
    egui::Id::unique(("endo-button", name))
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
    ui.add_space(M.space[2]);
    ui.label(RichText::new(t).size(M.font_label).strong().color(P.text));
}

fn wide(ui: &mut Ui, text: &str, tip: &str) -> bool {
    let button = theme::primary(text)
        .min_size(Vec2::new(ui.available_width(), 30.0))
        .truncate();
    let r = ui.horizontal(|ui| ui.add(button)).inner;
    pressed(ui, text, r, tip)
}

fn line(ui: &mut Ui, name: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(name)
                .size(M.font_label)
                .color(P.text_secondary),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(value).size(M.font_base).color(P.text));
        });
    });
}

fn mm(v: f64) -> String {
    format!("{v:.1}")
}

/// What to do now, in one line.
pub(super) fn step_text(s: &State) -> String {
    match (s.tool, s.doc.stops.len()) {
        (Tool::Start, _) => "Click inside the airway (trachea) in a source slice. Esc: cancel",
        (Tool::Target, _) => "Click the place to reach in a source slice. Esc: cancel",
        (Tool::Guide, _) => "Click the correct lumen: the waypoint is placed there. Esc: cancel",
        (_, 0) => "Set a start point",
        _ => "Wheel: advance · drag: look around · Space: fly-through",
    }
    .into()
}

pub(super) fn trouble_text(t: &Trouble) -> String {
    match t {
        Trouble::Apart(..) => {
            "The path could not be verified here: no connected air was found between the two \
             points. An obstruction, a very thin wall or the image quality may be the cause."
                .into()
        }
        Trouble::Memory => "Memory for the path search could not be allocated.".into(),
        Trouble::Budget(_) => {
            "The connected air is larger than the budget of one search: move the points closer \
             together or add a waypoint."
                .into()
        }
        Trouble::Start(r) => format!(
            "At this wall sensitivity the start does not count as airway. {}",
            super::state::refusal(*r)
        ),
    }
}

fn route(ui: &mut Ui, s: &State, acts: &mut Vec<Act>) {
    if let Some(t) = &s.trouble {
        warn(ui, &trouble_text(t));
        let place = t.place().is_some();
        grid(
            ui,
            2,
            &[
                (
                    "Show Problem",
                    false,
                    place,
                    "Moves the source slices to the place where the path breaks",
                    Act::ShowTrouble,
                ),
                (
                    "Add Waypoint",
                    s.tool == Tool::Guide,
                    t.leg().is_some(),
                    "Click a place in the correct lumen; the path is searched again from there. A \
                     waypoint does not bridge an impassable gap either",
                    Act::Tool(Tool::Guide),
                ),
            ],
            acts,
        );
        return;
    }
    if s.routing {
        note(ui, "Searching for a path…");
        return;
    }
    let guides = s.doc.stops.iter().filter(|x| x.kind == Kind::Guide).count();
    match s.tip {
        Tip::Proposal => {
            note(
                ui,
                &format!(
                    "Suggested route: {} mm. All of it was found inside connected air in the \
                     image and every segment was checked; {guides} waypoints were set manually. \
                     Check it in the slices.",
                    mm(s.length())
                ),
            );
            if wide(
                ui,
                "Approve Route",
                "Makes the suggested route available for the fly-through. A suggestion is only a \
                 centerline",
            ) {
                acts.push(Act::Approve);
            }
        }
        Tip::Target if s.limit() - s.s > 0.6 && !s.playing => {
            if wide(
                ui,
                "Start Fly-through",
                "Flies along the approved route to the target (Space)",
            ) {
                acts.push(Act::Play(true));
            }
        }
        Tip::Fork(i) => {
            let Some(f) = s.doc.forks.get(i) else { return };
            note(
                ui,
                &format!(
                    "Branch point: {} branches are visible. Branches are identified by number only.",
                    f.ways.len()
                ),
            );
            let names: Vec<String> = (0..f.ways.len())
                .map(|k| {
                    if f.seen[k] {
                        format!("Branch {} ✓", k + 1)
                    } else {
                        format!("Branch {}", k + 1)
                    }
                })
                .collect();
            let items: Vec<_> = names
                .iter()
                .enumerate()
                .map(|(k, n)| {
                    (
                        n.as_str(),
                        false,
                        true,
                        "Enter this branch. A marked branch was visited in this session",
                        Act::Choose(k),
                    )
                })
                .collect();
            grid(ui, 3, &items, acts);
        }
        Tip::End => {
            warn(
                ui,
                "The path could not be verified here: there is no continuation ahead that counts \
                 as airway.",
            );
        }
        Tip::Edge => note(ui, "The image ends here."),
        _ => {}
    }
}

fn camera(ui: &mut Ui, s: &State, acts: &mut Vec<Act>) {
    head(ui, "Camera");
    line(
        ui,
        "Position",
        &format!("{} / {} mm", mm(s.s), mm(s.length())),
    );
    if let Some(p) = &s.path {
        line(ui, "Lumen radius", &format!("≈ {} mm", mm(p.radius(s.s))));
    }
    if let Some(t) = s.remark() {
        note(ui, t);
    }
    grid(
        ui,
        2,
        &[
            (
                "Look Ahead",
                false,
                true,
                "Turns the view to the route direction and the default angle (R, middle button). \
                 The route is not deleted",
                Act::Face,
            ),
            (
                "Look Back",
                s.back,
                true,
                "Looks back the way you came; the direction of travel does not change (B)",
                Act::Back,
            ),
            (
                "Back to Last Branch Point",
                false,
                s.last_fork().is_some(),
                "Returns to the branch point where a branch was last selected; the other branch \
                 can then be selected",
                Act::BackFork,
            ),
            (
                "Back to Start",
                false,
                s.path.is_some(),
                "Moves the camera to the beginning of the route (Home)",
                Act::Go(0.0),
            ),
        ],
        acts,
    );
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Field of View")
                .size(M.font_label)
                .color(P.text_secondary),
        );
        let mut fov = s.fov;
        let r = ui.add(
            egui::Slider::new(&mut fov, FOV_RANGE.0..=FOV_RANGE.1)
                .step_by(1.0)
                .suffix("°"),
        );
        if r.on_hover_text("Vertical field of view (Ctrl + wheel)")
            .changed()
        {
            acts.push(Act::Fov(fov));
        }
    });
    if s.fov != FOV && choice(ui, "Default Angle", false, 120.0, "75°") {
        acts.push(Act::Fov(FOV));
    }
}

fn looks(ui: &mut Ui, s: &State, acts: &mut Vec<Act>) {
    head(ui, "Appearance");
    grid(
        ui,
        2,
        &[
            (
                "Warm tissue",
                s.warm,
                true,
                "Illustrative warm color; not the real tissue color",
                Act::Warm(true),
            ),
            (
                "Neutral gray",
                !s.warm,
                true,
                "Uncolored surface",
                Act::Warm(false),
            ),
        ],
        acts,
    );
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Light")
                .size(M.font_label)
                .color(P.text_secondary),
        );
        let mut light = s.light;
        let r = ui.add(egui::Slider::new(&mut light, 0.5..=2.5).step_by(0.1));
        if r.on_hover_text("Strength of the light at the camera: lights up distant and dark places")
            .changed()
        {
            acts.push(Act::Light(light));
        }
    });
    let mut on = s.line;
    if ui
        .checkbox(&mut on, RichText::new("Route line").size(M.font_label))
        .on_hover_text("The route ahead is drawn dashed in the endoluminal view")
        .changed()
    {
        acts.push(Act::Line);
    }
    head(ui, "Wall sensitivity");
    let items = [Sense::Low, Sense::Normal, Sense::High].map(|x| {
        (
            x.name(),
            s.sense == x,
            true,
            "The level at which air is separated from the wall. Higher: thin walls are preserved, \
             but the path may break in narrow branches. Lower: narrow branches are entered, but \
             leaks become more likely. The path is searched again after a change",
            Act::Sense(x),
        )
    });
    grid(ui, 3, &items, acts);
    if s.sense != Sense::Normal && choice(ui, "Reset Sensitivity", false, 140.0, "Normal") {
        acts.push(Act::Sense(Sense::Normal));
    }
    head(ui, "Source slices");
    grid(
        ui,
        2,
        &[
            (
                "Lung",
                s.window == LUNG,
                true,
                "Lung window (−600 / 1500)",
                Act::Window(LUNG),
            ),
            (
                "Mediastinum",
                s.window == MEDIASTINUM,
                true,
                "Mediastinum window (40 / 400)",
                Act::Window(MEDIASTINUM),
            ),
        ],
        acts,
    );
    let mut follow = s.follow;
    if ui
        .checkbox(
            &mut follow,
            RichText::new("Slices follow the camera").size(M.font_label),
        )
        .on_hover_text(
            "When off, the slices are navigated manually; the camera marker is drawn hollow when \
             it is outside the slice",
        )
        .changed()
    {
        acts.push(Act::Follow);
    }
}

fn edit(ui: &mut Ui, w: &EndoWindow, s: &State, acts: &mut Vec<Act>) {
    head(ui, "Route");
    if let Some(st) = s.start() {
        note(
            ui,
            &format!(
                "A: moved {} mm from the clicked position to the center · radius ≈ {} mm",
                mm(st.p.distance(st.clicked)),
                mm(st.radius)
            ),
        );
    }
    grid(
        ui,
        2,
        &[
            (
                "Reverse Direction",
                false,
                s.start().is_some(),
                "Looks the other way from the start; the route found so far is dropped",
                Act::Flip,
            ),
            (
                "Add Waypoint",
                s.tool == Tool::Guide,
                s.doc.stops.len() > 1,
                "Click a place the route must pass through",
                Act::Tool(Tool::Guide),
            ),
            (
                "Undo",
                false,
                s.can_undo(),
                "Undoes the last point change (Ctrl+Z)",
                Act::Undo,
            ),
            (
                "Redo",
                false,
                s.can_redo(),
                "Redoes what was undone (Ctrl+Y)",
                Act::Redo,
            ),
        ],
        acts,
    );
    let mut guide = 0;
    for (i, stop) in s.doc.stops.iter().enumerate() {
        let name = match stop.kind {
            Kind::Guide => {
                guide += 1;
                format!("Delete Waypoint {guide}")
            }
            Kind::Target => "Remove Target".to_string(),
            _ => continue,
        };
        if choice(
            ui,
            &name,
            false,
            ui.available_width(),
            "Removes the point; the path is searched again (a right-click on the point works too)",
        ) {
            acts.push(Act::Remove(i));
        }
    }
    if s.doc.stops.len() > 1
        && choice(
            ui,
            "Clear Route",
            false,
            ui.available_width(),
            "The start stays; the route found, the target and the branch selections are dropped",
        )
    {
        acts.push(Act::ClearRoute);
    }
    if w.demo.is_some()
        && choice(
            ui,
            "Place Sample Points",
            false,
            ui.available_width(),
            "In the synthetic sample: sets a start in the trachea and a target in a lower branch",
        )
    {
        acts.push(Act::Demo);
    }
}

fn body(ui: &mut Ui, w: &EndoWindow, s: &State, acts: &mut Vec<Act>) {
    grid(
        ui,
        3,
        &[
            (
                "Set Start",
                s.tool == Tool::Start,
                true,
                "Click inside the airway in a source slice: the camera is placed there",
                Act::Tool(Tool::Start),
            ),
            (
                "Set Target",
                s.tool == Tool::Target,
                s.start().is_some(),
                "Optional: click the place to reach, and a route from the camera to it is suggested",
                Act::Tool(Tool::Target),
            ),
            (
                "Navigate",
                s.tool == Tool::None && s.start().is_some(),
                s.start().is_some(),
                "Navigate without setting points: the wheel advances, dragging looks around",
                Act::Tool(Tool::None),
            ),
        ],
        acts,
    );
    note(ui, &step_text(s));
    if !s.note.is_empty() {
        warn(ui, &s.note);
    }
    route(ui, s, acts);
    if s.start().is_some() {
        camera(ui, s, acts);
        edit(ui, w, s, acts);
        looks(ui, s, acts);
    } else if w.demo.is_some()
        && choice(
            ui,
            "Place Sample Points",
            false,
            ui.available_width(),
            "In the synthetic sample: sets a start in the trachea and a target in a lower branch",
        )
    {
        acts.push(Act::Demo);
    }
}

pub(super) fn side(w: &EndoWindow, root: &mut Ui, acts: &mut Vec<Act>) {
    let frame = |margin| egui::Frame::new().fill(P.surface).inner_margin(margin);
    if w.bare {
        Panel::left("endo-rail")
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
    Panel::left("endo-controls")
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
            });
            ui.label(
                RichText::new(overlay::CAPTION)
                    .size(M.font_small)
                    .color(P.warning),
            )
            .on_hover_text(crate::usage::MODULE);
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
                            "This window opens with the other series; the route here is dropped",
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
                ui.add_space(M.space[1]);
                egui::ScrollArea::vertical()
                    .max_height((ui.available_height() - 46.0).max(40.0))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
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
                        "Save the endoluminal view or all views as PNG (Ctrl+Shift+S)",
                    ),
                    (
                        Some(Icon::Close),
                        "Close",
                        theme::State::on(false),
                        "Close window (Esc, Ctrl+W)",
                    ),
                ],
            ) {
                Some(0) => acts.push(Act::Save),
                Some(_) => acts.push(Act::Close),
                None => {}
            }
        });
}

/// The bar of the flight under the pictures, and the tabs of a narrow window above them.
pub(super) fn bars(w: &EndoWindow, root: &mut Ui, acts: &mut Vec<Act>) {
    let Some(s) = &w.state else { return };
    let frame = egui::Frame::new().fill(P.surface).inner_margin(M.space[1]);
    if w.narrow {
        Panel::top("endo-tabs")
            .resizable(false)
            .frame(frame)
            .show(root, |ui| {
                ui.horizontal(|ui| {
                    for v in V::ALL {
                        if choice(ui, v.name(), s.tab == v, 84.0, "Show this view") {
                            acts.push(Act::Tab(v));
                        }
                    }
                });
            });
    }
    Panel::bottom("endo-player")
        .resizable(false)
        .frame(frame)
        .show(root, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = M.space[0];
                let has = theme::State {
                    enabled: s.path.is_some(),
                    selected: false,
                };
                let size = Vec2::new(30.0, 28.0);
                let mut icon = |ui: &mut Ui, name: &str, icon: Icon, tip: &str, act: Act| {
                    let r = theme::button(ui, Some(icon), None, size, has);
                    if pressed(ui, name, r, tip) {
                        acts.push(act);
                    }
                };
                icon(
                    ui,
                    "media-first",
                    Icon::MediaFirst,
                    "To Start (Home)",
                    Act::Go(0.0),
                );
                icon(
                    ui,
                    "media-prev",
                    Icon::MediaPrev,
                    "Previous stop or branch point",
                    Act::Mark(-1),
                );
                if s.playing {
                    icon(
                        ui,
                        "media-play",
                        Icon::MediaPause,
                        "Pause: the camera stays in place (Space)",
                        Act::Play(false),
                    );
                } else {
                    icon(
                        ui,
                        "media-play",
                        Icon::MediaPlay,
                        "Fly: advances along the route at constant speed (Space)",
                        Act::Play(true),
                    );
                }
                icon(
                    ui,
                    "media-stop",
                    Icon::MediaStop,
                    "Stop and return to the start",
                    Act::Stop,
                );
                icon(
                    ui,
                    "media-next",
                    Icon::MediaNext,
                    "Next stop or branch point",
                    Act::Mark(1),
                );
                icon(
                    ui,
                    "media-last",
                    Icon::MediaLast,
                    "To End (End)",
                    Act::Go(f64::MAX),
                );
                ui.add_space(M.space[1]);
                for v in SPEEDS {
                    let name = format!("{v:.0}");
                    if choice(ui, &name, s.speed == v, 26.0, "Fly-through speed, mm/s") {
                        acts.push(Act::Speed(v));
                    }
                }
                ui.label(
                    RichText::new("mm/s")
                        .size(M.font_small)
                        .color(P.text_secondary),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{} / {} mm", mm(s.s), mm(s.length())))
                            .size(M.font_base)
                            .color(P.text),
                    )
                    .on_hover_text("Position of the camera along the route / length of the route");
                });
            });
            let (rect, r) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), 34.0),
                egui::Sense::click_and_drag(),
            );
            ui.ctx()
                .data_mut(|d| d.insert_temp(place_id("strip"), rect));
            overlay::strip(s, ui.painter(), rect);
            if (r.clicked() || r.dragged())
                && let Some(at) = r.interact_pointer_pos()
            {
                acts.push(Act::Go(overlay::strip_s(s, rect, at.x)));
            }
            r.on_hover_text("Lumen width along the route. Click or drag: the camera goes there");
        });
}
