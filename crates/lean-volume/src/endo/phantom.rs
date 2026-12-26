//! Analytic airways for tests and the demonstration, made of the shapes of the vessel phantom:
//! a wall tube and, over it, a tube of air. Nothing here uses the search or the camera, and those
//! never see this module's truth.

use lean_geometry::Vec3;

use crate::vessel::phantom::{Scene, Shape, Tube};

pub const AIR: f64 = -1000.0;
pub const LUNG: f64 = -850.0;
pub const SOFT: f64 = 40.0;

/// A scene and which of its tubes are the air of an airway, in the order they were added.
pub struct Airways {
    pub scene: Scene,
    lumens: Vec<usize>,
}

impl Airways {
    /// The line of airway `n`.
    pub fn line(&self, n: usize) -> &Tube {
        self.scene.tube(self.lumens[n])
    }
    pub fn count(&self) -> usize {
        self.lumens.len()
    }
}

/// Collects wall and air of airways; the air of all of them lies over all walls, so that a
/// branch opens into its stem.
#[derive(Default)]
pub struct Build {
    under: Vec<Shape>,
    walls: Vec<Shape>,
    air: Vec<Shape>,
    over: Vec<Shape>,
}

impl Build {
    /// Something beneath the airways (body, lung).
    pub fn under(mut self, s: Shape) -> Self {
        self.under.push(s);
        self
    }
    /// Something over the air (a plug).
    pub fn over(mut self, s: Shape) -> Self {
        self.over.push(s);
        self
    }
    /// `make(extra, value)` gives the tube with its radii widened by `extra`.
    pub fn airway(mut self, wall: f64, make: impl Fn(f64, f64) -> Tube) -> Self {
        self.walls.push(Shape::Tube(make(wall, SOFT)));
        self.air.push(Shape::Tube(make(0.0, AIR)));
        self
    }
    pub fn scene(
        self,
        size: [usize; 3],
        spacing: [f64; 3],
        background: f64,
        noise: f64,
    ) -> Airways {
        let tubes = |v: &[Shape]| v.iter().filter(|s| matches!(s, Shape::Tube(_))).count();
        let first = tubes(&self.under) + tubes(&self.walls);
        let lumens = (0..self.air.len()).map(|k| first + k).collect();
        let mut shapes = self.under;
        shapes.extend(self.walls);
        shapes.extend(self.air);
        shapes.extend(self.over);
        Airways {
            scene: Scene {
                size,
                spacing,
                background,
                noise,
                shapes,
            },
            lumens,
        }
    }
}

fn unit(x: f64, y: f64, z: f64) -> Vec3 {
    let v = Vec3::new(x, y, z);
    v * (1.0 / v.length())
}

/// A round airway along a straight line.
pub fn straight(from: Vec3, t: Vec3, len: f64, r: f64) -> impl Fn(f64, f64) -> Tube {
    let plane = if t.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
    move |extra, value| Tube::new(from, t, len, plane, value).round(r + extra)
}

/// One tube through soft tissue, `tilt` radians off the slice direction.
pub fn tube(spacing: [f64; 3], tilt: f64, r: f64) -> Airways {
    let t = Vec3::new(tilt.sin() * 0.8, tilt.sin() * 0.6, tilt.cos());
    Build::default()
        .airway(1.5, straight(-t * 45.0, t, 90.0, r))
        .scene(
            [
                (64.0 / spacing[0]) as usize,
                (64.0 / spacing[1]) as usize,
                (70.0 / spacing[2]) as usize,
            ],
            spacing,
            SOFT,
            10.0,
        )
}

/// Where the stem of [`fork`] divides.
pub const FORK_AT: Vec3 = Vec3::new(0.0, 0.0, 5.0);

/// A stem that divides into a wide steep branch to the patient's right and a narrower, flatter
/// one to the left.
pub fn fork(spacing: [f64; 3]) -> Airways {
    let down = -Vec3::Z;
    Build::default()
        .airway(1.5, straight(FORK_AT - down * 45.0, down, 45.0, 7.0))
        .airway(1.3, straight(FORK_AT, unit(-0.45, 0.0, -0.89), 40.0, 5.2))
        .airway(1.3, straight(FORK_AT, unit(0.72, 0.0, -0.69), 44.0, 4.2))
        .scene(
            [
                (90.0 / spacing[0]) as usize,
                (50.0 / spacing[1]) as usize,
                (84.0 / spacing[2]) as usize,
            ],
            spacing,
            SOFT,
            10.0,
        )
}

/// A bent airway that narrows to `least` at the middle of its length.
pub fn bend(least: f64) -> Airways {
    Build::default()
        .airway(1.2, move |extra, value| {
            let t = Tube::new(Vec3::new(-14.0, 0.0, 36.0), -Vec3::Z, 22.0, Vec3::Y, value)
                .arc(22.0, -1.1)
                .line(24.0);
            let mid = t.length() / 2.0;
            t.radii(move |s| {
                let r = 4.5 - (4.5 - least) * (-((s - mid) / 5.0).powi(2)).exp() + extra;
                [r, r]
            })
        })
        .scene([100, 60, 110], [0.7; 3], SOFT, 10.0)
}

/// Two parallel airways with `between` millimeters of wall between their air.
pub fn twins(between: f64) -> Airways {
    let r = 4.0;
    let x = r + between / 2.0;
    Build::default()
        .airway(1.2, straight(Vec3::new(-x, 0.0, -45.0), Vec3::Z, 90.0, r))
        .airway(1.2, straight(Vec3::new(x, 0.0, -45.0), Vec3::Z, 90.0, r))
        .scene([70, 50, 100], [0.7; 3], SOFT, 10.0)
}

/// Down, half a turn, and up again right beside itself: `between` millimeters of wall between
/// the two arms.
pub fn hairpin(between: f64) -> Airways {
    let r = 3.5;
    let turn = r + between / 2.0;
    Build::default()
        .airway(1.0, move |extra, value| {
            Tube::new(Vec3::new(-turn, 0.0, 30.0), -Vec3::Z, 50.0, Vec3::Y, value)
                .arc(turn, -std::f64::consts::PI)
                .line(50.0)
                .round(r + extra)
        })
        .scene([64, 50, 110], [0.7; 3], SOFT, 10.0)
}

/// An airway under the skin with a hole to the air outside the body.
pub fn leak() -> Airways {
    let body = Tube::new(Vec3::new(0.0, 0.0, -80.0), Vec3::Z, 160.0, Vec3::Y, SOFT).round(26.0);
    Build::default()
        .under(Shape::Tube(body))
        .airway(
            1.2,
            straight(Vec3::new(17.0, 0.0, -50.0), Vec3::Z, 100.0, 4.0),
        )
        .airway(0.0, straight(Vec3::new(17.0, 0.0, 0.0), Vec3::X, 30.0, 2.2))
        .scene([110, 90, 120], [0.7; 3], AIR, 10.0)
}

/// An airway through lung tissue whose wall is only `thin` millimeters thick for a stretch.
pub fn weak(thin: f64) -> Airways {
    let lung = Tube::new(Vec3::new(0.0, 0.0, -60.0), Vec3::Z, 120.0, Vec3::Y, LUNG).round(30.0);
    Build::default()
        .under(Shape::Tube(lung))
        .airway(1.0, move |extra, value| {
            let wall = extra > 0.0;
            Tube::new(Vec3::new(0.0, 0.0, -45.0), Vec3::Z, 90.0, Vec3::Y, value).radii(move |s| {
                let r = 3.5
                    + if wall && (35.0..55.0).contains(&s) {
                        thin
                    } else {
                        extra
                    };
                [r, r]
            })
        })
        .scene([80, 80, 110], [0.7; 3], SOFT, 10.0)
}

/// An airway closed by a plug at its middle.
pub fn blocked() -> Airways {
    Build::default()
        .airway(
            1.2,
            straight(Vec3::new(0.0, 0.0, -45.0), Vec3::Z, 90.0, 4.0),
        )
        .over(Shape::Ball {
            centre: Vec3::ZERO,
            r: 5.5,
            value: SOFT,
        })
        .scene([50, 50, 110], [0.7; 3], SOFT, 10.0)
}

/// Where the trachea of [`thorax`] divides.
pub const CARINA: Vec3 = Vec3::new(0.0, -10.0, 20.0);
/// The airways of [`thorax`], in the order of [`Airways::line`].
pub const TRACHEA: usize = 0;
pub const RIGHT_MAIN: usize = 1;
pub const LEFT_MAIN: usize = 2;
pub const RIGHT_UPPER: usize = 3;
pub const RIGHT_STEM: usize = 4;
pub const RIGHT_MIDDLE: usize = 5;
/// Bent, with a narrowing.
pub const RIGHT_LOWER: usize = 6;
/// Bent, closed by a plug 20 mm in.
pub const LEFT_UPPER: usize = 7;
pub const LEFT_LOWER: usize = 8;

/// A small chest: body, two lungs, a trachea with unlike main bronchi and a few branches below
/// them; one is bent and narrows, one is closed. The volume has to span 256 × 256 × 280 mm.
pub fn thorax(size: [usize; 3], spacing: [f64; 3], noise: f64) -> Airways {
    let capsule = |x: f64, y: f64, z: f64, len: f64, a: f64, b: f64, value: f64| {
        Shape::Tube(
            Tube::new(Vec3::new(x, y, z), Vec3::Z, len, Vec3::Y, value).radii(move |_| [a, b]),
        )
    };
    let right = CARINA + unit(-0.469, 0.0, -0.883) * 24.0;
    let left = CARINA + unit(0.669, 0.0, -0.743) * 46.0;
    let stem = right + unit(-0.342, 0.0, -0.940) * 30.0;
    let lower_left = left + unit(0.40, 0.20, -0.89) * 45.0;
    let upper_left = move |extra: f64, value: f64| {
        Tube::new(left, unit(0.80, -0.20, 0.56), 8.0, Vec3::Y, value)
            .arc(30.0, 0.8)
            .line(10.0)
            .round(3.6 + extra)
    };
    let plug = upper_left(0.0, AIR).at(20.0).0;
    Build::default()
        .under(capsule(0.0, 0.0, -200.0, 400.0, 122.0, 96.0, SOFT))
        .under(capsule(-70.0, 5.0, -95.0, 150.0, 48.0, 64.0, LUNG))
        .under(capsule(72.0, 5.0, -95.0, 150.0, 46.0, 64.0, LUNG))
        .airway(
            1.6,
            straight(CARINA + Vec3::Z * 150.0, -Vec3::Z, 150.0, 8.5),
        )
        .airway(1.4, straight(CARINA, unit(-0.469, 0.0, -0.883), 24.0, 6.2))
        .airway(1.4, straight(CARINA, unit(0.669, 0.0, -0.743), 46.0, 5.4))
        .airway(1.1, straight(right, unit(-0.906, 0.0, 0.423), 28.0, 3.8))
        .airway(1.2, straight(right, unit(-0.342, 0.0, -0.940), 30.0, 5.0))
        .airway(1.0, straight(stem, unit(-0.45, -0.75, -0.48), 30.0, 3.2))
        .airway(1.0, move |extra, value| {
            let t = Tube::new(stem, unit(-0.26, 0.15, -0.95), 12.0, Vec3::Y, value)
                .arc(40.0, 0.6)
                .line(20.0);
            t.radii(move |s| {
                let r = 4.2 - 2.5 * (-((s - 30.0) / 4.0).powi(2)).exp() + extra;
                [r, r]
            })
        })
        .airway(1.0, upper_left)
        .airway(1.1, straight(left, unit(0.40, 0.20, -0.89), 45.0, 4.2))
        .airway(0.9, straight(lower_left, unit(0.70, 0.0, -0.71), 22.0, 2.6))
        .airway(0.9, straight(lower_left, unit(0.0, 0.30, -0.95), 24.0, 2.8))
        .over(Shape::Ball {
            centre: plug,
            r: 4.6,
            value: SOFT,
        })
        .scene(size, spacing, AIR, noise)
}

/// The two places the demonstration sets in [`thorax`]: high in the trachea, and near the end
/// of the bent right lower branch, beyond its narrowing.
pub fn thorax_places() -> [Vec3; 2] {
    let w = thorax([1; 3], [1.0; 3], 0.0);
    let end = w.line(RIGHT_LOWER);
    [
        Vec3::new(1.5, -9.0, 118.0),
        end.at(end.length() - 8.0).0 + Vec3::new(0.6, -0.5, 0.0),
    ]
}
