//! `--clip-smoke`: the multi-frame clip card, the player at the bottom, and switching clips on the
//! same frame with the wheel. Letter and frame number are read from the PRESENTED pixels
//! (`fixture::angio_pixels`), not from text. Input is at the level of egui or the event handlers.
//! Pending frames are held with `hold_results`: the order does not depend on timing.

use winit::event::MouseScrollDelta;

use super::sheets::idle;
use super::*;
use crate::app::SheetAct;
use crate::cine::Stop;
use crate::measure::Kind;
use crate::shell::{Backend, Fake};

/// The stack of clip `letter` (from the file name).
fn slot(app: &App, letter: char) -> usize {
    let stacks = app.study.as_ref().unwrap().stacks();
    let end = format!("-{letter}.dcm");
    (0..stacks.len())
        .find(|&i| {
            stacks[i]
                .slices
                .first()
                .is_some_and(|s| s.key.path.to_string_lossy().ends_with(&end))
        })
        .unwrap_or(0)
}

/// The static series of 20 slices.
fn still(app: &App) -> usize {
    let stacks = app.study.as_ref().unwrap().stacks();
    (stacks.iter())
        .position(|s| !s.clip && s.slices.len() == 20)
        .unwrap_or(0)
}

/// The marker of the pane on screen: (letter, 1-based frame).
fn seen(app: &mut App, pane: usize) -> Option<(char, usize)> {
    let overlay = std::mem::replace(&mut app.overlay, false);
    let paint = app.build_ui();
    app.overlay = overlay;
    let mut paint = paint?;
    let quads = app.quads();
    let id = app.panes.get(pane)?.id;
    let (w, _, rgba) = (app.presenter.as_mut()?.capture(&mut paint, &quads)).ok()?;
    let r = quads.iter().find(|q| q.0 == id)?.1.rect;
    let at = |x: f64| {
        let side = fixture::ANGIO_SIDE as f64;
        let x = (r.x + r.w * x / side) as usize;
        let y = (r.y + r.h * 4.0 / side) as usize;
        f64::from(rgba.get((y * w as usize + x) * 4).copied().unwrap_or(0))
    };
    let (frame, letter) = (at(4.0), at(12.0));
    // A MONOCHROME1 clip (D) is inverted on screen.
    let inverted = app.panes[pane].shown.as_ref().is_some_and(|s| {
        let slice = &app.study.as_ref().unwrap().stacks()[s.request.series].slices[0];
        slice.key.path.to_string_lossy().ends_with("-D.dcm")
    });
    // File window 110/220: the values 0–219 are spread over 0–255.
    let value = |v: f64| (if inverted { 255.0 - v } else { v }) * 219.0 / 255.0;
    let letter = ((value(letter) - 20.0) / 20.0).round() as u8;
    let frame = ((value(frame) - 20.0) / 8.0).round() as usize + 1;
    Some(((b'A' + letter) as char, frame))
}

/// Is the on-screen marker of the active pane `want`; if not, writes to the error stream.
fn shows(app: &mut App, want: (char, usize)) -> bool {
    let got = seen(app, app.active);
    if got != Some(want) {
        eprintln!("expected {want:?}, seen {got:?}");
    }
    got == Some(want)
}

fn wheel(app: &mut App, notches: f32) {
    let v = app.pane().viewport;
    app.cursor = (v.x + v.w * 0.5, v.y + v.h * 0.6);
    app.wheel_event(MouseScrollDelta::LineDelta(0.0, notches));
}

fn has(app: &App, hit: &str) -> bool {
    app.hits.iter().any(|h| h.0 == hit)
}

/// (clip index, frame in file, scope position, scope length), 1-based.
fn bar(app: &App) -> Option<(usize, usize, usize, usize)> {
    let c = app.clip_bar()?;
    Some((c.at + 1, c.frame + 1, c.position_shown + 1, c.total))
}

fn open_card(app: &mut App, letter: char) {
    let first = slot(app, letter);
    app.act(Act::Tap(first, None, false));
}

/// The (stack, frame) presented in the active pane.
fn frame_of(app: &App) -> Option<(usize, usize)> {
    let s = app.pane().shown.as_ref()?;
    Some((s.request.series, s.request.slice))
}

impl MprCheck {
    pub fn clips(shots: Option<PathBuf>) -> Self {
        let mut s = Self {
            name: "klip",
            steps: Vec::new(),
            at: 0,
            since: Instant::now(),
            ck: Ck {
                shots,
                ..Ck::default()
            },
            done: false,
            show: false,
            turn: false,
        };
        s.clip_open();
        s.clip_paused();
        s.clip_playing();
        s.clip_controls();
        s.clip_edges();
        s.clip_elsewhere();
        s.clip_speed();
        s
    }

    fn clip_open(&mut self) {
        let mut phase = 0;
        let dir = std::cell::RefCell::new(None);
        self.push("clip card", move |app, ck| {
            match phase {
                0 => {
                    if app.presenter.is_none() || !app.fonts_ready() {
                        return false;
                    }
                    let Ok(d) = fixture::angio() else {
                        ck.check("fixture", false);
                        return true;
                    };
                    app.drop_path(d.path().join("KISI BIR"));
                    *dir.borrow_mut() = Some(d);
                }
                1 => {
                    if !idle(app) {
                        return false;
                    }
                    let study = app.study.clone().unwrap();
                    let cards = study.cards(true);
                    let card = |c: char| {
                        let of = cards.of(slot(app, c)).unwrap();
                        (of.plans.len(), of.total, of.number, of.clip)
                    };
                    ck.check(
                        "Series 5: A and B on one card, 2 clips, 50 frames (separate \
                         SeriesInstanceUID)",
                        card('A') == (2, 50, Some(5), true),
                    );
                    ck.check(
                        "Series 6: C and D on one card, 37 frames (same SeriesInstanceUID, \
                         different lengths)",
                        card('C') == (2, 37, Some(6), true),
                    );
                    ck.check(
                        "the Series 5 clip of another date is a separate card; the static Series \
                         5 is not on the clip card",
                        card('I').0 == 1 && cards.of(slot(app, 'A')) != cards.of(slot(app, 'I')),
                    );
                    let old = study.cards(false);
                    ck.check(
                        "clips are separate cards while the grouping preference is off",
                        old.of(slot(app, 'A')) != old.of(slot(app, 'B')),
                    );
                    open_card(app, 'A');
                }
                2 => {
                    if !idle(app) {
                        return false;
                    }
                    app.draw();
                    ck.check(
                        "there is a player when the card opens, and it does not play on its own",
                        has(app, "klip-oynat") && app.cine.playing().is_none(),
                    );
                    ck.check("A1 on screen", shows(app, ('A', 1)));
                    app.act(Act::Branch(slot(app, 'A')));
                    app.act(Act::DicomInfo);
                    let text = app.info_text.clone();
                    ck.check(
                        "DICOM information: type, frames, encoding and group state",
                        text.contains("Object type: X-Ray Angiographic")
                            && text.contains("Frames in file: 25")
                            && text.contains("Grouping: in a group, clip 1/2"),
                    );
                    // Clipboard: fake only; the real Windows clipboard is not touched.
                    let fake = std::sync::Arc::new(std::sync::Mutex::new(Fake::default()));
                    let real = std::mem::replace(&mut app.shell, Backend::Fake(fake.clone()));
                    app.draw();
                    app.draw();
                    let copied = || fake.lock().unwrap().copied.clone();
                    ck.check(
                        "the clipboard does not change when the window opens",
                        copied().is_empty(),
                    );
                    app.click("bilgi-kopyala");
                    app.draw();
                    ck.check(
                        "Copy button: the whole value",
                        copied() == ["AORTA ARKI HAM"],
                    );
                    ck.check(
                        "there is feedback, and it carries no content",
                        !app.info_note.is_empty() && !app.info_note.contains("AORTA"),
                    );
                    shot_main(app, ck, "12e1_bilgi");
                    let at = app.hits.iter().find(|h| h.0 == "info-value").unwrap().1;
                    let y = at.center().y;
                    let from = egui::pos2(at.left() + 0.5, y);
                    app.egui_drag(from, egui::pos2(from.x + 45.0, y));
                    app.egui_copy();
                    app.draw();
                    let part = copied().get(1).cloned().unwrap_or_default();
                    ck.check(
                        "Ctrl+C: only the selected part",
                        part.len() > 1 && part.len() < 14 && "AORTA ARKI HAM".starts_with(&part),
                    );
                    fake.lock().unwrap().busy = true;
                    app.click("bilgi-kopyala");
                    app.draw();
                    ck.check(
                        "clipboard busy: no success is reported",
                        copied().len() == 2 && app.info_note.contains("busy"),
                    );
                    app.shell = real;
                    app.act(Act::Confirm(false));
                    return true;
                }
                _ => return true,
            }
            phase += 1;
            false
        });
    }

    /// Flow 1: paused A10 ↔ B10.
    fn clip_paused(&mut self) {
        let mut phase = 0;
        self.push("paused switch", move |app, ck| {
            if !idle(app) {
                return false;
            }
            app.draw();
            match phase {
                0 => app.act(Act::PaneSlice(0, 9)),
                1 => {
                    ck.check(
                        "A10",
                        shows(app, ('A', 10)) && bar(app) == Some((1, 10, 10, 50)),
                    );
                    shot_main(app, ck, "12e1_A10");
                    wheel(app, -1.0);
                }
                2 => {
                    ck.check(
                        "one notch: B10, clip 2/2, total 35/50, not playing",
                        shows(app, ('B', 10))
                            && bar(app) == Some((2, 10, 35, 50))
                            && app.cine.playing().is_none(),
                    );
                    shot_main(app, ck, "12e1_B10");
                    wheel(app, 1.0);
                }
                3 => {
                    ck.check("reverse notch: A10", shows(app, ('A', 10)));
                    wheel(app, -0.4);
                    wheel(app, -0.4);
                }
                4 => {
                    ck.check(
                        "half a notch does not change the clip",
                        shows(app, ('A', 10)),
                    );
                    wheel(app, -0.4);
                }
                5 => {
                    ck.check(
                        "B10 once the fractions add up to a notch",
                        shows(app, ('B', 10)),
                    );
                    wheel(app, 1.0);
                }
                6 => {
                    ck.check(
                        "when the direction changes, the remaining fraction does not swallow the \
                         reverse notch: A10",
                        shows(app, ('A', 10)),
                    );
                    return true;
                }
                _ => return true,
            }
            phase += 1;
            false
        });
    }

    /// Flow 2: A10 on screen, A11 in flight; the wheel brings B10, then the clock brings B11.
    fn clip_playing(&mut self) {
        let mut phase = 0;
        self.push("switch while playing", move |app, ck| {
            app.redraw();
            let (a, b) = (slot(app, 'A'), slot(app, 'B'));
            match phase {
                0 => {
                    if !idle(app) {
                        return false;
                    }
                    app.draw();
                    app.hold_results();
                    ck.check("play button", app.click("klip-oynat"));
                }
                1 => {
                    if app.held() < 1 {
                        return false;
                    }
                    ck.check(
                        "A11 was requested and is pending, with A10 on screen",
                        app.cine.waiting() == Some(10) && frame_of(app) == Some((a, 9)),
                    );
                    wheel(app, -1.0);
                }
                2 => {
                    if app.held() < 2 {
                        return false;
                    }
                    app.release_held();
                    app.draw();
                    ck.check(
                        "a late A11 is not published",
                        frame_of(app) == Some((a, 9)) && shows(app, ('A', 10)),
                    );
                    app.release_held();
                    app.draw();
                    ck.check(
                        "B10 is presented first, and playback continues",
                        shows(app, ('B', 10))
                            && app.cine.playing().is_some()
                            && app.cine.waiting().is_none(),
                    );
                }
                3 => {
                    if app.held() < 1 {
                        return false;
                    }
                    ck.check(
                        "the next request is B11 only",
                        app.held() == 1
                            && app.pane().wanted.map(|w| (w.series, w.slice)) == Some((b, 10)),
                    );
                    app.release_held();
                    app.draw();
                    ck.check("B11", shows(app, ('B', 11)));
                    // Pause during the switch: the target clip arrives, and playback does not start
                    // again.
                    wheel(app, 1.0);
                    app.key(&Key::Named(NamedKey::Space), false);
                    app.stop_holding();
                }
                _ => {
                    if !idle(app) {
                        return false;
                    }
                    app.draw();
                    ck.check(
                        "pause during the switch: A11 is shown and stays",
                        app.cine.playing().is_none() && shows(app, ('A', 11)),
                    );
                    return true;
                }
            }
            phase += 1;
            false
        });
    }

    /// Flow 3: buttons, slider, scope, loop.
    fn clip_controls(&mut self) {
        let mut phase = 0;
        let mut steps = 0;
        self.push("player", move |app, ck| {
            let playing = app.cine.playing().is_some();
            if !playing && !idle(app) {
                return false;
            }
            app.redraw();
            app.draw();
            match phase {
                0 => {
                    wheel(app, -1.0);
                    app.act(Act::PaneSlice(0, 34));
                }
                1 => {
                    ck.check(
                        "scope menu: Single Clip; the frame on screen is kept (B10, 10/25)",
                        app.click("klip-kapsam")
                            && app.click("kapsam-tek")
                            && bar(app) == Some((2, 10, 10, 25)),
                    );
                    shot_main(app, ck, "12e1_tek_klip");
                    app.click("clip-prev");
                }
                2 => {
                    ck.check("previous: B9", shows(app, ('B', 9)));
                    app.click("klip-sonraki");
                }
                3 => {
                    ck.check("next: B10", shows(app, ('B', 10)));
                    app.click("klip-son");
                }
                4 => {
                    ck.check("son: B25", shows(app, ('B', 25)));
                    app.click("klip-sonraki");
                }
                5 => {
                    ck.check(
                        "a manual step does not wrap at the end: B25",
                        shows(app, ('B', 25)),
                    );
                    app.act(Act::CineSpeed(30));
                    app.key(&Key::Named(NamedKey::Space), false);
                    ck.check("Space plays", app.cine.playing().is_some());
                }
                6 => {
                    let at = frame_of(app).unwrap().1;
                    if at == 24 {
                        return false;
                    }
                    ck.check(
                        "loop: B25 → B1",
                        at < 6 && frame_of(app).unwrap().0 == slot(app, 'B'),
                    );
                    app.click("klip-dur");
                }
                7 => {
                    ck.check(
                        "Stop: the first frame of the single-clip scope, B1",
                        app.cine.playing().is_none() && shows(app, ('B', 1)),
                    );
                    ck.check(
                        "the loop button turns it off",
                        app.click("clip-loop") && !app.cine.looping,
                    );
                    app.act(Act::PaneSlice(0, 21));
                }
                8 => {
                    app.click("klip-oynat");
                    steps = 0;
                }
                9 => {
                    steps += 1;
                    if app.cine.playing().is_some() && steps < 2000 {
                        return false;
                    }
                    ck.check(
                        "loop off: stays at B25",
                        app.cine.last_stop == Some(Stop::End) && shows(app, ('B', 25)),
                    );
                    app.click("clip-loop");
                    // Slider: drag to the middle; because it was stopped at the start, it does not
                    // play on release.
                    let r = app.hits.iter().find(|h| h.0 == "clip-track").unwrap().1;
                    let y = r.center().y;
                    app.egui_drag(egui::pos2(r.right() - 9.0, y), egui::pos2(r.center().x, y));
                }
                10 => {
                    ck.check(
                        "slider: frame 13, stays stopped",
                        shows(app, ('B', 13))
                            && app.cine.playing().is_none()
                            && app.scrub.is_none(),
                    );
                    app.click("klip-oynat");
                    let r = app.hits.iter().find(|h| h.0 == "clip-track").unwrap().1;
                    let y = r.center().y;
                    app.egui_drag(egui::pos2(r.center().x, y), egui::pos2(r.left() + 9.0, y));
                    ck.check(
                        "playback continues when the slider is released while playing",
                        app.cine.playing().is_some() && app.pane().slice < 4,
                    );
                    app.key(&Key::Named(NamedKey::Space), false);
                }
                11 => {
                    ck.check(
                        "All Clips scope",
                        app.click("klip-kapsam")
                            && app.click("scope-all")
                            && app.clip_bar().is_some_and(|c| c.total == 50 && !c.single),
                    );
                    app.act(Act::PaneSlice(0, 24));
                }
                12 => {
                    ck.check("A25", shows(app, ('A', 25)));
                    app.click("klip-sonraki");
                }
                13 => {
                    ck.check("with all clips, B1 follows A25", shows(app, ('B', 1)));
                    app.click("clip-prev");
                }
                14 => {
                    ck.check("A25 comes before B1", shows(app, ('A', 25)));
                    wheel(app, -1.0);
                }
                15 => {
                    ck.check(
                        "the wheel, however, goes A25 → B25 (total 50/50)",
                        shows(app, ('B', 25)) && bar(app) == Some((2, 25, 50, 50)),
                    );
                    app.key(&Key::Named(NamedKey::Space), false);
                }
                16 => {
                    let at = frame_of(app).unwrap();
                    if at == (slot(app, 'B'), 24) {
                        return false;
                    }
                    ck.check(
                        "at the end of the card B25 → A1",
                        at.0 == slot(app, 'A') && at.1 < 6,
                    );
                    app.act(Act::PaneSlice(0, 22));
                    app.key(&Key::Named(NamedKey::Space), false);
                }
                17 => {
                    let at = frame_of(app).unwrap();
                    if at.0 != slot(app, 'B') {
                        return false;
                    }
                    ck.check(
                        "playback does not stop at the clip boundary: A25 → B1",
                        app.cine.playing().is_some() && at.1 < 6,
                    );
                    shot_main(app, ck, "12e1_oynarken_sinir");
                    app.click("klip-dur");
                }
                18 => {
                    ck.check(
                        "Stop: the first frame of all clips, A1",
                        shows(app, ('A', 1)),
                    );
                    // Lower row: B only.
                    app.act(Act::Tap(slot(app, 'A'), Some(1), false));
                }
                _ => {
                    ck.check(
                        "plane row: B only, 1/25",
                        shows(app, ('B', 1)) && bar(app) == Some((2, 1, 1, 25)),
                    );
                    wheel(app, 1.0);
                    ck.check(
                        "in the single-clip scope the wheel switches to A, and the scope stays \
                         single clip",
                        app.pane().single && app.pane().series == slot(app, 'A'),
                    );
                    return true;
                }
            }
            phase += 1;
            false
        });
    }

    /// Flow 4: fast forward and back, different lengths, a single clip, three clips, an unreadable
    /// target, stop reasons.
    fn clip_edges(&mut self) {
        let mut phase = 0;
        self.push("ends", move |app, ck| {
            let waiting = app.held() > 0 || matches!(phase, 2 | 13);
            if !waiting && !idle(app) {
                return false;
            }
            app.redraw();
            app.draw();
            match phase {
                0 => {
                    open_card(app, 'A');
                    app.act(Act::PaneSlice(0, 11));
                }
                1 => {
                    ck.check("A12", shows(app, ('A', 12)));
                    app.hold_results();
                    wheel(app, -1.0);
                    wheel(app, 1.0);
                    ck.check(
                        "fast A→B→A: returned to the frame on screen, with no pending target",
                        app.pane().series == slot(app, 'A')
                            && app.pane().wanted.map(|w| w.seq)
                                == app.pane().shown.as_ref().map(|s| s.request.seq),
                    );
                }
                2 => {
                    // The B12 job may already have started; if it arrives it must not be published.
                    app.stop_holding();
                    app.draw();
                    ck.check(
                        "a late B12 does not land on top of A",
                        shows(app, ('A', 12)),
                    );
                    wheel(app, -5.0);
                }
                3 => {
                    ck.check("five fast notches: B12", shows(app, ('B', 12)));
                    // An unreadable target.
                    app.hold_results();
                    wheel(app, -1.0);
                    let w = app.pane().wanted.unwrap();
                    let before = app.failures.len();
                    app.inject_error(w);
                    app.failures.truncate(before);
                    app.stop_holding();
                    app.draw();
                    ck.check(
                        "unreadable target: B12 stays on screen and in the label, and the reason \
                         is shown",
                        shows(app, ('B', 12))
                            && bar(app) == Some((2, 12, 37, 50))
                            && app.status.contains("could not be read"),
                    );
                    ck.notes.push(app.status.clone());
                    open_card(app, 'C');
                    app.act(Act::PaneSlice(0, 19));
                }
                4 => {
                    ck.check("C20", shows(app, ('C', 20)));
                    wheel(app, -1.0);
                    ck.check(
                        "the short clip does not have this frame: stays at C20",
                        app.pane().series == slot(app, 'C')
                            && app
                                .status
                                .starts_with("The other clip does not have this frame"),
                    );
                    app.act(Act::PaneSlice(0, 4));
                }
                5 => wheel(app, -1.0),
                6 => {
                    ck.check(
                        "C5 → D5 (same SeriesInstanceUID, MONOCHROME1)",
                        shows(app, ('D', 5)),
                    );
                    shot_main(app, ck, "12e1_D5");
                    open_card(app, 'E');
                    app.act(Act::PaneSlice(0, 3));
                }
                7 => {
                    ck.check("a single clip has a player too", has(app, "klip-oynat"));
                    ck.check("a single clip has no scope menu", !has(app, "klip-kapsam"));
                    wheel(app, -1.0);
                    ck.check(
                        "with a single clip the wheel does not skip frames",
                        app.pane().slice == 3 && app.status.starts_with("There is no other clip"),
                    );
                    shot_main(app, ck, "12e1_tek_dosya");
                    app.act(Act::Cine);
                }
                8 => {
                    if frame_of(app).unwrap().1 < 5 {
                        return false;
                    }
                    ck.check(
                        "cine plays with a single clip",
                        app.cine.playing().is_some(),
                    );
                    app.stop_cine(Stop::Focus);
                    ck.check("focus loss stops it", app.cine.playing().is_none());
                    open_card(app, 'F');
                }
                9 => {
                    ck.check("three unnamed clips: F1", shows(app, ('F', 1)));
                    wheel(app, -1.0);
                }
                10 => {
                    ck.check("F → G", shows(app, ('G', 1)));
                    wheel(app, -1.0);
                }
                11 => {
                    ck.check(
                        "G → H, neutral name",
                        shows(app, ('H', 1)) && app.clip_bar().is_some_and(|c| c.name == "Clip 3"),
                    );
                    wheel(app, -1.0);
                }
                12 => {
                    ck.check("wraps at the end: H → F", shows(app, ('F', 1)));
                    // Stop during the switch.
                    app.act(Act::PaneSlice(0, 3));
                    app.act(Act::Cine);
                }
                13 => {
                    if frame_of(app).unwrap().1 < 5 {
                        return false;
                    }
                    app.hold_results();
                    wheel(app, -1.0);
                    app.click("klip-dur");
                    app.stop_holding();
                }
                14 => {
                    ck.check(
                        "Stop during the switch: the first frame of the scope, F1, not playing",
                        app.cine.playing().is_none() && shows(app, ('F', 1)),
                    );
                    app.act(Act::Cine);
                    crate::grid::measure::tool(app, Kind::Length);
                    crate::grid::measure::draw(app, 0, (30.0, 60.0), (90.0, 60.0));
                    ck.check(
                        "starting a measurement stops cine",
                        app.cine.playing().is_none(),
                    );
                    app.act(Act::Undo);
                    app.act(Act::Tool(crate::input::Tool::Scroll));
                }
                _ => return true,
            }
            phase += 1;
            false
        });
    }

    /// Flow 5: static series, tiled grid, 2×2 and a narrow window.
    fn clip_elsewhere(&mut self) {
        let mut phase = 0;
        let mut tall = 0.0;
        let mut since = Instant::now();
        self.push("static series and several panes", move |app, ck| {
            if !idle(app) || since.elapsed().as_millis() < 150 {
                return false;
            }
            app.draw();
            since = Instant::now();
            match phase {
                0 => {
                    tall = app.pane().cell.h;
                    let s = still(app);
                    app.act(Act::Series(s));
                }
                1 => {
                    ck.check(
                        "a static series has no player and no space taken by one",
                        !has(app, "klip-oynat") && app.pane().cell.h > tall + 20.0,
                    );
                    tall = app.pane().cell.h;
                    wheel(app, -2.0);
                    ck.check(
                        "the wheel scrolls slices in a static series",
                        app.pane().slice == 2,
                    );
                    app.act(Act::Cine);
                    ck.check(
                        "cine works as before in a static series",
                        app.cine.playing().is_some(),
                    );
                    app.act(Act::Cine);
                    app.act(Act::Sheet(SheetAct::On));
                }
                2 => {
                    ck.check(
                        "no player in the tiled grid",
                        app.sheet.is_some() && !has(app, "klip-oynat"),
                    );
                    let a = slot(app, 'A');
                    app.act(Act::Series(a));
                    ck.check(
                        "a clip is not laid out as tiled slices, and the reason is shown",
                        app.sheet
                            .as_ref()
                            .is_some_and(|s| s.frame().0 == still(app))
                            && app.status.contains("time series"),
                    );
                    app.act(Act::Layout(2, 2));
                    let s = still(app);
                    app.assign_to(0, a);
                    app.assign_to(1, s);
                    app.assign_to(2, slot(app, 'B'));
                    app.activate(0);
                }
                3 => {
                    ck.check("2×2: the active pane is a clip, with a single player", {
                        app.hits.iter().filter(|h| h.0 == "klip-oynat").count() == 1
                    });
                    app.act(Act::PaneSlice(0, 9));
                }
                4 => {
                    let held = |app: &App| (app.panes[1].slice, app.panes[2].slice);
                    let before = held(app);
                    ck.check("clicking the bar does not change the pane", {
                        app.click("klip-sonraki") && app.active == 0 && held(app) == before
                    });
                    shot_main(app, ck, "12e1_2x2");
                    app.activate(1);
                    app.draw();
                    ck.check(
                        "no player while a static pane is active",
                        !has(app, "klip-oynat"),
                    );
                    app.activate(2);
                    app.draw();
                    ck.check(
                        "while the other clip pane is active the bar belongs to it",
                        app.clip_bar().is_some_and(|c| c.at == 1 && c.frame == 0),
                    );
                    app.act(Act::Layout(1, 1));
                    open_card(app, 'A');
                    app.act(Act::PaneSlice(0, 9));
                    if let Some(w) = &app.window {
                        let _ = w.request_inner_size(winit::dpi::LogicalSize::new(640.0, 420.0));
                    }
                }
                5 => {
                    let line = app.hits.iter().find(|h| h.0 == "clip-track").map(|h| h.1);
                    ck.check(
                        "buttons, counter and track are in place in a narrow window",
                        [
                            "klip-ilk",
                            "klip-oynat",
                            "klip-dur",
                            "klip-son",
                            "klip-kapsam",
                        ]
                        .iter()
                        .all(|h| has(app, h))
                            && line.is_some_and(|r| r.width() > 60.0),
                    );
                    shot_main(app, ck, "12e1_dar_A10");
                    wheel(app, -1.0);
                }
                6 => {
                    ck.check("B10 in a narrow window", shows(app, ('B', 10)));
                    shot_main(app, ck, "12e1_dar_B10");
                    if let Some(w) = &app.window {
                        let _ = w.request_inner_size(winit::dpi::LogicalSize::new(1280.0, 800.0));
                    }
                }
                _ => return true,
            }
            phase += 1;
            false
        });
    }

    /// Flow 6: cold and warm A10 ↔ B10.
    fn clip_speed(&mut self) {
        let mut phase = 0;
        let mut at = Instant::now();
        let mut cold = Vec::new();
        let mut warm = Vec::new();
        let mut base = 0;
        let mut after = 0;
        self.push("switch time", move |app, ck| {
            if !idle(app) {
                return false;
            }
            match phase {
                0 => {
                    app.draw();
                    open_card(app, 'A');
                    app.act(Act::PaneSlice(0, 14));
                }
                // Cold: every step switches to B at a new frame number.
                1 => {
                    base = app.physical_decodes;
                    wheel(app, -1.0);
                    at = Instant::now();
                }
                2..=9 => {
                    app.draw();
                    if phase % 2 == 0 {
                        cold.push(at.elapsed().as_secs_f64() * 1000.0);
                        after = app.physical_decodes;
                        let k = 15 + phase / 2;
                        app.act(Act::PaneSlice(0, k));
                    } else {
                        wheel(app, -1.0);
                        at = Instant::now();
                    }
                }
                10 => {
                    app.draw();
                    cold.push(at.elapsed().as_secs_f64() * 1000.0);
                    ck.num("soguk_cozum", (after - base) as f64);
                    base = app.physical_decodes;
                    wheel(app, 1.0);
                    at = Instant::now();
                }
                _ => {
                    app.draw();
                    warm.push(at.elapsed().as_secs_f64() * 1000.0);
                    if warm.len() < 20 {
                        wheel(app, if warm.len() % 2 == 0 { 1.0 } else { -1.0 });
                        at = Instant::now();
                        return false;
                    }
                    cold.sort_by(f64::total_cmp);
                    warm.sort_by(f64::total_cmp);
                    ck.num("soguk_gecis_p50_ms", cold[cold.len() / 2]);
                    ck.num("soguk_gecis_en_cok_ms", *cold.last().unwrap());
                    ck.num("sicak_gecis_p50_ms", warm[10]);
                    ck.num("sicak_gecis_en_cok_ms", warm[19]);
                    ck.num("sicak_cozum", (app.physical_decodes - base) as f64);
                    ck.check(
                        "twenty warm switches: at most one decode, and no pending request",
                        app.physical_decodes - base <= 1,
                    );
                    app.close_study();
                    return true;
                }
            }
            phase += 1;
            false
        });
    }
}
