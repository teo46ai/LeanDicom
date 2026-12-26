//! Direct volume rendering: camera, transfer functions and the reference ray march. Pure maths, no
//! UI and no GPU. The WGSL core follows [`march`] step by step; the tests compare the two.
//!
//! Rays live in patient LPS millimeters and are carried into voxel index space by the inverse of
//! the stack affine, so anisotropy, oblique acquisition and shear need no special case.

use crate::{Filter, Volume};
use lean_geometry::{Vec3, VolumeGeometry, VoxelCoord};

/// Opacity of a transfer function point is per this many millimeters of material.
pub const REFERENCE_MM: f64 = 1.0;
/// Accumulated opacity at which a ray stops.
pub const OPAQUE: f64 = 0.98;
/// Share of the trilinear weight that must be real data (not padding) for a sample to count.
pub const MIN_VALID: f64 = 0.5;
pub const LUT_SIZE: usize = 1024;
/// Most samples along one ray. A longer ray takes a longer step, so the far end is never cut
/// off and the work per pixel stays bounded.
pub const MAX_SAMPLES: f64 = 8192.0;
pub const AMBIENT: f64 = 0.35;
pub const DIFFUSE: f64 = 0.65;
pub const SPECULAR: f64 = 0.12;
pub const SHININESS: f64 = 40.0;
/// A gradient below this share of the transfer range per millimeter is flat. Without a floor the
/// rounding noise of a constant region would be normalised into a random surface.
pub const FLAT: f64 = 1e-3;

pub(crate) fn add(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x + b.x, a.y + b.y, a.z + b.z)
}
pub(crate) fn sub(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x - b.x, a.y - b.y, a.z - b.z)
}
pub(crate) fn mul(a: Vec3, s: f64) -> Vec3 {
    Vec3::new(a.x * s, a.y * s, a.z * s)
}
pub(crate) fn dot(a: Vec3, b: Vec3) -> f64 {
    a.x * b.x + a.y * b.y + a.z * b.z
}
pub(crate) fn cross(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(
        a.y * b.z - a.z * b.y,
        a.z * b.x - a.x * b.z,
        a.x * b.y - a.y * b.x,
    )
}
pub(crate) fn unit(a: Vec3) -> Vec3 {
    let n = dot(a, a).sqrt();
    if n > 0.0 { mul(a, 1.0 / n) } else { a }
}

/// Voxel index to patient position, and back. `size` counts the voxels that are addressed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub origin: Vec3,
    /// Patient displacement of one step along i, j and k.
    pub axis: [Vec3; 3],
    /// Rows of the inverse of `axis`.
    inverse: [Vec3; 3],
    pub size: [u32; 3],
}

impl Grid {
    pub fn new(origin: Vec3, axis: [Vec3; 3], size: [u32; 3]) -> Option<Self> {
        let [a, b, c] = axis;
        let det = dot(a, cross(b, c));
        if !det.is_finite() || det.abs() < 1e-12 || size.iter().any(|&n| n < 1) {
            return None;
        }
        Some(Self {
            origin,
            axis,
            inverse: [
                mul(cross(b, c), 1.0 / det),
                mul(cross(c, a), 1.0 / det),
                mul(cross(a, b), 1.0 / det),
            ],
            size,
        })
    }

    pub fn of(g: &VolumeGeometry) -> Option<Self> {
        let at = |i, j, k| {
            let p = g.voxel_to_patient(VoxelCoord { i, j, k });
            p.0
        };
        let origin = at(0.0, 0.0, 0.0);
        Self::new(
            origin,
            [
                sub(at(1.0, 0.0, 0.0), origin),
                sub(at(0.0, 1.0, 0.0), origin),
                sub(at(0.0, 0.0, 1.0), origin),
            ],
            [g.nx(), g.ny(), u32::try_from(g.nz()).ok()?],
        )
    }

    /// Every `stride`-th voxel, starting at the first: the reduced preview grid.
    pub fn strided(&self, stride: [u32; 3]) -> Option<Self> {
        let s = stride.map(|s| s.max(1));
        Self::new(
            self.origin,
            std::array::from_fn(|a| mul(self.axis[a], f64::from(s[a]))),
            std::array::from_fn(|a| self.size[a].div_ceil(s[a])),
        )
    }

    pub fn voxel_of_vector(&self, v: Vec3) -> [f64; 3] {
        self.inverse.map(|row| dot(row, v))
    }
    pub fn voxel_of(&self, p: Vec3) -> [f64; 3] {
        self.voxel_of_vector(sub(p, self.origin))
    }
    /// A gradient per voxel index, as a gradient per patient millimeter (inverse transpose).
    pub fn patient_gradient(&self, g: [f64; 3]) -> Vec3 {
        add(
            add(mul(self.inverse[0], g[0]), mul(self.inverse[1], g[1])),
            mul(self.inverse[2], g[2]),
        )
    }
    pub fn inverse_rows(&self) -> [Vec3; 3] {
        self.inverse
    }

    pub fn center(&self) -> Vec3 {
        (0..3).fold(self.origin, |p, a| {
            add(p, mul(self.axis[a], f64::from(self.size[a] - 1) / 2.0))
        })
    }
    /// Half of the longest diagonal of the sampled box: it stays in view under every rotation.
    pub fn radius(&self) -> f64 {
        let c = self.center();
        (0..8)
            .map(|corner| {
                let p = (0..3).fold(self.origin, |p, a| {
                    let n = if corner >> a & 1 == 1 {
                        self.size[a] - 1
                    } else {
                        0
                    };
                    add(p, mul(self.axis[a], f64::from(n)))
                });
                let d = sub(p, c);
                dot(d, d).sqrt()
            })
            .fold(0.0, f64::max)
    }
    /// Half the extent of the sampled box along a unit direction.
    pub fn half_depth(&self, n: Vec3) -> f64 {
        (0..3)
            .map(|a| (dot(self.axis[a], n) * f64::from(self.size[a] - 1) / 2.0).abs())
            .sum()
    }
    /// Millimeters that move one voxel along a direction, spacing and shear included.
    pub fn step_along(&self, n: Vec3) -> f64 {
        let v = self.voxel_of_vector(unit(n));
        1.0 / v.iter().fold(1e-9, |m: f64, c| m.max(c.abs()))
    }
    /// Smallest voxel pitch in millimeters.
    pub fn min_pitch(&self) -> f64 {
        self.axis
            .iter()
            .map(|a| dot(*a, *a).sqrt())
            .fold(f64::INFINITY, f64::min)
    }
}

/// Entry and exit of `origin + t·dir` through the box `lo..hi`; `None` when it misses or lies
/// behind. A ray parallel to a face pair is inside that pair or misses.
pub fn ray_box(origin: [f64; 3], dir: [f64; 3], lo: [f64; 3], hi: [f64; 3]) -> Option<(f64, f64)> {
    let (mut near, mut far) = (0.0f64, f64::INFINITY);
    for a in 0..3 {
        if dir[a].abs() < 1e-12 {
            if origin[a] < lo[a] || origin[a] > hi[a] {
                return None;
            }
            continue;
        }
        let t0 = (lo[a] - origin[a]) / dir[a];
        let t1 = (hi[a] - origin[a]) / dir[a];
        near = near.max(t0.min(t1));
        far = far.min(t0.max(t1));
    }
    (far > near && far.is_finite()).then_some((near, far))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Anterior,
    Posterior,
    Left,
    Right,
    Superior,
    Inferior,
}

impl View {
    /// Screen right and screen up in LPS.
    fn basis(self) -> (Vec3, Vec3) {
        let v = Vec3::new;
        match self {
            View::Anterior => (v(1.0, 0.0, 0.0), v(0.0, 0.0, 1.0)),
            View::Posterior => (v(-1.0, 0.0, 0.0), v(0.0, 0.0, 1.0)),
            View::Left => (v(0.0, 1.0, 0.0), v(0.0, 0.0, 1.0)),
            View::Right => (v(0.0, -1.0, 0.0), v(0.0, 0.0, 1.0)),
            // From the head end the front of the patient is at the bottom of the screen; from the
            // feet end, as on an axial slice, at the top. The patient's left is right in both.
            View::Superior => (v(1.0, 0.0, 0.0), v(0.0, 1.0, 0.0)),
            View::Inferior => (v(1.0, 0.0, 0.0), v(0.0, -1.0, 0.0)),
        }
    }
}

/// Radians per logical pixel of a rotating drag.
pub const DRAG_RADIANS: f64 = 0.008;
pub const ZOOM_RANGE: (f64, f64) = (0.2, 20.0);

/// Camera around the center of the volume: parallel rays, or perspective (see [`crate::orbit`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub right: Vec3,
    pub up: Vec3,
    pub zoom: f64,
    /// Image displacement in millimeters along screen right and screen up.
    pub pan: (f64, f64),
    /// 12F.1: opening angle in degrees that takes in the whole volume at zoom 1; 0: parallel rays.
    /// Only Cinematic Render draws a perspective.
    pub fov: f64,
}

impl Default for Camera {
    fn default() -> Self {
        Self::looking(View::Anterior)
    }
}

impl Camera {
    pub fn looking(view: View) -> Self {
        let (right, up) = view.basis();
        Self {
            right,
            up,
            zoom: 1.0,
            pan: (0.0, 0.0),
            fov: 0.0,
        }
    }

    /// Into the screen.
    pub fn forward(&self) -> Vec3 {
        cross(self.up, self.right)
    }

    /// Turns the object with the pointer: right drags its front to the right, down tips it down.
    pub fn rotate(&mut self, dx: f64, dy: f64) {
        let turn = |v: Vec3, axis: Vec3, angle: f64| {
            let (s, c) = angle.sin_cos();
            add(
                add(mul(v, c), mul(cross(axis, v), s)),
                mul(axis, dot(axis, v) * (1.0 - c)),
            )
        };
        let yaw = -dx * DRAG_RADIANS;
        self.right = turn(self.right, self.up, yaw);
        let pitch = -dy * DRAG_RADIANS;
        self.up = turn(self.up, self.right, pitch);
        // Rounding must never accumulate into shear.
        self.right = unit(self.right);
        self.up = unit(sub(self.up, mul(self.right, dot(self.up, self.right))));
    }

    pub fn zoom_by(&mut self, factor: f64) {
        if factor.is_finite() && factor > 0.0 {
            self.zoom = (self.zoom * factor).clamp(ZOOM_RANGE.0, ZOOM_RANGE.1);
        }
    }

    /// Millimeters per image pixel: at zoom 1 the whole box fits the shorter side.
    pub fn mm_per_pixel(&self, grid: &Grid, width: u32, height: u32) -> f64 {
        2.0 * grid.radius() / (f64::from(width.min(height).max(1)) * self.zoom)
    }

    /// The image follows a pointer that moved by this many image pixels.
    pub fn pan_by(&mut self, grid: &Grid, width: u32, height: u32, dx: f64, dy: f64) {
        let mm = self.mm_per_pixel(grid, width, height);
        self.pan.0 += dx * mm;
        self.pan.1 -= dy * mm;
    }

    /// Start of the ray of pixel center (x, y), well before the box, in patient millimeters.
    pub fn ray_origin(&self, grid: &Grid, width: u32, height: u32, x: f64, y: f64) -> Vec3 {
        let mm = self.mm_per_pixel(grid, width, height);
        let u = (x + 0.5 - f64::from(width) / 2.0) * mm - self.pan.0;
        let v = (f64::from(height) / 2.0 - y - 0.5) * mm - self.pan.1;
        let start = add(grid.center(), mul(self.forward(), -2.0 * grid.radius()));
        add(start, add(mul(self.right, u), mul(self.up, v)))
    }

    /// Patient direction letters at the right and top edge of the image.
    pub fn letters(&self) -> [String; 4] {
        let name = |v: Vec3| {
            let mut parts = [
                (v.x.abs(), if v.x > 0.0 { 'L' } else { 'R' }),
                (v.y.abs(), if v.y > 0.0 { 'P' } else { 'A' }),
                (v.z.abs(), if v.z > 0.0 { 'S' } else { 'I' }),
            ];
            parts.sort_by(|a, b| b.0.total_cmp(&a.0));
            parts
                .iter()
                .filter(|p| p.0 > 0.35)
                .map(|p| p.1)
                .collect::<String>()
        };
        // Left, right, top, bottom of the screen.
        [
            name(mul(self.right, -1.0)),
            name(self.right),
            name(self.up),
            name(mul(self.up, -1.0)),
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Preset {
    #[default]
    Bone,
    /// Intensity only: contrast filled vessels and bone, no anatomical segmentation.
    Vessel,
    SoftTissue,
    /// Relative to the data range: any modality.
    Generic,
    /// 12D: relative to the display window (C++ `MrBright`, `MrMiddle`), for series without
    /// verified HU. The C++ dark signal and body surface presets need a body mask and are not here.
    Bright,
    Middle,
}

impl Preset {
    /// The thresholds are shares of a range, not HU: usable without verified HU.
    pub fn relative(self) -> bool {
        matches!(self, Preset::Generic | Preset::Bright | Preset::Middle)
    }

    /// (value, red, green, blue, opacity per millimeter). CT presets are in HU; `Generic` in the
    /// share 0..1 of the data range.
    fn points(self) -> &'static [(f64, f64, f64, f64, f64)] {
        match self {
            Preset::Bone => &[
                (150.0, 0.55, 0.40, 0.28, 0.00),
                (300.0, 0.80, 0.66, 0.48, 0.12),
                (600.0, 0.90, 0.82, 0.66, 0.45),
                (1500.0, 0.94, 0.91, 0.82, 0.70),
            ],
            Preset::Vessel => &[
                (110.0, 0.45, 0.05, 0.03, 0.00),
                (200.0, 0.75, 0.14, 0.08, 0.14),
                (350.0, 0.90, 0.38, 0.18, 0.35),
                (700.0, 0.93, 0.86, 0.70, 0.55),
                (1500.0, 0.95, 0.93, 0.86, 0.60),
            ],
            Preset::SoftTissue => &[
                (-300.0, 0.45, 0.25, 0.18, 0.00),
                (-60.0, 0.80, 0.55, 0.40, 0.04),
                (60.0, 0.78, 0.38, 0.30, 0.14),
                (250.0, 0.88, 0.66, 0.52, 0.25),
                (1000.0, 0.93, 0.89, 0.80, 0.60),
            ],
            Preset::Generic => &[
                (0.12, 0.20, 0.20, 0.22, 0.00),
                (0.35, 0.55, 0.50, 0.46, 0.05),
                (0.65, 0.82, 0.76, 0.68, 0.25),
                (1.00, 0.95, 0.93, 0.88, 0.60),
            ],
            // `mip_vr_transfer.h:73-86`; attenuation s per mm becomes opacity 1 - exp(-s).
            Preset::Bright => &[
                (0.42, 0.62, 0.60, 0.58, 0.00),
                (0.58, 0.84, 0.82, 0.78, 0.63),
                (0.78, 0.94, 0.92, 0.88, 0.98),
                (1.00, 1.00, 0.98, 0.95, 0.995),
            ],
            Preset::Middle => &[
                (0.12, 0.72, 0.60, 0.52, 0.00),
                (0.28, 0.80, 0.66, 0.56, 0.39),
                (0.50, 0.88, 0.76, 0.64, 0.83),
                (0.72, 0.90, 0.80, 0.70, 0.39),
                (0.86, 0.90, 0.80, 0.70, 0.00),
            ],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transfer {
    pub preset: Preset,
    /// Added to every threshold, in the units of the preset's values.
    pub shift: f64,
    /// Scales every opacity.
    pub opacity: f64,
    /// Scales every color.
    pub brightness: f64,
    /// 11E: shaded surface (first hit) or volume (DVR). Both keep their own preset.
    pub method: Method,
    pub surface: Surface,
    /// 12D: display window (low, high) that `Bright` and `Middle` refer to, taken when the preset
    /// is chosen; `None`: the data range.
    pub window: Option<(f64, f64)>,
    /// 12E: how [`Surface::Soft`] is drawn; the other surfaces ignore it.
    pub tissue: Tissue,
}

/// 12E: the look of the soft tissue preset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tissue {
    /// Accumulated through the depth with matte shading at the borders ([`march`]); `false`: the
    /// opaque first hit of 11E..12D.
    pub layered: bool,
    /// Scales the opacity of the layered look.
    pub opacity: f64,
}

impl Tissue {
    pub const OPACITY: std::ops::RangeInclusive<f64> = 0.4..=2.5;
}

impl Default for Tissue {
    fn default() -> Self {
        Self {
            layered: true,
            opacity: 1.0,
        }
    }
}

/// 12E: the layered soft tissue look, (HU, red, green, blue, opacity per millimeter). The first
/// prototypes drew [`Preset::SoftTissue`]; there the fat layer was as visible as a veil and muscle
/// had one tone. Here fat is nearly clear, and muscle runs from light to deep over 5..90 HU.
const TISSUE: [(f64, f64, f64, f64, f64); 8] = [
    (-180.0, 0.90, 0.72, 0.50, 0.000),
    (-100.0, 0.92, 0.74, 0.52, 0.008),
    (-30.0, 0.90, 0.64, 0.48, 0.020),
    (10.0, 0.88, 0.54, 0.43, 0.110),
    (45.0, 0.82, 0.38, 0.30, 0.210),
    (80.0, 0.72, 0.25, 0.20, 0.280),
    (150.0, 0.86, 0.54, 0.42, 0.300),
    (400.0, 0.95, 0.90, 0.80, 0.700),
];
/// Opacity factor of a sample inside a uniform region and on a border between tissues.
pub const TISSUE_INNER: f64 = 0.45;
pub const TISSUE_BORDER: f64 = 1.70;
/// Gradient (HU per mm) at which a sample counts half as a border.
pub const TISSUE_EDGE: f64 = 25.0;
/// Between these gradients a soft tissue sample is taken for the thin skin against the air, which
/// would veil everything behind it; it keeps the last share of its opacity.
pub const TISSUE_AIR: (f64, f64) = (80.0, 220.0);
pub const TISSUE_SKIN: f64 = 0.04;
/// From fat to soft tissue (HU): the share of a border that is drawn.
pub const TISSUE_FAT: (f64, f64) = (-20.0, 10.0);
/// Coverage from which every second sample is enough.
pub const TISSUE_COARSE: f64 = 0.6;
/// Unshaded brightness of a uniform region.
pub const TISSUE_FLAT: f64 = 0.80;
/// The light of a border carries into the uniform region behind it and fades over this many mm:
/// a muscle keeps the form of its surface although its inside has no normal.
pub const TISSUE_CARRY: f64 = 12.0;
/// The lit factor of a border is raised by this much, for the light lost to the layers in front.
pub const TISSUE_LIGHT: f64 = 1.15;
/// A border counts fully for the light from this cosine to the view on.
pub const TISSUE_SIDE: f64 = 0.2;
/// Depth cue: color lost far behind the point where the ray has met [`TISSUE_FRONT`] of
/// coverage, and its length in mm.
pub const TISSUE_SHADE: f64 = 0.35;
pub const TISSUE_DEPTH: f64 = 60.0;
pub const TISSUE_FRONT: f64 = 0.12;

fn smoothstep(lo: f64, hi: f64, x: f64) -> f64 {
    let t = ((x - lo) / (hi - lo)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 12E: opacity factor of a layered soft tissue sample with value `v` (HU, threshold shift taken
/// out), gradient `slope` (HU per mm) and soft tissue share `solid`, and its share of border shading.
pub fn tissue_weight(v: f64, slope: f64, solid: f64) -> (f64, f64) {
    let edge = solid * slope * slope / (slope * slope + TISSUE_EDGE * TISSUE_EDGE);
    let soft = 1.0 - smoothstep(130.0, 220.0, v);
    let skin = 1.0 - (1.0 - TISSUE_SKIN) * soft * smoothstep(TISSUE_AIR.0, TISSUE_AIR.1, slope);
    let body = TISSUE_INNER + (TISSUE_BORDER - TISSUE_INNER) * edge;
    (body * skin, edge)
}

impl Default for Transfer {
    fn default() -> Self {
        Self {
            preset: Preset::Bone,
            shift: 0.0,
            opacity: 1.0,
            brightness: 1.0,
            method: Method::Surface,
            surface: Surface::Bone,
            window: None,
            tissue: Tissue::default(),
        }
    }
}

/// 11E: how the 3D page draws the volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Method {
    /// Shaded surface display: the first crossing of a threshold along each ray, lit by its
    /// gradient. Opaque, one hit per ray.
    #[default]
    Surface,
    /// Direct volume rendering with the transfer function of [`Preset`].
    Volume,
}

/// 11E: surface presets of the shaded surface method. Thresholds are HU (verified CT only).
///
/// Sources (read-only C++ archive): `Skin` and `Bone` are the classic surface thresholds of
/// `selectionField` (`mip_projection.cpp:181-182`: -380 HU and 220 HU at the default 50 %
/// selectivity); `Soft` is its soft-tissue band (`:186`, 5..115 HU). `Airway` is new and
/// experimental: the C++ classic lung surface is "below -790 HU inside the body mask" (`:183`,
/// `:416-420`); airways use the edge of the C++ DVR airway transfer (`mip_vr_transfer.h` Airway,
/// opacity falls from -975 to -942 HU), so the lung parenchyma is not drawn. Colors follow the
/// C++ DVR materials of the same tissue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Surface {
    Skin,
    #[default]
    Bone,
    Airway,
    Soft,
}

/// Body threshold of the interior extents (C++ classic skin surface, `mip_projection.cpp:181`).
pub const BODY_HU: f64 = -380.0;
/// Soft tissue surfaces thinner than this along the ray are skipped (skin over fat). New in 11E.
pub const SOFT_MIN_MM: f64 = 3.0;
/// Bisection steps that place a hit between two samples.
pub const REFINE: u32 = 8;

/// Which values are material.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Side {
    Above(f64),
    Below(f64),
    Band(f64, f64),
}

impl Side {
    /// Signed distance: material when `>= 0`.
    pub fn field(self, v: f64) -> f64 {
        match self {
            Side::Above(t) => v - t,
            Side::Below(t) => t - v,
            Side::Band(lo, hi) => (v - lo).min(hi - v),
        }
    }
}

/// One surface to find.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Iso {
    pub side: Side,
    /// Material only inside the body extents ([`Body`]): outside air and padding never count.
    pub interior: bool,
    /// A hit must stay material for this many millimeters along the ray; 0 = any.
    pub min_mm: f64,
    pub rgb: [f64; 3],
    /// 12E: no first hit; the layered soft tissue look of [`march`] with the transfer's table.
    /// The value is the threshold shift.
    pub layered: Option<f64>,
}

impl Surface {
    pub const ALL: [Surface; 4] = [Surface::Skin, Surface::Bone, Surface::Airway, Surface::Soft];

    /// `shift` moves every threshold (HU), `brightness` scales the color.
    pub fn iso(self, shift: f64, brightness: f64) -> Iso {
        let (side, interior, min_mm, rgb) = match self {
            // 12A.7 tones: skin natural warm, soft tissue slightly warm with modest saturation;
            // the airway keeps its own. 12A.8: bone is the C++ viewer's model tint (238, 226, 198;
            // `mip_display_math.h` `modelTint`).
            Surface::Skin => (Side::Above(-380.0), false, 0.0, [0.88, 0.70, 0.60]),
            Surface::Bone => (Side::Above(220.0), false, 0.0, [0.933, 0.886, 0.776]),
            Surface::Airway => (Side::Below(-950.0), true, 0.0, [0.72, 0.79, 0.88]),
            Surface::Soft => (
                Side::Band(5.0, 115.0),
                false,
                SOFT_MIN_MM,
                [0.80, 0.52, 0.45],
            ),
        };
        let side = match side {
            Side::Above(t) => Side::Above(t + shift),
            Side::Below(t) => Side::Below(t + shift),
            Side::Band(a, b) => Side::Band(a + shift, b + shift),
        };
        Iso {
            side,
            interior,
            min_mm,
            rgb: rgb.map(|c| (c * brightness).clamp(0.0, 1.0)),
            layered: None,
        }
    }
}

impl Transfer {
    /// The surface to draw, or `None` for the volume method.
    pub fn iso(&self) -> Option<Iso> {
        (self.method == Method::Surface).then(|| Iso {
            layered: self.layered().then_some(self.shift),
            ..self.surface.iso(self.shift, self.brightness)
        })
    }

    /// 12E: the soft tissue preset in its layered look.
    pub fn layered(&self) -> bool {
        self.method == Method::Surface && self.surface == Surface::Soft && self.tissue.layered
    }
}

/// 11E: body extents per slice of a (strided) texel grid: for every row the first and last column
/// at or above [`BODY_HU`], and for every column the first and last row. A point is inside the
/// body when it lies within both. Padding is never body. Approximate like the C++ per-slice
/// fallback (`mip_projection.cpp:420`), but per row and column, so air around the body, between
/// the arms and outside the field of view stays outside.
#[derive(Clone, Debug, PartialEq)]
pub struct Body {
    pub size: [u32; 3],
    /// `k * height + j`, then `k * width + i`: (first, last); empty is (+inf, -inf).
    pub rows: Vec<[f32; 2]>,
    pub cols: Vec<[f32; 2]>,
}

/// 12F.1: threads for preparing a volume for the device; the others stay free for the windows.
pub fn workers() -> usize {
    std::thread::available_parallelism().map_or(1, |n| (n.get() / 2).clamp(1, 8))
}

impl Body {
    pub fn of(volume: &Volume, stride: [u32; 3]) -> Option<Self> {
        let g = volume.geometry();
        let [sw, sh, sd] = [g.nx() as usize, g.ny() as usize, g.nz()];
        let size: [u32; 3] = std::array::from_fn(|a| {
            let n = [sw, sh, sd][a] as u32;
            (n - 1) / stride[a].max(1) + 1
        });
        let [w, h, d] = size.map(|n| n as usize);
        let codes = volume.biased_codes();
        let maps = volume.slice_mappings();
        let empty = [f32::INFINITY, f32::NEG_INFINITY];
        let mut rows = vec![empty; d * h];
        let mut cols = vec![empty; d * w];
        let one = |k: usize, rows: &mut [[f32; 2]], cols: &mut [[f32; 2]]| -> Option<()> {
            let z = k * stride[2] as usize;
            let m = maps.get(z)?;
            let offset = if m.signed { 32768 } else { 0 };
            let pad = m.padding.map_or((1, 0), |(a, b)| (a + offset, b + offset));
            let slice = codes.get(z * sw * sh..(z + 1) * sw * sh)?;
            for (j, r) in rows.iter_mut().enumerate() {
                let line = &slice[j * stride[1] as usize * sw..][..sw];
                for (i, c) in cols.iter_mut().enumerate() {
                    let code = i32::from(line[i * stride[0] as usize]);
                    if code >= pad.0 && code <= pad.1 {
                        continue;
                    }
                    let v = f64::from(code - offset) * m.slope + m.intercept;
                    if v >= BODY_HU {
                        r[0] = r[0].min(i as f32);
                        r[1] = r[1].max(i as f32);
                        c[0] = c[0].min(j as f32);
                        c[1] = c[1].max(j as f32);
                    }
                }
            }
            Some(())
        };
        // 12F.1: slices do not depend on each other; every worker owns the rows and columns of its
        // own run of them.
        let per = d.div_ceil(workers()).max(1);
        let whole = std::thread::scope(|scope| {
            let jobs: Vec<_> = rows
                .chunks_mut(h * per)
                .zip(cols.chunks_mut(w * per))
                .enumerate()
                .map(|(n, (rows, cols))| {
                    let one = &one;
                    scope.spawn(move || {
                        rows.chunks_mut(h)
                            .zip(cols.chunks_mut(w))
                            .enumerate()
                            .try_for_each(|(i, (r, c))| one(n * per + i, r, c))
                    })
                })
                .collect();
            // Every worker is waited for, also after one that found nothing to read.
            jobs.into_iter()
                .map(|j| j.join().ok().flatten())
                .fold(Some(()), Option::and)
        });
        whole?;
        Some(Self { size, rows, cols })
    }

    /// `q` in texel coordinates of the grid this was built on.
    pub fn contains(&self, q: [f64; 3]) -> bool {
        let [w, h, d] = self.size.map(|n| n as usize);
        let at = |a: usize, n: usize| (q[a].round().max(0.0) as usize).min(n - 1);
        let (i, j, k) = (at(0, w), at(1, h), at(2, d));
        let r = self.rows[k * h + j];
        let c = self.cols[k * w + i];
        f64::from(r[0]) < q[0]
            && q[0] < f64::from(r[1])
            && f64::from(c[0]) < q[1]
            && q[1] < f64::from(c[1])
    }
}

/// The transfer function as a table over `lo..=hi` calibrated values; ends are held.
#[derive(Clone, Debug, PartialEq)]
pub struct Lut {
    pub lo: f64,
    pub hi: f64,
    pub rgba: Vec<[f32; 4]>,
}

impl Lut {
    pub fn at(&self, value: f64) -> [f32; 4] {
        let t = (value - self.lo) / (self.hi - self.lo);
        let i = (t * (LUT_SIZE - 1) as f64)
            .round()
            .clamp(0.0, (LUT_SIZE - 1) as f64);
        self.rgba[i as usize]
    }
}

impl Transfer {
    /// `range`: smallest and largest calibrated value of the data (used by `Generic`).
    pub fn lut(&self, range: (f64, f64)) -> Lut {
        let range = match (self.preset, self.window) {
            (Preset::Bright | Preset::Middle, Some(w)) => w,
            _ => range,
        };
        let span = (range.1 - range.0).max(1e-9);
        let layered = self.layered();
        let (curve, opacity) = if layered {
            (&TISSUE[..], self.tissue.opacity)
        } else {
            (self.preset.points(), self.opacity)
        };
        let points: Vec<(f64, [f64; 4])> = curve
            .iter()
            .map(|&(v, r, g, b, a)| {
                let value = if !layered && self.preset.relative() {
                    range.0 + v * span
                } else {
                    v
                };
                (value + self.shift, [r, g, b, a])
            })
            .collect();
        let first = points[0].0;
        let last = points[points.len() - 1].0.max(first + 1e-9);
        let rgba = (0..LUT_SIZE)
            .map(|i| {
                let v = first + (last - first) * i as f64 / (LUT_SIZE - 1) as f64;
                let k = points
                    .iter()
                    .position(|p| p.0 >= v)
                    .unwrap_or(points.len() - 1)
                    .max(1);
                let (a, b) = (points[k - 1], points[k]);
                let t = ((v - a.0) / (b.0 - a.0).max(1e-12)).clamp(0.0, 1.0);
                let mix = |c: usize| a.1[c] + (b.1[c] - a.1[c]) * t;
                let colour = |c: usize| (mix(c) * self.brightness).clamp(0.0, 1.0) as f32;
                [
                    colour(0),
                    colour(1),
                    colour(2),
                    (mix(3) * opacity).clamp(0.0, 0.995) as f32,
                ]
            })
            .collect();
        Lut {
            lo: first,
            hi: last,
            rgba,
        }
    }
}

/// Opacity of a sample that stands for `step_mm` of material.
pub fn corrected(alpha: f64, step_mm: f64) -> f64 {
    1.0 - (1.0 - alpha.clamp(0.0, 1.0)).powf(step_mm / REFERENCE_MM)
}

/// Trilinear value at a voxel position. Padding corners are left out and the rest renormalised;
/// `None` when less than [`MIN_VALID`] of the weight is data, or outside the box.
pub fn sample(volume: &Volume, p: [f64; 3], stride: [u32; 3], size: [u32; 3]) -> Option<f64> {
    if (0..3).any(|a| p[a] < -1e-6 || p[a] > f64::from(size[a] - 1) + 1e-6) {
        return None;
    }
    let base: [f64; 3] = std::array::from_fn(|a| p[a].clamp(0.0, f64::from(size[a] - 1)).floor());
    let f: [f64; 3] = std::array::from_fn(|a| (p[a] - base[a]).clamp(0.0, 1.0));
    let (mut sum, mut weight) = (0.0, 0.0);
    for corner in 0..8 {
        let at: [f64; 3] = std::array::from_fn(|a| {
            let n = base[a] + f64::from(corner >> a & 1);
            n.min(f64::from(size[a] - 1)) * f64::from(stride[a])
        });
        let w: f64 = (0..3)
            .map(|a| {
                if corner >> a & 1 == 1 {
                    f[a]
                } else {
                    1.0 - f[a]
                }
            })
            .product();
        let voxel = VoxelCoord {
            i: at[0],
            j: at[1],
            k: at[2],
        };
        if w > 0.0
            && let Some(v) = volume.sample_voxel(voxel, Filter::Nearest)
        {
            sum += v * w;
            weight += w;
        }
    }
    (weight >= MIN_VALID).then(|| sum / weight)
}

pub const SLAB_DEFAULT_MM: f64 = 20.0;

/// The 3D slab: perpendicular to the view, around a focus fixed in the patient.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slab {
    /// The whole model; the thickness is remembered but not applied.
    pub full: bool,
    pub thickness: f64,
    /// The chosen point, from the volume center, patient millimeters. Turning keeps it.
    pub focus: Vec3,
}

impl Default for Slab {
    fn default() -> Self {
        Self {
            full: true,
            thickness: SLAB_DEFAULT_MM,
            focus: Vec3::new(0.0, 0.0, 0.0),
        }
    }
}

impl Slab {
    /// Signed distance of the slab's middle from the volume center, kept inside the box.
    pub fn offset(&self, grid: &Grid, forward: Vec3) -> f64 {
        let half = grid.half_depth(forward);
        dot(self.focus, forward).clamp(-half, half)
    }
    pub fn move_to(&mut self, grid: &Grid, forward: Vec3, offset: f64) {
        if !offset.is_finite() {
            return;
        }
        let half = grid.half_depth(forward);
        let change = offset.clamp(-half, half) - self.offset(grid, forward);
        self.focus = add(self.focus, mul(forward, change));
    }
    pub fn set_thickness(&mut self, grid: &Grid, forward: Vec3, mm: f64) {
        if mm.is_finite() {
            let least = grid.step_along(forward);
            let most = 2.0 * grid.half_depth(forward) + least;
            self.thickness = mm.clamp(least, most.max(least));
        }
    }
    /// Kept depths along `forward` from the volume center; `None` for the whole model.
    pub fn range(&self, grid: &Grid, forward: Vec3) -> Option<(f64, f64)> {
        (!self.full).then(|| {
            let o = self.offset(grid, forward);
            (o - self.thickness / 2.0, o + self.thickness / 2.0)
        })
    }
}

/// What of the volume a frame may show.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Clip {
    /// Depths along the view direction from the volume center.
    pub slab: Option<(f64, f64)>,
    /// Calibrated values kept; samples outside are not drawn.
    pub values: Option<(f64, f64)>,
}

pub const MAX_CUTS: usize = 16;
pub const CUT_SIDE: u32 = 1024;
/// A smaller outline is a click or a slip, not a selection.
const CUT_MIN_EXTENT: f64 = 8.0;
const CUT_MIN_CELLS: u32 = 32;
/// Mean width in pixels below which an outline is a line, not an area.
const CUT_MIN_WIDTH: f64 = 1.5;

/// The screen of a presented frame, in patient millimeters.
#[derive(Clone, Copy, Debug)]
pub struct Screen {
    /// Patient position of the top left corner of pixel (0, 0).
    pub corner: Vec3,
    pub right: Vec3,
    pub down: Vec3,
    pub mm_per_pixel: f64,
    /// Perspective: the eye, the unit view direction and the distance of the screen plane.
    pub eye: Option<(Vec3, Vec3, f64)>,
}

impl Screen {
    pub fn of(camera: &Camera, grid: &Grid, width: u32, height: u32) -> Self {
        let mut corner = camera.ray_origin(grid, width, height, -0.5, -0.5);
        let ahead = camera.forward();
        let eye = camera.eye_distance(grid).map(|far| {
            // The screen lies in the plane of the center.
            corner = add(corner, mul(ahead, 2.0 * grid.radius()));
            (add(grid.center(), mul(ahead, -far)), ahead, far)
        });
        Self {
            corner,
            eye,
            right: camera.right,
            down: mul(camera.up, -1.0),
            mm_per_pixel: camera.mm_per_pixel(grid, width, height),
        }
    }
}

/// One freehand selection: a bitmap on the plane it was drawn on, applied through every depth of
/// that view. It is fixed in the patient, so it turns with the model; no voxel is changed.
#[derive(Debug, PartialEq)]
pub struct Cut {
    /// Distinct for every cut ever made.
    pub id: u64,
    /// Mask coordinate in 0..1 is `dot(axis.0, p) + axis.1`, divided by the same of `w`.
    pub u: (Vec3, f64),
    pub v: (Vec3, f64),
    /// Distance from the eye in a perspective view, else constant 1. Behind the eye nothing is
    /// selected.
    pub w: (Vec3, f64),
    pub width: u32,
    pub height: u32,
    /// Keep the inside; otherwise remove it.
    pub keep: bool,
    pub bits: Vec<u32>,
}

impl Cut {
    pub fn selects(&self, p: Vec3) -> bool {
        let w = dot(self.w.0, p) + self.w.1;
        if w <= 0.0 {
            return false;
        }
        let x = (dot(self.u.0, p) + self.u.1) / w;
        let y = (dot(self.v.0, p) + self.v.1) / w;
        if !(0.0..1.0).contains(&x) || !(0.0..1.0).contains(&y) {
            return false;
        }
        let col = ((x * f64::from(self.width)) as u32).min(self.width - 1);
        let row = ((y * f64::from(self.height)) as u32).min(self.height - 1);
        let at = (row * self.width + col) as usize;
        self.bits[at / 32] >> (at % 32) & 1 == 1
    }
    pub fn shows(&self, p: Vec3) -> bool {
        self.selects(p) == self.keep
    }

    /// `u` and `v` as affine functions of a voxel position of `grid`: weights, then bias. Whole
    /// only for a cut of a parallel view; see [`Self::eye_in_grid`].
    pub fn in_grid(&self, grid: &Grid) -> [[f64; 4]; 2] {
        Self::carried([self.u, self.v], grid)
    }
    /// The same for the divisor `w`.
    pub fn eye_in_grid(&self, grid: &Grid) -> [f64; 4] {
        Self::carried([self.w], grid)[0]
    }
    fn carried<const N: usize>(axes: [(Vec3, f64); N], grid: &Grid) -> [[f64; 4]; N] {
        axes.map(|(w, bias)| {
            [
                dot(w, grid.axis[0]),
                dot(w, grid.axis[1]),
                dot(w, grid.axis[2]),
                dot(w, grid.origin) + bias,
            ]
        })
    }

    /// From an outline in the pixels of `screen`: even-odd fill, closed by itself, concave and
    /// self-crossing outlines included, clipped by nothing. `None` when it encloses too little.
    pub fn new(polygon: &[(f64, f64)], screen: &Screen, keep: bool) -> Option<Self> {
        static IDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        if polygon.len() < 3
            || polygon.iter().any(|p| !p.0.is_finite() || !p.1.is_finite())
            || !screen.mm_per_pixel.is_finite()
            || screen.mm_per_pixel <= 0.0
        {
            return None;
        }
        let (mut lo, mut hi) = (polygon[0], polygon[0]);
        for p in polygon {
            lo = (lo.0.min(p.0), lo.1.min(p.1));
            hi = (hi.0.max(p.0), hi.1.max(p.1));
        }
        let (w, h) = (hi.0 - lo.0, hi.1 - lo.1);
        if !(w >= CUT_MIN_EXTENT && h >= CUT_MIN_EXTENT) {
            return None;
        }
        let width = w.min(f64::from(CUT_SIDE)).ceil() as u32;
        let height = h.min(f64::from(CUT_SIDE)).ceil() as u32;
        let mut bits = vec![0u32; (width * height).div_ceil(32) as usize];
        let mut cells = 0;
        let mut hits = Vec::with_capacity(polygon.len());
        for row in 0..height {
            let y = lo.1 + (f64::from(row) + 0.5) * h / f64::from(height);
            hits.clear();
            let mut a = polygon[polygon.len() - 1];
            for &b in polygon {
                if (a.1 > y) != (b.1 > y) {
                    hits.push(a.0 + (b.0 - a.0) * ((y - a.1) / (b.1 - a.1)));
                }
                a = b;
            }
            hits.sort_by(f64::total_cmp);
            let column =
                |x: f64| (((x - lo.0) / w).clamp(0.0, 1.0) * f64::from(width) - 0.5).ceil() as u32;
            for pair in hits.as_chunks::<2>().0 {
                for col in column(pair[0])..column(pair[1]).min(width) {
                    let at = (row * width + col) as usize;
                    bits[at / 32] |= 1 << (at % 32);
                    cells += 1;
                }
            }
        }
        // A stroke and its way back enclose slivers only: "keep" would hide the whole volume.
        let around: f64 = polygon
            .iter()
            .zip(polygon.iter().cycle().skip(1))
            .map(|(a, b)| (a.0 - b.0).hypot(a.1 - b.1))
            .sum();
        let area = f64::from(cells) * w * h / (f64::from(width) * f64::from(height));
        if cells < CUT_MIN_CELLS || area < around * CUT_MIN_WIDTH / 2.0 {
            return None;
        }
        let axis = |dir: Vec3, start: f64, size: f64| {
            let scale = 1.0 / (screen.mm_per_pixel * size);
            let Some((eye, ahead, far)) = screen.eye else {
                return (
                    mul(dir, scale),
                    -dot(dir, screen.corner) * scale - start / size,
                );
            };
            // Coordinate times depth: what the eye sees `far` away in the screen plane, plus the
            // part of the depth itself.
            let own = dot(dir, sub(eye, screen.corner)) * scale - start / size;
            let weights = add(mul(dir, scale * far), mul(ahead, own));
            (weights, -dot(weights, eye))
        };
        let w_axis = screen
            .eye
            .map_or((Vec3::new(0.0, 0.0, 0.0), 1.0), |(eye, ahead, _)| {
                (ahead, -dot(ahead, eye))
            });
        Some(Self {
            id: IDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            u: axis(screen.right, lo.0, w),
            v: axis(screen.down, lo.1, h),
            w: w_axis,
            width,
            height,
            keep,
            bits,
        })
    }
}

/// One image to render.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    pub camera: Camera,
    pub width: u32,
    pub height: u32,
    /// Distance between samples along a ray.
    pub step_mm: f64,
    pub shading: bool,
    /// Shading normal averaged over its neighbourhood; values and opacity are untouched.
    pub smooth: bool,
    pub clip: Clip,
    /// 11E: draw this surface (first hit) instead of the transfer function; 12E: or, with
    /// `layered`, the soft tissue look of [`march`].
    pub surface: Option<Iso>,
}

/// The reference for pixel (x, y): color accumulated front to back over black, plus coverage.
///
/// 12E: with a `layered` surface the same accumulation weighs every sample by its gradient
/// ([`tissue_weight`]): borders between tissues are denser and lit like a matte surface, uniform
/// regions let the light through, and color fades a little with depth. Opacity stays per
/// millimeter, so the step does not change the picture's density.
pub fn march(
    volume: &Volume,
    grid: &Grid,
    lut: &Lut,
    shot: &Shot,
    cuts: &[std::sync::Arc<Cut>],
    x: u32,
    y: u32,
) -> [f64; 4] {
    let mut out = [0.0; 4];
    let camera = &shot.camera;
    let forward = camera.forward();
    let start = camera.ray_origin(grid, shot.width, shot.height, f64::from(x), f64::from(y));
    let o = grid.voxel_of(start);
    let d = grid.voxel_of_vector(forward);
    let hi = grid.size.map(|n| f64::from(n - 1));
    let Some((mut near, mut far)) = ray_box(o, d, [0.0; 3], hi) else {
        return out;
    };
    let mut nominal = shot.step_mm;
    if let Some((lo, high)) = shot.clip.slab {
        let depth = dot(sub(start, grid.center()), forward);
        near = near.max(lo - depth);
        far = far.min(high - depth);
        if far <= near {
            return out;
        }
        // A slab thinner than the step still gets its sample.
        nominal = nominal.min(far - near);
    }
    let stride = [1; 3];
    let value = |p: [f64; 3]| sample(volume, p, stride, grid.size);
    let step = nominal.max((far - near) / MAX_SAMPLES);
    let layered = shot.surface.and_then(|s| s.layered);
    let light = surface_light(camera);
    let mut front = None;
    let mut tone = TISSUE_FLAT;
    let mut t = near + step / 2.0;
    let mut n = 0u32;
    while t < far && out[3] < OPAQUE {
        // Behind much coverage the layered look takes every second sample, for twice the length.
        let coarse = layered.is_some() && out[3] >= TISSUE_COARSE;
        if coarse && n % 2 == 1 {
            n += 1;
            t += step;
            continue;
        }
        n += 1;
        let length = if coarse { 2.0 * step } else { step };
        let p: [f64; 3] = std::array::from_fn(|a| o[a] + d[a] * t);
        let at = add(start, mul(forward, t));
        t += step;
        let Some(v) = value(p) else { continue };
        if shot
            .clip
            .values
            .is_some_and(|(lo, high)| v < lo || v > high)
        {
            continue;
        }
        let c = lut.at(v);
        if c[3] <= 0.0 || !cuts.iter().all(|cut| cut.shows(at)) {
            continue;
        }
        let mut rgb = [f64::from(c[0]), f64::from(c[1]), f64::from(c[2])];
        let mut alpha = f64::from(c[3]);
        if let Some(shift) = layered {
            // Fat is nearly clear: a border counts from the soft tissue side only, and no
            // gradient is needed inside the fat.
            let solid = smoothstep(TISSUE_FAT.0, TISSUE_FAT.1, v - shift);
            let mut g = Vec3::new(0.0, 0.0, 0.0);
            if solid > 0.0 {
                let wide = if shot.smooth { 1.5 } else { 1.0 };
                g = grid.patient_gradient(std::array::from_fn(|a| {
                    let side = |s: f64| {
                        let mut q = p;
                        q[a] = (q[a] + s).clamp(0.0, hi[a]);
                        value(q).unwrap_or(v)
                    };
                    (side(wide) - side(-wide)) / (2.0 * wide)
                }));
            }
            let slope = dot(g, g).sqrt();
            let (weight, edge) = tissue_weight(v - shift, slope, solid);
            alpha = (alpha * weight).min(0.995);
            tone = TISSUE_FLAT + (tone - TISSUE_FLAT) * (-length / TISSUE_CARRY).exp();
            if shot.shading && slope > 1e-6 {
                let normal = mul(g, 1.0 / slope);
                let shaded = lit([1.0; 3], Some(normal), forward, light);
                // Side on, the lit side of a two-sided normal is undefined: no light from there.
                let sure = smoothstep(0.0, TISSUE_SIDE, dot(normal, forward).abs());
                tone += (shaded[0] * TISSUE_LIGHT - tone) * edge * sure;
            }
            if front.is_none() && out[3] >= TISSUE_FRONT {
                front = Some(t - step);
            }
            let deep = front.map_or(0.0, |f| t - step - f);
            let fade = 1.0 - TISSUE_SHADE * (1.0 - (-deep / TISSUE_DEPTH).exp());
            rgb = rgb.map(|c| (c * tone * fade).min(1.0));
        } else if shot.shading {
            let central = |p: [f64; 3]| -> [f64; 3] {
                std::array::from_fn(|a| {
                    let side = |s: f64| {
                        let mut q = p;
                        q[a] += s;
                        let q = std::array::from_fn(|i| q[i].clamp(0.0, hi[i]));
                        value(q).unwrap_or(v)
                    };
                    (side(1.0) - side(-1.0)) / 2.0
                })
            };
            let g = if shot.smooth {
                let mut sum = [0.0; 3];
                for k in SMOOTH {
                    let g = central(std::array::from_fn(|a| p[a] + k[a]));
                    sum = std::array::from_fn(|a| sum[a] + g[a] / 4.0);
                }
                sum
            } else {
                central(p)
            };
            let gradient = grid.patient_gradient(g);
            rgb = shade(rgb, gradient, forward, FLAT * (lut.hi - lut.lo));
        }
        let a = corrected(alpha, length);
        let left = 1.0 - out[3];
        for k in 0..3 {
            out[k] += left * a * rgb[k];
        }
        out[3] += left * a;
    }
    out
}

/// 11E: one shaded surface hit: depth along the ray from its origin (mm), color, and whether it
/// is a cap (the ray started inside material at the box, slab or cut boundary).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub t: f64,
    pub rgb: [f64; 3],
    pub cap: bool,
}

/// 12A.7 matte surface lighting, two-sided: a low ambient, the head light as a low fill, a soft
/// key light from the upper left of the view and a broad, weak highlight (11E had a head light
/// only and a narrow 0.25 highlight that read as plastic). Caps and unshaded surfaces are flat at
/// [`SURFACE_CAP`]. The WGSL ray search and the persistent geometry use the same numbers.
pub const SURFACE_AMBIENT: f64 = 0.18;
pub const SURFACE_FILL: f64 = 0.28;
pub const SURFACE_KEY: f64 = 0.50;
pub const SURFACE_SPECULAR: f64 = 0.05;
pub const SURFACE_SHININESS: f64 = 12.0;
pub const SURFACE_CAP: f64 = 0.80;
/// The key light in view terms: right, up, toward the viewer (normalised in [`surface_light`]).
pub const SURFACE_LIGHT: [f64; 3] = [-0.28, 0.40, 0.87];

/// 12A.7: the patient direction toward the key light of `camera`.
pub fn surface_light(camera: &Camera) -> Vec3 {
    let [r, u, v] = SURFACE_LIGHT;
    let l = add(
        add(mul(camera.right, r), mul(camera.up, u)),
        mul(camera.forward(), -v),
    );
    let n = dot(l, l).sqrt();
    mul(l, 1.0 / n)
}

/// 12A.7: the color of a surface point with unit normal `normal` (either sign) seen along
/// `forward`, lit from `light`; `None` is flat (a cap, or shading off).
pub fn lit(rgb: [f64; 3], normal: Option<Vec3>, forward: Vec3, light: Vec3) -> [f64; 3] {
    let Some(n) = normal else {
        return rgb.map(|c| (c * SURFACE_CAP).min(1.0));
    };
    let facing = dot(n, forward).abs().min(1.0);
    // The normal on the viewer's side.
    let n = if dot(n, forward) > 0.0 {
        mul(n, -1.0)
    } else {
        n
    };
    let key = dot(n, light).max(0.0);
    let half = add(light, mul(forward, -1.0));
    let half = mul(half, 1.0 / dot(half, half).sqrt().max(1e-12));
    let shine = SURFACE_SPECULAR * dot(n, half).max(0.0).powf(SURFACE_SHININESS);
    let k = SURFACE_AMBIENT + SURFACE_FILL * facing + SURFACE_KEY * key;
    rgb.map(|c| (c * k + shine).min(1.0))
}

/// 11E: the reference for pixel (x, y) of the shaded surface method; the WGSL `surface` path
/// follows it step by step. `body` is built on `grid` (stride 1) and used only by interior
/// surfaces.
#[allow(clippy::too_many_arguments)]
pub fn first_hit(
    volume: &Volume,
    grid: &Grid,
    iso: &Iso,
    body: Option<&Body>,
    shot: &Shot,
    cuts: &[std::sync::Arc<Cut>],
    x: u32,
    y: u32,
) -> Option<Hit> {
    let camera = &shot.camera;
    let forward = camera.forward();
    let start = camera.ray_origin(grid, shot.width, shot.height, f64::from(x), f64::from(y));
    let o = grid.voxel_of(start);
    let d = grid.voxel_of_vector(forward);
    let hi = grid.size.map(|n| f64::from(n - 1));
    let (mut near, mut far) = ray_box(o, d, [0.0; 3], hi)?;
    let mut nominal = shot.step_mm;
    if let Some((lo, high)) = shot.clip.slab {
        let depth = dot(sub(start, grid.center()), forward);
        near = near.max(lo - depth);
        far = far.min(high - depth);
        if far <= near {
            return None;
        }
        nominal = nominal.min(far - near);
    }
    let stride = [1; 3];
    let value = |p: [f64; 3]| sample(volume, p, stride, grid.size);
    let at = |t: f64| -> [f64; 3] { std::array::from_fn(|a| o[a] + d[a] * t) };
    // Material: data, kept by the clip and the cuts, on the material side, inside if required.
    let material = |t: f64| -> bool {
        let p = at(t);
        let Some(v) = value(p) else { return false };
        if shot
            .clip
            .values
            .is_some_and(|(lo, high)| v < lo || v > high)
        {
            return false;
        }
        if !cuts.iter().all(|c| c.shows(add(start, mul(forward, t)))) {
            return false;
        }
        if iso.interior && !body.is_some_and(|b| b.contains(p)) {
            return false;
        }
        iso.side.field(v) >= 0.0
    };
    let step = nominal.max((far - near) / MAX_SAMPLES);
    let mut t = near + step / 2.0;
    let mut before = false;
    let mut first = true;
    while t < far {
        let now = material(t);
        if now && !before {
            let (hit, cap) = if first {
                (t, true)
            } else {
                let (mut a, mut b) = (t - step, t);
                for _ in 0..REFINE {
                    let m = (a + b) / 2.0;
                    if material(m) {
                        b = m;
                    } else {
                        a = m;
                    }
                }
                (b, false)
            };
            // A whole number of samples, so single and double precision take the same ones.
            let thick = iso.min_mm <= 0.0 || {
                let pace = step.min(iso.min_mm / 4.0);
                let count = (iso.min_mm / pace).round() as u32;
                (0..count)
                    .map(|i| hit + pace * f64::from(i))
                    .take_while(|&s| s < far)
                    .all(&material)
            };
            if thick {
                let light = surface_light(&shot.camera);
                let rgb = if cap || !shot.shading {
                    lit(iso.rgb, None, forward, light)
                } else {
                    let p = at(hit);
                    let v = value(p).unwrap_or(0.0);
                    let g: [f64; 3] = std::array::from_fn(|a| {
                        let side = |s: f64| {
                            let mut q = p;
                            q[a] = (q[a] + s).clamp(0.0, hi[a]);
                            value(q).unwrap_or(v)
                        };
                        (side(1.0) - side(-1.0)) / 2.0
                    });
                    let g = grid.patient_gradient(g);
                    let n = dot(g, g).sqrt();
                    // A flat neighbourhood faces the viewer.
                    let normal = if n > 1e-6 {
                        mul(g, 1.0 / n)
                    } else {
                        mul(forward, -1.0)
                    };
                    lit(iso.rgb, Some(normal), forward, light)
                };
                return Some(Hit { t: hit, rgb, cap });
            }
        }
        before = now;
        first = false;
        t += step;
    }
    None
}

/// Where the smoothed normal takes its four central differences, in voxels.
const SMOOTH: [[f64; 3]; 4] = [
    [0.5, 0.5, 0.5],
    [0.5, -0.5, -0.5],
    [-0.5, 0.5, -0.5],
    [-0.5, -0.5, 0.5],
];

/// Blinn-Phong with a light at the eye, two-sided. A flat region has no normal and stays unlit.
fn shade(rgb: [f64; 3], gradient: Vec3, forward: Vec3, flat: f64) -> [f64; 3] {
    let n = dot(gradient, gradient).sqrt();
    if n <= flat {
        return rgb;
    }
    let facing = (dot(gradient, forward) / n).abs().min(1.0);
    let k = AMBIENT + DIFFUSE * facing;
    let shine = SPECULAR * facing.powf(SHININESS);
    rgb.map(|c| (c * k + shine).min(1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid() -> Grid {
        Grid::new(
            Vec3::new(-10.0, -20.0, 5.0),
            [
                Vec3::new(0.7, 0.0, 0.0),
                Vec3::new(0.0, 0.7, 0.0),
                Vec3::new(0.0, 1.0, 5.0),
            ],
            [40, 30, 10],
        )
        .unwrap()
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn the_grid_keeps_spacing_and_shear() {
        let g = grid();
        let p = g.voxel_of(add(g.origin, add(mul(g.axis[2], 3.0), mul(g.axis[0], 2.0))));
        assert!(close(p[0], 2.0) && close(p[1], 0.0) && close(p[2], 3.0));
        // A gradient of one per slice is one per 5 mm along z, not per millimeter.
        let n = g.patient_gradient([0.0, 0.0, 1.0]);
        assert!(close(n.z, 0.2) && close(n.x, 0.0));
        let s = g.strided([2, 2, 1]).unwrap();
        assert_eq!(s.size, [20, 15, 10]);
        assert!(close(s.axis[0].x, 1.4));
    }

    #[test]
    fn rays_enter_and_leave_the_box() {
        let (lo, hi) = ([0.0; 3], [2.0; 3]);
        assert_eq!(
            ray_box([1.0, 1.0, -4.0], [0.0, 0.0, 1.0], lo, hi),
            Some((4.0, 6.0))
        );
        assert_eq!(ray_box([3.0, 1.0, -4.0], [0.0, 0.0, 1.0], lo, hi), None);
        // Behind the start, and starting inside.
        assert_eq!(ray_box([1.0, 1.0, 9.0], [0.0, 0.0, 1.0], lo, hi), None);
        assert_eq!(
            ray_box([1.0, 1.0, 1.0], [0.0, 0.0, -1.0], lo, hi),
            Some((0.0, 1.0))
        );
    }

    #[test]
    fn standard_views_name_the_patient_sides() {
        assert_eq!(
            Camera::looking(View::Anterior).letters(),
            ["R", "L", "S", "I"]
        );
        assert_eq!(
            Camera::looking(View::Posterior).letters(),
            ["L", "R", "S", "I"]
        );
        assert_eq!(Camera::looking(View::Left).letters(), ["A", "P", "S", "I"]);
        assert_eq!(
            Camera::looking(View::Superior).letters(),
            ["R", "L", "P", "A"]
        );
        assert_eq!(
            Camera::looking(View::Inferior).letters(),
            ["R", "L", "A", "P"]
        );
        for v in [
            View::Anterior,
            View::Posterior,
            View::Left,
            View::Right,
            View::Superior,
            View::Inferior,
        ] {
            let c = Camera::looking(v);
            assert!(close(dot(c.right, c.up), 0.0));
        }
        assert_eq!(Camera::default().forward(), Vec3::new(0.0, 1.0, 0.0));
    }

    #[test]
    fn long_rotation_stays_orthonormal_and_reset_is_exact() {
        let mut c = Camera::default();
        c.zoom_by(3.0);
        for i in 0..100_000 {
            c.rotate(f64::from(i % 7) - 3.0, f64::from(i % 5) - 1.0);
        }
        assert!(close(dot(c.right, c.right), 1.0) && close(dot(c.up, c.up), 1.0));
        assert!(close(dot(c.right, c.up), 0.0));
        assert_eq!(c.zoom, 3.0);
        assert_eq!(Camera::default(), Camera::looking(View::Anterior));
        // A drag to the right brings the patient's right side (screen left) to the front.
        let mut c = Camera::default();
        c.rotate(std::f64::consts::FRAC_PI_2 / DRAG_RADIANS, 0.0);
        assert!(dot(c.forward(), Vec3::new(1.0, 0.0, 0.0)) > 0.99);
    }

    #[test]
    fn opacity_does_not_depend_on_the_step() {
        let two_halves = 1.0 - (1.0 - corrected(0.4, 0.5)).powi(2);
        assert!(close(two_halves, corrected(0.4, 1.0)));
        assert_eq!(corrected(0.0, 3.0), 0.0);
    }

    #[test]
    fn transfer_points_shift_scale_and_hold_the_ends() {
        let t = Transfer::default();
        let lut = t.lut((0.0, 1.0));
        assert_eq!((lut.lo, lut.hi), (150.0, 1500.0));
        assert_eq!(lut.at(-1000.0)[3], 0.0);
        assert!((lut.at(600.0)[3] - 0.45).abs() < 0.002);
        assert!((lut.at(5000.0)[3] - 0.70).abs() < 1e-6);
        let moved = Transfer {
            shift: 100.0,
            opacity: 0.5,
            ..t
        }
        .lut((0.0, 1.0));
        assert!((moved.at(700.0)[3] - 0.225).abs() < 0.002);
        let generic = Transfer {
            preset: Preset::Generic,
            ..t
        }
        .lut((100.0, 300.0));
        assert_eq!((generic.lo, generic.hi), (124.0, 300.0));
        // 12D: the signal presets follow the display window, not a stray bright voxel.
        let signal = |preset, window| {
            Transfer {
                preset,
                window,
                ..t
            }
            .lut((0.0, 4000.0))
        };
        let bright = signal(Preset::Bright, Some((100.0, 600.0)));
        assert!((bright.lo - 310.0).abs() < 1e-9 && (bright.hi - 600.0).abs() < 1e-9);
        assert!(bright.at(300.0)[3] == 0.0 && bright.at(3000.0)[3] > 0.99);
        let middle = signal(Preset::Middle, Some((100.0, 600.0)));
        assert!(middle.at(120.0)[3] == 0.0 && middle.at(350.0)[3] > 0.8);
        assert_eq!(middle.at(3000.0)[3], 0.0);
        assert_eq!(signal(Preset::Bright, None).lo, 1680.0);
    }
    #[test]
    fn padding_is_not_tissue_and_a_negative_slope_is_calibrated() {
        use lean_geometry::{ImagePlane, PatientPoint, PixelSpacing};
        use lean_resources::{ByteCount, ResourceLimits, ResourceManager};
        let manager = ResourceManager::new(ResourceLimits::new(ByteCount::mib(16)));
        let planes: Vec<ImagePlane> = (0..2)
            .map(|k| {
                ImagePlane::new(
                    PatientPoint::new(0.0, 0.0, f64::from(k)),
                    Vec3::new(1.0, 0.0, 0.0),
                    Vec3::new(0.0, 1.0, 0.0),
                    PixelSpacing::new(1.0, 1.0),
                    3,
                    3,
                )
                .unwrap()
            })
            .collect();
        let mut b = crate::Builder::new(&manager, &planes, &|| false).unwrap();
        while let Some(k) = b.next_index() {
            let map = crate::Mapping {
                signed: true,
                slope: -2.0,
                intercept: 10.0,
                padding: Some((-2000, -2000)),
            };
            // Stored -45 is 100 HU; the first column is padding.
            let pixels: Vec<i16> = (0..9)
                .map(|at| if at % 3 == 0 { -2000 } else { -45 })
                .collect();
            b.push(k, &pixels, map, &|| false).unwrap();
        }
        let v = b.finish().unwrap();
        let at = |x: f64| sample(&v, [x, 1.0, 0.0], [1; 3], [3, 3, 2]);
        assert_eq!(at(1.0), Some(100.0));
        // Mostly padding: nothing. Mostly tissue: the tissue value, not a mix with the padding.
        assert_eq!(at(0.25), None);
        assert_eq!(at(0.75), Some(100.0));
    }
    #[test]
    fn a_slab_keeps_its_focus_and_stays_inside_the_box() {
        let g = grid();
        let n = Camera::looking(View::Inferior).forward();
        let mut slab = Slab::default();
        assert_eq!(slab.range(&g, n), None);
        slab.full = false;
        slab.move_to(&g, n, 1e9);
        assert!(close(slab.offset(&g, n), g.half_depth(n)));
        slab.move_to(&g, n, 4.0);
        // Turning away and back keeps the same patient point.
        let focus = slab.focus;
        let _ = slab.range(&g, Camera::looking(View::Left).forward());
        assert_eq!(slab.focus, focus);
        assert_eq!(slab.range(&g, n), Some((-6.0, 14.0)));
        // Slices are 5 mm apart and sheared: one voxel along the stack axis.
        assert!(close(g.step_along(Vec3::new(0.0, 0.0, 1.0)), 3.5));
        slab.set_thickness(&g, n, 0.0);
        assert!(close(slab.thickness, g.step_along(n)));
    }

    #[test]
    fn a_cut_is_fixed_in_the_patient_and_rejects_slips() {
        let g = grid();
        let camera = Camera::looking(View::Anterior);
        let screen = Screen::of(&camera, &g, 100, 100);
        let square = [(40.0, 40.0), (60.0, 40.0), (60.0, 60.0), (40.0, 60.0)];
        let remove = Cut::new(&square, &screen, false).unwrap();
        let keep = Cut::new(&square, &screen, true).unwrap();
        let at = |x: f64, y: f64| {
            add(
                screen.corner,
                add(
                    mul(screen.right, x * screen.mm_per_pixel),
                    mul(screen.down, y * screen.mm_per_pixel),
                ),
            )
        };
        for depth in [-30.0, 0.0, 200.0] {
            let inside = add(at(50.0, 50.0), mul(camera.forward(), depth));
            let outside = add(at(20.0, 50.0), mul(camera.forward(), depth));
            assert!(!remove.shows(inside) && keep.shows(inside));
            assert!(remove.shows(outside) && !keep.shows(outside));
        }
        // A click, a line and a sliver select nothing.
        assert!(Cut::new(&square[..2], &screen, false).is_none());
        assert!(Cut::new(&[(1.0, 1.0), (3.0, 1.0), (3.0, 3.0)], &screen, true).is_none());
        assert!(Cut::new(&[(0.0, 0.0), (50.0, 50.0), (90.0, 90.0)], &screen, true).is_none());
        // A hand's short stroke with a tremor is a line; a small box is an area.
        let tremor: Vec<_> = (0..16)
            .map(|i| (40.0 + f64::from(i), 40.0 + f64::from(i) + f64::from(i % 2)))
            .collect();
        assert!(Cut::new(&tremor, &screen, true).is_none());
        let small = [(40.0, 40.0), (49.0, 40.0), (49.0, 49.0), (40.0, 49.0)];
        assert!(Cut::new(&small, &screen, true).is_some());
        // A self-crossing bow tie fills both wings, not the space between them.
        let bow = [(20.0, 20.0), (80.0, 80.0), (80.0, 20.0), (20.0, 80.0)];
        let bow = Cut::new(&bow, &screen, false).unwrap();
        assert!(bow.selects(at(25.0, 50.0)) && bow.selects(at(75.0, 50.0)));
        assert!(!bow.selects(at(50.0, 25.0)));
        // Outside the image is allowed.
        let over = [(-500.0, -500.0), (500.0, -500.0), (50.0, 500.0)];
        let over = Cut::new(&over, &screen, false).unwrap();
        assert_eq!((over.width, over.height), (1000, 1000));
        assert!(over.selects(at(50.0, 50.0)));
    }
}
