//! The computations that may take longer than a frame: following a vessel and looking for the edge
//! of all its sections. One thread for each window; the newest order alone counts.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::Instant;

use lean_geometry::Vec3;
use lean_resources::ResourceManager;
use lean_volume::Volume;
use lean_volume::vessel::search::{self, Fail, Leg, Line, Probe};
use lean_volume::vessel::section::{self, Found, Level};
use lean_volume::vessel::{Sampler, curve};

use super::doc::{Key, Why};

/// A finished path with the sections found on it so far.
pub struct Track {
    pub key: Key,
    pub line: Line,
    /// Brightness of the vessel; `None` where nothing may be suggested.
    level: Option<Level>,
    found: Vec<OnceLock<Result<Found, Why>>>,
}

impl Track {
    pub fn new(key: Key, line: Line, level: Option<Level>) -> Self {
        let n = line.curve.stations();
        Self {
            key,
            line,
            level,
            found: (0..n).map(|_| OnceLock::new()).collect(),
        }
    }
    pub fn stations(&self) -> usize {
        self.found.len()
    }
    pub fn level(&self) -> Option<&Level> {
        self.level.as_ref()
    }
    /// The suggestion for a section, computed now when nobody asked before.
    pub fn section(&self, volume: &Volume, station: usize) -> &Result<Found, Why> {
        self.found[station.min(self.found.len() - 1)].get_or_init(|| {
            let level = self.level.as_ref().ok_or(Why::NoAuto)?;
            let s = self.line.curve.station_s(station);
            section::find(
                &Sampler::new(volume),
                &self.line.curve.at(s),
                self.line.radius_at(s),
                level,
            )
            .map_err(Why::Found)
        })
    }
    /// The suggestion when it is there already.
    pub fn ready(&self, station: usize) -> Option<&Result<Found, Why>> {
        self.found.get(station)?.get()
    }
    pub fn progress(&self) -> f32 {
        let done = self.found.iter().filter(|f| f.get().is_some()).count();
        done as f32 / self.found.len().max(1) as f32
    }
}

/// Why there is no way.
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// The bright way ends at the first place and goes on at the second; the stretch in question.
    Apart(usize, Vec3, Vec3),
    Memory,
    Budget(usize),
    /// The points lie on each other.
    Short,
}

impl Problem {
    pub fn leg(&self) -> Option<usize> {
        match self {
            Self::Apart(leg, ..) | Self::Budget(leg) => Some(*leg),
            _ => None,
        }
    }
}

pub enum Part {
    /// Followed before.
    Known(Arc<Leg>),
    Find(Box<Probe>, Box<Probe>),
    Hand(Vec<Vec3>),
}

pub struct Order {
    pub key: Key,
    pub parts: Vec<Part>,
    pub pinned: Vec<bool>,
    pub level: Option<Level>,
}

enum Job {
    Follow(u64, Box<Order>),
    /// The sections of a path, those near `focus` first.
    Measure(u64, Arc<Track>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Which stretch, of how many.
    Search(usize, usize),
    Centre,
    Sections,
}

pub enum News {
    Stage(Stage),
    /// A stretch that was followed: number and result, for the next order.
    Leg(Key, usize, Arc<Leg>),
    Done(Key, Result<Arc<Track>, Problem>, f64),
    Measured(f64),
}

pub struct Worker {
    orders: Option<Sender<Job>>,
    news: Receiver<(u64, News)>,
    turn: Arc<AtomicU64>,
    pub focus: Arc<AtomicUsize>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn start(
        volume: Arc<Volume>,
        manager: Arc<ResourceManager>,
        wake: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        let (orders, inbox) = channel::<Job>();
        let (out, news) = channel();
        let turn = Arc::new(AtomicU64::new(0));
        let focus = Arc::new(AtomicUsize::new(0));
        let (now, near) = (turn.clone(), focus.clone());
        let thread = std::thread::Builder::new()
            .name("vessel".into())
            .spawn(move || {
                while let Ok(job) = inbox.recv() {
                    let no = match &job {
                        Job::Follow(g, _) | Job::Measure(g, _) => *g,
                    };
                    let old = || now.load(Ordering::Acquire) != no;
                    if old() {
                        continue;
                    }
                    let tell = |n: News| {
                        if !old() {
                            let _ = out.send((no, n));
                            wake();
                        }
                    };
                    match job {
                        Job::Follow(_, order) => follow(&volume, &manager, *order, &old, &tell),
                        Job::Measure(_, track) => measure(&volume, &track, &near, &old, &tell),
                    }
                }
            })?;
        Ok(Self {
            orders: Some(orders),
            news,
            turn,
            focus,
            thread: Some(thread),
        })
    }

    /// Ends whatever runs; its results are not taken any more.
    pub fn cancel(&self) -> u64 {
        self.turn.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn follow(&self, order: Order) {
        let no = self.cancel();
        if let Some(o) = &self.orders {
            let _ = o.send(Job::Follow(no, Box::new(order)));
        }
    }

    pub fn measure(&self, track: Arc<Track>) {
        let no = self.cancel();
        if let Some(o) = &self.orders {
            let _ = o.send(Job::Measure(no, track));
        }
    }

    /// The next news of the newest order; older ones are dropped here.
    pub fn next(&self) -> Option<News> {
        loop {
            let (no, n) = self.news.try_recv().ok()?;
            // A followed stretch stays true whatever was ordered since.
            if no == self.turn.load(Ordering::Acquire) || matches!(n, News::Leg(..)) {
                return Some(n);
            }
        }
    }
}

/// Waits for the thread: dropped on the reaper, not on the interface thread.
impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel();
        self.orders = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn follow(
    volume: &Volume,
    manager: &Arc<ResourceManager>,
    order: Order,
    old: &(dyn Fn() -> bool + Sync),
    tell: &dyn Fn(News),
) {
    let began = Instant::now();
    let s = Sampler::new(volume);
    let n = order.parts.len();
    let mut legs = Vec::with_capacity(n);
    for (i, part) in order.parts.iter().enumerate() {
        let leg = match part {
            Part::Known(l) => l.clone(),
            Part::Hand(points) => Arc::new(Leg {
                points: points.clone(),
                radius: Vec::new(),
                auto: false,
                weak: false,
            }),
            Part::Find(a, b) => {
                tell(News::Stage(Stage::Search(i + 1, n)));
                let chain = match search::chain(&s, manager, a, b, &|| old()) {
                    Ok(c) => c,
                    Err(e) => {
                        let why = match e {
                            Fail::Cancelled => return,
                            Fail::Memory => Problem::Memory,
                            Fail::Budget => Problem::Budget(i),
                            Fail::Apart(a, b) => Problem::Apart(i, a, b),
                        };
                        let ms = began.elapsed().as_secs_f64() * 1000.0;
                        return tell(News::Done(order.key, Err(why), ms));
                    }
                };
                let leg = Arc::new(Leg {
                    points: chain.points,
                    radius: chain.radius,
                    auto: true,
                    weak: chain.weak,
                });
                tell(News::Leg(order.key.clone(), i, leg.clone()));
                leg
            }
        };
        legs.push((*leg).clone());
    }
    tell(News::Stage(Stage::Centre));
    // Where nothing is searched for the level is not used to move the line.
    let level = order.level.unwrap_or(Level {
        lumen: 0.0,
        ground: 0.0,
        noise: 0.0,
    });
    let line = search::refine(&s, &legs, &order.pinned, &level, old);
    if old() {
        return;
    }
    let done = line
        .map(|l| Arc::new(Track::new(order.key.clone(), l, order.level)))
        .ok_or(Problem::Short);
    tell(News::Done(
        order.key,
        done,
        began.elapsed().as_secs_f64() * 1000.0,
    ));
}

fn measure(
    volume: &Volume,
    track: &Track,
    focus: &AtomicUsize,
    old: &(dyn Fn() -> bool + Sync),
    tell: &dyn Fn(News),
) {
    let began = Instant::now();
    tell(News::Stage(Stage::Sections));
    let n = track.stations();
    // Half the processors: the interface keeps the rest while the user moves along the vessel.
    let workers = std::thread::available_parallelism()
        .map_or(2, |n| n.get() / 2)
        .clamp(1, 8);
    let mut told = Instant::now();
    loop {
        if old() {
            return;
        }
        let near = focus.load(Ordering::Relaxed).min(n - 1);
        let mut left: Vec<usize> = (0..n).filter(|i| track.ready(*i).is_none()).collect();
        if left.is_empty() {
            break;
        }
        left.sort_by_key(|i| i.abs_diff(near));
        left.truncate(workers * 4);
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    while let Some(i) = left.get(next.fetch_add(1, Ordering::Relaxed)) {
                        track.section(volume, *i);
                    }
                });
            }
        });
        if told.elapsed().as_millis() > 60 {
            told = Instant::now();
            tell(News::Stage(Stage::Sections));
        }
    }
    tell(News::Measured(began.elapsed().as_secs_f64() * 1000.0));
}

/// The stretches drawn by hand: neighboring ones share one round line through their points.
pub fn by_hand(points: &[Vec3], manual: &[bool]) -> Vec<Option<Vec<Vec3>>> {
    let mut out: Vec<Option<Vec<Vec3>>> = vec![None; manual.len()];
    let mut i = 0;
    while i < manual.len() {
        if !manual[i] {
            i += 1;
            continue;
        }
        let end = (i..manual.len())
            .find(|k| !manual[*k])
            .unwrap_or(manual.len());
        let line = curve::through(&points[i..=end]);
        let mut from = 0;
        for k in i..end {
            // The line passes through every point itself.
            let to = (from..line.len())
                .min_by(|a, b| {
                    let d = |n: usize| line[n].distance(points[k + 1]);
                    d(*a).total_cmp(&d(*b))
                })
                .unwrap_or(from);
            let to = if k + 1 == end { line.len() - 1 } else { to };
            out[k] = Some(line[from..=to.max(from)].to_vec());
            from = to;
        }
        i = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use lean_volume::vessel::phantom::{Scene, Shape, Tube, manager};

    use super::*;

    fn volume() -> Arc<Volume> {
        let t = Tube::new(Vec3::new(0.0, 0.0, -40.0), Vec3::Z, 80.0, Vec3::Y, 350.0).round(3.0);
        let scene = Scene {
            size: [60, 60, 100],
            spacing: [0.8; 3],
            background: 40.0,
            noise: 15.0,
            shapes: vec![Shape::Tube(t)],
        };
        Arc::new(scene.volume())
    }

    fn order(v: &Volume, ids: [u64; 2], z: [f64; 2]) -> Order {
        let s = Sampler::new(v);
        let [a, b] = z.map(|z| search::probe(&s, Vec3::new(1.0, 0.5, z), true).unwrap());
        Order {
            key: Key(ids.map(|i| (i, false)).to_vec()),
            level: Some(a.level),
            parts: vec![Part::Find(Box::new(a), Box::new(b))],
            pinned: vec![false; 2],
        }
    }

    fn wait(w: &Worker) -> News {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            match w.next() {
                Some(News::Stage(_) | News::Leg(..)) => {}
                Some(n) => return n,
                None => {
                    assert!(Instant::now() < until, "no answer");
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }

    #[test]
    fn only_the_newest_order_answers_and_nothing_stays_reserved() {
        let v = volume();
        let m = manager();
        let w = Worker::start(v.clone(), m.clone(), || {}).unwrap();
        for n in 0..6 {
            w.follow(order(&v, [n, 100 + n], [-30.0, 10.0 + n as f64]));
        }
        let News::Done(key, Ok(track), _) = wait(&w) else {
            panic!("no path");
        };
        assert_eq!(key.0[0].0, 5);
        assert!((track.line.curve.length() - 45.0).abs() < 1.0);
        w.measure(track.clone());
        assert!(matches!(wait(&w), News::Measured(_)));
        assert!((track.progress() - 1.0).abs() < 1e-6);
        let d = track.ready(40).unwrap().as_ref().unwrap();
        assert!((d.measures.equivalent - 6.0).abs() < 0.3);
        // The same numbers when a section is asked for alone.
        let alone = Track::new(track.key.clone(), track.line.clone(), track.level);
        assert_eq!(alone.section(&v, 40), track.section(&v, 40));
        w.follow(order(&v, [7, 8], [-30.0, 30.0]));
        drop(w);
        assert_eq!(m.snapshot().reserved.as_bytes(), 0);
    }

    #[test]
    fn hand_drawn_stretches_meet_in_their_points() {
        let p = [0.0, 10.0, 20.0, 30.0].map(|x: f64| Vec3::new(x, (x * 0.2).sin() * 4.0, 0.0));
        let legs = by_hand(&p, &[true, true, false]);
        assert!(legs[2].is_none());
        for k in 0..2 {
            let l = legs[k].as_ref().unwrap();
            assert!(l[0].distance(p[k]) < 1e-9 && l[l.len() - 1].distance(p[k + 1]) < 1e-9);
            assert!(l.len() > 20);
        }
    }
}
