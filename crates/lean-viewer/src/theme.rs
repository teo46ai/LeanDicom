//! The design language: colors, font sizes, spacing and the shared button. The values come from
//! `design-system/tokens.json` and `EGUI_HANDOVER.md` of LeanDicom-Design D12. The default is
//! `ORIGINAL` (A — Original Refined); `PROFESSIONAL` and `COMPACT` are selected in Settings. The
//! choice is process-wide: all windows read the same `P` and `M`.

use egui::{
    Color32, CornerRadius, FontFamily, FontId, Response, Sense, Stroke, StrokeKind, Ui, Vec2,
};

use std::sync::atomic::{AtomicU8, AtomicU16, Ordering};

use crate::icons::{self, Icon};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub bg: Color32,
    pub surface: Color32,
    pub raised: Color32,
    /// A raised item under the mouse.
    pub raised_hover: Color32,
    pub border_subtle: Color32,
    pub border: Color32,
    pub text: Color32,
    pub text_secondary: Color32,
    pub muted: Color32,
    pub disabled: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_active: Color32,
    pub accent_text: Color32,
    /// Edge of the active pane, focus ring.
    pub active: Color32,
    pub danger: Color32,
    pub warning: Color32,
    pub image: Color32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub font_small: f32,
    pub font_label: f32,
    pub font_base: f32,
    pub font_heading: f32,
    /// The spacing steps 2, 4, 6, 8, 12, 16.
    pub space: [f32; 6],
    pub radius_sm: f32,
    pub radius_md: f32,
    pub radius_lg: f32,
    pub toolbar: f32,
    pub tabs: f32,
    pub info: f32,
    pub status: f32,
    pub series_wide: f32,
    pub series_narrow: f32,
    pub rail: f32,
    pub rail_narrow: f32,
    pub divider: f32,
    /// The 3D / MIP panel: minimum and maximum width in a wide window.
    pub panel: (f32, f32),
    pub button: f32,
    pub icon: f32,
    pub icon_small: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub name: &'static str,
    pub palette: Palette,
    pub metrics: Metrics,
}

const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

const ORIGINAL_PALETTE: Palette = Palette {
    // Design update: the surfaces are a neutral dark slate (instead of the old saturated petrol
    // blue); they do not compete with the black of the image, and the accent color stays on
    // selection and the primary action only.
    bg: rgb(0x0a0e13),
    surface: rgb(0x121a22),
    raised: rgb(0x1e2a36),
    raised_hover: rgb(0x2a3948),
    border_subtle: rgb(0x212d3a),
    border: rgb(0x32424f),
    text: rgb(0xe7edf5),
    text_secondary: rgb(0xb9c6d4),
    muted: rgb(0x99a8bb),
    disabled: rgb(0x5c6b7d),
    accent: rgb(0x40cda8),
    accent_hover: rgb(0x5fd8b8),
    accent_active: rgb(0x2fb894),
    accent_text: rgb(0x071c17),
    active: rgb(0x6bc9ed),
    danger: rgb(0xff4040),
    warning: rgb(0xffc64c),
    image: Color32::BLACK,
};

const STANDARD: Metrics = Metrics {
    font_small: 11.0,
    font_label: 12.0,
    font_base: 13.0,
    font_heading: 14.0,
    space: [2.0, 4.0, 6.0, 8.0, 12.0, 16.0],
    radius_sm: 3.0,
    radius_md: 6.0,
    radius_lg: 10.0,
    toolbar: 44.0,
    tabs: 28.0,
    info: 34.0,
    status: 26.0,
    series_wide: 235.0,
    series_narrow: 140.0,
    rail: 26.0,
    rail_narrow: 14.0,
    divider: 4.0,
    panel: (280.0, 320.0),
    button: 32.0,
    icon: 20.0,
    icon_small: 16.0,
};

/// A — Original Refined: the default.
pub const ORIGINAL: Theme = Theme {
    name: "original",
    palette: ORIGINAL_PALETTE,
    metrics: STANDARD,
};

/// B — Professional: colorless graphite surfaces and a calm blue accent (clearly distinct from A,
/// which is cool slate with a green accent). The dimensions are the same.
pub const PROFESSIONAL: Theme = Theme {
    name: "professional",
    palette: Palette {
        bg: rgb(0x0c0c0d),
        surface: rgb(0x18191b),
        raised: rgb(0x26282b),
        raised_hover: rgb(0x34373b),
        border_subtle: rgb(0x2a2c30),
        border: rgb(0x3c3f44),
        text: rgb(0xe8eaed),
        accent: rgb(0x5b9bd5),
        accent_hover: rgb(0x7db3e3),
        accent_active: rgb(0x4f8cc6),
        accent_text: rgb(0x06131f),
        ..ORIGINAL_PALETTE
    },
    metrics: STANDARD,
};

/// C — Compact: the colors of A; base font size 12, spacing at 75%, narrower bars and series panel
/// (more room for the image).
pub const COMPACT: Theme = Theme {
    name: "compact",
    palette: ORIGINAL_PALETTE,
    metrics: Metrics {
        font_base: 12.0,
        font_heading: 13.0,
        space: [1.5, 3.0, 4.5, 6.0, 9.0, 12.0],
        toolbar: 40.0,
        info: 30.0,
        status: 24.0,
        series_wide: 204.0,
        ..STANDARD
    },
};

/// The selectable themes; the order matches the identities in the persistent settings (`name`).
pub static THEMES: [Theme; 3] = [ORIGINAL, PROFESSIONAL, COMPACT];

static CURRENT: AtomicU8 = AtomicU8::new(0);
/// User interface scale, in percent. egui already applies the Windows DPI; this is only a factor on
/// top.
static SCALE: AtomicU16 = AtomicU16::new(100);
/// The selectable interface scales (percent).
pub const SCALES: [u16; 4] = [85, 100, 115, 125];

pub fn current() -> &'static Theme {
    &THEMES[usize::from(CURRENT.load(Ordering::Relaxed)).min(THEMES.len() - 1)]
}

/// Selects the theme by name; an unknown name does not change the selection.
pub fn select(name: &str) -> bool {
    match THEMES.iter().position(|t| t.name == name) {
        Some(i) => {
            CURRENT.store(i as u8, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

pub fn scale() -> u16 {
    SCALE.load(Ordering::Relaxed)
}

pub fn set_scale(percent: u16) {
    if SCALES.contains(&percent) {
        SCALE.store(percent, Ordering::Relaxed);
    }
}

/// Colors of the current theme (field access such as `P.text`).
pub struct CurrentPalette;
/// Dimensions of the current theme.
pub struct CurrentMetrics;

impl std::ops::Deref for CurrentPalette {
    type Target = Palette;
    fn deref(&self) -> &Palette {
        &current().palette
    }
}

impl std::ops::Deref for CurrentMetrics {
    type Target = Metrics;
    fn deref(&self) -> &Metrics {
        &current().metrics
    }
}

pub static P: CurrentPalette = CurrentPalette;
pub static M: CurrentMetrics = CurrentMetrics;

/// Installs the current theme and scale in a context: the main window, MPR and 3D / MIP use the
/// same path.
pub fn install(ctx: &egui::Context) {
    apply(ctx, current());
    ctx.set_zoom_factor(f32::from(scale()) / 100.0);
}

/// Builds the egui style from the theme. The scale is egui's point; DPI is not multiplied in again.
pub fn apply(ctx: &egui::Context, theme: &Theme) {
    let (p, m) = (&theme.palette, &theme.metrics);
    ctx.all_styles_mut(|style| {
        use egui::TextStyle as S;
        let prop = |size| FontId::new(size, FontFamily::Proportional);
        style.text_styles = [
            (S::Small, prop(m.font_small)),
            (S::Body, prop(m.font_base)),
            (S::Button, prop(m.font_base)),
            (S::Heading, prop(m.font_heading)),
            (
                S::Monospace,
                FontId::new(m.font_label, FontFamily::Monospace),
            ),
        ]
        .into();
        let s = &mut style.spacing;
        s.item_spacing = Vec2::new(m.space[2], m.space[1]);
        s.button_padding = Vec2::new(m.space[3], m.space[0] + 1.0);
        s.interact_size.y = 24.0;
        s.menu_margin = egui::Margin::same(m.space[2] as i8);
        s.window_margin = egui::Margin::same(m.space[3] as i8);
        s.indent = m.space[4];
        s.icon_spacing = m.space[1];
        s.scroll.bar_width = 8.0;
        s.slider_rail_height = 4.0;
        s.combo_height = 320.0;
        // State transitions are instant: no fading menu or sliding panel.
        style.animation_time = 0.0;
        style.interaction.tooltip_delay = 0.35;
        let v = &mut style.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = p.surface;
        v.window_fill = p.surface;
        v.extreme_bg_color = p.bg;
        v.faint_bg_color = p.raised;
        v.override_text_color = None;
        v.hyperlink_color = p.active;
        v.warn_fg_color = p.warning;
        v.error_fg_color = p.danger;
        v.window_stroke = Stroke::new(1.0, p.border);
        v.window_corner_radius = CornerRadius::same(m.radius_lg as u8);
        v.menu_corner_radius = CornerRadius::same(m.radius_md as u8);
        v.window_shadow = egui::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(82),
        };
        v.popup_shadow = egui::Shadow {
            offset: [0, 4],
            blur: 12,
            spread: 0,
            color: Color32::from_black_alpha(70),
        };
        // Selection: an accent-tinted surface and accent-colored text instead of a filled accent
        // (see `colors`).
        v.selection.bg_fill = mix(p.raised, p.accent, SELECTED);
        v.selection.stroke = Stroke::new(1.0, p.text);
        v.window_highlight_topmost = false;
        v.handle_shape = egui::style::HandleShape::Circle;
        v.indent_has_left_vline = false;
        v.slider_trailing_fill = true;
        let radius = CornerRadius::same(m.radius_md as u8);
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = p.surface;
        w.noninteractive.weak_bg_fill = p.surface;
        w.noninteractive.bg_stroke = Stroke::new(1.0, p.border_subtle);
        w.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
        w.inactive.bg_fill = p.raised;
        w.inactive.weak_bg_fill = p.raised;
        w.inactive.bg_stroke = Stroke::new(1.0, p.border_subtle);
        w.inactive.fg_stroke = Stroke::new(1.0, p.text);
        w.hovered.bg_fill = p.raised_hover;
        w.hovered.weak_bg_fill = p.raised_hover;
        w.hovered.bg_stroke = Stroke::new(1.0, p.border);
        w.hovered.fg_stroke = Stroke::new(1.5, p.text);
        // egui takes bold text (`strong`) from the text color of the pressed state. The pressed
        // background stays dark-tinted so that this color is light; the old dark `accent_text` made
        // bold headings invisible.
        w.active.bg_fill = mix(p.raised, p.accent, SELECTED_HOVER);
        w.active.weak_bg_fill = mix(p.raised, p.accent, SELECTED_HOVER);
        w.active.bg_stroke = Stroke::new(1.0, p.accent);
        w.active.fg_stroke = Stroke::new(1.5, p.text);
        w.open.bg_fill = p.raised;
        w.open.weak_bg_fill = p.raised;
        w.open.bg_stroke = Stroke::new(1.0, p.active);
        w.open.fg_stroke = Stroke::new(1.0, p.text);
        for state in [
            &mut w.noninteractive,
            &mut w.inactive,
            &mut w.hovered,
            &mut w.active,
            &mut w.open,
        ] {
            state.corner_radius = radius;
            state.expansion = 0.0;
        }
    });
}

/// The share of the accent mixed into the surface for a selected, hovered and pressed item.
const SELECTED: f32 = 0.32;
const SELECTED_HOVER: f32 = 0.4;

/// Opaque mix of `a` and `b` (`t` = share of `b`).
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let ch = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgb(ch(a.r(), b.r()), ch(a.g(), b.g()), ch(a.b(), b.b()))
}

/// The accent-tinted background of a selected item.
pub fn selected_fill() -> Color32 {
    mix(P.raised, P.accent, SELECTED)
}

/// State of a tool button: derived from the real application state only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub enabled: bool,
    pub selected: bool,
}

impl State {
    pub const fn on(selected: bool) -> Self {
        Self {
            enabled: true,
            selected,
        }
    }
}

/// Color pair (background, text / icon): selected, pressed, hovered, enabled, disabled.
pub fn colors(state: State, response: &Response) -> (Color32, Color32) {
    if !state.enabled {
        return (Color32::TRANSPARENT, P.text.gamma_multiply(0.4));
    }
    let pressed = response.is_pointer_button_down_on();
    match (state.selected, pressed, response.hovered()) {
        (_, true, _) => (P.accent_active, P.accent_text),
        (true, false, true) => (mix(P.raised, P.accent, SELECTED_HOVER), P.text),
        (true, false, false) => (selected_fill(), P.text),
        (false, false, true) => (P.raised_hover, P.text),
        (false, false, false) => (Color32::TRANSPARENT, P.text_secondary),
    }
}

/// Button background: flat on the bar (filled only when hovered or selected), always filled in a
/// panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Body {
    Flat,
    Solid,
}

/// A button with an icon and / or text. When disabled it cannot be clicked but still shows its
/// tooltip.
pub fn button(
    ui: &mut Ui,
    icon: Option<Icon>,
    text: Option<&str>,
    size: Vec2,
    state: State,
) -> Response {
    button_with(ui, icon, text, size, state, Body::Flat)
}

/// Panel button: the filled background shows that it is a button even when it is not selected.
pub fn solid_button(
    ui: &mut Ui,
    icon: Option<Icon>,
    text: Option<&str>,
    size: Vec2,
    state: State,
) -> Response {
    button_with(ui, icon, text, size, state, Body::Solid)
}

fn button_with(
    ui: &mut Ui,
    icon: Option<Icon>,
    text: Option<&str>,
    size: Vec2,
    state: State,
    kind: Body,
) -> Response {
    let sense = if state.enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let (fill, ink) = colors(state, &response);
    let solid = kind == Body::Solid;
    let (fill, ink) = match (solid, fill == Color32::TRANSPARENT, state.enabled) {
        (true, true, true) => (P.raised, P.text),
        (true, true, false) => (mix(P.surface, P.raised, 0.5), ink),
        _ => (fill, ink),
    };
    let painter = ui.painter();
    let body = rect.shrink2(Vec2::new(1.0, (size.y - 32.0).max(2.0) / 2.0));
    painter.rect_filled(body, M.radius_md, fill);
    if state.selected && state.enabled {
        // Selected: a thin accent-colored frame; the tint is not the only cue.
        painter.rect_stroke(
            body,
            M.radius_md,
            Stroke::new(1.0, P.accent),
            StrokeKind::Inside,
        );
    } else if solid && state.enabled {
        painter.rect_stroke(
            body,
            M.radius_md,
            Stroke::new(1.0, P.border_subtle),
            StrokeKind::Inside,
        );
    }
    if response.has_focus() {
        painter.rect_stroke(
            body,
            M.radius_md,
            Stroke::new(1.0, P.active),
            StrokeKind::Inside,
        );
    }
    let icon_side = if size.y < 28.0 { M.icon_small } else { M.icon };
    match (icon, text) {
        (Some(i), None) => icons::paint(painter, body, i, icon_side, ink),
        (None, Some(t)) => {
            painter.text(
                body.center(),
                egui::Align2::CENTER_CENTER,
                t,
                FontId::proportional(M.font_base),
                ink,
            );
        }
        (Some(i), Some(t)) => {
            let at = egui::Rect::from_min_size(
                body.left_top() + Vec2::new(M.space[2], 0.0),
                Vec2::new(icon_side, body.height()),
            );
            icons::paint(painter, at, i, icon_side, ink);
            painter.text(
                egui::Pos2::new(at.right() + M.space[1], body.center().y),
                egui::Align2::LEFT_CENTER,
                t,
                FontId::proportional(M.font_base),
                ink,
            );
        }
        (None, None) => {}
    }
    response
}

/// The width an icon and a text take together.
pub fn labelled_width(ui: &Ui, text: &str) -> f32 {
    let galley = ui.painter().layout_no_wrap(
        text.to_string(),
        FontId::proportional(M.font_base),
        Color32::WHITE,
    );
    M.space[2] + M.icon + M.space[1] + galley.size().x + M.space[3]
}

/// Panel section heading: a small, faint title with a thin line next to it.
pub fn section(ui: &mut Ui, title: &str) {
    ui.add_space(M.space[4]);
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(title)
                .size(M.font_small)
                .strong()
                .color(P.muted),
        );
        let (r, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width().max(0.0), M.font_small),
            Sense::hover(),
        );
        ui.painter()
            .hline(r.x_range(), r.center().y, Stroke::new(1.0, P.border_subtle));
    });
    ui.add_space(M.space[0]);
}

/// Starts a tool group well: called before the buttons are drawn; the returned value is passed to
/// `close_well`.
pub fn open_well(ui: &Ui) -> Option<(egui::layers::ShapeIdx, f32)> {
    Some((ui.painter().add(egui::Shape::Noop), ui.cursor().left()))
}

/// Closes a tool group well: a dark background with a thin edge behind the buttons of the group.
/// The toolbars of the main window and of MPR use the same well.
pub fn close_well(ui: &Ui, well: Option<(egui::layers::ShapeIdx, f32)>, height: f32) {
    let Some((slot, left)) = well else { return };
    let right = ui.cursor().left();
    if right <= left {
        return;
    }
    let y = ui.max_rect().center().y;
    let half = (height - 2.0) / 2.0;
    let rect = egui::Rect::from_min_max(
        egui::Pos2::new(left, y - half),
        egui::Pos2::new(right, y + half),
    );
    ui.painter().set(
        slot,
        egui::epaint::RectShape::new(
            rect,
            M.radius_md + 1.0,
            mix(P.surface, P.bg, 0.55),
            Stroke::new(1.0, P.border_subtle),
            StrokeKind::Inside,
        ),
    );
}

/// Dialog title: the same size, color and underline in all dialogs.
pub fn dialog_title(ui: &mut Ui, title: &str) {
    ui.label(
        egui::RichText::new(title)
            .size(M.font_heading + 2.0)
            .color(P.text),
    );
    let (r, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), M.space[2]), Sense::hover());
    ui.painter()
        .hline(r.x_range(), r.center().y, Stroke::new(1.0, P.border_subtle));
    ui.add_space(M.space[1]);
}

/// Primary action button: at most one per dialog, in the filled accent color.
pub fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(text.to_string()).color(P.accent_text))
        .fill(P.accent)
        .min_size(Vec2::new(84.0, 28.0))
}

/// Secondary dialog button: the same size as the primary one.
pub fn secondary(text: &str) -> egui::Button<'static> {
    egui::Button::new(text.to_string()).min_size(Vec2::new(84.0, 28.0))
}

/// Small, faint description text.
/// The real next step written below an error message. The message class is read from the text:
/// cancellation, memory budget, missing file, corrupt data and unsupported series are not confused
/// with each other. No button without a counterpart is suggested; only existing commands are
/// mentioned.
pub fn next_step(message: &str) -> &'static str {
    let m = message.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| m.contains(w));
    if has(&["cancel"]) {
        "The operation was cancelled; no data changed. You can open it again."
    } else if has(&["budget", "memory", "not enough"]) {
        "A temporary limit: close open MPR or 3D windows and try again."
    } else if has(&["not found", "listed series"]) {
        "The source file may have been moved or changed. Rescan the folder (Ctrl+Shift+R)."
    } else if has(&["could not be decoded", "could not be read", "corrupt"]) {
        "The file is corrupt or cannot be read. The series can be examined slice by slice in 2D."
    } else if has(&[
        "not suitable",
        "not supported",
        "unsupported",
        "does not match",
        "do not form",
    ]) {
        "This series is not supported: it can be examined in 2D. Choose a series with even \
         spacing and a single orientation."
    } else {
        "Try closing the window and opening the series again."
    }
}

/// Bottom row of a dialog: buttons right-aligned, with a thin line above. `add` adds the buttons
/// FROM RIGHT TO LEFT (the first one added is rightmost: the primary action).
pub fn dialog_footer(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.add_space(M.space[2]);
    let (r, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), M.space[1]), Sense::hover());
    ui.painter()
        .hline(r.x_range(), r.center().y, Stroke::new(1.0, P.border_subtle));
    ui.add_space(M.space[1]);
    // Fixed height: a right-to-left layout must not take all of the remaining height.
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), 30.0),
        egui::Layout::right_to_left(egui::Align::Center),
        add,
    );
}

/// TEST: button positions and focus of the yes / no confirmation drawn last (`Some(true)`: Yes).
#[derive(Clone, Copy)]
pub struct AskView {
    pub yes: egui::Rect,
    pub no: egui::Rect,
    pub focus: Option<bool>,
}

pub fn ask_view(ctx: &egui::Context) -> Option<AskView> {
    ctx.data(|d| d.get_temp(egui::Id::unique("yes-no-place")))
}

/// The height reserved for the "more below" row under a scrolled list.
pub const MORE_ROW: f32 = 18.0;

/// The height that remains below the visible area in a scrolled list (a pixel remainder does not
/// count).
pub fn below<R>(list: &egui::scroll_area::ScrollAreaOutput<R>) -> f32 {
    let left = list.content_size.y - list.state.clamped_offset().y - list.inner_rect.height();
    if left > 8.0 { left } else { 0.0 }
}

/// The buttons of a yes / no confirmation. On screen "Yes" is always on the left and "No" on the
/// right (also in a right-to-left layout). When it opens, Yes takes the real keyboard focus once;
/// after that the focus belongs to the user (Tab, click). Enter and Space activate the focused
/// button. No answer is given while the press that opened the question is still held, or on key
/// repeat. `tips`: the (Yes, No) tooltips.
pub fn yes_no(ui: &mut Ui, salt: &str, tips: (&str, &str)) -> Option<bool> {
    #[derive(Clone, Copy, Default)]
    struct Ask {
        pass: u64,
        focused: bool,
        armed: bool,
    }
    let id = egui::Id::unique(("yes-no", salt));
    let pass = ui.ctx().cumulative_pass_nr();
    let mut ask = ui
        .data(|d| d.get_temp::<Ask>(id))
        .filter(|a| pass.saturating_sub(a.pass) <= 1);
    let opened = ask.is_none();
    let state = ask.get_or_insert_default();
    state.pass = pass;
    ui.input_mut(|i| {
        if !opened {
            let held = i.key_down(egui::Key::Enter)
                || i.key_down(egui::Key::Space)
                || i.pointer.any_down();
            let fresh = i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key {
                        key: egui::Key::Enter | egui::Key::Space,
                        pressed: true,
                        repeat: false,
                        ..
                    } | egui::Event::PointerButton { pressed: true, .. }
                )
            });
            state.armed |= !held || fresh;
        }
        i.events.retain(|e| {
            !matches!(
                e,
                egui::Event::Key {
                    key: egui::Key::Enter | egui::Key::Space,
                    pressed: true,
                    repeat: true,
                    ..
                }
            )
        });
    });
    let mut out = None;
    let mut view = AskView {
        yes: egui::Rect::NOTHING,
        no: egui::Rect::NOTHING,
        focus: None,
    };
    let mut button = |ui: &mut Ui, yes: bool| {
        let (b, tip) = if yes {
            (primary("Yes"), tips.0)
        } else {
            (secondary("No"), tips.1)
        };
        let r = ui.add(b);
        if yes && !state.focused {
            r.request_focus();
            state.focused = true;
        }
        // The selected button is visible even when the window does not have focus at that moment
        // (`Response::has_focus` also looks at the window).
        let focused = ui.memory(|m| m.has_focus(r.id));
        *(if yes { &mut view.yes } else { &mut view.no }) = r.rect;
        if focused {
            view.focus = Some(yes);
            ui.painter().rect_stroke(
                r.rect.expand(2.5),
                M.radius_md,
                Stroke::new(2.0, P.text),
                StrokeKind::Outside,
            );
        }
        if r.on_hover_text(tip).clicked() && state.armed {
            out = Some(yes);
        }
    };
    let order = if ui.layout().prefer_right_to_left() {
        [false, true]
    } else {
        [true, false]
    };
    button(ui, order[0]);
    ui.add_space(M.space[1]);
    button(ui, order[1]);
    ui.data_mut(|d| {
        d.insert_temp(egui::Id::unique("yes-no-place"), view);
        if let Some(state) = ask {
            d.insert_temp(id, state);
        }
    });
    out
}

/// A thin separating line at the bottom or top edge of a bar.
pub fn edge(ui: &Ui, bottom: bool) {
    let r = ui.max_rect().expand2(Vec2::new(8.0, 2.0));
    let y = if bottom {
        r.bottom() - 0.5
    } else {
        r.top() + 0.5
    };
    ui.painter()
        .hline(r.x_range(), y, Stroke::new(1.0, P.border_subtle));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Color32) -> f64 {
        let lin = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f64 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    /// The error classes are not confused with each other; each one states a next step that exists.
    #[test]
    fn each_failure_class_gets_its_own_next_step() {
        let step = next_step;
        let cancelled = step("Volume preparation was cancelled.");
        let budget = step("The GPU memory budget was not enough for 3D.");
        let missing = step(
            "The volume could not be built: the source file of slice 13 was not found. Open \
                  the series again.",
        );
        let corrupt = step(
            "The volume could not be built: the image data of slice 3 could not be \
                            decoded.",
        );
        let unsupported = step("The series is not suitable for MPR: irregular slice spacing.");
        let other = step("unexpected state");
        let all = [cancelled, budget, missing, corrupt, unsupported, other];
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a, b);
            }
        }
        assert!(cancelled.contains("cancelled"));
        assert!(budget.contains("close open"));
        assert!(missing.contains("Rescan"));
        assert!(corrupt.contains("corrupt"));
        assert!(unsupported.contains("not supported"));
        // Mismatched slice is a source problem, not an unsupported series.
        assert_eq!(
            step(
                "The volume could not be built: the file of slice 2 does not match the listed \
                  series."
            ),
            missing
        );
    }

    /// The text / background pairs added in this round (only these; this is not a 4.5:1 claim for
    /// the whole interface). The Compact palette is the same as Original; the loop visits all
    /// three.
    #[test]
    fn the_pairs_added_in_12b1_read_in_every_theme() {
        for t in &THEMES {
            let p = &t.palette;
            let box_fill = mix(p.surface, p.danger, 0.12);
            for (what, ink, fill) in [
                ("conflict box text", p.text, box_fill),
                ("conflict box link", p.accent, box_fill),
                ("conflicting row", p.warning, p.surface),
                ("conflicting row (striped)", p.warning, p.raised),
                ("reason Save is disabled", p.danger, p.surface),
                ("3D status label", p.muted, p.surface),
                ("3D preview warning", p.warning, p.surface),
                ("error next step", p.text_secondary, Color32::BLACK),
                ("error next step (3D)", p.text_secondary, p.surface),
                ("PNG burned-in text note", p.text_secondary, p.surface),
                ("information section heading", p.muted, p.surface),
            ] {
                let c = contrast(ink, fill);
                assert!(c >= 4.5, "{} {what}: {c:.2}", t.name);
            }
        }
    }

    /// 12A.7: tab and series card text stays readable in every theme (WCAG AA 4.5:1 for text;
    /// the active tab and the selected card stand apart from the inactive ones).
    #[test]
    fn tabs_and_cards_read_in_every_theme() {
        for t in &THEMES {
            let p = &t.palette;
            for (what, ink, fill) in [
                ("active tab", p.text, p.surface),
                ("inactive tab", p.text_secondary, p.raised),
                ("hovered tab", p.text, p.raised_hover),
                ("selected card name", p.text, p.raised),
                ("card count", p.muted, p.bg),
                (
                    "selected button",
                    p.text,
                    mix(p.raised, p.accent, SELECTED_HOVER),
                ),
                ("pressed button", p.accent_text, p.accent_active),
                ("panel button", p.text, p.raised),
                ("section heading", p.muted, p.surface),
                ("selected card count", p.muted, p.raised),
                ("selected card plane", p.text_secondary, p.raised),
            ] {
                let c = contrast(ink, fill);
                assert!(c >= 4.5, "{} {what}: {c:.2}", t.name);
            }
            assert_ne!(
                p.surface, p.raised,
                "{}: the active tab is a separate surface",
                t.name
            );
        }
    }

    #[test]
    fn variants_differ_only_where_the_design_says() {
        assert_eq!(THEMES[0], ORIGINAL);
        assert_eq!(current().name, "original");
        assert_eq!(PROFESSIONAL.metrics, ORIGINAL.metrics);
        assert_eq!(COMPACT.palette, ORIGINAL.palette);
        assert_eq!(COMPACT.metrics.font_base, 12.0);
        assert_eq!(P.accent, Color32::from_rgb(0x40, 0xcd, 0xa8));
        assert_eq!(P.accent_text, Color32::from_rgb(0x07, 0x1c, 0x17));
        assert_eq!(P.active, Color32::from_rgb(0x6b, 0xc9, 0xed));
        assert_eq!(M.toolbar, 44.0);
        assert_eq!(
            (M.info, M.status, M.rail, M.rail_narrow),
            (34.0, 26.0, 26.0, 14.0)
        );
    }
}
