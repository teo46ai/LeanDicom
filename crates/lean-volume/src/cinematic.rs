//! 12F: what a Cinematic Render picture is made of, without a device: materials by calibrated value,
//! the light rig, the tone curve and the empty-space bound. The device part is
//! `lean_gpu::cinematic`.
//!
//! Extinction is per patient millimeter, so the picture does not depend on the camera, the image
//! size or the voxel pitch. Colors are linear.

use crate::dvr::{Camera, Clip};
pub use lean_geometry::Vec3;

/// Texels of the material table.
pub const TABLE_SIZE: usize = 2048;

/// The look of a series. The CT looks need verified Hounsfield values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Look {
    /// Bone with the tissue around it.
    #[default]
    General,
    Bone,
    /// Muscle with a little translucency.
    Muscle,
    /// Contrast filled vessels stand out by value alone: bone of the same value stays.
    Vessel,
    Skin,
    /// Relative to the display window: any single-channel series, no tissue names.
    Signal,
}

impl Look {
    pub const CT: [Look; 5] = [
        Look::General,
        Look::Bone,
        Look::Muscle,
        Look::Vessel,
        Look::Skin,
    ];
}

/// One control point of a look.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Node {
    value: f64,
    /// Extinction per millimeter.
    sigma: f64,
    /// Linear single scattering color.
    rgb: [f64; 3],
    roughness: f64,
    specular: f64,
    /// Henyey-Greenstein asymmetry.
    g: f64,
}

const fn node(
    value: f64,
    sigma: f64,
    rgb: [f64; 3],
    roughness: f64,
    specular: f64,
    g: f64,
) -> Node {
    Node {
        value,
        sigma,
        rgb,
        roughness,
        specular,
        g,
    }
}

const FAT: [f64; 3] = [0.86, 0.66, 0.38];
const FLESH: [f64; 3] = [0.70, 0.24, 0.17];
const IVORY: [f64; 3] = [0.84, 0.70, 0.50];
const PEARL: [f64; 3] = [0.88, 0.78, 0.61];

const GENERAL: &[Node] = &[
    node(-220.0, 0.0, FAT, 0.70, 0.10, 0.6),
    node(-90.0, 0.0006, FAT, 0.70, 0.10, 0.6),
    node(-5.0, 0.0012, FAT, 0.65, 0.12, 0.6),
    node(40.0, 0.050, FLESH, 0.55, 0.20, 0.5),
    node(85.0, 0.100, FLESH, 0.50, 0.22, 0.5),
    node(145.0, 0.40, [0.80, 0.36, 0.22], 0.45, 0.25, 0.5),
    node(260.0, 1.40, [0.86, 0.58, 0.38], 0.42, 0.28, 0.4),
    node(480.0, 2.60, IVORY, 0.42, 0.28, 0.35),
    node(1000.0, 4.00, PEARL, 0.40, 0.30, 0.3),
];

const BONE: &[Node] = &[
    node(130.0, 0.0, [0.78, 0.56, 0.38], 0.55, 0.20, 0.4),
    node(210.0, 0.45, [0.82, 0.62, 0.43], 0.50, 0.22, 0.4),
    node(330.0, 2.00, [0.87, 0.73, 0.54], 0.46, 0.25, 0.35),
    node(600.0, 3.60, IVORY, 0.42, 0.28, 0.3),
    node(1200.0, 5.00, PEARL, 0.38, 0.32, 0.25),
];

const MUSCLE: &[Node] = &[
    node(-40.0, 0.0, FAT, 0.70, 0.10, 0.6),
    node(5.0, 0.010, [0.80, 0.50, 0.32], 0.62, 0.14, 0.6),
    node(32.0, 0.20, [0.76, 0.30, 0.21], 0.55, 0.20, 0.5),
    node(58.0, 0.90, [0.74, 0.21, 0.14], 0.48, 0.25, 0.5),
    node(105.0, 1.30, [0.76, 0.23, 0.15], 0.46, 0.26, 0.5),
    node(180.0, 1.60, [0.80, 0.46, 0.32], 0.45, 0.25, 0.4),
    node(350.0, 2.80, IVORY, 0.42, 0.28, 0.35),
    node(1000.0, 4.50, PEARL, 0.40, 0.30, 0.3),
];

const VESSEL: &[Node] = &[
    node(110.0, 0.0, [0.60, 0.10, 0.07], 0.40, 0.30, 0.5),
    node(170.0, 0.25, [0.70, 0.13, 0.08], 0.36, 0.34, 0.5),
    node(250.0, 1.80, [0.78, 0.13, 0.08], 0.30, 0.42, 0.5),
    node(480.0, 2.60, [0.84, 0.17, 0.10], 0.28, 0.45, 0.5),
    // Denser than contrast: bone keeps its own color and lets some light through.
    node(640.0, 0.55, [0.86, 0.68, 0.50], 0.42, 0.28, 0.4),
    node(1000.0, 0.45, PEARL, 0.42, 0.28, 0.4),
    node(1400.0, 1.60, PEARL, 0.38, 0.32, 0.3),
];

const SKIN: &[Node] = &[
    node(-650.0, 0.0, [0.80, 0.52, 0.38], 0.65, 0.14, 0.6),
    node(-420.0, 0.35, [0.82, 0.54, 0.40], 0.62, 0.15, 0.6),
    node(-200.0, 1.10, [0.82, 0.53, 0.39], 0.60, 0.16, 0.6),
    node(40.0, 1.50, [0.80, 0.48, 0.35], 0.58, 0.17, 0.6),
    node(300.0, 2.50, [0.88, 0.74, 0.58], 0.50, 0.22, 0.4),
];

/// Values are parts of the display window (0 its lower end, 1 its upper end).
const SIGNAL: &[Node] = &[
    node(0.18, 0.0, [0.42, 0.44, 0.48], 0.60, 0.15, 0.5),
    node(0.35, 0.06, [0.48, 0.50, 0.54], 0.58, 0.16, 0.5),
    node(0.60, 0.40, [0.68, 0.66, 0.62], 0.52, 0.20, 0.5),
    node(0.85, 1.20, [0.84, 0.80, 0.73], 0.48, 0.24, 0.4),
    node(1.20, 2.20, [0.92, 0.89, 0.84], 0.45, 0.26, 0.4),
];

/// What every voxel value looks like.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    pub look: Look,
    /// Multiplies the extinction.
    pub opacity: f64,
    /// Moves the look along the value axis (HU; for [`Look::Signal`] the display units).
    pub shift: f64,
    /// Values outside are not there at all: they neither show nor cast a shadow.
    pub lower: Option<f64>,
    pub upper: Option<f64>,
    /// How strongly a value step behaves like a surface instead of a cloud.
    pub surface: f64,
    /// Multiplies the highlights.
    pub gloss: f64,
    /// Display window (low, high) the [`Look::Signal`] values refer to.
    pub window: (f64, f64),
}

impl Material {
    pub const OPACITY: std::ops::RangeInclusive<f64> = 0.1..=5.0;

    pub fn of(look: Look, window: (f64, f64)) -> Self {
        Self {
            look,
            opacity: 1.0,
            shift: 0.0,
            lower: None,
            upper: None,
            surface: 1.0,
            gloss: 1.0,
            window,
        }
    }

    fn nodes(&self) -> Vec<Node> {
        let from = match self.look {
            Look::General => GENERAL,
            Look::Bone => BONE,
            Look::Muscle => MUSCLE,
            Look::Vessel => VESSEL,
            Look::Skin => SKIN,
            Look::Signal => SIGNAL,
        };
        let width = (self.window.1 - self.window.0).max(1e-6);
        from.iter()
            .map(|n| Node {
                value: self.shift
                    + if self.look == Look::Signal {
                        self.window.0 + n.value * width
                    } else {
                        n.value
                    },
                sigma: n.sigma
                    * self
                        .opacity
                        .clamp(*Self::OPACITY.start(), *Self::OPACITY.end()),
                specular: (n.specular * self.gloss).clamp(0.0, 1.0),
                ..*n
            })
            .collect()
    }

    /// Gradient (per millimeter) at which a value step is mostly a surface, as a rate: CT borders
    /// in HU; a signal border in parts of its window.
    pub fn surface_rate(&self) -> f64 {
        let scale = match self.look {
            Look::Signal => 1000.0 / (self.window.1 - self.window.0).max(1e-6),
            _ => 1.0,
        };
        0.0055 * self.surface.max(0.0) * scale
    }

    /// The table over the values of the data (`range`).
    pub fn table(&self, range: (f64, f64)) -> Table {
        let nodes = self.nodes();
        let (first, last) = (nodes[0], nodes[nodes.len() - 1]);
        let lo = first.value;
        let hi = last
            .value
            .max(range.1.min(last.value + 4096.0))
            .max(lo + 1.0);
        let mut optics = Vec::with_capacity(TABLE_SIZE);
        let mut finish = Vec::with_capacity(TABLE_SIZE);
        for i in 0..TABLE_SIZE {
            let v = lo + (hi - lo) * i as f64 / (TABLE_SIZE - 1) as f64;
            let n = at(&nodes, v);
            let kept = self.lower.is_none_or(|l| v >= l) && self.upper.is_none_or(|u| v <= u);
            let sigma = if kept { n.sigma } else { 0.0 };
            optics.push([
                n.rgb[0] as f32,
                n.rgb[1] as f32,
                n.rgb[2] as f32,
                sigma as f32,
            ]);
            finish.push([n.roughness as f32, n.specular as f32, n.g as f32, 0.0]);
        }
        Table {
            lo,
            hi,
            optics,
            finish,
        }
    }
}

/// Between control points everything moves smoothly; outside the ends it stays.
fn at(nodes: &[Node], v: f64) -> Node {
    let first = nodes[0];
    if v <= first.value {
        return Node { value: v, ..first };
    }
    for pair in nodes.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if v <= b.value {
            let t = ((v - a.value) / (b.value - a.value).max(1e-9)).clamp(0.0, 1.0);
            let t = t * t * (3.0 - 2.0 * t);
            let mix = |a: f64, b: f64| a + (b - a) * t;
            return Node {
                value: v,
                sigma: mix(a.sigma, b.sigma),
                rgb: std::array::from_fn(|c| mix(a.rgb[c], b.rgb[c])),
                roughness: mix(a.roughness, b.roughness),
                specular: mix(a.specular, b.specular),
                g: mix(a.g, b.g),
            };
        }
    }
    Node {
        value: v,
        ..nodes[nodes.len() - 1]
    }
}

/// Optical properties by calibrated value, sampled linearly between [`TABLE_SIZE`] points.
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub lo: f64,
    pub hi: f64,
    /// Linear color and extinction per millimeter.
    pub optics: Vec<[f32; 4]>,
    /// Roughness, specular weight, scattering asymmetry.
    pub finish: Vec<[f32; 4]>,
}

impl Table {
    fn place(&self, v: f64) -> f64 {
        ((v - self.lo) / (self.hi - self.lo) * (TABLE_SIZE - 1) as f64)
            .clamp(0.0, (TABLE_SIZE - 1) as f64)
    }

    /// Extinction as the shader reads it.
    pub fn sigma(&self, v: f64) -> f64 {
        let at = self.place(v);
        let i = at as usize;
        let j = (i + 1).min(TABLE_SIZE - 1);
        let t = at - i as f64;
        f64::from(self.optics[i][3]) * (1.0 - t) + f64::from(self.optics[j][3]) * t
    }

    pub fn most(&self) -> f32 {
        self.optics.iter().fold(0.0, |m, o| m.max(o[3]))
    }

    /// Row `n`, texel `i`: the highest extinction of the `2^n` texels from `i` on (the last ones
    /// repeat). Any span is covered by two of them.
    pub fn peaks(&self) -> Vec<Vec<f32>> {
        let mut rows: Vec<Vec<f32>> = vec![self.optics.iter().map(|o| o[3]).collect()];
        while (1 << rows.len()) <= TABLE_SIZE {
            let half = 1 << (rows.len() - 1);
            let from = &rows[rows.len() - 1];
            let next = (0..TABLE_SIZE)
                .map(|i| from[i].max(from[(i + half).min(TABLE_SIZE - 1)]))
                .collect();
            rows.push(next);
        }
        rows
    }

    /// The highest extinction any interpolated sample of a cell with values `lo..=hi` can have
    /// (`lo > hi`: no data). Never too low: that would lose material. The shader's `limit`.
    pub fn bound(&self, peaks: &[Vec<f32>], [lo, hi]: [f64; 2]) -> f32 {
        if lo > hi {
            return 0.0;
        }
        let a = (self.place(lo) as usize).saturating_sub(1);
        let b = (self.place(hi) as usize + 2).min(TABLE_SIZE - 1);
        let row = (b - a + 1).ilog2() as usize;
        peaks[row][a].max(peaks[row][b + 1 - (1 << row)])
    }
}

/// The light rig: a soft key lamp, a thin rim lamp behind the object and a dim dome as fill.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Light {
    /// Towards the key lamp in the rig: right, up, towards the viewer. A unit vector.
    pub key: [f64; 3],
    pub key_power: f64,
    /// Tangent of the lamp's angular radius: wider lamps make softer shadows.
    pub softness: f64,
    pub rim_power: f64,
    pub fill: f64,
    /// `None`: the rig turns with the camera. Otherwise its right, up and towards axes, fixed in
    /// the patient.
    pub fixed: Option<[Vec3; 3]>,
}

impl Default for Light {
    fn default() -> Self {
        Rig::Studio.light()
    }
}

/// Ready light arrangements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rig {
    Studio,
    Side,
    Top,
    Back,
}

impl Rig {
    pub const ALL: [Rig; 4] = [Rig::Studio, Rig::Side, Rig::Top, Rig::Back];

    pub fn light(self) -> Light {
        // 12F.1: surfaces no longer shade themselves, so the lamps need less power than in 12F.
        let (key, key_power, softness, rim_power, fill) = match self {
            Rig::Studio => ([-0.50, 0.55, 0.67], 2.6, 0.18, 0.8, 0.50),
            Rig::Side => ([-0.93, 0.20, 0.30], 3.0, 0.14, 0.5, 0.32),
            Rig::Top => ([0.05, 0.92, 0.38], 2.9, 0.22, 0.6, 0.36),
            Rig::Back => ([0.55, 0.60, -0.58], 3.4, 0.18, 1.2, 0.45),
        };
        Light {
            key: unit(key),
            key_power,
            softness,
            rim_power,
            fill,
            fixed: None,
        }
    }
}

fn unit(v: [f64; 3]) -> [f64; 3] {
    let n = v.iter().map(|c| c * c).sum::<f64>().sqrt();
    if n > 1e-9 {
        v.map(|c| c / n)
    } else {
        [0.0, 0.0, 1.0]
    }
}

/// Right, up and towards the viewer of a camera, in the patient.
pub fn frame_of(camera: &Camera) -> [Vec3; 3] {
    let f = camera.forward();
    [camera.right, camera.up, Vec3::new(-f.x, -f.y, -f.z)]
}

impl Light {
    /// Points the key lamp; not a direction: it stays.
    pub fn aim(&mut self, to: [f64; 3]) {
        if to.iter().all(|c| c.is_finite()) && to.iter().any(|c| c.abs() > 1e-6) {
            self.key = unit(to);
        }
    }

    /// The key lamp's direction as this camera sees it: right, up, towards the viewer.
    pub fn seen(&self, camera: &Camera) -> [f64; 3] {
        if self.fixed.is_none() {
            return self.key;
        }
        let d = self.in_patient(camera, self.key);
        frame_of(camera).map(|a| a.x * d.x + a.y * d.y + a.z * d.z)
    }
    /// Points the key lamp to a direction given in the view of this camera.
    pub fn aim_seen(&mut self, camera: &Camera, to: [f64; 3]) {
        let view = frame_of(camera);
        let own = self.frame(camera);
        self.aim(own.map(|a| {
            (0..3)
                .map(|i| to[i] * (a.x * view[i].x + a.y * view[i].y + a.z * view[i].z))
                .sum()
        }));
    }

    /// The rig's axes for this camera.
    pub fn frame(&self, camera: &Camera) -> [Vec3; 3] {
        self.fixed.unwrap_or_else(|| frame_of(camera))
    }

    /// Fixes the rig in the patient where it stands now, or gives it back to the camera. The
    /// picture of this camera does not change when it is fixed.
    pub fn attach(&mut self, to_camera: bool, camera: &Camera) {
        self.fixed = (!to_camera).then(|| self.frame(camera));
    }

    /// Towards the rim lamp: behind the object, on the far side of the key lamp.
    pub fn rim(&self) -> [f64; 3] {
        let side = if self.key[0] > 0.0 { -1.0 } else { 1.0 };
        unit([0.80 * side, 0.35, -0.55])
    }

    /// A rig direction in the patient.
    pub fn in_patient(&self, camera: &Camera, d: [f64; 3]) -> Vec3 {
        let f = self.frame(camera);
        let c = |g: fn(&Vec3) -> f64| (0..3).map(|a| d[a] * g(&f[a])).sum();
        Vec3::new(c(|v| v.x), c(|v| v.y), c(|v| v.z))
    }
}

/// Everything that decides the light arriving at the image. A change starts the picture again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scene {
    pub camera: Camera,
    pub clip: Clip,
    pub material: Material,
    pub light: Light,
    /// Scattering events after the first one.
    pub bounces: u32,
}

/// How arrived light becomes screen color. A change only converts the picture again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tone {
    /// In stops.
    pub exposure: f64,
    pub contrast: f64,
    pub saturation: f64,
    pub denoise: bool,
}

impl Default for Tone {
    fn default() -> Self {
        Self {
            exposure: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            denoise: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dvr::View;

    const RANGE: (f64, f64) = (-1024.0, 3071.0);

    #[test]
    fn the_empty_space_bound_is_never_too_low() {
        for look in Look::CT.into_iter().chain([Look::Signal]) {
            let mut m = Material::of(look, (-160.0, 240.0));
            m.lower = Some(-90.0);
            m.upper = Some(700.0);
            let t = m.table(RANGE);
            let peaks = t.peaks();
            for i in 0..400 {
                let a = -1100.0 + f64::from(i) * 9.7;
                let r = [a, a + f64::from(i % 37) * 11.0];
                let m = t.bound(&peaks, r);
                for k in 0..=64 {
                    let v = r[0] + (r[1] - r[0]) * f64::from(k) / 64.0;
                    assert!(t.sigma(v) <= f64::from(m) + 1e-6, "{look:?} {r:?} {v}");
                }
            }
            assert_eq!(t.bound(&peaks, [3.0e38, -3.0e38]), 0.0);
        }
    }

    #[test]
    fn a_value_filter_removes_the_material_and_opacity_scales_it() {
        let mut m = Material::of(Look::Bone, (0.0, 1.0));
        let full = m.table(RANGE);
        m.lower = Some(400.0);
        let cut = m.table(RANGE);
        assert!(full.sigma(300.0) > 0.5);
        assert_eq!(cut.sigma(300.0), 0.0);
        assert_eq!(cut.sigma(900.0), full.sigma(900.0));
        m.lower = None;
        m.opacity = 0.5;
        assert!((m.table(RANGE).sigma(900.0) * 2.0 - full.sigma(900.0)).abs() < 1e-3);
        // Air shows nothing in any CT look.
        for look in Look::CT {
            assert_eq!(
                Material::of(look, (0.0, 1.0)).table(RANGE).sigma(-1000.0),
                0.0
            );
        }
    }

    #[test]
    fn a_fixed_rig_stays_in_the_patient_and_an_attached_one_follows() {
        let mut light = Light::default();
        let mut camera = Camera::looking(View::Anterior);
        let before = light.in_patient(&camera, light.key);
        light.attach(false, &camera);
        assert_eq!(light.in_patient(&camera, light.key), before);
        camera.rotate(200.0, 40.0);
        assert_eq!(light.in_patient(&camera, light.key), before);
        light.attach(true, &camera);
        let after = light.in_patient(&camera, light.key);
        assert!((after.x - before.x).abs() + (after.y - before.y).abs() > 0.3);
    }
}
