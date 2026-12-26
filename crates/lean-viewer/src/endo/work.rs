//! What may take longer than a frame: looking at a chosen place, finding the way between the
//! stops and looking ahead of the camera. One thread for each window. Every kind of question has
//! its own count: a newer one of the same kind ends the older, the others go on.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::Instant;

use lean_geometry::Vec3;
use lean_resources::ResourceManager;
use lean_volume::Volume;
use lean_volume::endo::air::{self, Refusal};
use lean_volume::endo::look::{self, Pose};
use lean_volume::endo::route::{self, Leg};
use lean_volume::endo::{Seed, Sense};
use lean_volume::vessel::Sampler;
use lean_volume::vessel::search::Fail;

/// How far one step of the exploration goes at most, mm.
pub const REACH: f64 = 30.0;

/// What a chosen place is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Purpose {
    Start,
    Target,
    /// A helping point in this stretch.
    Guide(usize),
    /// A place pointed at in the inner view.
    Go,
    /// Another place for this stop.
    Move(usize),
}

/// A chosen place that is air, and the two ways along the lumen there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    pub seed: Seed,
    pub axis: Option<(Vec3, Vec3)>,
}

pub struct Order {
    pub stops: Vec<Vec3>,
    /// Stretches found before.
    pub known: Vec<Option<Arc<Leg>>>,
    pub sense: Sense,
}

pub struct Routed {
    pub whole: Leg,
    /// Length of every stretch, mm.
    pub lengths: Vec<f64>,
    pub level: f64,
    pub ms: f64,
}

/// Why there is no way.
#[derive(Clone, Debug, PartialEq)]
pub enum Trouble {
    /// The air ends at the first place and goes on at the second; the stretch in question.
    Apart(usize, Vec3, Vec3),
    Memory,
    /// The connected air is larger than one search may take.
    Budget(usize),
    /// The first stop is no airway at this sensitivity.
    Start(Refusal),
}

impl Trouble {
    pub fn leg(&self) -> Option<usize> {
        match self {
            Self::Apart(leg, ..) | Self::Budget(leg) => Some(*leg),
            _ => None,
        }
    }
    /// Where to look in the source pictures.
    pub fn place(&self) -> Option<Vec3> {
        match self {
            Self::Apart(_, at, _) => Some(*at),
            _ => None,
        }
    }
}

/// A way on, seen from the end of the route.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Way {
    pub dir: Vec3,
    pub depth: f64,
    /// A place in the middle of it to go to.
    pub target: Vec3,
    pub radius: f64,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Scout {
    pub ways: Vec<Way>,
    /// With more than one way: direction and distance of the ridge between them.
    pub ridge: Option<(Vec3, f64)>,
    /// A place short of the ridge to go to first.
    pub approach: Option<Vec3>,
    /// The air ahead ends where the data ends.
    pub edge: bool,
}

enum Job {
    Seed(u64, Vec3, Sense, Purpose),
    Route(u64, Box<Order>),
    Scout(u64, u64, Pose, f64, f64, Sense),
}

pub enum News {
    Seed(Purpose, Vec3, Result<Found, Refusal>),
    /// A stretch that was found: its ends, for the next order.
    Leg(Vec3, Vec3, Sense, Arc<Leg>),
    Route(Result<Box<Routed>, Trouble>),
    /// The stamp the question came with.
    Scout(u64, Scout),
}

const SEED: usize = 0;
const ROUTE: usize = 1;
const SCOUT: usize = 2;

pub struct Worker {
    orders: Option<Sender<Job>>,
    news: Receiver<(usize, u64, News)>,
    turns: Arc<[AtomicU64; 3]>,
    /// Questions asked and answered (or dropped as old): equal when nothing runs.
    asked: u64,
    done: Arc<AtomicU64>,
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
        let turns: Arc<[AtomicU64; 3]> = Arc::default();
        let done = Arc::new(AtomicU64::new(0));
        let (now, count) = (turns.clone(), done.clone());
        let thread = std::thread::Builder::new()
            .name("endo".into())
            .spawn(move || {
                while let Ok(job) = inbox.recv() {
                    let (kind, no) = match &job {
                        Job::Seed(n, ..) => (SEED, *n),
                        Job::Route(n, _) => (ROUTE, *n),
                        Job::Scout(n, ..) => (SCOUT, *n),
                    };
                    let old = || now[kind].load(Ordering::Acquire) != no;
                    if !old() {
                        let tell = |n: News| {
                            let _ = out.send((kind, no, n));
                        };
                        let s = Sampler::new(&volume);
                        match job {
                            Job::Seed(_, p, sense, purpose) => {
                                tell(News::Seed(purpose, p, seed(&s, p, sense)));
                            }
                            Job::Route(_, order) => {
                                if let Some(r) = follow(&s, &manager, &order, &old, &tell) {
                                    tell(News::Route(r));
                                }
                            }
                            Job::Scout(_, stamp, pose, radius, level, sense) => {
                                tell(News::Scout(stamp, scout(&s, &pose, radius, level, sense)));
                            }
                        }
                    }
                    count.fetch_add(1, Ordering::AcqRel);
                    wake();
                }
            })?;
        Ok(Self {
            orders: Some(orders),
            news,
            turns,
            asked: 0,
            done,
            thread: Some(thread),
        })
    }

    fn send(&mut self, kind: usize, make: impl FnOnce(u64) -> Job) {
        let no = self.turns[kind].fetch_add(1, Ordering::AcqRel) + 1;
        if let Some(o) = &self.orders
            && o.send(make(no)).is_ok()
        {
            self.asked += 1;
        }
    }

    pub fn seed(&mut self, p: Vec3, sense: Sense, purpose: Purpose) {
        self.send(SEED, |no| Job::Seed(no, p, sense, purpose));
    }

    pub fn route(&mut self, order: Order) {
        // What was seen ahead of the old route says nothing about the new one.
        self.turns[SCOUT].fetch_add(1, Ordering::AcqRel);
        self.send(ROUTE, |no| Job::Route(no, Box::new(order)));
    }

    pub fn scout(&mut self, stamp: u64, pose: Pose, radius: f64, level: f64, sense: Sense) {
        self.send(SCOUT, |no| {
            Job::Scout(no, stamp, pose, radius, level, sense)
        });
    }

    /// A place that was asked about is not wanted any more.
    pub fn drop_seed(&self) {
        self.turns[SEED].fetch_add(1, Ordering::AcqRel);
    }

    /// There is no route to find any more.
    pub fn forget(&self) {
        self.turns[ROUTE].fetch_add(1, Ordering::AcqRel);
        self.turns[SCOUT].fetch_add(1, Ordering::AcqRel);
    }

    /// Ends whatever runs; its results are not taken any more.
    pub fn cancel(&self) {
        for t in self.turns.iter() {
            t.fetch_add(1, Ordering::AcqRel);
        }
    }

    pub fn idle(&self) -> bool {
        self.asked == self.done.load(Ordering::Acquire)
    }

    /// The next news of a newest question; older ones are dropped here.
    pub fn next(&self) -> Option<News> {
        loop {
            let (kind, no, n) = self.news.try_recv().ok()?;
            // A found stretch stays true whatever was asked since.
            if no == self.turns[kind].load(Ordering::Acquire) || matches!(n, News::Leg(..)) {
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

fn seed(s: &Sampler, p: Vec3, sense: Sense) -> Result<Found, Refusal> {
    let seed = air::probe(s, p, sense, true)?;
    Ok(Found {
        seed,
        axis: look::axis(s, seed.level as f32, seed.p),
    })
}

fn follow(
    s: &Sampler,
    manager: &Arc<ResourceManager>,
    order: &Order,
    old: &dyn Fn() -> bool,
    tell: &dyn Fn(News),
) -> Option<Result<Box<Routed>, Trouble>> {
    let began = Instant::now();
    let level = match air::probe(s, order.stops[0], order.sense, false) {
        Ok(seed) => seed.level,
        Err(r) => return Some(Err(Trouble::Start(r))),
    };
    let wall = order.sense.wall();
    let mut legs = Vec::with_capacity(order.stops.len());
    for (i, pair) in order.stops.windows(2).enumerate() {
        let leg = match order.known.get(i).cloned().flatten() {
            Some(l) => l,
            None => match route::plan(s, manager, level, wall, pair[0], pair[1], old) {
                Ok(l) => {
                    let l = Arc::new(l);
                    tell(News::Leg(pair[0], pair[1], order.sense, l.clone()));
                    l
                }
                Err(Fail::Cancelled) => return None,
                Err(Fail::Memory) => return Some(Err(Trouble::Memory)),
                Err(Fail::Budget) => return Some(Err(Trouble::Budget(i))),
                Err(Fail::Apart(a, b)) => return Some(Err(Trouble::Apart(i, a, b))),
            },
        };
        legs.push(leg);
    }
    let parts: Vec<&Leg> = legs.iter().map(Arc::as_ref).collect();
    let Some(whole) = route::join(s, level as f32, wall as f32, &parts) else {
        let (a, b) = (order.stops[0], order.stops[order.stops.len() - 1]);
        return Some(Err(Trouble::Apart(0, a, b)));
    };
    Some(Ok(Box::new(Routed {
        whole,
        lengths: legs.iter().map(|l| l.length()).collect(),
        level,
        ms: began.elapsed().as_secs_f64() * 1000.0,
    })))
}

/// The ways on from `pose`. A way counts when the air goes on for more than a step and a place in
/// it is an airway by the same rule a clicked place has to meet.
fn scout(s: &Sampler, pose: &Pose, radius: f64, level: f64, sense: Sense) -> Scout {
    let ahead = look::ahead(s, level as f32, pose, radius);
    let least = (1.5 * radius).max(5.0);
    let edge = ahead.openings.first().is_some_and(|o| o.edge);
    let ways: Vec<Way> = ahead
        .openings
        .iter()
        .filter(|o| o.depth >= least)
        .filter_map(|o| {
            let seed = air::probe(s, o.target(pose.eye, REACH), sense, true).ok()?;
            Some(Way {
                dir: o.dir,
                depth: o.depth,
                target: seed.p,
                radius: seed.radius,
            })
        })
        .collect();
    let ridge = ahead.ridge.filter(|_| ways.len() > 1);
    // Far from the ridge the branches are small in the picture: go nearer before asking.
    let approach = ridge.and_then(|(dir, far)| {
        let keep = (2.0 * radius).max(10.0);
        (far > keep + 8.0)
            .then(|| air::probe(s, pose.eye + dir * (far - keep), sense, true).ok())
            .flatten()
            .map(|seed| seed.p)
    });
    Scout {
        ways,
        ridge,
        approach,
        edge,
    }
}
