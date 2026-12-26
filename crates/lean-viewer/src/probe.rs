//! 12H.2: what the main window did, in numbers. Counting is a few additions for each event; nothing
//! is written while the program runs. `--window-report FILE` writes the numbers once, at exit.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

/// Events closer together than this belong to one movement.
const QUIET: Duration = Duration::from_millis(250);
/// A present that takes longer than this got no frame from the display in time. With the screen off
/// Windows hands out about two frames per second.
const STALL: Duration = Duration::from_millis(250);
/// Marks kept at most; later ones are dropped.
const MARKS: usize = 64;

/// The counters at one moment. All of them only grow.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Counts {
    pub moved: u64,
    pub resized: u64,
    pub scaled: u64,
    /// Turns of the event loop.
    pub waits: u64,
    pub redraws: u64,
    /// Frames Windows asked for while the window moved, drawn later as one.
    pub put_off: u64,
    pub draws: u64,
    pub presents: u64,
    pub configures: u64,
    pub uploads: u64,
    pub ui_texture_bytes: u64,
    pub decodes: u64,
    pub bytes_read: u64,
    /// Time inside `present`, all calls together and the longest one, microseconds.
    pub present_us: u64,
    pub present_max_us: u64,
    /// The longest single event of the main window, microseconds (only with the report).
    pub event_max_us: u64,
}

/// What the window itself counts; the rest comes from the presenter and the decoder.
#[derive(Default)]
pub struct Probe {
    pub on: bool,
    pub moved: u64,
    pub resized: u64,
    pub scaled: u64,
    pub waits: u64,
    pub redraws: u64,
    pub put_off: u64,
    pub present_us: u64,
    pub present_max_us: u64,
    pub event_max_us: u64,
    pub presents: u64,
    /// Presents longer than [`STALL`].
    pub stalls: u64,
    /// The last move or resize, to tell where a new movement begins.
    last: Option<Instant>,
    /// `(milliseconds since start, name, client size, counters)`.
    pub marks: Vec<(f64, &'static str, (u32, u32), Counts)>,
}

impl Probe {
    pub fn new(on: bool) -> Self {
        Self {
            on,
            ..Self::default()
        }
    }

    /// A move or a resize came. Returns whether a new movement begins with it.
    pub fn stir(&mut self, now: Instant) -> bool {
        let begins = self.last.is_none_or(|t| now.duration_since(t) >= QUIET);
        self.last = Some(now);
        self.on && begins
    }

    pub fn presented(&mut self, took: Duration) {
        let us = took.as_micros() as u64;
        self.present_us += us;
        self.present_max_us = self.present_max_us.max(us);
        self.presents += 1;
        self.stalls += u64::from(took >= STALL);
    }

    /// Why a self-check that measures time cannot be trusted: the display did not take frames.
    /// The check itself is not changed by this; a failure stays a failure, with its condition.
    pub fn stalled(&self) -> Option<String> {
        (self.stalls >= 3).then(|| {
            format!(
                "the display was not taking frames: {} of {} presents waited {} ms or longer, the \
                 longest {} ms; is the screen off or locked? Timing results of this run are not valid",
                self.stalls,
                self.presents,
                STALL.as_millis(),
                self.present_max_us / 1000
            )
        })
    }

    pub fn event(&mut self, took: Duration) {
        self.event_max_us = self.event_max_us.max(took.as_micros() as u64);
    }

    pub fn mark(&mut self, ms: f64, name: &'static str, size: (u32, u32), counts: Counts) {
        if self.on && self.marks.len() < MARKS {
            self.marks.push((ms, name, size, counts));
        }
    }
}

fn counts(c: &Counts) -> String {
    format!(
        "{{\"moved\": {}, \"resized\": {}, \"scaled\": {}, \"loop_turns\": {}, \"redraw_events\": {}, \
         \"put_off\": {}, \"draws\": {}, \"presents\": {}, \"surface_configures\": {}, \"texture_uploads\": {}, \
         \"ui_texture_bytes\": {}, \"decodes\": {}, \"bytes_read\": {}, \"present_ms\": {:.2}, \
         \"present_max_ms\": {:.2}, \"event_max_ms\": {:.2}}}",
        c.moved,
        c.resized,
        c.scaled,
        c.waits,
        c.redraws,
        c.put_off,
        c.draws,
        c.presents,
        c.configures,
        c.uploads,
        c.ui_texture_bytes,
        c.decodes,
        c.bytes_read,
        c.present_us as f64 / 1000.0,
        c.present_max_us as f64 / 1000.0,
        c.event_max_us as f64 / 1000.0,
    )
}

/// The report: the times of the start and the counters at each mark. No names, paths or texts.
pub fn report(
    times: &[(&str, Option<f64>)],
    facts: &[(&str, String)],
    marks: &[(f64, &'static str, (u32, u32), Counts)],
) -> String {
    let mut out = String::from("{\n  \"startup_ms\": {");
    for (i, (name, at)) in times.iter().enumerate() {
        let value = at.map_or("null".to_string(), |v| format!("{v:.2}"));
        let _ = write!(out, "{}\"{name}\": {value}", if i == 0 { "" } else { ", " });
    }
    out.push_str("},\n");
    for (name, value) in facts {
        let _ = writeln!(out, "  \"{name}\": {value},");
    }
    out.push_str("  \"marks\": [\n");
    for (i, (ms, name, size, c)) in marks.iter().enumerate() {
        let _ = writeln!(
            out,
            "    {{\"ms\": {ms:.2}, \"name\": \"{name}\", \"client_px\": [{}, {}], \"counts\": {}}}{}",
            size.0,
            size.1,
            counts(c),
            if i + 1 == marks.len() { "" } else { "," }
        );
    }
    out.push_str("  ]\n}\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_movement_begins_once_and_again_after_a_pause() {
        let mut p = Probe::new(true);
        let t = Instant::now();
        assert!(p.stir(t));
        assert!(!p.stir(t + Duration::from_millis(10)));
        assert!(!p.stir(t + Duration::from_millis(200)));
        assert!(p.stir(t + Duration::from_millis(200) + QUIET));
        // Without the report nothing is marked.
        let mut off = Probe::default();
        assert!(!off.stir(t));
        off.mark(1.0, "x", (1, 1), Counts::default());
        assert!(off.marks.is_empty());
    }

    #[test]
    fn the_report_is_json_with_the_marks_in_order() {
        let c = Counts {
            moved: 3,
            present_us: 1500,
            ..Counts::default()
        };
        let text = report(
            &[("window", Some(12.345)), ("shown", None)],
            &[("backend", "\"Dx12\"".into())],
            &[
                (1.0, "ilk_sunum", (800, 600), Counts::default()),
                (2.0, "cikis", (800, 600), c),
            ],
        );
        assert!(text.contains("\"window\": 12.35, \"shown\": null"));
        assert!(text.contains("\"backend\": \"Dx12\","));
        assert!(text.contains("\"name\": \"cikis\", \"client_px\": [800, 600]"));
        assert!(text.contains("\"moved\": 3"));
        assert!(text.contains("\"present_ms\": 1.50"));
        assert!(text.find("ilk_sunum") < text.find("cikis"));
        assert_eq!(text.matches('{').count(), text.matches('}').count());
    }

    #[test]
    fn a_screen_that_is_off_is_named_and_a_single_long_frame_is_not() {
        let mut p = Probe::default();
        for _ in 0..200 {
            p.presented(Duration::from_millis(7));
        }
        p.presented(Duration::from_millis(400));
        assert_eq!(p.stalled(), None);
        for _ in 0..5 {
            p.presented(Duration::from_millis(525));
        }
        let text = p.stalled().unwrap();
        assert!(
            text.contains("6 of 206") && text.contains("525 ms"),
            "{text}"
        );
    }
}
