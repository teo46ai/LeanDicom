//! The compact control panel of the Cinematic Render window and the labels of its picture. The
//! panel edits a copy of the settings; what is written over the picture belongs to the picture that
//! is shown.

use egui::{Align2, Color32, FontId, Panel, RichText, Sense, Stroke, Ui, Vec2};
use lean_volume::cinematic::{Look, Rig};
use lean_volume::dvr::MAX_CUTS;
use lean_volume::orbit::{Angles, MAX_FOV};

use super::view::{CineView, Key, OBLIQUE, Quality, SLOTS, Settings};
use super::{CineWindow, NAME, Phase};
use crate::icons::Icon;
use crate::slab::paint::{
    identity_plates, note, outline_shape, panel_width, plate, row, title_at, warn,
};
use crate::slab::state::SeriesKind;
use crate::theme::{self, M, P, State};

#[derive(Clone, PartialEq)]
pub enum Act {
    Set(Box<Settings>),
    Choose(Look),
    /// The chosen preset as delivered: material, light, exposure. The view stays.
    Restore,
    /// Exactly these angles; the turning point keeps its place.
    Point(Angles),
    /// A free turn, in logical pixels of a drag.
    Orbit(f64, f64),
    Roll(f64),
    /// Levels the picture; `true`: and holds it upright.
    Level(bool),
    Gain(f64),
    Zoom(f64),
    Lens(f64),
    Fit,
    /// The camera alone.
    ResetCamera,
    /// The next click chooses the turning point.
    Pick,
    CentrePivot,
    /// Places for views: store (with the look), recall, clear.
    Store(usize, bool),
    Call(usize),
    Forget(usize),
    WholeSlots,
    Page(Page),
    Step(f64),
    Cube,
    /// Camera, slab and cuts. The look stays.
    Reset,
    /// Remember the present view, and come back to it.
    Keep,
    Recall,
    Arm(bool),
    Undo,
    Clear,
    Save,
    CancelSave,
    Panel,
    Advanced,
    Close,
}

pub fn look_name(l: Look) -> &'static str {
    match l {
        Look::General => "General CT",
        Look::Bone => "Bone",
        Look::Muscle => "Muscle / Tissue",
        Look::Vessel => "Vessels",
        Look::Skin => "Skin / Surface",
        Look::Signal => "Signal",
    }
}

fn look_tip(l: Look) -> &'static str {
    match l {
        Look::General => {
            "Balanced: opaque bone and contrast, semi-transparent soft tissue, \
                          transparent fat"
        }
        Look::Bone => "Bone and calcium. Contrast agent of the same density is visible too",
        Look::Muscle => "Muscle and organ surfaces; fat is hidden, bone is visible",
        Look::Vessel => {
            "The value range of contrast-enhanced vessels is red. No segmentation is performed: \
             thin bone of the same density may appear in this color too"
        }
        Look::Skin => "Outer surface",
        Look::Signal => "Signal intensity relative to the series window; no HU and no tissue names",
    }
}

/// Screen colors of the swatch on a preset card: lit side, shaded side.
fn swatch(l: Look) -> [Color32; 2] {
    let c = Color32::from_rgb;
    match l {
        Look::General => [c(238, 214, 178), c(150, 62, 46)],
        Look::Bone => [c(243, 229, 199), c(140, 120, 88)],
        Look::Muscle => [c(214, 104, 80), c(110, 34, 26)],
        Look::Vessel => [c(236, 74, 54), c(112, 20, 16)],
        Look::Skin => [c(244, 196, 164), c(150, 98, 74)],
        Look::Signal => [c(226, 224, 216), c(92, 96, 104)],
    }
}

/// A lit ball in the preset's colors.
fn ball(painter: &egui::Painter, centre: egui::Pos2, radius: f32, [lit, dark]: [Color32; 2]) {
    const STEPS: usize = 7;
    for i in 0..STEPS {
        let t = i as f32 / (STEPS - 1) as f32;
        let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t) as u8;
        let colour = Color32::from_rgb(
            mix(dark.r(), lit.r()),
            mix(dark.g(), lit.g()),
            mix(dark.b(), lit.b()),
        );
        let shift = Vec2::new(-0.30, -0.34) * radius * t;
        painter.circle_filled(centre + shift, radius * (1.0 - 0.78 * t), colour);
    }
}

/// Preset cards. The whole rectangle is one click target.
fn cards(ui: &mut Ui, looks: &[Look], now: Look, acts: &mut Vec<Act>) {
    let gap = M.space[1];
    let width = (ui.available_width() - gap) / 2.0;
    for pair in looks.chunks(2) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for &l in pair {
                let (rect, r) = ui.allocate_exact_size(Vec2::new(width, 38.0), Sense::click());
                let r = r
                    .on_hover_text(look_tip(l))
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                r.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::Button, true, l == now, look_name(l))
                });
                let (on, over) = (l == now, r.hovered() || r.has_focus());
                let p = ui.painter();
                p.rect_filled(
                    rect,
                    M.radius_md,
                    if on || over { P.raised } else { P.surface },
                );
                p.rect_stroke(
                    rect,
                    M.radius_md,
                    Stroke::new(
                        if on { 2.0 } else { 1.0 },
                        if on || over { P.active } else { P.border },
                    ),
                    egui::StrokeKind::Inside,
                );
                ball(
                    p,
                    egui::pos2(rect.left() + 20.0, rect.center().y),
                    11.0,
                    swatch(l),
                );
                // The part before " / " when the whole name does not fit.
                let font = FontId::proportional(M.font_base);
                let room = rect.width() - 37.0 - 5.0;
                let lay = |t: &str| p.layout_no_wrap(t.to_string(), font.clone(), P.text);
                let mut galley = lay(look_name(l));
                if galley.size().x > room {
                    galley = lay(look_name(l).split(" / ").next().unwrap_or_default());
                }
                let at = egui::pos2(rect.left() + 37.0, rect.center().y - galley.size().y / 2.0);
                p.galley(at, galley, P.text);
                if r.clicked() {
                    acts.push(Act::Choose(l));
                }
            }
        });
    }
}

/// A name at the left edge of its own column.
fn caption(ui: &mut Ui, name: &str, width: f32, colour: Color32) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::new(width, 18.0), Sense::click());
    ui.painter().with_clip_rect(rect).text(
        rect.left_center(),
        Align2::LEFT_CENTER,
        name,
        FontId::proportional(M.font_label),
        colour,
    );
    r
}

/// Name, slider and value on one line; double click on the name gives the default back.
#[allow(clippy::too_many_arguments)]
fn dial(
    ui: &mut Ui,
    name: &str,
    tip: &str,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    default: f64,
    digits: usize,
    logarithmic: bool,
) {
    ui.horizontal(|ui| {
        let label =
            caption(ui, name, 74.0, P.text).on_hover_text(format!("{tip}\nDouble-click: default"));
        ui.spacing_mut().slider_width = (ui.available_width() - 56.0).max(50.0);
        ui.add(
            egui::Slider::new(value, range)
                .fixed_decimals(digits)
                .logarithmic(logarithmic),
        )
        .on_hover_text(tip);
        if label.double_clicked() {
            *value = default;
        }
    });
}

/// The lamp seen from the viewer: the middle is light from the camera, the edge light from the
/// side. The ring outside it holds lamps behind the object.
fn lamp(ui: &mut Ui, key: &mut [f64; 3]) {
    const RADIUS: f32 = 38.0;
    const OUTER: f32 = 50.0;
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(OUTER * 2.0 + 2.0), Sense::click_and_drag());
    let r = r.on_hover_text(
        "The direction the light comes from: drag it. Does not rotate the camera. Center: from \
         the camera, edge: from the side, outer ring: from behind",
    );
    let c = rect.center();
    if let Some(p) = r
        .interact_pointer_pos()
        .filter(|_| r.is_pointer_button_down_on())
    {
        let d = p - c;
        let far = f64::from(d.length()).min(f64::from(OUTER));
        // Angle from the viewer: 90° on the disk's edge, 145° on the outer ring.
        let angle = if far <= f64::from(RADIUS) {
            (far / f64::from(RADIUS)).asin()
        } else {
            let part = (far - f64::from(RADIUS)) / f64::from(OUTER - RADIUS);
            (90.0 + 55.0 * part).to_radians()
        };
        let u = if d.length() > 0.5 {
            d.normalized()
        } else {
            Vec2::ZERO
        };
        *key = [
            f64::from(u.x) * angle.sin(),
            f64::from(-u.y) * angle.sin(),
            angle.cos(),
        ];
    }
    let p = ui.painter();
    p.circle_filled(c, OUTER, P.surface);
    p.circle_stroke(c, OUTER, Stroke::new(1.0, P.border_subtle));
    // A ball lit from the chosen direction.
    let side = Vec2::new(key[0] as f32, -key[1] as f32);
    let shade = |v: f32| {
        let v = (v.clamp(0.0, 1.0) * 190.0 + 34.0) as u8;
        Color32::from_rgb(v, v, (f32::from(v) * 0.94) as u8)
    };
    const RINGS: usize = 9;
    const TURNS: usize = 36;
    let mut mesh = egui::Mesh::default();
    for i in 0..=RINGS {
        let rho = i as f32 / RINGS as f32;
        let z = (1.0 - rho * rho).max(0.0).sqrt();
        for k in 0..TURNS {
            let a = k as f32 / TURNS as f32 * std::f32::consts::TAU;
            let n = Vec2::new(a.cos(), a.sin()) * rho;
            let lit = n.x * side.x + n.y * side.y + z * key[2] as f32;
            mesh.colored_vertex(c + n * RADIUS, shade(lit.max(0.0) * 0.9 + 0.06));
        }
    }
    for i in 0..RINGS {
        for k in 0..TURNS {
            let at = |i: usize, k: usize| (i * TURNS + k % TURNS) as u32;
            mesh.add_triangle(at(i, k), at(i, k + 1), at(i + 1, k));
            mesh.add_triangle(at(i, k + 1), at(i + 1, k + 1), at(i + 1, k));
        }
    }
    p.add(egui::Shape::mesh(mesh));
    p.circle_stroke(
        c,
        RADIUS,
        Stroke::new(1.0, if r.hovered() { P.active } else { P.border }),
    );
    let reach = if key[2] >= 0.0 {
        side * RADIUS
    } else {
        let angle = key[2].clamp(-1.0, 1.0).acos().to_degrees() as f32;
        let part = ((angle - 90.0) / 55.0).clamp(0.0, 1.0);
        let along = if side.length() > 1e-3 {
            side.normalized()
        } else {
            Vec2::new(0.0, -1.0)
        };
        along * (RADIUS + (OUTER - RADIUS) * part)
    };
    p.circle_filled(c + reach, 6.0, P.accent);
    p.circle_stroke(c + reach, 6.0, Stroke::new(1.5, P.bg));
}

fn rig_name(r: Rig) -> &'static str {
    match r {
        Rig::Studio => "Studio",
        Rig::Side => "Side",
        Rig::Top => "Top",
        Rig::Back => "Back",
    }
}

fn choice(ui: &mut Ui, name: &str, on: bool, width: f32, tip: &str) -> bool {
    ui.add(
        egui::Button::new(RichText::new(name).size(M.font_label))
            .selected(on)
            .min_size(Vec2::new(width, 24.0))
            .truncate(),
    )
    .on_hover_text(tip)
    .clicked()
}

/// Ready arrangements and what the light is attached to, two columns of `w`.
fn rigs(ui: &mut Ui, s: &mut Settings, w: f32) {
    ui.spacing_mut().item_spacing = Vec2::splat(M.space[1]);
    for pair in Rig::ALL.chunks(2) {
        ui.horizontal(|ui| {
            for &r in pair {
                let own = r.light();
                let on = s.light.key == own.key && s.light.key_power == own.key_power;
                if choice(ui, rig_name(r), on, w, "Light preset") {
                    // A new arrangement keeps what the light is attached to.
                    s.light = lean_volume::cinematic::Light {
                        fixed: s.light.fixed,
                        ..own
                    };
                }
            }
        });
    }
    let with_camera = s.light.fixed.is_none();
    let name = if with_camera {
        "Light: follows camera"
    } else {
        "Light: fixed to patient"
    };
    if choice(
        ui,
        name,
        !with_camera,
        w * 2.0 + M.space[1],
        "Follows camera: the light keeps coming from the same place on screen as you \
         rotate.\nFixed to patient: the light stays put relative to the patient, so shadows stay \
         in place on the surface as you rotate.",
    ) {
        let camera = s.camera;
        s.light.attach(!with_camera, &camera);
    }
}

/// The lamp as it falls on the present view: a light fixed in the patient moves on the ball when
/// the camera turns.
fn lamp_in_view(ui: &mut Ui, s: &mut Settings) {
    let seen = s.light.seen(&s.camera);
    let mut to = seen;
    lamp(ui, &mut to);
    if to != seen {
        let camera = s.camera;
        s.light.aim_seen(&camera, to);
    }
}

fn light(ui: &mut Ui, s: &mut Settings) {
    let wide = ui.available_width();
    // Beside the lamp when both buttons of a pair keep their names, else under it.
    if wide >= 232.0 {
        ui.horizontal(|ui| {
            lamp_in_view(ui, s);
            ui.vertical(|ui| rigs(ui, s, (wide - 114.0) / 2.0 - M.space[1]));
        });
    } else {
        ui.vertical_centered(|ui| lamp_in_view(ui, s));
        rigs(ui, s, (wide - M.space[1]) / 2.0);
    }
    let own = Rig::Studio.light();
    dial(
        ui,
        "Shadow",
        "Shadow softness: the size of the light source",
        &mut s.light.softness,
        0.0..=0.6,
        own.softness,
        2,
        false,
    );
}

fn advanced(ui: &mut Ui, view: &CineView, s: &mut Settings, hu: bool) {
    let own = Rig::Studio.light();
    for (name, tip, value, range, default) in [
        (
            "Key light",
            "Strength of the key light",
            &mut s.light.key_power,
            0.0..=10.0,
            own.key_power,
        ),
        (
            "Rim light",
            "A thin rim light from behind",
            &mut s.light.rim_power,
            0.0..=5.0,
            own.rim_power,
        ),
        (
            "Fill",
            "Weak light from all directions: how light the shadows are",
            &mut s.light.fill,
            0.0..=2.0,
            own.fill,
        ),
        (
            "Contrast",
            "Display conversion only; the computation does not restart",
            &mut s.tone.contrast,
            0.6..=1.6,
            1.0,
        ),
        (
            "Saturation",
            "Display conversion only; the computation does not restart",
            &mut s.tone.saturation,
            0.0..=1.6,
            1.0,
        ),
        (
            "Surface",
            "Makes density boundaries behave like a surface instead of a cloud",
            &mut s.material.surface,
            0.0..=3.0,
            1.0,
        ),
        (
            "Gloss",
            "Highlights on the surface",
            &mut s.material.gloss,
            0.0..=2.5,
            1.0,
        ),
    ] {
        dial(ui, name, tip, value, range, default, 2, false);
    }
    let (low, high) = view.volume().map_or((-1024.0, 3071.0), |v| v.range);
    for (limit, name, start) in [
        (&mut s.material.lower, "Hide below", low),
        (&mut s.material.upper, "Hide above", high),
    ] {
        ui.horizontal(|ui| {
            let mut on = limit.is_some();
            ui.checkbox(&mut on, name);
            let mut v = limit.unwrap_or(start);
            let field = egui::DragValue::new(&mut v)
                .range(low..=high)
                .speed(((high - low) / 800.0).max(0.01))
                .max_decimals(0)
                .suffix(if hu { " HU" } else { "" });
            ui.add_enabled(on, field);
            *limit = on.then_some(v);
        });
    }
    if let (Some(a), Some(b)) = (s.material.lower, s.material.upper)
        && a > b
    {
        warn(
            ui,
            "The lower limit is above the upper one: no value is visible.",
        );
    }
    ui.checkbox(&mut s.tone.denoise, "Noise reduction")
        .on_hover_text(
            "An edge-preserving filter while samples accumulate; never applied after 384 samples",
        );
    ui.checkbox(&mut s.steady, "Constant quality in motion")
        .on_hover_text("4 samples per frame while rotating: calmer, slower");
}

fn slab(ui: &mut Ui, view: &CineView, s: &mut Settings) {
    ui.checkbox(&mut s.slab.full, "Whole model").on_hover_text(
        "When off, a slab along the viewing direction: Ctrl+Shift+left drag \
                        changes the thickness",
    );
    let Some(grid) = view.volume().map(|v| v.grid).filter(|_| !s.slab.full) else {
        return;
    };
    let ahead = s.camera.forward();
    let (half, least) = (grid.half_depth(ahead), grid.step_along(ahead));
    let mut mm = s.slab.thickness;
    dial(
        ui,
        "Thickness",
        "Slab thickness, mm",
        &mut mm,
        least..=2.0 * half,
        lean_volume::dvr::SLAB_DEFAULT_MM,
        0,
        true,
    );
    if mm != s.slab.thickness {
        s.slab.set_thickness(&grid, ahead, mm);
    }
    let before = s.slab.offset(&grid, ahead);
    let mut offset = before;
    dial(
        ui,
        "Position",
        "Position along the viewing direction, mm (Shift+wheel)",
        &mut offset,
        -half..=half,
        0.0,
        0,
        false,
    );
    if offset != before {
        s.slab.move_to(&grid, ahead, offset);
    }
}

/// The pages of the panel.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Page {
    #[default]
    Look,
    Camera,
    Light,
    Cut,
}

impl Page {
    pub const ALL: [(Page, &'static str, &'static str); 4] = [
        (
            Page::Look,
            "Appearance",
            "Presets, opacity, exposure and quality",
        ),
        (
            Page::Camera,
            "Camera",
            "View, angles, center of rotation and saved views",
        ),
        (
            Page::Light,
            "Light",
            "Light direction and shadow; does not change the camera",
        ),
        (Page::Cut, "Slab", "Slab thickness and cuts"),
    ];
}

fn pages(ui: &mut Ui, now: Page, acts: &mut Vec<Act>) {
    let gap = M.space[0];
    let wide = ui.available_width();
    // Two rows when four names do not fit.
    let across = if wide >= 232.0 { 4 } else { 2 };
    let width = (wide - gap * (across as f32 - 1.0)) / across as f32;
    ui.add_space(M.space[1]);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(gap);
        ui.spacing_mut().button_padding.x = 2.0;
        for some in Page::ALL.chunks(across) {
            ui.horizontal(|ui| {
                for &(page, name, tip) in some {
                    if choice(ui, name, page == now, width, tip) {
                        acts.push(Act::Page(page));
                    }
                }
            });
        }
    });
}

fn look_page(ui: &mut Ui, w: &CineWindow, view: &CineView, s: &mut Settings, acts: &mut Vec<Act>) {
    let hu = w.verified_hu();
    theme::section(ui, "Preset");
    if hu {
        cards(ui, &Look::CT, s.material.look, acts);
    } else {
        cards(ui, &[Look::Signal], s.material.look, acts);
        note(
            ui,
            if w.kind == SeriesKind::UnverifiedCt {
                "HU not verified: CT presets are off, and colors show signal strength only."
            } else {
                "Not CT: colors show signal strength only, not tissue names."
            },
        );
    }
    let changed = s.material
        != lean_volume::cinematic::Material::of(s.material.look, s.material.window)
        || s.light != Rig::Studio.light()
        || s.tone != Default::default();
    if ui
        .add_enabled(
            changed,
            egui::Button::new(RichText::new("Reset Appearance").size(M.font_label))
                .min_size(Vec2::new(ui.available_width(), 24.0)),
        )
        .on_hover_text(
            "Color, opacity, light and pose of the selected preset; camera and cuts \
                        stay",
        )
        .clicked()
    {
        acts.push(Act::Restore);
    }
    ui.add_space(M.space[1]);
    dial(
        ui,
        "Opacity",
        "How far light travels into the tissue",
        &mut s.material.opacity,
        0.1..=5.0,
        1.0,
        2,
        true,
    );
    let span = if s.material.look == Look::Signal {
        (s.material.window.1 - s.material.window.0).max(1.0)
    } else {
        400.0
    };
    dial(
        ui,
        if hu { "Density HU" } else { "Density" },
        "Shifts the visible value range",
        &mut s.material.shift,
        -span..=span,
        0.0,
        0,
        false,
    );
    dial(
        ui,
        "Exposure",
        "Display conversion only; the computation does not restart",
        &mut s.tone.exposure,
        -2.5..=2.5,
        0.0,
        2,
        false,
    );
    theme::section(ui, "Quality");
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = M.space[1];
        let width = (ui.available_width() - 2.0 * M.space[1]) / 3.0;
        for q in Quality::ALL {
            let tip = format!("{} samples per pixel once it stops", q.samples());
            if choice(ui, q.name(), s.quality == q, width, &tip) {
                s.quality = q;
            }
        }
    });
    ui.add_space(M.space[2]);
    if choice(
        ui,
        if w.advanced {
            "Hide Advanced Settings"
        } else {
            "Advanced Settings…"
        },
        w.advanced,
        ui.available_width(),
        "Light strengths, contrast, surface, value limits",
    ) {
        acts.push(Act::Advanced);
    }
    if w.advanced {
        advanced(ui, view, s, hu);
    }
}

fn cut_page(ui: &mut Ui, view: &CineView, s: &mut Settings, acts: &mut Vec<Act>) {
    theme::section(ui, "Slab and cuts");
    slab(ui, view, s);
    let full = view.cuts() >= MAX_CUTS;
    let arm = |keep: bool| State {
        enabled: !full,
        selected: view.armed == Some(keep),
    };
    match row(
        ui,
        &[
            (
                Some(Icon::SelectionRemove),
                "Remove",
                arm(false),
                "Alt + left drag: the inside of the outline is hidden, and its shadow goes too",
            ),
            (
                Some(Icon::SelectionKeep),
                "Keep",
                arm(true),
                "Shift + left drag: the outside of the outline is hidden",
            ),
        ],
    ) {
        Some(0) => acts.push(Act::Arm(false)),
        Some(_) => acts.push(Act::Arm(true)),
        None => {}
    }
    let any = State {
        enabled: view.cuts() > 0,
        selected: false,
    };
    match row(
        ui,
        &[
            (Some(Icon::Undo), "Undo", any, "Undo the last cut"),
            (Some(Icon::Erase), "Clear", any, "Remove all cuts"),
        ],
    ) {
        Some(0) => acts.push(Act::Undo),
        Some(_) => acts.push(Act::Clear),
        None => {}
    }
    if view.cuts() > 0 {
        note(
            ui,
            &format!("{}/{MAX_CUTS} cuts · this window only", view.cuts()),
        );
    }
}

/// Degrees or percent as typed: comma or point, any minus sign, the unit is optional.
pub(super) fn number(text: &str) -> Option<f64> {
    let t: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '°' | '%'))
        .map(|c| match c {
            ',' => '.',
            '\u{2212}' | '\u{2013}' => '-',
            c => c,
        })
        .collect();
    t.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn degrees(v: f64) -> String {
    // No "-0.0".
    let v = if v.abs() < 0.05 { 0.0 } else { v };
    format!("{v:.1}°")
}

/// A number that is typed or dragged. The value comes back only when what is written changed, so
/// neither focus nor rounding moves the camera.
fn field(
    ui: &mut Ui,
    value: f64,
    range: std::ops::RangeInclusive<f64>,
    speed: f64,
    write: fn(f64) -> String,
    (width, tip): (f32, &str),
) -> Option<f64> {
    let mut v = value;
    ui.add_sized(
        Vec2::new(width, 24.0),
        egui::DragValue::new(&mut v)
            .range(range)
            .speed(speed)
            .update_while_editing(false)
            .custom_formatter(move |v, _| write(v))
            .custom_parser(number),
    )
    .on_hover_text(tip);
    (write(v) != write(value)).then_some(v)
}

/// Under this id lies the middle of the field of an angle, for the window test.
pub(super) fn field_id(name: &str) -> egui::Id {
    egui::Id::unique(("cinematic-angle", name.to_owned()))
}

const STEPS: [f64; 3] = [1.0, 5.0, 15.0];

/// One angle: its name, a step down, the value, a step up.
fn angle(ui: &mut Ui, name: &str, tip: &str, value: f64, limit: f64, step: f64) -> Option<f64> {
    let mut to = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = M.space[0];
        caption(ui, name, 64.0, P.text).on_hover_text(tip);
        let wide = (ui.available_width() - 2.0 * (26.0 + M.space[0])).max(50.0);
        if choice(ui, "−", false, 26.0, &format!("Decrease by {step:.0}°")) {
            to = Some(value - step);
        }
        // Past the half turn the azimuth goes on from the other side.
        let range = if limit > 90.0 {
            -720.0..=720.0
        } else {
            -limit..=limit
        };
        let at = ui.cursor().min + egui::vec2(wide / 2.0, 12.0);
        ui.data_mut(|d| d.insert_temp(field_id(name), at));
        if let Some(v) = field(ui, value, range, 0.25, degrees, (wide, tip)) {
            to = Some(v);
        }
        if choice(ui, "+", false, 26.0, &format!("Increase by {step:.0}°")) {
            to = Some(value + step);
        }
    });
    to
}

fn grid_of(ui: &mut Ui, across: usize, count: usize, mut cell: impl FnMut(&mut Ui, usize, f32)) {
    let gap = M.space[1];
    let width = (ui.available_width() - gap * (across as f32 - 1.0)) / across as f32;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(gap);
        for first in (0..count).step_by(across) {
            ui.horizontal(|ui| {
                for i in first..(first + across).min(count) {
                    cell(ui, i, width);
                }
            });
        }
    });
}

fn camera_page(ui: &mut Ui, w: &CineWindow, view: &CineView, acts: &mut Vec<Act>) {
    let now = view.angles();
    let close = |a: &Angles| {
        (a.azimuth - now.azimuth).abs() < 0.05
            && (a.elevation - now.elevation).abs() < 0.05
            && now.roll.abs() < 0.05
    };
    theme::section(ui, "View");
    const VIEWS: [(&str, f64, f64, &str); 12] = [
        ("Front", 0.0, 0.0, "Camera in front of the patient"),
        ("Back", 180.0, 0.0, "Camera behind the patient"),
        ("Top", 0.0, 90.0, "Camera at the head end, looking down"),
        ("Right", 90.0, 0.0, "Camera on the patient's right"),
        ("Left", -90.0, 0.0, "Camera on the patient's left"),
        ("Bottom", 0.0, -90.0, "Camera at the feet end, looking up"),
        (
            "Right Front",
            45.0,
            0.0,
            "From the patient's right front, 45°",
        ),
        (
            "Left Front",
            -45.0,
            0.0,
            "From the patient's left front, 45°",
        ),
        (
            "Oblique",
            OBLIQUE.0,
            OBLIQUE.1,
            "From the patient's right front and above: 35° / 20°",
        ),
        (
            "Right Back",
            135.0,
            0.0,
            "From the patient's right back, 45°",
        ),
        (
            "Left Back",
            -135.0,
            0.0,
            "From the patient's left back, 45°",
        ),
        ("Level", f64::NAN, 0.0, "Resets only the image tilt (roll)"),
    ];
    grid_of(ui, 3, VIEWS.len(), |ui, i, width| {
        let (name, a, e, tip) = VIEWS[i];
        if a.is_nan() {
            if choice(ui, name, false, width, tip) {
                acts.push(Act::Level(view.upright));
            }
            return;
        }
        let to = Angles::new(a, e, 0.0);
        if choice(ui, name, close(&to), width, tip) {
            acts.push(Act::Point(to));
        }
    });
    ui.add_space(M.space[1]);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = M.space[1];
        caption(ui, "Zoom", 52.0, P.text);
        let percent = |v: f64| format!("{v:.0}%");
        let zoom = view.settings.camera.zoom * 100.0;
        let tip = "Zoom; 100% fits the whole volume (wheel)";
        let wide = (ui.available_width() - 112.0 - M.space[1]).max(50.0);
        if let Some(v) = field(ui, zoom, 20.0..=2000.0, 1.0, percent, (wide, tip)) {
            acts.push(Act::Zoom(v / 100.0));
        }
        if choice(
            ui,
            "Fit to Window",
            false,
            112.0,
            "Zoom and pan (double-click)",
        ) {
            acts.push(Act::Fit);
        }
    });
    grid_of(ui, 2, 2, |ui, i, width| {
        if i == 0 {
            let tip = "Angles, zoom, pan and center of rotation. Light, appearance, slab and cuts \
                       stay";
            if choice(ui, "Reset Camera", false, width, tip) {
                acts.push(Act::ResetCamera);
            }
        } else if choice(
            ui,
            if width < 116.0 {
                "All (R)"
            } else {
                "Reset All (R)"
            },
            false,
            width,
            "Camera, slab and CUTS are reset; appearance and light stay",
        ) {
            acts.push(Act::Reset);
        }
    });

    theme::section(ui, "Fine adjustment");
    let step = w.step;
    grid_of(ui, 3, 3, |ui, i, width| {
        let name = format!("{:.0}°", STEPS[i]);
        if choice(
            ui,
            &name,
            step == STEPS[i],
            width,
            "Step of the − and + buttons",
        ) {
            acts.push(Act::Step(STEPS[i]));
        }
    });
    let mut to = now;
    if let Some(v) = angle(
        ui,
        "Horizontal",
        "Position of the camera around the patient. 0°: front, + towards the patient's right, − \
         towards the left, 180°: back",
        now.azimuth,
        180.0,
        step,
    ) {
        to.azimuth = v;
    }
    if let Some(v) = angle(
        ui,
        "Vertical",
        "+ looks from above, − from below; ±90° is straight from the top and the bottom",
        now.elevation,
        90.0,
        step,
    ) {
        to.elevation = v.clamp(-90.0, 90.0);
    }
    if let Some(v) = angle(
        ui,
        "Roll",
        "Rotation of the image in its own plane; + is clockwise",
        now.roll,
        180.0,
        step,
    ) {
        to.roll = v;
    }
    if to != now {
        acts.push(Act::Point(to));
    }
    grid_of(ui, 2, 2, |ui, i, width| {
        let (name, by) = [("90° Left", -90.0), ("90° Right", 90.0)][i];
        if choice(ui, name, false, width, "Turn the image in its plane") {
            acts.push(Act::Roll(by));
        }
    });
    let mut upright = view.upright;
    ui.checkbox(&mut upright, "Keep Upright").on_hover_text(
        "While rotating, the patient's long axis stays upright on screen; rotation stops straight \
         above and below",
    );
    if upright != view.upright {
        acts.push(Act::Level(upright));
    }
    let mut gain = view.gain;
    dial(
        ui,
        "Sensitivity",
        "Mouse rotation speed; a quarter of it while Ctrl is held",
        &mut gain,
        0.1..=2.0,
        1.0,
        2,
        true,
    );
    if gain != view.gain {
        acts.push(Act::Gain(gain));
    }

    theme::section(ui, "Center of rotation");
    match row(
        ui,
        &[
            (
                None,
                if view.picking {
                    "Click…"
                } else {
                    "Pick Center"
                },
                State {
                    enabled: true,
                    selected: view.picking,
                },
                "Click somewhere in the image: the camera rotates around it. It is a visual \
                 pivot, not a measurement",
            ),
            (
                None,
                "Volume Center",
                State {
                    enabled: view.pivot().is_some(),
                    selected: false,
                },
                "Moves the center of rotation back to the middle of the volume",
            ),
        ],
    ) {
        Some(0) => acts.push(Act::Pick),
        Some(_) => acts.push(Act::CentrePivot),
        None => {}
    }

    theme::section(ui, "Saved views");
    grid_of(ui, 2, SLOTS, |ui, i, width| {
        slot(ui, i, width, view, w.whole_slots, acts);
    });
    let mut whole = w.whole_slots;
    ui.checkbox(&mut whole, "Save with appearance")
        .on_hover_text(
            "On: light, slab and appearance are saved too. Off: camera only. Cuts are never saved",
        );
    if whole != w.whole_slots {
        acts.push(Act::WholeSlots);
    }
    let kept = State {
        enabled: view.has_kept(),
        selected: false,
    };
    match row(
        ui,
        &[
            (
                None,
                "Store",
                State::on(false),
                "A one-step backup: camera, slab, appearance and light",
            ),
            (
                None,
                "Recall",
                kept,
                "Return to the last view stored with \"Store\"",
            ),
        ],
    ) {
        Some(0) => acts.push(Act::Keep),
        Some(_) => acts.push(Act::Recall),
        None => {}
    }

    theme::section(ui, "Projection");
    let fov = view.settings.camera.fov;
    let mut on = fov > 0.0;
    ui.horizontal(|ui| {
        ui.checkbox(&mut on, "Perspective").on_hover_text(
            "Nearer objects look larger. For appearance only: the scale changes with depth",
        );
        if fov > 0.0
            && let Some(v) = field(
                ui,
                fov,
                1.0..=MAX_FOV,
                0.2,
                degrees,
                (64.0, "Field of view at 100% zoom (1–60°)"),
            )
        {
            acts.push(Act::Lens(v));
        }
    });
    if on != (fov > 0.0) {
        acts.push(Act::Lens(if on { 10.0 } else { 0.0 }));
    }
    let mut cube = w.cube;
    ui.checkbox(&mut cube, "Orientation cube")
        .on_hover_text("The camera cube in the corner of the image; never written to a PNG");
    if cube != w.cube {
        acts.push(Act::Cube);
    }
}

/// A free place stores with one click. A taken one recalls; replacing and clearing are in its menu.
fn slot(ui: &mut Ui, i: usize, width: f32, view: &CineView, whole: bool, acts: &mut Vec<Act>) {
    let Some(s) = view.slots[i] else {
        let name = format!("{} · empty", i + 1);
        if choice(ui, &name, false, width, "Save the current view here") {
            acts.push(Act::Store(i, whole));
        }
        return;
    };
    let a = view.angles_of(&s.settings.camera);
    let name = super::cube::view_name(&a)
        .filter(|_| a.roll.abs() < 0.05)
        .unwrap_or_else(|| format!("{:.0}° / {:.0}°", a.azimuth, a.elevation));
    let mark = if s.whole { " +" } else { "" };
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 1.0;
        let tip = format!(
            "Return to view: {} / {} / {}\n{}",
            degrees(a.azimuth),
            degrees(a.elevation),
            degrees(a.roll),
            if s.whole {
                "With light, slab and appearance"
            } else {
                "Camera only"
            }
        );
        let label = format!("{} · {name}{mark}", i + 1);
        if choice(ui, &label, true, width - 23.0, &tip) {
            acts.push(Act::Call(i));
        }
        ui.spacing_mut().button_padding.x = 4.0;
        ui.menu_button("…", |ui| {
            if ui.button("Replace with the current view").clicked() {
                acts.push(Act::Store(i, whole));
                ui.close();
            }
            if ui.button("Clear").clicked() {
                acts.push(Act::Forget(i));
                ui.close();
            }
        })
        .response
        .on_hover_text("Replace or clear");
    });
}

fn controls(ui: &mut Ui, w: &CineWindow, view: &CineView, acts: &mut Vec<Act>) {
    let mut s = view.settings;
    match w.page {
        Page::Look => look_page(ui, w, view, &mut s, acts),
        Page::Camera => camera_page(ui, w, view, acts),
        Page::Light => {
            theme::section(ui, "Light direction");
            light(ui, &mut s);
        }
        Page::Cut => cut_page(ui, view, &mut s, acts),
    }
    if s != view.settings {
        acts.push(Act::Set(Box::new(s)));
    }
}

/// Source resolution, and what the picture has reached; two different things.
pub(super) fn status_lines(view: &CineView) -> [(String, bool); 2] {
    let source = match view.volume() {
        Some(v) => {
            let [x, y, z] = v.texels.size;
            if v.stride == [1; 3] {
                (format!("{x}×{y}×{z} · full"), false)
            } else {
                (format!("Preview · reduced volume {x}×{y}×{z}"), true)
            }
        }
        None => ("Loading…".to_string(), false),
    };
    let picture = if view.failure().is_some() || !view.error.is_empty() {
        ("Error · the image could not be rendered".to_string(), true)
    } else if view.shown().is_none() {
        ("Preparing…".to_string(), false)
    } else {
        let (n, of) = (view.samples(), view.target_samples());
        if n >= of {
            (format!("Done · {n} samples"), false)
        } else {
            (format!("Refining · {n}/{of} samples"), false)
        }
    };
    [source, picture]
}

fn status(ui: &mut Ui, view: &CineView) {
    for (name, (text, alert)) in ["Source", "Image"].into_iter().zip(status_lines(view)) {
        ui.horizontal(|ui| {
            caption(ui, name, 48.0, P.muted);
            let mark = if alert { "! " } else { "" };
            ui.add(
                egui::Label::new(
                    RichText::new(format!("{mark}{text}"))
                        .size(M.font_label)
                        .color(if alert { P.warning } else { P.text }),
                )
                .truncate(),
            )
            .on_hover_text(text);
        });
    }
    let part = if view.shown().is_some() {
        view.samples() as f32 / view.target_samples() as f32
    } else {
        0.0
    };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 3.0), Sense::hover());
    ui.painter().rect_filled(rect, 1.5, P.border_subtle);
    let mut full = rect;
    full.set_width(rect.width() * part.clamp(0.0, 1.0));
    ui.painter().rect_filled(full, 1.5, P.accent);
}

pub(crate) fn message(ui: &Ui, text: String, failed: bool) {
    let (area, painter) = (ui.max_rect(), ui.painter());
    let wide = (area.width() - 40.0).max(60.0);
    let step = failed.then(|| theme::next_step(&text));
    let galley = painter.layout(text, FontId::proportional(14.0), Color32::WHITE, wide);
    let rect = Align2::CENTER_CENTER.anchor_size(area.center(), galley.size());
    painter.galley(rect.min, galley, Color32::WHITE);
    if let Some(step) = step {
        let galley = painter.layout(
            step.to_string(),
            FontId::proportional(M.font_label),
            P.text_secondary,
            wide,
        );
        let at = egui::pos2(area.center().x - galley.size().x / 2.0, rect.bottom() + 8.0);
        painter.galley(at, galley, P.text_secondary);
    }
}

fn state_line(view: &CineView, key: &Key) -> String {
    let (s, mut parts) = (&key.settings, Vec::new());
    if !s.slab.full
        && let Some(grid) = view.volume().map(|v| v.grid)
    {
        let offset = s.slab.offset(&grid, s.camera.forward());
        parts.push(format!("Slab {:.1} mm · {offset:+.1} mm", s.slab.thickness));
    }
    let unit = if s.material.look == Look::Signal {
        ""
    } else {
        "HU "
    };
    if let Some(v) = s.material.lower {
        parts.push(format!("{unit}≥ {v:.0}"));
    }
    if let Some(v) = s.material.upper {
        parts.push(format!("{unit}≤ {v:.0}"));
    }
    if key.cuts > 0 {
        parts.push(format!("Cut {}", key.cuts));
    }
    parts.join(" · ")
}

fn central(w: &CineWindow, ui: &mut Ui, acts: &mut Vec<Act>) {
    let area = ui.max_rect();
    let view = match (&w.phase, &w.view) {
        (Phase::Failed(e), _) => return message(ui, e.clone(), true),
        (Phase::Ready, Some(v)) => v,
        _ => {
            let text = match w.progress() {
                Some(p) => format!("Preparing volume… {}/{}", p.done, p.total),
                None => "Preparing volume…".into(),
            };
            return message(ui, text, false);
        }
    };
    if let Some(e) = view.failure() {
        return message(ui, e.into(), true);
    }
    let Some(shown) = view.shown().copied() else {
        let failed = !view.error.is_empty();
        let text = if failed {
            view.error.clone()
        } else if view.volume().is_none() {
            "Uploading the volume to the GPU…".into()
        } else {
            "Computing the lighting…".into()
        };
        return message(ui, text, failed);
    };
    let painter = &ui.painter().clone();
    let inner = area.shrink(8.0);
    let wide = inner.width();
    let save = w.save.layers.as_ref();
    let texts = save.is_none_or(|(l, _)| l.texts);
    if save.is_none() {
        plate(painter, inner.left_top(), Align2::LEFT_TOP, &w.label, wide);
    }
    let under = title_at(save, inner);
    if texts {
        let title = format!("{NAME} · {}", look_name(shown.settings.material.look));
        plate(painter, under, Align2::LEFT_TOP, &title, wide);
    }
    identity_plates(painter, save, under, wide);
    if let Some(v) = view.volume().filter(|v| v.stride != [1; 3]) {
        let [x, y, z] = v.texels.size;
        plate(
            painter,
            inner.left_bottom(),
            Align2::LEFT_BOTTOM,
            &format!("Low-resolution preview: {x}×{y}×{z}"),
            wide,
        );
    }
    if !view.error.is_empty() && save.is_none() {
        let at = inner.left_top() + egui::vec2(0.0, 48.0);
        plate(painter, at, Align2::LEFT_TOP, &view.error, wide);
    }
    let state = state_line(view, &shown);
    if texts && !state.is_empty() {
        let at = inner.left_bottom() + egui::vec2(0.0, -24.0);
        plate(painter, at, Align2::LEFT_BOTTOM, &state, wide);
    }
    let ppp = w.scale() as f32;
    let cutting = if let Some((points, keep)) = view.outline().filter(|_| save.is_none()) {
        let line: Vec<egui::Pos2> = points
            .iter()
            .map(|p| egui::pos2(p.0 as f32 / ppp, p.1 as f32 / ppp))
            .collect();
        let colour = if keep {
            Color32::from_rgb(109, 235, 195)
        } else {
            Color32::from_rgb(255, 146, 140)
        };
        painter
            .with_clip_rect(area)
            .add(outline_shape(line, Stroke::new(2.0, colour)));
        Some(if keep {
            "Keep · applied on release · Esc: cancel"
        } else {
            "Remove · applied on release · Esc: cancel"
        })
    } else {
        view.armed.filter(|_| save.is_none()).map(|keep| {
            if keep {
                "Keep: outline the area to keep · Esc: cancel"
            } else {
                "Remove: outline the area to cut away · Esc: cancel"
            }
        })
    };
    if let Some(text) = cutting {
        let at = inner.center_bottom() + egui::vec2(0.0, -48.0);
        plate(painter, at, Align2::CENTER_BOTTOM, text, wide);
    }
    if save.is_none() {
        overlay(w, view, &shown, ui, acts);
    }
    if save.is_some_and(|(l, _)| !l.orientation) {
        return;
    }
    let [left, right, top, bottom] = shown.settings.camera.letters();
    let below = inner.center_top() + egui::vec2(0.0, 48.0);
    for (at, align, text) in [
        (inner.left_center(), Align2::LEFT_CENTER, left),
        (inner.right_center(), Align2::RIGHT_CENTER, right),
        (below, Align2::CENTER_TOP, top),
        (inner.center_bottom(), Align2::CENTER_BOTTOM, bottom),
    ] {
        plate(painter, at, align, &text, wide);
    }
}

/// What helps with the camera and is never written into a PNG: the view cube with the angles of the
/// picture on screen, and the turning point.
fn overlay(w: &CineWindow, view: &CineView, shown: &Key, ui: &mut Ui, acts: &mut Vec<Act>) {
    let area = ui.max_rect();
    let camera = &shown.settings.camera;
    if let Some(cube) = w.cube_rect() {
        super::cube::show(ui, cube, camera, acts);
        let a = view.angles_of(camera);
        let text = format!(
            "{} / {} / {}",
            degrees(a.azimuth),
            degrees(a.elevation),
            degrees(a.roll)
        );
        plate(
            ui.painter(),
            cube.right_top() - egui::vec2(0.0, 2.0),
            Align2::RIGHT_BOTTOM,
            &text,
            area.width(),
        );
    }
    if view.picking {
        let at = area.center_bottom() + egui::vec2(0.0, -56.0);
        let text = "Center of rotation: click visible tissue · Esc: cancel";
        plate(
            ui.painter(),
            at,
            Align2::CENTER_BOTTOM,
            text,
            area.width() - 16.0,
        );
    }
    if let (Some(left), Some(p), Some(grid)) =
        (view.mark(), view.pivot(), view.volume().map(|v| v.grid))
    {
        let (x, y) = camera.project(&grid, shown.size.0, shown.size.1, p);
        let at = area.min
            + egui::vec2(
                (x / f64::from(shown.size.0)) as f32 * area.width(),
                (y / f64::from(shown.size.1)) as f32 * area.height(),
            );
        let painter = ui.painter().with_clip_rect(area);
        for (width, colour) in [(3.5, Color32::from_black_alpha(170)), (1.5, P.active)] {
            let stroke = Stroke::new(width, colour);
            painter.circle_stroke(at, 7.0, stroke);
            for d in [
                egui::vec2(1.0, 0.0),
                egui::vec2(-1.0, 0.0),
                egui::vec2(0.0, 1.0),
                egui::vec2(0.0, -1.0),
            ] {
                painter.line_segment([at + d * 7.0, at + d * 12.0], stroke);
            }
        }
        ui.ctx().request_repaint_after(left);
    }
}

/// The accepted PNG while it is computed.
fn saving(w: &CineWindow, ctx: &egui::Context, acts: &mut Vec<Act>) {
    let Some((pending, _)) = w.save.pending.as_ref().filter(|_| w.save.layers.is_none()) else {
        return;
    };
    let part = w
        .view
        .as_ref()
        .and_then(CineView::save_progress)
        .unwrap_or(0.0);
    egui::Modal::new(egui::Id::unique("cinematic-saving")).show(ctx, |ui| {
        ui.set_width(300.0);
        theme::dialog_title(ui, "Rendering PNG");
        ui.label(&pending.name);
        ui.add(egui::ProgressBar::new(part).show_percentage());
        note(
            ui,
            "The image is rendered again from the volume at the selected size.",
        );
        ui.add_space(M.space[2]);
        if ui
            .add(theme::secondary("Cancel"))
            .on_hover_text("Cancel · Esc")
            .clicked()
        {
            acts.push(Act::CancelSave);
        }
    });
}

fn side(w: &CineWindow, root: &mut Ui, acts: &mut Vec<Act>) {
    let frame = |margin| egui::Frame::new().fill(P.surface).inner_margin(margin);
    if w.bare {
        Panel::left("cinematic-rail")
            .exact_size(30.0)
            .resizable(false)
            .frame(frame(M.space[0]))
            .show(root, |ui| {
                let r = theme::button(ui, None, Some("»"), Vec2::new(26.0, 30.0), State::on(false));
                if r.on_hover_text("Show panel (P)").clicked() {
                    acts.push(Act::Panel);
                }
            });
        return;
    }
    let width = panel_width(root.available_width());
    Panel::left("cinematic-controls")
        .exact_size(width)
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
                    .selectable(false),
                )
                .on_hover_text(crate::usage::MODULE);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let r =
                        theme::button(ui, None, Some("«"), Vec2::new(26.0, 24.0), State::on(false));
                    if r.on_hover_text("Hide Panel (P)").clicked() {
                        acts.push(Act::Panel);
                    }
                });
            });
            if let Some(v) = &w.view {
                status(ui, v);
                if matches!(w.phase, Phase::Ready) && v.failure().is_none() {
                    pages(ui, w.page, acts);
                    if !v.note.is_empty() {
                        warn(ui, &v.note);
                    }
                }
            }
            egui::ScrollArea::vertical()
                .max_height((ui.available_height() - 42.0).max(40.0))
                .auto_shrink([false, true])
                .id_salt(w.page as u8)
                .show(ui, |ui| {
                    match (&w.phase, &w.view) {
                        (Phase::Ready, Some(v)) if v.failure().is_none() => {
                            controls(ui, w, v, acts);
                        }
                        (Phase::Preparing, _) => {
                            ui.label("Preparing volume…");
                        }
                        _ => {
                            ui.label("The image could not be rendered.");
                        }
                    }
                    if !w.save.note.is_empty() {
                        ui.separator();
                        note(ui, &w.save.note);
                    }
                });
            ui.separator();
            let able = w.view.as_ref().is_some_and(|v| v.shown().is_some());
            match row(
                ui,
                &[
                    (
                        Some(Icon::ImageFile),
                        if width < 240.0 { "PNG" } else { "Save as PNG" },
                        State {
                            enabled: able,
                            selected: false,
                        },
                        "Save this view as PNG (Ctrl+Shift+S)",
                    ),
                    (
                        Some(Icon::Close),
                        "Close",
                        State::on(false),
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

pub(super) fn ui(w: &mut CineWindow, root: &mut Ui) -> Vec<Act> {
    let mut acts = Vec::new();
    side(w, root, &mut acts);
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE)
        .show(root, |ui| {
            let r = ui.max_rect();
            w.image_area = lean_mpr::view::Rect::new(
                f64::from(r.min.x),
                f64::from(r.min.y),
                f64::from(r.max.x),
                f64::from(r.max.y),
            );
            central(w, ui, &mut acts);
        });
    if w.save.layers.is_none() && w.save.form.is_some() {
        let lock = w.save_lock();
        w.save.dialog(root.ctx(), &lock);
    }
    saving(w, root.ctx(), &mut acts);
    acts
}
