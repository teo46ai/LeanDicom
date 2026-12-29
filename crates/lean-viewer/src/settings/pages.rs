//! Settings: the appearance, mouse, overlay, measurement, display, MPR / 3D, performance and about
//! pages.

use egui::{Align2, FontId, Pos2, RichText, Stroke, Ui, Vec2};

use super::{Cat, Editor, Perf, global_tag, mark, note, swatch, title};
use crate::input::Tool;
use crate::measure::Kind;
use crate::prefs::{self, DoubleAct, Overlay, Settings, WheelAct};
use crate::theme::{self, M, P};

fn theme_name(name: &str) -> &'static str {
    theme::THEMES
        .iter()
        .find(|t| t.name == name)
        .map_or(theme::ORIGINAL.name, |t| t.name)
}

pub fn look(e: &mut Editor, ui: &mut Ui, windows: f32) {
    let d = Settings::default();
    if e.on(Cat::Look, "Theme") {
        if title(ui, "Theme", mark!(e, theme)) {
            e.s_mut().theme = d.theme;
        }
        for (name, label, about) in [
            ("original", "Original Refined", "default"),
            (
                "professional",
                "Professional",
                "graphite surfaces, blue accent",
            ),
            ("compact", "Compact", "small text, narrow bars and panel"),
        ] {
            ui.radio_value(
                &mut e.s_mut().theme,
                theme_name(name),
                format!("{label} · {about}"),
            );
        }
        note(
            ui,
            "Previewed as soon as it is selected; Cancel returns to the old theme. The image, the \
             orientation letters and the anatomical reference colors are not affected by the \
             theme.",
        );
    }
    if e.on(Cat::Look, "Interface scale") {
        if title(ui, "Interface scale", mark!(e, scale)) {
            e.s_mut().scale = d.scale;
        }
        ui.horizontal(|ui| {
            for s in theme::SCALES {
                ui.radio_value(&mut e.s_mut().scale, s, format!("{s}%"));
            }
        });
        note(
            ui,
            &format!(
                "The Windows scale ({:.0}%) is applied separately; this factor only enlarges text \
                 and controls. It applies to all open windows. The image, zoom, pan, W/L and \
                 measurement values do not change.",
                windows * 100.0
            ),
        );
    }
    if e.on(Cat::Look, "Series panel width") {
        if title(ui, "Series panel width", mark!(e, series_width)) {
            e.s_mut().series_width = d.series_width;
        }
        let mut custom = e.s().series_width != 0;
        if ui
            .checkbox(&mut custom, "Use a custom width")
            .on_hover_text("When off, the theme's default width is used")
            .changed()
        {
            e.s_mut().series_width = if custom { 240 } else { 0 };
        }
        if custom {
            let (low, high) = prefs::SERIES_WIDTH;
            ui.add(egui::Slider::new(&mut e.s_mut().series_width, low..=high).suffix(" pt"));
        }
        note(
            ui,
            "The panel can also be resized by dragging its right edge, and the width is stored \
             automatically; double-clicking the edge returns to the default. When the window gets \
             narrow, the panel limits itself.",
        );
    }
    window_memory(e, ui);
}

fn window_memory(e: &mut Editor, ui: &mut Ui) {
    if e.on(Cat::Look, "Series list view") {
        if title(ui, "Series list view", mark!(e, series_view)) {
            e.s_mut().series_view = 0;
        }
        ui.horizontal_wrapped(|ui| {
            for (i, (_, name)) in prefs::SERIES_VIEWS.iter().enumerate() {
                ui.radio_value(&mut e.s_mut().series_view, i as u8, *name);
            }
        });
        note(
            ui,
            "A right-click in the list changes it too. The text list decodes no thumbnails.",
        );
    }
    if e.on(Cat::Look, "Window size and position") {
        ui.add_space(M.space[2]);
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(
                &mut e.draft.window_memory,
                "Remember the window size and position",
            );
            global_tag(ui);
        });
        note(
            ui,
            "The main window opens where it was closed and at the same size; if it was maximized, \
             it stays maximized. If it was left on a display that is no longer connected, it \
             opens at the default position. The layout of the Volumetry window is remembered too.",
        );
    }
}

pub fn measure(e: &mut Editor, ui: &mut Ui) {
    let d = Settings::default();
    let color_row = |ui: &mut Ui, value: &mut usize| {
        ui.horizontal_wrapped(|ui| {
            for (i, (_, name, c)) in prefs::COLORS.iter().enumerate() {
                swatch(ui, *c);
                ui.radio_value(value, i, *name);
            }
        });
    };
    if e.on(Cat::Measure, "Measurement color") {
        if title(ui, "Measurement color", mark!(e, measure_color)) {
            e.s_mut().measure_color = d.measure_color;
        }
        color_row(ui, &mut e.s_mut().measure_color);
        note(
            ui,
            "Also applies in MPR; only red is drawn in yellow there, because red is the color of \
             a guide line.",
        );
    }
    if e.on(Cat::Measure, "Measurement line width") {
        if title(ui, "Measurement line width", mark!(e, measure_width)) {
            e.s_mut().measure_width = d.measure_width;
        }
        ui.horizontal(|ui| {
            for (i, (_, name, w)) in prefs::WIDTHS.iter().enumerate() {
                ui.radio_value(&mut e.s_mut().measure_width, i, format!("{name} ({w})"));
            }
        });
    }
    if e.on(Cat::Measure, "Pen color") {
        if title(
            ui,
            "Pen color (free drawing with Ctrl+Shift)",
            mark!(e, ink_color),
        ) {
            e.s_mut().ink_color = d.ink_color;
        }
        color_row(ui, &mut e.s_mut().ink_color);
    }
    if e.on(Cat::Measure, "Pen type and width") {
        let state = {
            let (a, b) = mark!(e, ink_kind);
            let (c, f) = mark!(e, ink_width);
            (a || c, b || f)
        };
        if title(ui, "Pen type and width", state) {
            let s = e.s_mut();
            (s.ink_kind, s.ink_width) = (d.ink_kind, d.ink_width);
        }
        ui.horizontal_wrapped(|ui| {
            for (i, (_, name)) in prefs::INK_KINDS.iter().enumerate() {
                ui.radio_value(&mut e.s_mut().ink_kind, i, *name);
            }
        });
        let (low, high) = prefs::INK_WIDTH;
        ui.add(egui::Slider::new(&mut e.s_mut().ink_width, low..=high).suffix(" pt"));
        note(
            ui,
            "Applies to newly drawn strokes; the strokes on screen stay as they were drawn.",
        );
    }
    ui.add_space(M.space[2]);
    if e.on(Cat::Measure, "Distance: two clicks") {
        ui.checkbox(&mut e.s_mut().click_length, "Distance: two clicks")
            .on_hover_text("When off, a distance is drawn by pressing and dragging");
    }
    if e.on(Cat::Measure, "Return to Scroll Slices after a measurement") {
        ui.checkbox(
            &mut e.s_mut().return_to_scroll,
            "Return to Scroll Slices after a measurement",
        );
    }
    note(
        ui,
        "Only the drawing appearance changes; measurement geometry, statistics and ROI values \
         stay the same.",
    );
}

pub fn viewing(e: &mut Editor, ui: &mut Ui) {
    let d = Settings::default();
    if e.on(Cat::Viewing, "Default screen layout") {
        if title(ui, "Default screen layout", mark!(e, layout)) {
            e.s_mut().layout = d.layout;
        }
        let (rows, columns) = e.s().layout;
        egui::ComboBox::from_id_salt("default-layout")
            .width(120.0)
            .selected_text(format!("{rows}×{columns}"))
            .show_ui(ui, |ui| {
                for r in 1..=crate::pane::MAX as u8 {
                    for c in 1..=crate::pane::MAX as u8 {
                        ui.selectable_value(&mut e.s_mut().layout, (r, c), format!("{r}×{c}"));
                    }
                }
            });
        note(
            ui,
            "Applies only to studies opened from now on; the layout and panes of open studies do \
             not change. The first series goes to the top-left pane and the other panes open \
             empty.",
        );
    }
    if e.on(Cat::Viewing, "Cine speed") {
        // The cine target is 1–60 frames per second, default 12. Only the speed is stored (no
        // frame, clip or path).
        if title(ui, "Cine speed", mark!(e, cine_fps)) {
            e.s_mut().cine_fps = d.cine_fps;
        }
        ui.add(
            egui::Slider::new(
                &mut e.s_mut().cine_fps,
                crate::cine::MIN_FPS..=crate::cine::MAX_FPS,
            )
            .step_by(1.0)
            .suffix(" fps"),
        );
        note(
            ui,
            "This is the target speed; the real speed depends on decoding and presentation and is \
             shown separately in the status bar. The frame time in the file (Frame Time) is not \
             used.",
        );
    }
    if e.on(Cat::Viewing, "Smooth scaling") {
        ui.add_space(M.space[2]);
        ui.checkbox(
            &mut e.s_mut().smooth,
            "Smooth scaling (pixel scaling when off)",
        );
        note(
            ui,
            "Applied to all panes when saved; for a single pane, use the “Pixel scaling” command. \
             Pixel values and measurements do not change.",
        );
    }
    if e.on(Cat::Viewing, "Planes with the same series number") {
        ui.add_space(M.space[2]);
        // Only the series cards and 2D navigation; scanning, series identity, stacks, MPR / MIP /
        // 3D and export work with the real stacks.
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(
                &mut e.draft.plan_order,
                "Show planes with the same series number one after another on a single card",
            );
            global_tag(ui);
        });
        note(
            ui,
            "Scrolls through the planes of the same study without a break, in acquisition order. \
             Applied on Save.",
        );
    }
}

/// The continuous tools and the measurements that can be assigned to the right button.
fn right_tools() -> impl Iterator<Item = Tool> {
    [Tool::Window, Tool::Scroll, Tool::Pan, Tool::Zoom]
        .into_iter()
        .chain(
            Kind::ALL
                .into_iter()
                .filter(|k| k.assignable())
                .map(Tool::Measure),
        )
}

fn short_name(t: Tool) -> &'static str {
    t.right_name().split(" · ").next().unwrap_or_default()
}

fn percent(ui: &mut Ui, value: &mut u16) {
    let (low, high) = prefs::SENSITIVITY;
    ui.add(
        egui::Slider::new(value, low..=high)
            .step_by(5.0)
            .suffix(" %"),
    );
}

pub fn mouse(e: &mut Editor, ui: &mut Ui) {
    let d = Settings::default();
    if e.on(Cat::Mouse, "Mouse diagram") {
        diagram(e, ui);
    }
    if e.on(Cat::Mouse, "Right-button tool") {
        if title(ui, "Right-button tool", mark!(e, right_tool)) {
            e.s_mut().right_tool = d.right_tool;
        }
        egui::ComboBox::from_id_salt("right-tool")
            .width(240.0)
            .selected_text(e.s().right_tool.right_name())
            .show_ui(ui, |ui| {
                for t in right_tools() {
                    ui.selectable_value(&mut e.s_mut().right_tool, t, t.right_name());
                }
            });
        note(
            ui,
            "Right-clicking a tool on the toolbar or a measurement in the measurement menu \
             assigns it too; that assignment is for this session only until you save. A small \
             triangle appears at the corner of the assigned tool.",
        );
    }
    if e.on(Cat::Mouse, "Middle-button tool") {
        if title(ui, "Middle-button tool", mark!(e, mouse.middle)) {
            e.s_mut().mouse.middle = d.mouse.middle;
        }
        let name = prefs::MIDDLE_TOOLS
            .iter()
            .find(|t| t.2 == e.s().mouse.middle)
            .map_or("Pan", |t| t.1);
        egui::ComboBox::from_id_salt("middle-tool")
            .width(240.0)
            .selected_text(name)
            .show_ui(ui, |ui| {
                for (_, name, t) in prefs::MIDDLE_TOOLS {
                    ui.selectable_value(&mut e.s_mut().mouse.middle, t, name);
                }
            });
        note(
            ui,
            "Drag with the wheel pressed. Measurement tools cannot be assigned to the middle \
             button.",
        );
    }
    if e.on(Cat::Mouse, "Wheel") {
        let state = {
            let (a, b) = mark!(e, mouse.wheel);
            let (c, f) = mark!(e, mouse.wheel_reverse);
            (a || c, b || f)
        };
        if title(ui, "Wheel", state) {
            let m = &mut e.s_mut().mouse;
            (m.wheel, m.wheel_reverse) = (d.mouse.wheel, d.mouse.wheel_reverse);
        }
        ui.radio_value(
            &mut e.s_mut().mouse.wheel,
            WheelAct::Slice,
            "The wheel changes the slice · Ctrl+wheel zooms (default)",
        );
        ui.radio_value(
            &mut e.s_mut().mouse.wheel,
            WheelAct::Zoom,
            "The wheel zooms · Ctrl+wheel changes the slice",
        );
        ui.checkbox(
            &mut e.s_mut().mouse.wheel_reverse,
            "Reverse the wheel direction",
        )
        .on_hover_text(
            "The slice and zoom directions reverse together; applies to the main window, MPR, \
             3D / MIP / MinIP and Volumetry",
        );
    }
    if e.on(Cat::Mouse, "Shift+wheel step") {
        if title(ui, "Shift+wheel step", mark!(e, mouse.shift_step)) {
            e.s_mut().mouse.shift_step = d.mouse.shift_step;
        }
        let (low, high) = prefs::SHIFT_STEP;
        ui.add(egui::Slider::new(&mut e.s_mut().mouse.shift_step, low..=high).suffix(" slices"));
        note(
            ui,
            "Number of slices skipped per notch while Shift is held (main window).",
        );
    }
    if e.on(Cat::Mouse, "Double-click") {
        if title(ui, "Double-click", mark!(e, mouse.double)) {
            e.s_mut().mouse.double = d.mouse.double;
        }
        for (_, name, act) in prefs::DOUBLE_ACTS {
            ui.radio_value(&mut e.s_mut().mouse.double, act, name);
        }
        if e.s().mouse.double == DoubleAct::Nothing {
            note(
                ui,
                "The maximize command is still available by shortcut (Keyboard Shortcuts › \
                 Maximize / Restore Pane).",
            );
        }
    }
    if e.on(Cat::Mouse, "Sensitivity") {
        let state = {
            let m = e.s().mouse;
            let now = (m.window, m.zoom, m.scroll, m.wheel_zoom);
            (
                e.base().is_some_and(|b| {
                    (
                        b.mouse.window,
                        b.mouse.zoom,
                        b.mouse.scroll,
                        b.mouse.wheel_zoom,
                    ) != now
                }),
                now != (100, 100, 100, 100),
            )
        };
        if title(ui, "Sensitivity", state) {
            let m = &mut e.s_mut().mouse;
            (m.window, m.zoom, m.scroll, m.wheel_zoom) = (100, 100, 100, 100);
        }
        super::wide(ui, |ui| {
            egui::Grid::new("sensitivity")
                .num_columns(2)
                .spacing([M.space[4], M.space[1]])
                .show(ui, |ui| {
                    ui.label("Window / level (W/L) drag");
                    percent(ui, &mut e.s_mut().mouse.window);
                    ui.end_row();
                    ui.label("Drag zoom");
                    percent(ui, &mut e.s_mut().mouse.zoom);
                    ui.end_row();
                    ui.label("Drag slice scrolling");
                    percent(ui, &mut e.s_mut().mouse.scroll);
                    ui.end_row();
                    ui.label("Wheel zoom");
                    percent(ui, &mut e.s_mut().mouse.wheel_zoom);
                    ui.end_row();
                });
        });
        note(
            ui,
            "100% is the standard behavior. The factor applies to mouse movement only: \
             measurements, geometry and pixel values are not affected. The W/L sensitivity also \
             applies in the MPR and Volumetry windows. Pan follows the cursor one to one, so it has no setting; \
             the 3D rotation sensitivity is in the MPR and 3D section.",
        );
    }
    if e.on(Cat::Mouse, "Modifier keys") {
        ui.add_space(M.space[2]);
        ui.label(RichText::new("Modifier keys (fixed)").color(P.text));
        super::wide(ui, |ui| {
            egui::Grid::new("modifiers")
                .num_columns(2)
                .striped(true)
                .spacing([M.space[4], M.space[1]])
                .show(ui, |ui| {
                    for (keys, what) in [
                        (
                            "Ctrl + left click",
                            "Add the pane to the sync group / remove it",
                        ),
                        ("Ctrl + left drag", "Move a measurement or marker"),
                        (
                            "Shift + left click",
                            "Take the other panes to this patient point",
                        ),
                        ("Alt + left drag", "Region selection"),
                        ("Ctrl + Shift + left drag", "Free pen"),
                        (
                            "Ctrl + wheel",
                            "The other wheel action (per the choice above)",
                        ),
                        ("Shift + wheel", "Fast slice step"),
                    ] {
                        ui.label(RichText::new(keys).monospace());
                        ui.label(what);
                        ui.end_row();
                    }
                });
        });
        note(
            ui,
            "Every mouse button has a single assignment and the modifier gestures are fixed, so \
             mouse assignments cannot conflict with each other.",
        );
    }
}

/// The mouse diagram: body, three buttons and wheel; next to each part its current assignment.
fn diagram(e: &Editor, ui: &mut Ui) {
    let s = e.s();
    let width = ui.available_width().min(520.0);
    // In a narrow area the labels are stacked on the right and the diagram gets taller.
    let narrow = width < 480.0;
    let height = if narrow { 200.0 } else { 150.0 };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let body = egui::Rect::from_center_size(
        Pos2::new(
            if narrow {
                rect.left() + 46.0
            } else {
                rect.center().x
            },
            rect.center().y,
        ),
        Vec2::new(68.0, 118.0),
    );
    let line = Stroke::new(1.5, P.text_secondary);
    painter.rect(
        body,
        30.0,
        theme::mix(P.surface, P.text, 0.06),
        line,
        egui::StrokeKind::Inside,
    );
    let split = body.top() + 48.0;
    painter.hline(body.x_range(), split, line);
    painter.vline(body.center().x, body.top()..=split, line);
    let wheel = egui::Rect::from_center_size(
        Pos2::new(body.center().x, body.top() + 26.0),
        Vec2::new(10.0, 22.0),
    );
    painter.rect(wheel, 5.0, P.accent, Stroke::NONE, egui::StrokeKind::Inside);
    let font = FontId::proportional(M.font_label);
    let small = FontId::proportional(M.font_small);
    let wheel_text = match s.mouse.wheel {
        WheelAct::Slice => "Wheel: slice · Ctrl: zoom",
        WheelAct::Zoom => "Wheel: zoom · Ctrl: slice",
    };
    let middle = prefs::MIDDLE_TOOLS
        .iter()
        .find(|t| t.2 == s.mouse.middle)
        .map_or("Pan", |t| t.1);
    let double = prefs::DOUBLE_ACTS
        .iter()
        .find(|d| d.2 == s.mouse.double)
        .map_or("", |d| d.1);
    let left = [
        (
            "Left button".to_string(),
            "Selected tool (toolbar)".to_string(),
        ),
        ("Double-click".to_string(), double.to_string()),
    ];
    let right = [
        (
            "Right button".to_string(),
            short_name(s.right_tool).to_string(),
        ),
        (
            "Middle button".to_string(),
            format!("{middle} (press and drag)"),
        ),
        (
            wheel_text.to_string(),
            format!(
                "Shift: {} slices{}",
                s.mouse.shift_step,
                if s.mouse.wheel_reverse {
                    " · reversed"
                } else {
                    ""
                }
            ),
        ),
    ];
    let label = |at: Pos2, right_aligned: bool, anchor: Pos2, head: &str, text: &str| {
        painter.line_segment([anchor, at], Stroke::new(1.0, P.border));
        painter.circle_filled(anchor, 2.0, P.text_secondary);
        let (gap, x) = if right_aligned {
            (-4.0, egui::Align::Max)
        } else {
            (4.0, egui::Align::Min)
        };
        // The title is above the line and the description right below it: the two read as a single
        // label.
        painter.text(
            at + Vec2::new(gap, 1.0),
            Align2([x, egui::Align::Max]),
            head,
            font.clone(),
            P.text,
        );
        painter.text(
            at + Vec2::new(gap, 2.0),
            Align2([x, egui::Align::Min]),
            text,
            small.clone(),
            P.muted,
        );
    };
    let left_button = Pos2::new(body.left() + 17.0, body.top() + 28.0);
    let right_button = Pos2::new(body.right() - 17.0, body.top() + 28.0);
    let wheel_top = Pos2::new(body.center().x, body.top() + 18.0);
    let wheel_low = Pos2::new(body.center().x, body.top() + 34.0);
    if narrow {
        // In a narrow area all labels are stacked on the right.
        let x = body.right() + 16.0;
        let anchors = [
            left_button,
            left_button + Vec2::new(0.0, 10.0),
            right_button,
            wheel_top,
            wheel_low,
        ];
        for (i, (head, text)) in left.iter().chain(&right).enumerate() {
            let at = Pos2::new(x, rect.top() + 22.0 + i as f32 * 38.0);
            label(at, false, anchors[i], head, text);
        }
        return;
    }
    let lx = body.left() - 40.0;
    let rx = body.right() + 40.0;
    label(
        Pos2::new(lx, body.top() + 26.0),
        true,
        left_button,
        &left[0].0,
        &left[0].1,
    );
    label(
        Pos2::new(lx, body.top() + 78.0),
        true,
        left_button + Vec2::new(0.0, 10.0),
        &left[1].0,
        &left[1].1,
    );
    for (i, anchor) in [right_button, wheel_top, wheel_low].into_iter().enumerate() {
        label(
            Pos2::new(rx, body.top() + 12.0 + i as f32 * 44.0),
            false,
            anchor,
            &right[i].0,
            &right[i].1,
        );
    }
}

pub fn overlay(e: &mut Editor, ui: &mut Ui) {
    if e.on(Cat::Overlay, "Built-in layout") {
        if title(ui, "Built-in layout", mark!(e, overlay)) {
            e.s_mut().overlay = Overlay::STANDARD;
        }
        ui.horizontal_wrapped(|ui| {
            for (name, set) in Overlay::SETS {
                if ui
                    .add(egui::Button::new(name).selected(e.s().overlay == set))
                    .clicked()
                {
                    e.s_mut().overlay = set;
                }
            }
            let custom = e.s().overlay.set_name() == "User-defined";
            ui.add_enabled(false, egui::Button::new("User-defined").selected(custom))
                .on_disabled_hover_text("Selected automatically when you change the boxes below");
        });
    }
    if e.on(Cat::Overlay, "Information to show") {
        ui.add_space(M.space[2]);
        ui.label(RichText::new("Information to show").color(P.text));
        for (i, (_, name, about)) in prefs::OVERLAY_ITEMS.iter().enumerate() {
            let mut on = e.s().overlay.get(i);
            ui.horizontal(|ui| {
                if ui.checkbox(&mut on, *name).changed() {
                    e.s_mut().overlay.set(i, on);
                }
                ui.label(RichText::new(*about).size(M.font_small).color(P.muted));
            });
        }
        note(
            ui,
            "In a narrow pane the text is shortened as before and does not overlap. The “Overlay \
             Text” command (its shortcut is in the Keyboard Shortcuts section) turns all of it \
             off temporarily.",
        );
    }
    if e.on(Cat::Overlay, "Warnings that are always shown") {
        ui.add_space(M.space[2]);
        ui.label(RichText::new("Warnings that are always shown").color(P.text));
        note(
            ui,
            "The right / left orientation letters, MIRRORED, lossy compression, missing or \
             default geometry, identity conflict, unsupported pixels and the SYNTHETIC mark are \
             not hidden in any layout.",
        );
        ui.label(
            RichText::new(
                "Hiding the overlay text is not de-identification: DICOM files, the tab name, the \
                 DICOM Information window and saved DICOM copies still carry patient information.",
            )
            .size(M.font_small)
            .color(P.warning),
        );
    }
}

pub fn volume(e: &mut Editor, ui: &mut Ui) {
    let d = Settings::default();
    if e.on(Cat::Volume, "MPR guide lines") {
        if title(ui, "MPR guide lines", mark!(e, mpr)) {
            e.s_mut().mpr = d.mpr;
        }
        super::wide(ui, |ui| {
            egui::Grid::new("mpr-look")
                .num_columns(2)
                .spacing([M.space[4], M.space[1]])
                .show(ui, |ui| {
                    ui.label("Line width");
                    ui.horizontal(|ui| {
                        for (i, (_, name, _)) in prefs::MPR_LINES.iter().enumerate() {
                            ui.radio_value(&mut e.s_mut().mpr.line, i, *name);
                        }
                    });
                    ui.end_row();
                    ui.label("Rotation handle");
                    ui.horizontal(|ui| {
                        for (i, (_, name, _)) in prefs::MPR_HANDLES.iter().enumerate() {
                            ui.radio_value(&mut e.s_mut().mpr.handle, i, *name);
                        }
                    });
                    ui.end_row();
                });
        });
        ui.checkbox(
            &mut e.s_mut().mpr.lines,
            "Guide lines are visible when the window opens",
        )
        .on_hover_text("In the MPR window the L key and the toolbar always toggle the lines");
        note(
            ui,
            "An open MPR window is redrawn immediately; no reslice is computed. The click area of \
             the handle stays the same regardless of its size.",
        );
    }
    if e.on(Cat::Volume, "3D start-up surface") {
        if title(
            ui,
            "3D start-up surface (Shaded Surface)",
            mark!(e, surface),
        ) {
            e.s_mut().surface = d.surface;
        }
        ui.horizontal_wrapped(|ui| {
            for (_, name, surface) in prefs::SURFACES {
                ui.radio_value(&mut e.s_mut().surface, surface, name);
            }
        });
        note(
            ui,
            "The 3D page opens with this surface; it can always be changed in the window with the \
             keys 1–4. An open 3D window is not affected. When the start-up surface is not bone, \
             the bone model is built only when Bone is selected.",
        );
    }
    if e.on(Cat::Volume, "3D rotation sensitivity") {
        if title(ui, "3D rotation sensitivity", mark!(e, mouse.orbit)) {
            e.s_mut().mouse.orbit = d.mouse.orbit;
        }
        percent(ui, &mut e.s_mut().mouse.orbit);
        note(
            ui,
            "100% is the standard behavior. Applies to rotation with the mouse only; the step of \
             the arrow keys and the camera model do not change, and the model is not rebuilt.",
        );
    }
    if e.on(Cat::Volume, "Fixed items") {
        ui.add_space(M.space[2]);
        ui.label(RichText::new("Fixed in this version").color(P.text));
        note(
            ui,
            "The plane colors are an anatomical code (axial, coronal, sagittal) and cannot be \
             changed. Reslicing, the MIP / MinIP presets (including the 20 mm lung nodule preset) \
             and the geometry, lighting and quality level of the bone model belong to the \
             computation; personalization does not touch them.",
        );
    }
}

/// Byte count: below 1 MiB it is written in KiB (so that a small reservation does not show as "0
/// MiB").
fn mib(bytes: lean_resources::ByteCount) -> String {
    let b = bytes.as_bytes();
    if b == 0 || b >= 1 << 20 {
        format!("{} MiB", b >> 20)
    } else {
        format!("{} KiB", b.div_ceil(1024))
    }
}

fn backend_name(id: &str) -> String {
    match id {
        "Dx12" => "DirectX 12".into(),
        "Vulkan" => "Vulkan".into(),
        "Gl" => "OpenGL".into(),
        other => other.into(),
    }
}

fn device_name(id: &str) -> String {
    match id {
        "DiscreteGpu" => "Discrete graphics card".into(),
        "IntegratedGpu" => "Integrated graphics card".into(),
        "VirtualGpu" => "Virtual graphics card".into(),
        "Cpu" => "Processor (software)".into(),
        other => other.into(),
    }
}

pub fn performance(e: &mut Editor, ui: &mut Ui, perf: &Perf) {
    let grid = |ui: &mut Ui, id: &str, rows: &[(&str, String)]| {
        super::wide(ui, |ui| {
            egui::Grid::new(id)
                .num_columns(2)
                .striped(true)
                .spacing([M.space[4], M.space[1]])
                .show(ui, |ui| {
                    for (name, value) in rows {
                        ui.label(RichText::new(*name).color(P.text_secondary));
                        ui.label(value);
                        ui.end_row();
                    }
                });
        });
    };
    let s = &perf.snapshot;
    if e.on(Cat::Performance, "Graphics card") {
        ui.add_space(M.space[2]);
        ui.label(RichText::new("Graphics card").color(P.text));
        match &perf.adapter {
            Some(a) => grid(
                ui,
                "perf-gpu",
                &[
                    ("Adapter", a.name.clone()),
                    ("Backend", backend_name(&a.backend)),
                    (
                        "Type",
                        if a.software {
                            format!("{} (software rendering)", device_name(&a.device_type))
                        } else {
                            device_name(&a.device_type)
                        },
                    ),
                    ("Driver", a.driver.clone()),
                    (
                        "GPU texture budget",
                        format!(
                            "{} MiB ({})",
                            perf.gpu_budget.0,
                            if perf.gpu_explicit {
                                "from the command line"
                            } else {
                                "automatic, by adapter type"
                            }
                        ),
                    ),
                    ("3D model budget", format!("{} MiB", perf.gpu_budget.1)),
                ],
            ),
            None => note(ui, "The graphics card is not ready yet."),
        }
        note(
            ui,
            "The budgets are the application's own limits. The current load percentage of the \
             graphics card and the total VRAM use are not measured, so they are not shown.",
        );
    }
    if e.on(Cat::Performance, "Managed memory") {
        ui.add_space(M.space[2]);
        ui.label(RichText::new("Managed memory").color(P.text));
        let pressure = match s.effective.pressure {
            lean_resources::PressureLevel::Normal => "Normal",
            lean_resources::PressureLevel::Elevated => "Elevated",
            lean_resources::PressureLevel::High => "High",
            lean_resources::PressureLevel::Critical => "Critical",
        };
        grid(
            ui,
            "perf-ram",
            &[
                ("Hard limit", mib(s.hard_limit)),
                ("Soft target", mib(s.effective.soft_target)),
                ("System memory pressure", pressure.to_string()),
                ("Managed reservations", mib(s.reserved)),
                ("Active reservations", s.active_reservations.to_string()),
                (
                    "Upper limit for a volume",
                    mib(s.effective.volume_max_bytes),
                ),
            ],
        );
        note(
            ui,
            "A reservation is cache and working space that the application sets aside from its \
             budget; it is not the process memory shown by the operating system. The values are \
             updated while this window is open and when it is redrawn; nothing is measured in the \
             background.",
        );
    }
    if e.on(Cat::Performance, "Caches") {
        ui.add_space(M.space[2]);
        ui.label(RichText::new("Caches (managed RAM)").color(P.text));
        use lean_resources::ResourceClass as C;
        let of = |c: C| mib(s.by_class[c as usize]);
        grid(
            ui,
            "perf-cache",
            &[
                ("Decoded frames", of(C::DecodedFrame)),
                ("Volumes (MPR / 3D)", of(C::Volume)),
                ("Thumbnails", of(C::Thumbnail)),
                ("Rendered frames", of(C::RenderedFrame)),
                ("Decode working space", of(C::DecodeWorking)),
                ("Cache target", mib(s.effective.cache_target)),
            ],
        );
        note(
            ui,
            "When memory pressure rises, unused volumes and old frames are released \
             automatically; the open image is not affected.",
        );
    }
    if e.on(Cat::Performance, "Workers") {
        ui.add_space(M.space[2]);
        ui.label(RichText::new("Workers").color(P.text));
        grid(
            ui,
            "perf-cpu",
            &[
                ("Logical processors", perf.cpus.to_string()),
                (
                    "2D decode workers",
                    crate::engine::decode_workers().to_string(),
                ),
                (
                    "Pending / running managed jobs",
                    format!("{} / {}", s.waiting_jobs, s.active_jobs),
                ),
            ],
        );
        note(
            ui,
            "The worker counts are automatic in this version; a manual limit is not offered \
             because a wrong setting would slow scrolling down.",
        );
    }
    if e.on(Cat::Performance, "Memory upper limit") {
        let unsaved = e.draft.memory_cap != e.baseline.memory_cap;
        if title(ui, "Memory upper limit", (unsaved, e.draft.memory_cap != 0)) {
            e.draft.memory_cap = 0;
        }
        let text = |v: u32| {
            if v == 0 {
                "Automatic (recommended)".to_string()
            } else {
                format!("At most {v} MiB")
            }
        };
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("memory-cap")
                .width(200.0)
                .selected_text(text(e.draft.memory_cap))
                .show_ui(ui, |ui| {
                    for v in prefs::MEMORY_CAPS {
                        ui.selectable_value(&mut e.draft.memory_cap, v, text(v));
                    }
                });
            global_tag(ui);
        });
        let now = match (perf.limit, perf.limit_from_cli) {
            (Some(v), true) => format!("The command-line limit applies in this session: {v} MiB."),
            (Some(v), false) => format!("The limit in this session: {v} MiB."),
            (None, _) => "The automatic limit applies in this session.".to_string(),
        };
        note(
            ui,
            &format!(
                "{now} The choice only narrows the upper limit: the automatic policy does not \
                 exceed a quarter of the physical memory and reduces itself under pressure. The \
                 change takes effect when the application is restarted."
            ),
        );
    }
}

pub fn about(
    e: &mut Editor,
    ui: &mut Ui,
    path: Option<&std::path::Path>,
    updates: &crate::update::Updates,
    acts: &mut Vec<crate::app::Act>,
) {
    if e.on(Cat::About, "Version") {
        ui.add_space(M.space[2]);
        ui.label(RichText::new("LeanDicom").color(P.text));
        note(
            ui,
            &format!(
                "Version {} · {} build",
                env!("CARGO_PKG_VERSION"),
                if cfg!(debug_assertions) {
                    "debug"
                } else {
                    "release"
                }
            ),
        );
        // The holder and the address come from `[workspace.package]` in the root `Cargo.toml`.
        note(
            ui,
            &format!(
                "Copyright 2026 {} · Apache License 2.0",
                env!("CARGO_PKG_AUTHORS")
            ),
        );
        ui.add(egui::Label::new(RichText::new(env!("CARGO_PKG_REPOSITORY")).monospace()).wrap());
    }
    if e.on(Cat::About, "Updates") {
        crate::update::about(updates, ui, acts);
    }
    if e.on(Cat::About, "Settings file") {
        ui.add_space(M.space[2]);
        ui.label(RichText::new("Settings file").color(P.text));
        match path {
            Some(p) => {
                ui.add(egui::Label::new(RichText::new(p.display().to_string()).monospace()).wrap());
            }
            None => note(ui, "Settings are not written to disk in this session."),
        }
        note(
            ui,
            &format!(
                "Format {}. The file contains preferences only: theme, shortcuts, toolbar layout, \
                 mouse settings, and profile and preset names. Patient information, UIDs, folder \
                 paths, opened studies and measurement results are not written. A file that \
                 cannot be read or that belongs to a newer version is not overwritten; a backup \
                 is made next to it before a save.",
                prefs::FORMAT
            ),
        );
    }
    if e.on(Cat::About, "Intended use") {
        ui.add_space(M.space[2]);
        ui.label(RichText::new(crate::usage::TITLE).color(P.text));
        ui.add(egui::Label::new(RichText::new(crate::usage::TEXT).color(P.warning)).wrap());
    }
    if e.on(Cat::About, "License") {
        ui.add_space(M.space[2]);
        ui.label(RichText::new("License").color(P.text));
        note(
            ui,
            "LeanDicom is provided under the Apache License 2.0, without warranty of any kind. \
             The third-party packages it uses remain under their own licenses: their texts and \
             notices are in the THIRD_PARTY_NOTICES file that comes with the program. DICOM® is a \
             registered trademark of the National Electrical Manufacturers Association.",
        );
    }
}
