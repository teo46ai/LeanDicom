//! `--stream-smoke FOLDER r.json`: JPEG-LS and JPEG 2000 series of a synthetic folder
//! (`tools/14b/samples.py`) next to their Native twins, on the presented screen. A series called
//! "Native" starts a group; the compressed series after it hold the same pictures. The files are
//! made with CharLS and OpenJPEG, so neither side of the comparison comes from the decoders under
//! test. `--stream-bench` runs the measurement of `codec` over every series of a folder.

use super::color::put;
use super::rle::one_to_one;
use super::{GridCheck, capture, quad_of};
use crate::app::{Act, App};

/// Group and round of the smoke check.
#[derive(Default)]
pub(super) struct State {
    group: usize,
    round: usize,
}

/// The series of every group, the Native one first.
fn groups(app: &App) -> Vec<Vec<usize>> {
    let mut out: Vec<Vec<usize>> = Vec::new();
    let Some(study) = app.study.as_ref() else {
        return out;
    };
    for (i, s) in study.stacks().iter().enumerate() {
        if s.title.starts_with("Native") {
            out.push(vec![i]);
        } else if let Some(g) = out.last_mut() {
            g.push(i);
        }
    }
    out
}

/// The label a series must carry; its title names the syntax.
fn label(title: &str) -> Option<&'static str> {
    match title {
        t if t.contains(".81") => Some("Lossy JPEG-LS"),
        t if t.contains(".91") => Some("JPEG 2000 · may be lossy"),
        _ => None,
    }
}

impl GridCheck {
    pub(super) fn open_folder(&mut self, app: &mut App) {
        if let Some(dir) = &self.stream {
            app.path_text = dir.display().to_string();
            app.act(Act::OpenPath);
            self.wait();
            self.next();
        }
    }

    pub(super) fn stream_step(&mut self, app: &mut App) {
        let all = groups(app);
        let slices = |app: &App, s: usize| {
            app.study
                .as_ref()
                .map_or(0, |study| study.stacks()[s].slices.len())
        };
        let State { group, round } = self.stream_state;
        match self.step {
            0 => self.open_folder(app),
            1 => {
                if app.thumbs_pending() || all.is_empty() {
                    return;
                }
                let stacks = app.study.iter().flat_map(|t| t.stacks().iter());
                let refused = stacks.clone().filter(|s| !s.displayable).count();
                // Only the cards in view have a thumbnail.
                let cards: Vec<String> = stacks
                    .enumerate()
                    .filter(|(i, _)| app.thumbs.get(i).is_some_and(|t| t.texture.is_some()))
                    .map(|(_, s)| s.title.clone())
                    .collect();
                self.check(
                    format!("{} groups; {refused} series refused", all.len()),
                    refused == 0 && all.iter().all(|g| (2..=4).contains(&g.len())),
                );
                self.check(
                    format!("thumbnails: {cards:?}"),
                    [".80", ".81", ".90", ".91"]
                        .iter()
                        .all(|k| cards.iter().any(|c| c.contains(k))),
                );
                app.set_grid(2, 2);
                self.next();
            }
            2 => {
                let Some(set) = all.get(group) else {
                    return self.goto(6);
                };
                // First, last, one in the middle, back to the second.
                let n = slices(app, set[0]);
                let slice = [0, n - 1, n / 2, 1.min(n - 1)][round];
                let list: Vec<_> = set
                    .iter()
                    .enumerate()
                    .map(|(i, s)| (i, *s, slice))
                    .collect();
                put(app, &list);
                self.wait();
                self.next();
            }
            3 => {
                one_to_one(app, all[group].len());
                self.wait();
                self.next();
            }
            4 => {
                let Some(shot) = capture(app) else {
                    self.check("the screen was captured", false);
                    return self.finish(app);
                };
                let set = &all[group];
                let slice = app.panes[0].slice;
                for (i, &series) in set.iter().enumerate().skip(1) {
                    let title = app
                        .study
                        .as_ref()
                        .map_or(String::new(), |s| s.stacks()[series].title.clone());
                    let (Some(a), Some(b)) = (quad_of(app, 0), quad_of(app, i)) else {
                        self.check(format!("series {series} is on the screen"), false);
                        continue;
                    };
                    let want = label(&title);
                    let (mut n, mut differ, mut worst) = (0u64, 0u64, 0u8);
                    for y in 0..1024 {
                        for x in 0..1024 {
                            if x as f64 >= a.0.w || y as f64 >= a.0.h {
                                continue;
                            }
                            let (Some(p), Some(q)) =
                                (shot.rgb(app, a, x, y), shot.rgb(app, b, x, y))
                            else {
                                continue;
                            };
                            n += 1;
                            differ += u64::from(p != q);
                            worst = worst.max(
                                p.iter()
                                    .zip(q)
                                    .map(|(p, q)| p.abs_diff(q))
                                    .max()
                                    .unwrap_or(0),
                            );
                        }
                    }
                    let shown = app.panes[i].shown.as_ref();
                    let text = shown.and_then(|s| crate::ui::lossy_text(s, true));
                    self.check(
                        format!(
                            "group {group} slice {slice} {title}: {n} screen pixels, {differ} differ, \
                             at most {worst}; label {text:?}"
                        ),
                        n > 5_000
                            && text == want
                            && shown.is_some_and(|s| (s.request.series, s.request.slice) == (series, slice))
                            // A lossy series must differ somewhere: the comparison sees something.
                            && if want.is_none() { differ == 0 } else { differ > 0 && worst < 80 },
                    );
                }
                if round == 2 {
                    self.shot(app, ["g0", "g1", "g2", "g3", "g4", "g5"][group.min(5)]);
                }
                self.stream_state.round += 1;
                if self.stream_state.round == 4 {
                    self.stream_state = State {
                        group: group + 1,
                        round: 0,
                    };
                }
                self.goto(2);
            }
            // Volume functions: open for lossless stacks, closed with a reason for the others.
            6 => {
                let list: Vec<_> = all.iter().flatten().copied().collect();
                let Some(&series) = list.get(self.case) else {
                    return self.finish(app);
                };
                app.set_grid(1, 1);
                put(app, &[(0, series, 0)]);
                app.activate(0);
                self.wait();
                self.next();
            }
            7 => {
                let list: Vec<_> = all.iter().flatten().copied().collect();
                let series = list[self.case];
                let Some((title, volume)) = app.study.as_ref().map(|s| {
                    let s = &s.stacks()[series];
                    // The plane groups of the samples: 40 and 3 slices.
                    (s.title.clone(), s.slices.len() > 1 && !s.clip)
                }) else {
                    return self.finish(app);
                };
                let (reason, lossy) = (app.mpr_reason(), label(&title).is_some());
                self.check(
                    format!(
                        "{title}, series {series}: MPR {} ({reason})",
                        app.mpr_enabled()
                    ),
                    app.mpr_enabled() == (volume && !lossy)
                        && (!volume || !lossy || reason.contains("lossy")),
                );
                self.case += 1;
                self.goto(6);
            }
            _ => self.finish(app),
        }
    }
}
