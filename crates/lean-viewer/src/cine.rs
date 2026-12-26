//! Cine: playing frames or slices in the active 2D pane. A pure state machine; the clock is
//! supplied from outside (tested with a virtual clock), and it does no file reading, decoding,
//! sleeping or waiting.
//!
//! Rule (the counterpart of C++ `image_pane.cpp:90-93`): the next frame is requested only after the
//! previously requested frame has ACTUALLY been presented and when its time has come. The time is
//! `last step + interval`; a late decode only lowers the rate, and missed steps are not made up (no
//! skipping, no catching up in bulk). After the last frame, playback returns to the first (wrap).
//! Target rate and actual rate are kept apart: the actual rate is computed only from presented cine
//! frames, over a sliding one-second window.
//!
//! The rate is a user preference only: Frame Time (0018,1063), Frame Time Vector (0018,1065), Frame
//! Increment Pointer (0028,0009), Recommended Display Frame Rate and Cine Rate are not read and not
//! applied to playback.

use std::time::{Duration, Instant};

pub const MIN_FPS: u32 = 1;
pub const MAX_FPS: u32 = 60;
pub const DEFAULT_FPS: u32 = 12;

pub fn clamp_fps(fps: u32) -> u32 {
    fps.clamp(MIN_FPS, MAX_FPS)
}

/// Same as in C++: `round(1000 / fps)` ms.
pub fn interval(fps: u32) -> Duration {
    let fps = clamp_fps(fps);
    Duration::from_millis(((1000 + fps / 2) / fps) as u64)
}

/// Why playback stopped (for the status text and tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// The play / stop button or Space.
    User,
    /// Esc (with no gesture in progress).
    Escape,
    /// Another pane became active.
    Pane,
    /// Manual navigation with the wheel, arrows, slider or drag.
    Navigate,
    /// A measurement / ROI drawing started.
    Measure,
    /// The series changed, the pane closed, the grid changed or the study closed.
    Content,
    /// The window was minimised or lost focus.
    Focus,
    /// The frame could not be decoded.
    Failed,
    /// With the loop off, the last frame of the scope was shown.
    End,
    /// The timeline was grabbed; playback may continue on release.
    Scrub,
}

impl Stop {
    pub fn text(self) -> &'static str {
        match self {
            Stop::User | Stop::Escape => "Cine stopped",
            Stop::Pane => "Cine stopped: another pane was selected",
            Stop::Navigate => "Cine stopped: manual navigation",
            Stop::Measure => "Cine stopped: a measurement started",
            Stop::Content => "Cine stopped: the image changed",
            Stop::Focus => "Cine paused: the window is in the background",
            Stop::Failed => "Cine stopped: the frame could not be decoded",
            Stop::End => "Cine finished: last frame",
            Stop::Scrub => "",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Play {
    pane: u64,
    /// A frame that was requested and not yet presented. While it exists there is no new step.
    waiting: Option<usize>,
    /// `waiting` is a target chosen by the user (clip change, slider): once presented, the frame
    /// stays for its own duration, and if playback is stopped the target is kept.
    chosen: bool,
    /// Time of the last step; the next step is at `last + interval`.
    last: Instant,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    /// The requested cine step.
    pub steps: u64,
    /// The cine frame given to the screen with present.
    pub presented: u64,
    /// A wake-up that was due but held back because the previous frame had not been presented.
    pub held: u64,
    /// Peak number of cine requests pending at the same time (must always be ≤ 1).
    pub max_waiting: u32,
}

#[derive(Debug, Clone)]
pub struct Cine {
    fps: u32,
    play: Option<Play>,
    /// Wrap to the start at the end of the scope (the option on the clip bar).
    pub looping: bool,
    /// Times of the cine frames presented in the last second.
    recent: std::collections::VecDeque<Instant>,
    pub stats: Stats,
    pub last_stop: Option<Stop>,
}

impl Cine {
    pub fn new(fps: u32) -> Self {
        Self {
            fps: clamp_fps(fps),
            play: None,
            looping: true,
            recent: Default::default(),
            stats: Stats::default(),
            last_stop: None,
        }
    }

    pub fn fps(&self) -> u32 {
        self.fps
    }

    /// Target rate; during playback the next step is computed with the new interval (no accumulated
    /// steps).
    pub fn set_fps(&mut self, fps: u32) {
        self.fps = clamp_fps(fps);
    }

    /// Id of the playing pane.
    pub fn playing(&self) -> Option<u64> {
        self.play.map(|p| p.pane)
    }

    /// The pending cine frame (for tests and measurement).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn waiting(&self) -> Option<usize> {
        self.play.and_then(|p| p.waiting)
    }

    /// Starts playback; the first step comes one interval later (the visible frame first stays for
    /// its own duration).
    pub fn start(&mut self, pane: u64, now: Instant) {
        self.play = Some(Play {
            pane,
            waiting: None,
            chosen: false,
            last: now,
        });
        self.recent.clear();
        self.last_stop = None;
    }

    /// Stops; if playing, returns the pending cine step (the caller cancels it and returns to the
    /// visible frame).
    /// A target chosen by the user is not cancelled.
    pub fn stop(&mut self, why: Stop) -> Option<Option<usize>> {
        let play = self.play.take()?;
        self.recent.clear();
        self.last_stop = Some(why);
        Some(play.waiting.filter(|_| !play.chosen))
    }

    /// The user selected another frame during playback (`None`: the frame already on screen). The
    /// pending cine step is dropped; the next step comes one interval after the selected frame has
    /// actually been presented.
    pub fn retarget(&mut self, target: Option<usize>, now: Instant) {
        if let Some(p) = &mut self.play {
            p.waiting = target;
            p.chosen = target.is_some();
            p.last = now;
        }
    }

    /// The scope changed: the position of the pending frame in the new scope.
    pub fn rebase(&mut self, position: usize) {
        if let Some(w) = self.play.as_mut().and_then(|p| p.waiting.as_mut()) {
            *w = position;
        }
    }

    /// The next wake-up: only while playing and with no pending frame. `None` while paused (no
    /// repeating timer and no idle repaint).
    pub fn wake(&self) -> Option<Instant> {
        let p = self.play?;
        p.waiting.is_none().then(|| p.last + interval(self.fps))
    }

    /// If the time has come, returns the frame to request and marks it as pending.
    /// `current`: the pane's target frame, `count`: the number of frames (must be ≥ 2). With `wrap`
    /// off, playback ends when the last frame has stayed for its duration (`Stop::End`).
    pub fn tick(
        &mut self,
        now: Instant,
        current: usize,
        count: usize,
        wrap: bool,
    ) -> Option<usize> {
        let fps = self.fps;
        let p = self.play.as_mut()?;
        if p.waiting.is_some() {
            if now >= p.last + interval(fps) {
                self.stats.held += 1;
            }
            return None;
        }
        if count < 2 || now < p.last + interval(fps) {
            return None;
        }
        if !wrap && current + 1 >= count {
            self.stop(Stop::End);
            return None;
        }
        let next = (current + 1) % count;
        p.waiting = Some(next);
        p.last = now;
        self.stats.steps += 1;
        self.stats.max_waiting = self.stats.max_waiting.max(1);
        Some(next)
    }

    /// Notification of a real present: frame `shown` was put on screen in pane `pane`.
    pub fn presented(&mut self, pane: u64, shown: usize, now: Instant) {
        let Some(p) = self.play.as_mut().filter(|p| p.pane == pane) else {
            return;
        };
        if p.waiting == Some(shown) {
            p.waiting = None;
            if std::mem::take(&mut p.chosen) {
                p.last = now;
                return;
            }
            self.stats.presented += 1;
            self.recent.push_back(now);
            while self
                .recent
                .front()
                .is_some_and(|&t| now.duration_since(t) > Duration::from_secs(1))
            {
                self.recent.pop_front();
            }
        }
    }

    /// The pending frame could not be decoded: playback stops. A late error for another frame is
    /// ignored.
    pub fn failed(&mut self, pane: u64, slice: usize) -> bool {
        if self
            .play
            .is_some_and(|p| p.pane == pane && p.waiting == Some(slice))
        {
            self.stop(Stop::Failed);
            true
        } else {
            false
        }
    }

    /// Number of cine frames presented in the last second (the actual rate). `None` with fewer than
    /// two frames.
    pub fn actual_fps(&self, now: Instant) -> Option<f64> {
        let n = self
            .recent
            .iter()
            .filter(|&&t| now.duration_since(t) <= Duration::from_secs(1))
            .count();
        (self.play.is_some() && n >= 2).then_some(n as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANE: u64 = 7;

    /// Virtual clock: ms since the start.
    struct Clock(Instant);
    impl Clock {
        fn at(&self, ms: u64) -> Instant {
            self.0 + Duration::from_millis(ms)
        }
    }

    /// A pane whose decode takes `decode` ms: the requested frame is presented that much later.
    fn run(fps: u32, decode: u64, count: usize, until: u64) -> (Vec<(u64, usize)>, Cine, Instant) {
        let c = Clock(Instant::now());
        let mut cine = Cine::new(fps);
        cine.start(PANE, c.at(0));
        let (mut current, mut pending): (usize, Option<(u64, usize)>) = (0, None);
        let mut shown = Vec::new();
        for ms in 0..=until {
            if let Some((at, k)) = pending
                && at <= ms
            {
                cine.presented(PANE, k, c.at(ms));
                shown.push((ms, k));
                pending = None;
            }
            if let Some(next) = cine.tick(c.at(ms), current, count, true) {
                current = next;
                pending = Some((ms + decode, next));
            }
        }
        (shown, cine, c.at(until))
    }

    #[test]
    fn fast_decode_plays_at_the_target_and_wraps() {
        let (shown, cine, end) = run(12, 2, 5, 1000);
        let frames: Vec<usize> = shown.iter().map(|s| s.1).collect();
        // 83 ms interval: the first step at 83 ms, then every 83 ms; wraps after 5 frames.
        assert_eq!(&frames[..7], &[1, 2, 3, 4, 0, 1, 2]);
        assert_eq!(shown.len(), 12, "12 steps in 1 s");
        let steps: Vec<u64> = shown.windows(2).map(|w| w[1].0 - w[0].0).collect();
        assert!(steps.iter().all(|&d| d == 83), "{steps:?}");
        assert_eq!(cine.stats.max_waiting, 1);
        assert_eq!(
            cine.actual_fps(end),
            Some(12.0),
            "target and actual are equal"
        );
    }

    #[test]
    fn slow_decode_slows_down_without_skipping_or_bursting() {
        // 30 fps target (33 ms), decode 100 ms: every frame arrives in order, and the actual rate
        // is ≈ 10.
        let (shown, cine, end) = run(30, 100, 4, 2000);
        let frames: Vec<usize> = shown.iter().map(|s| s.1).collect();
        for (i, f) in frames.iter().enumerate() {
            assert_eq!(*f, (i + 1) % 4, "no skipping");
        }
        let gaps: Vec<u64> = shown.windows(2).map(|w| w[1].0 - w[0].0).collect();
        assert!(
            gaps.iter().all(|&g| g >= 100),
            "no catching up in bulk: {gaps:?}"
        );
        assert!((18..=20).contains(&shown.len()), "{}", shown.len());
        assert!(cine.stats.held > 0, "a due wake-up was held back");
        assert_eq!(
            cine.stats.steps,
            cine.stats.presented + 1,
            "at most one pending"
        );
        assert_eq!(
            cine.actual_fps(end),
            Some(10.0),
            "the actual rate is separate from the target"
        );
    }

    #[test]
    fn pause_has_no_wake_and_a_late_result_does_not_restart() {
        let c = Clock(Instant::now());
        let mut cine = Cine::new(12);
        assert_eq!(
            cine.wake(),
            None,
            "no timer before starting (no automatic start)"
        );
        cine.start(PANE, c.at(0));
        assert_eq!(cine.wake(), Some(c.at(83)));
        assert_eq!(cine.tick(c.at(50), 0, 3, true), None, "erken");
        assert_eq!(cine.tick(c.at(83), 0, 3, true), Some(1));
        assert_eq!(cine.wake(), None, "no wake-up until the frame is presented");
        assert_eq!(
            cine.stop(Stop::User),
            Some(Some(1)),
            "the pending frame is returned to the caller"
        );
        assert_eq!(cine.wake(), None);
        cine.presented(PANE, 1, c.at(120));
        assert_eq!(
            cine.playing(),
            None,
            "a late result does not start playback"
        );
        assert_eq!(cine.tick(c.at(500), 1, 3, true), None);
        assert_eq!(cine.stop(Stop::User), None, "stopping twice does nothing");
    }

    #[test]
    fn a_failed_frame_stops_and_a_stale_failure_is_ignored() {
        let c = Clock(Instant::now());
        let mut cine = Cine::new(12);
        cine.start(PANE, c.at(0));
        assert_eq!(cine.tick(c.at(83), 2, 4, true), Some(3));
        assert!(!cine.failed(PANE, 1), "another frame");
        assert!(!cine.failed(PANE + 1, 3), "another pane");
        assert!(cine.failed(PANE, 3));
        assert_eq!((cine.playing(), cine.last_stop), (None, Some(Stop::Failed)));
    }

    #[test]
    fn other_panes_presents_do_not_advance_and_speed_changes_apply_next_step() {
        let c = Clock(Instant::now());
        let mut cine = Cine::new(4);
        cine.start(PANE, c.at(0));
        assert_eq!(cine.tick(c.at(250), 0, 3, true), Some(1));
        cine.presented(PANE + 1, 1, c.at(260));
        assert_eq!(
            cine.waiting(),
            Some(1),
            "the present of another pane does not count"
        );
        cine.presented(PANE, 0, c.at(261));
        assert_eq!(cine.waiting(), Some(1), "an old frame does not count");
        cine.presented(PANE, 1, c.at(262));
        cine.set_fps(30);
        assert_eq!(cine.wake(), Some(c.at(250 + 33)));
        cine.set_fps(99);
        assert_eq!(cine.fps(), MAX_FPS);
        cine.set_fps(0);
        assert_eq!(cine.fps(), MIN_FPS);
        assert_eq!(interval(12), Duration::from_millis(83));
        assert_eq!(interval(30), Duration::from_millis(33));
        assert_eq!(interval(4), Duration::from_millis(250));
    }

    /// Clip change. Instead of the pending A11, B10 is awaited; playback does not advance before
    /// B10 is presented, B10 then stays for its own duration, and the delay is not made up with a
    /// bulk step.
    #[test]
    fn a_switch_while_playing_waits_for_the_new_frame_and_keeps_the_pace() {
        let c = Clock(Instant::now());
        let mut cine = Cine::new(10);
        cine.start(PANE, c.at(0));
        assert_eq!(
            cine.tick(c.at(100), 9, 50, true),
            Some(10),
            "A11 was requested"
        );
        cine.retarget(Some(34), c.at(110));
        cine.presented(PANE, 10, c.at(150));
        assert_eq!(cine.waiting(), Some(34), "a late A11 does not count");
        assert_eq!(
            cine.tick(c.at(900), 34, 50, true),
            None,
            "B10 was not presented"
        );
        cine.presented(PANE, 34, c.at(950));
        assert_eq!(cine.tick(c.at(1049), 34, 50, true), None);
        assert_eq!(
            cine.tick(c.at(1050), 34, 50, true),
            Some(35),
            "B11 one interval later"
        );
        cine.presented(PANE, 35, c.at(1055));
        assert_eq!(
            cine.tick(c.at(1060), 35, 50, true),
            None,
            "no catching up in bulk"
        );
        // Stopping while the switch is pending: the target is not a cine step to be cancelled.
        cine.retarget(Some(10), c.at(1070));
        assert_eq!(cine.stop(Stop::User), Some(None));
        // Back at the frame on screen: nothing pending, and the step comes one interval later.
        cine.start(PANE, c.at(2000));
        assert_eq!(cine.tick(c.at(2100), 9, 50, true), Some(10));
        cine.retarget(None, c.at(2110));
        assert_eq!(cine.wake(), Some(c.at(2210)));
    }

    #[test]
    fn without_the_loop_the_last_frame_stays() {
        let c = Clock(Instant::now());
        let mut cine = Cine::new(10);
        cine.start(PANE, c.at(0));
        assert_eq!(cine.tick(c.at(100), 1, 3, false), Some(2));
        cine.presented(PANE, 2, c.at(105));
        assert_eq!(cine.tick(c.at(200), 2, 3, false), None);
        assert_eq!((cine.playing(), cine.last_stop), (None, Some(Stop::End)));
    }
}
