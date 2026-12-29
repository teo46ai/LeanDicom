//! Synthetic fixtures for local folder tests. They contain no patient data.
//!
//! Expectations are built without calling the production sorter: the rule of
//! `docs/SERIES_GROUPING.md` (axial: top to bottom; others: ascending along their own normal;
//! without geometry: InstanceNumber). Every slice carries its expected display index (k) in three
//! gray blocks; file names and InstanceNumber are given in reverse.

use crate::demo::{DemoDir, support::Synth};

pub mod codec;

const ROOT: &str = "1.2.826.0.1.3680043.10.999.8.4";

/// `mark`: base of the digit number read from the blocks.
pub const BASE: usize = 20;
/// Gray value of a digit under the window (40, 400).
pub const STEP: f64 = 20.0 / 400.0 * 255.0;

/// The index expected from the gray values.
pub fn read_mark(gray: &[u8], side: usize) -> usize {
    let block = side / 8;
    (0..3)
        .map(|d| {
            let v = gray[(block / 2) * side + d * 2 * block + block / 2];
            (f64::from(v) / STEP).round() as usize * BASE.pow(d as u32)
        })
        .sum()
}

fn pixels(k: usize, side: usize) -> Vec<u8> {
    let block = side / 8;
    let mut out = Vec::with_capacity(side * side * 2);
    for y in 0..side {
        for x in 0..side {
            let d = x / (2 * block);
            let hu: i32 = if y < block && d < 3 && x % (2 * block) < block {
                -160 + 20 * ((k / BASE.pow(d as u32)) % BASE) as i32
            } else if (x + y) % 64 < 32 && y > side / 2 {
                40
            } else {
                -1000
            };
            out.extend_from_slice(&((hu + 1024) as u16).to_le_bytes());
        }
    }
    out
}

#[derive(Clone, Copy)]
pub struct SeriesSpec {
    pub study: u32,
    pub number: u32,
    pub slices: usize,
    pub side: usize,
    pub x: [f64; 3],
    pub y: [f64; 3],
    /// (rows, columns).
    pub spacing: (f64, f64),
    pub geometry: bool,
    pub window: bool,
    /// Marker base that distinguishes the series.
    pub mark_base: usize,
    /// Explicit placement: (position of slice 0, step per slice). `None`: the default 2 mm stack.
    pub place: Option<([f64; 3], [f64; 3])>,
    /// Changes pixels and calibration tags `(tags, side, slice)`.
    pub shape: Option<fn(&mut Synth, usize, usize)>,
    /// Pixels are written as RLE Lossless; `Some(Some(k))`: only slice `k` is corrupt.
    pub rle: Option<Option<usize>>,
    /// If `rle` is given, JPEG Lossless SV1 is written instead of RLE.
    pub jpeg: bool,
    /// If `rle` is given, `.57` Process 14 is written, with predictor `2 + k % 6` in slice `k`
    /// (takes precedence over `jpeg`).
    pub p57: bool,
    /// If `rle` is given, `.50` JPEG Baseline is written (needs 8-bit pixels; `shape` sets them
    /// up).
    pub p50: bool,
    /// Synthetic patient tags (PatientID, IssuerOfPatientID, PatientBirthDate) and PN; StudyDate;
    /// Modality. Invented values only.
    pub patient: Option<[&'static str; 3]>,
    pub name: Option<&'static str>,
    pub date: Option<&'static str>,
    pub modality: Option<&'static str>,
}

const AXIAL_X: [f64; 3] = [1.0, 0.0, 0.0];
const AXIAL_Y: [f64; 3] = [0.0, 1.0, 0.0];

impl SeriesSpec {
    pub fn axial(study: u32, number: u32, slices: usize, side: usize) -> Self {
        Self {
            study,
            number,
            slices,
            side,
            x: AXIAL_X,
            y: AXIAL_Y,
            spacing: (0.5, 0.5),
            geometry: true,
            window: true,
            mark_base: 0,
            place: None,
            shape: None,
            rle: None,
            jpeg: false,
            p57: false,
            p50: false,
            patient: None,
            name: None,
            date: None,
            modality: None,
        }
    }

    /// Position of the slice whose display index is `k`.
    fn origin(&self, k: usize) -> [f64; 3] {
        if let Some((first, step)) = self.place {
            return std::array::from_fn(|i| first[i] + step[i] * k as f64);
        }
        let n = [
            self.x[1] * self.y[2] - self.x[2] * self.y[1],
            self.x[2] * self.y[0] - self.x[0] * self.y[2],
            self.x[0] * self.y[1] - self.x[1] * self.y[0],
        ];
        let at = 2.0 * k as f64;
        if n[2].abs() > n[0].abs().max(n[1].abs()) {
            // Axial: from the top (large z) down.
            [-100.0, -100.0, -at]
        } else {
            [n[0] * at, n[1] * at, n[2] * at]
        }
    }

    fn file(&self, k: usize, frame_of_reference: u32) -> Vec<u8> {
        let mut s = Synth::ct();
        s.shape(self.side as u16, self.side as u16, 16, 16, 0);
        let study = format!("{ROOT}.{}", self.study);
        let series = format!("{study}.{}", self.number);
        let list = |v: &[f64]| {
            v.iter()
                .map(|x| format!("{x:.6}"))
                .collect::<Vec<_>>()
                .join("\\")
        };
        // With geometry, InstanceNumber runs AGAINST the physical order; without it, it is the only
        // ordering information.
        let instance = if self.geometry {
            self.slices - k
        } else {
            k + 1
        };
        s.ui(
            0x0008,
            0x0018,
            &format!("{series}.{frame_of_reference}.{k}"),
        )
        .ui(0x0020, 0x000D, &study)
        .ui(0x0020, 0x000E, &series)
        .ui(0x0020, 0x0052, &format!("{study}.0.{frame_of_reference}"))
        .is(0x0020, 0x0011, &self.number.to_string())
        .is(0x0020, 0x0013, &instance.to_string())
        .ds(0x0028, 0x0030, &list(&[self.spacing.0, self.spacing.1]));
        if self.geometry {
            s.ds(0x0020, 0x0032, &list(&self.origin(k)));
            s.ds(0x0020, 0x0037, &list(&[self.x, self.y].concat()));
        } else {
            s.remove(0x0020, 0x0032).remove(0x0020, 0x0037);
        }
        if self.window {
            s.ds(0x0028, 0x1050, "40").ds(0x0028, 0x1051, "400");
        }
        s.pixel_ow(pixels(self.mark_base + k, self.side));
        if let Some([id, issuer, birth]) = self.patient {
            s.lo(0x0010, 0x0020, id).lo(0x0010, 0x0021, issuer).raw(
                0x0010,
                0x0030,
                "DA",
                even(birth),
            );
        }
        if let Some(name) = self.name {
            s.raw(0x0010, 0x0010, "PN", even(name));
            // Synthetic sex, time, study name and acquisition parameters for the on-screen text.
            s.cs(0x0010, 0x0040, "F")
                .raw(0x0008, 0x0030, "TM", even("101500"))
                .lo(0x0008, 0x1030, "SYNTHETIC STUDY")
                .ds(0x0018, 0x0050, "2");
            // Sources of the series name: the description (which is cleaned), the original
            // LOCALIZER name, and the protocol alone.
            match self.number {
                1 => {
                    s.lo(0x0008, 0x103E, "AKSIYEL  2.0 mm\u{7} +C");
                }
                2 => {
                    s.lo(0x0008, 0x103E, "LOCALIZER");
                }
                3 => {
                    s.lo(0x0018, 0x1030, "SENTETIK PROTOKOL");
                }
                _ => {}
            }
            if self.modality == Some("MR") {
                s.ds(0x0018, 0x0080, "500")
                    .ds(0x0018, 0x0081, "15")
                    .ds(0x0018, 0x0087, "1.5")
                    .ds(0x0018, 0x1314, "90");
            } else {
                s.ds(0x0018, 0x0060, "120")
                    .is(0x0018, 0x1151, "250")
                    .is(0x0018, 0x1152, "180");
            }
        }
        if let Some(date) = self.date {
            s.raw(0x0008, 0x0020, "DA", even(date));
        }
        if let Some(m) = self.modality {
            s.remove(0x0008, 0x0060).cs(0x0008, 0x0060, m);
        }
        if let Some(shape) = self.shape {
            shape(&mut s, self.side, k);
        }
        if let Some(broken) = self.rle {
            if self.p57 {
                s.jpeg_lossless_57_native(2 + (k % 6) as u8, broken == Some(k));
            } else if self.p50 {
                s.jpeg_baseline_native(2, broken == Some(k));
            } else if self.jpeg {
                s.jpeg_lossless_native(broken == Some(k));
            } else {
                s.rle(broken == Some(k));
            }
        }
        s.build()
    }

    pub(crate) fn write(
        &self,
        dir: &mut DemoDir,
        prefix: &str,
        for_uid: u32,
    ) -> std::io::Result<()> {
        for k in 0..self.slices {
            // The file name also runs against the physical order.
            let name = format!(
                "{prefix}s{}-{}-{for_uid}-{:05}.dcm",
                self.study,
                self.number,
                self.slices - 1 - k
            );
            dir.add(&name, &self.file(k, for_uid))?;
        }
        Ok(())
    }
}

/// The expected view of the matrix: (name, slices, right-edge marker) in the stack order of study
/// 1.
pub const MATRIX: [(&str, usize, Option<char>); 9] = [
    ("Series 1", 7, Some('L')),
    ("Series 2", 5, Some('R')),
    ("Series 3", 5, None),
    ("Series 4", 5, Some('L')),
    ("Series 5", 5, None),
    ("Series 6", 3, Some('L')),
    ("Series 7", 3, None),
    ("Series 8", 3, Some('L')),
    // Two different frames of reference: separate stacks (their order comes from the identity).
    ("Series 9", 3, Some('L')),
];
pub const SIDE: usize = 64;

/// Two studies (same series number), orientations, missing geometry, no window, a series with two
/// stacks, unsupported and corrupt files; in the `alt` folder a series that is visible only with a
/// subfolder scan.
pub fn matrix() -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    let base = SeriesSpec::axial(1, 1, 7, SIDE);
    let (s, c) = 10.0_f64.to_radians().sin_cos();
    let specs = [
        base,
        SeriesSpec {
            number: 2,
            slices: 5,
            x: [-1.0, 0.0, 0.0],
            ..base
        },
        SeriesSpec {
            number: 3,
            slices: 5,
            x: [0.0, 1.0, 0.0],
            y: [0.0, 0.0, -1.0],
            ..base
        },
        SeriesSpec {
            number: 4,
            slices: 5,
            y: [0.0, 0.0, -1.0],
            ..base
        },
        SeriesSpec {
            number: 5,
            slices: 5,
            x: [c, s, 0.0],
            y: [-s, c, 0.0],
            ..base
        },
        SeriesSpec {
            number: 6,
            slices: 3,
            spacing: (0.8, 0.4),
            ..base
        },
        SeriesSpec {
            number: 7,
            slices: 3,
            geometry: false,
            ..base
        },
        SeriesSpec {
            number: 8,
            slices: 3,
            window: false,
            ..base
        },
        SeriesSpec {
            number: 9,
            slices: 3,
            ..base
        },
    ];
    for spec in &specs {
        spec.write(&mut dir, "", 1)?;
    }
    specs[8].write(&mut dir, "", 2)?;
    SeriesSpec::axial(2, 1, 3, SIDE).write(&mut dir, "", 1)?;
    // Unsupported and corrupt. This used to be `.57`; because `.57` is now decoded in the
    // `jpeg-lossless` build, JPEG Extended (`.51`) is used, which no build reads.
    // With the feature off, the rejection of `.57` is covered separately by the `p57` fixture test
    // and by `lean-dicom/tests/jpeg_lossless_off.rs`.
    let mut compressed = Synth::ct();
    compressed
        .transfer_syntax("1.2.840.10008.1.2.4.51")
        .ui(0x0008, 0x0018, &format!("{ROOT}.1.20.1"))
        .ui(0x0020, 0x000D, &format!("{ROOT}.1"))
        .ui(0x0020, 0x000E, &format!("{ROOT}.1.20"))
        .is(0x0020, 0x0011, "20")
        .pixel_encapsulated(vec![0xFF, 0xD8, 0xFF, 0xD9]);
    dir.add("sikistirilmis.dcm", &compressed.build())?;
    dir.add("bozuk.dcm", b"bu bir DICOM degil")?;
    dir.add("yarim.dcm", &base.file(0, 9)[..200])?;
    dir.subdir("alt")?;
    SeriesSpec::axial(1, 30, 2, SIDE).write(&mut dir, "alt/", 1)?;
    Ok(dir)
}

/// Same SOP UID, different content.
pub fn conflict() -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    let a = SeriesSpec::axial(1, 1, 3, SIDE);
    a.write(&mut dir, "", 1)?;
    let other = SeriesSpec { side: 128, ..a };
    dir.add("cakisan.dcm", &other.file(1, 1))?;
    Ok(dir)
}

/// Measurement fixture: `series` axial 512² series of `slices` slices each.
pub fn bulk(series: u32, slices: usize) -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    for n in 1..=series {
        SeriesSpec::axial(1, n, slices, 512).write(&mut dir, "", 1)?;
    }
    Ok(dir)
}

/// Multi-pane experiment: each series has a different marker; `long` has 120 slices, the others 8.
/// `aniso` has non-square pixels.
pub fn grid(sides: &[usize], long: usize, aniso: usize) -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    for (i, &side) in sides.iter().enumerate() {
        let slices = if i == long { 120 } else { 8 };
        let mut spec = SeriesSpec::axial(1, i as u32 + 1, slices, side);
        spec.mark_base = i * 400;
        if i == aniso {
            spec.spacing = (1.0, 0.5);
        }
        spec.write(&mut dir, "", 1)?;
    }
    Ok(dir)
}

/// Measurement: a single series.
/// A multi-plane study in a shared frame of reference (series index is number − 1): 0 axial 1 mm, 1
/// axial 5 mm, 2 sagittal, 3 coronal (row ≠ column spacing), 4 tilted by 30°, 5 axial in another
/// frame. All are 128², z from 40 to 0, x/y from 0.
pub fn planes() -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    let (s, c) = 30.0_f64.to_radians().sin_cos();
    let base = |number, slices, x, y, first, step| SeriesSpec {
        x,
        y,
        place: Some((first, step)),
        mark_base: number as usize * 40,
        ..SeriesSpec::axial(1, number, slices, 128)
    };
    let (ax, ay, down) = (AXIAL_X, AXIAL_Y, [0.0, 0.0, -1.0]);
    let top = [0.0, 0.0, 40.0];
    base(1, 41, ax, ay, top, down).write(&mut dir, "", 1)?;
    base(2, 9, ax, ay, top, [0.0, 0.0, -5.0]).write(&mut dir, "", 1)?;
    base(3, 32, ay, down, top, [2.0, 0.0, 0.0]).write(&mut dir, "", 1)?;
    SeriesSpec {
        spacing: (0.8, 0.5),
        ..base(4, 32, ax, down, top, [0.0, 2.0, 0.0])
    }
    .write(&mut dir, "", 1)?;
    base(5, 9, ax, [0.0, c, s], [0.0, 0.0, 30.0], [0.0, 0.0, -5.0]).write(&mut dir, "", 1)?;
    base(6, 9, ax, ay, top, [0.0, 0.0, -5.0]).write(&mut dir, "", 2)?;
    Ok(dir)
}

/// Stored value in series A of the measurement fixture (HU = stored − 1024).
pub fn ramp(x: usize, y: usize, k: usize) -> u16 {
    (924 + (x * 3 + y * 7) % 200 + k) as u16
}

fn words(side: usize, value: impl Fn(usize, usize) -> u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(side * side * 2);
    for y in 0..side {
        for x in 0..side {
            out.extend_from_slice(&value(x, y).to_le_bytes());
        }
    }
    out
}

/// A: HU-calibrated ramp.
fn measure_a(s: &mut Synth, side: usize, k: usize) {
    s.cs(0x0028, 0x1054, "HU")
        .pixel_ow(words(side, |x, y| ramp(x, y, k)));
}

/// B: no spacing; 2×2 tiling [0,1,2,3], slope 2, intercept −1, padding 0.
fn measure_b(s: &mut Synth, side: usize, _: usize) {
    s.remove(0x0028, 0x0030)
        .ds(0x0028, 0x1052, "-1")
        .ds(0x0028, 0x1053, "2")
        .us(0x0028, 0x0120, 0)
        .pixel_ow(words(side, |x, y| (x % 2 + 2 * (y % 2)) as u16));
}

/// C: signed 12-bit, no rescale tags.
fn measure_c(s: &mut Synth, side: usize, _: usize) {
    s.shape(side as u16, side as u16, 16, 12, 1)
        .remove(0x0028, 0x1052)
        .remove(0x0028, 0x1053)
        .pixel_ow(words(side, |x, _| if x % 2 == 0 { 0x0800 } else { 0x07ff }));
}

/// D: unsigned 16-bit extremes, negative fractional slope.
fn measure_d(s: &mut Synth, side: usize, _: usize) {
    s.ds(0x0028, 0x1052, "10")
        .ds(0x0028, 0x1053, "-0.5")
        .pixel_ow(words(side, |x, _| if x % 2 == 0 { 0 } else { 65535 }));
}

/// Series 0 A (512², spacing [2, 0.5] mm), 1 B, 2 C, 3 D; 3 slices each.
pub fn measure() -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    let a = SeriesSpec {
        spacing: (2.0, 0.5),
        shape: Some(measure_a),
        ..SeriesSpec::axial(1, 1, 3, 512)
    };
    a.write(&mut dir, "", 1)?;
    for (number, shape) in [
        (2, measure_b as fn(&mut Synth, usize, usize)),
        (3, measure_c),
        (4, measure_d),
    ] {
        SeriesSpec {
            shape: Some(shape),
            ..SeriesSpec::axial(1, number, 3, SIDE)
        }
        .write(&mut dir, "", 1)?;
    }
    Ok(dir)
}

/// Performance: series A with a single slice, at the requested side length.
pub fn measure_large(side: usize) -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    SeriesSpec {
        spacing: (2.0, 0.5),
        shape: Some(measure_a),
        ..SeriesSpec::axial(1, 1, 3, side)
    }
    .write(&mut dir, "", 1)?;
    Ok(dir)
}

/// Constants of the RLE fixture.
pub const RLE_SLICES: usize = 8;
pub const RLE_SIDE: usize = 256;

/// 12-bit; the raw code of the background is 24, the pixel padding value.
fn rle_tags(s: &mut Synth, _: usize, _: usize) {
    s.us(0x0028, 0x0101, 12)
        .us(0x0028, 0x0102, 11)
        .us(0x0028, 0x0120, 24);
}

fn rle_jpeg(s: &mut Synth, _: usize, _: usize) {
    s.transfer_syntax("1.2.840.10008.1.2.4.50")
        .pixel_encapsulated(vec![0; 8]);
}

/// Series 0 uncompressed, series 1 RLE with the same pixels, series 2 RLE with a corrupt frame in
/// the middle (3 slices), series 3 unsupported (JPEG). Same frame of reference, separate UIDs.
/// `jpeg`: `.70` instead of RLE; in addition series 4 is `.57` with the same pixels (predictors
/// 2–7).
pub fn rle(jpeg: bool) -> std::io::Result<DemoDir> {
    rle_sized(RLE_SIDE, jpeg)
}

/// The same four series at the requested side length (measurement).
pub fn rle_sized(side: usize, jpeg: bool) -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    let native = SeriesSpec {
        shape: Some(rle_tags),
        jpeg,
        ..SeriesSpec::axial(1, 1, RLE_SLICES, side)
    };
    for spec in [
        native,
        SeriesSpec {
            number: 2,
            rle: Some(None),
            ..native
        },
        SeriesSpec {
            number: 3,
            slices: 3,
            rle: Some(Some(1)),
            ..native
        },
        SeriesSpec {
            number: 4,
            slices: 1,
            shape: Some(rle_jpeg),
            ..native
        },
    ] {
        spec.write(&mut dir, "", 1)?;
    }
    if jpeg {
        SeriesSpec {
            number: 5,
            rle: Some(None),
            p57: true,
            ..native
        }
        .write(&mut dir, "", 1)?;
    }
    Ok(dir)
}

/// Local trial fixture: with the same 12-bit pixels, series 1 uncompressed, series 2 `.70`, series
/// 3 `.57` (predictors 2–7 per slice). In a build with the feature off, series 2 and 3 are listed
/// as "unsupported pixels".
pub fn p57() -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    let native = SeriesSpec {
        shape: Some(rle_tags),
        ..SeriesSpec::axial(1, 1, RLE_SLICES, RLE_SIDE)
    };
    for spec in [
        native,
        SeriesSpec {
            number: 2,
            rle: Some(None),
            jpeg: true,
            ..native
        },
        SeriesSpec {
            number: 3,
            rle: Some(None),
            p57: true,
            ..native
        },
    ] {
        spec.write(&mut dir, "", 1)?;
    }
    Ok(dir)
}

/// The `.50` fixture: the side lengths are not divisible by 8 (columns × rows).
pub const P50_SIZE: (usize, usize) = (250, 190);
pub const P50_SLICES: usize = 8;

/// 8-bit source pattern (before JPEG): a soft gradient, a bright circle, a fine checkerboard and a
/// shift per slice.
fn p50_source(k: usize) -> Vec<u8> {
    let (w, h) = P50_SIZE;
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = (x as i64 - 125, y as i64 - 95);
            let v = if dx * dx + dy * dy < 50 * 50 {
                225
            } else if (150..214).contains(&x) && (20..60).contains(&y) {
                if (x / 4 + y / 4) % 2 == 0 { 30 } else { 200 }
            } else {
                (x * 160 / w + y * 50 / h) as i64
            };
            out.push((v + 9 * k as i64).clamp(0, 255) as u8);
        }
    }
    out
}

/// 8-bit single sample, no calibration, window 128/256.
fn p50_tags(s: &mut Synth, photometric: &str, pixels: Vec<u8>) {
    let (w, h) = P50_SIZE;
    s.shape(h as u16, w as u16, 8, 8, 0)
        .cs(0x0028, 0x0004, photometric)
        .ds(0x0028, 0x1052, "0")
        .ds(0x0028, 0x1053, "1")
        .ds(0x0028, 0x1050, "128")
        .ds(0x0028, 0x1051, "256")
        .pixel_ob(pixels);
}

/// The bytes of the same `.50` stream decoded by the PRODUCT reader (`jpeg-baseline` build). With
/// the feature off they cannot be decoded; the pre-JPEG source is written instead (the twins are
/// then NOT equal, and only the rejection is tested).
fn p50_decoded(k: usize) -> Vec<u8> {
    let (w, h) = P50_SIZE;
    let mut s = Synth::ct();
    p50_tags(&mut s, "MONOCHROME2", p50_source(k));
    s.jpeg_baseline_native(2, false);
    let bytes = s.build();
    let reader = lean_dicom::DicomReader::default();
    let len = bytes.len() as u64;
    let decoded = reader
        .read_metadata_from(std::io::Cursor::new(&bytes), len)
        .and_then(|(meta, _)| {
            reader.decode_frame_cancellable(std::io::Cursor::new(&bytes), len, &meta, &|| false)
        });
    match decoded {
        Ok((frame, _)) => match frame.pixels {
            lean_dicom::PixelBuffer::U8(v) if v.len() == w * h => v,
            _ => p50_source(k),
        },
        Err(_) => p50_source(k),
    }
}

fn p50_lossy2(s: &mut Synth, _: usize, k: usize) {
    p50_tags(s, "MONOCHROME2", p50_source(k));
}
fn p50_twin2(s: &mut Synth, _: usize, k: usize) {
    p50_tags(s, "MONOCHROME2", p50_decoded(k));
}
fn p50_lossy1(s: &mut Synth, _: usize, k: usize) {
    p50_tags(s, "MONOCHROME1", p50_source(k));
}
fn p50_twin1(s: &mut Synth, _: usize, k: usize) {
    p50_tags(s, "MONOCHROME1", p50_decoded(k));
}

/// Series 1 native twin (MONOCHROME2), series 2 `.50` (MONOCHROME2), series 3 native twin
/// (MONOCHROME1), series 4 `.50` (MONOCHROME1), series 5 `.50` with slice 1 corrupt (truncated
/// entropy data + EOI). The twins are the decoded bytes of the `.50`: they serve an integration
/// comparison and are not independent codec evidence. The `.50` series have regular geometry (a
/// volume request must be rejected with an explicit reason).
pub fn p50() -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    let base = SeriesSpec {
        shape: Some(p50_twin2),
        ..SeriesSpec::axial(1, 1, P50_SLICES, P50_SIZE.0)
    };
    for spec in [
        base,
        SeriesSpec {
            number: 2,
            shape: Some(p50_lossy2),
            rle: Some(None),
            p50: true,
            ..base
        },
        SeriesSpec {
            number: 3,
            slices: 4,
            shape: Some(p50_twin1),
            ..base
        },
        SeriesSpec {
            number: 4,
            slices: 4,
            shape: Some(p50_lossy1),
            rle: Some(None),
            p50: true,
            ..base
        },
        SeriesSpec {
            number: 5,
            slices: 3,
            shape: Some(p50_lossy2),
            rle: Some(Some(1)),
            p50: true,
            ..base
        },
    ] {
        spec.write(&mut dir, "", 1)?;
    }
    Ok(dir)
}

/// MPR phantom: slice count and pixel spacing are fixed, the content is ASYMMETRIC (right-left,
/// front-back and head-foot can be told apart). Stored value = HU + 1024.
pub const MPR_SIDE: usize = 96;
pub const MPR_SLICES: usize = 48;
/// (column, row) spacing in mm; the slice step is 2 mm (the fixture default).
pub const MPR_SPACING: (f64, f64) = (0.8, 0.8);

/// HU value of the phantom for an independent expectation. `kv`: physical order (bottom to top,
/// volume slice index).
pub fn mpr_hu(x: usize, y: usize, kv: usize) -> i32 {
    let n = MPR_SIDE as f64;
    let s = MPR_SLICES as f64;
    let (fx, fy, fz) = (x as f64, y as f64, kv as f64);
    // Bright block: on the +x (patient left) side, front-top, in the middle slices.
    if (0.68 * n..0.80 * n).contains(&fx)
        && (0.28 * n..0.42 * n).contains(&fy)
        && (0.35 * s..0.65 * s).contains(&fz)
    {
        return 1000;
    }
    // Sphere: (0.35·n; 0.58·n; 0.5·s), radius 9 mm.
    let (dx, dy, dz) = (
        (fx - 0.35 * n) * MPR_SPACING.1,
        (fy - 0.58 * n) * MPR_SPACING.0,
        (fz - 0.5 * s) * 2.0,
    );
    if (dx * dx + dy * dy + dz * dz).sqrt() <= 9.0 {
        return 600;
    }
    // Body ellipse.
    let (ex, ey) = ((fx - 0.5 * n) / (0.42 * n), (fy - 0.5 * n) / (0.34 * n));
    if ex * ex + ey * ey <= 1.0 { 0 } else { -800 }
}

fn mpr_shape(s: &mut Synth, side: usize, k: usize) {
    // `k`: display order (top to bottom); the physical order is the reverse.
    let kv = MPR_SLICES - 1 - k;
    s.cs(0x0028, 0x1054, "HU")
        .pixel_ow(words(side, |x, y| (mpr_hu(x, y, kv) + 1024) as u16));
}

pub fn mpr() -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    SeriesSpec {
        spacing: MPR_SPACING,
        shape: Some(mpr_shape),
        ..SeriesSpec::axial(1, 1, MPR_SLICES, MPR_SIDE)
    }
    .write(&mut dir, "", 1)?;
    // A second series with the same geometry for the fast series change test (different content:
    // marker base).
    SeriesSpec {
        spacing: MPR_SPACING,
        ..SeriesSpec::axial(1, 2, 24, MPR_SIDE)
    }
    .write(&mut dir, "", 1)?;
    Ok(dir)
}

pub fn volume(slices: usize, side: usize) -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    SeriesSpec::axial(1, 1, slices, side).write(&mut dir, "", 1)?;
    Ok(dir)
}

/// Clip size (columns, rows). 61 × 45 = 2745 bytes per frame (odd): frames are contiguous and
/// padding is only at the end.
pub const MF_SIZE: (usize, usize) = (61, 45);
/// Clip frame counts: A odd (9, an odd total length + 1 padding byte), B even (8).
pub const MF_FRAMES: (u32, u32) = (9, 8);
/// A 16-bit clip (MONOCHROME1, signed).
pub const MF_WORD: (usize, usize, u32) = (64, 48, 6);
/// A classic multi-slice series (for cine); slice 3 is corrupt (length mismatch).
pub const MF_SERIES_SLICES: usize = 6;
pub const MF_BROKEN_SLICE: usize = 3;
/// Stack order in the catalog (series number, candidate order).
#[cfg_attr(not(test), allow(dead_code))]
pub const MF_SINGLES: usize = 0;
#[cfg_attr(not(test), allow(dead_code))]
pub const MF_CLIP_A: usize = 1;
#[cfg_attr(not(test), allow(dead_code))]
pub const MF_CLIP_B: usize = 2;
#[cfg_attr(not(test), allow(dead_code))]
pub const MF_CLIP_WORD: usize = 3;
#[cfg_attr(not(test), allow(dead_code))]
pub const MF_UNSUPPORTED: usize = 4;
#[cfg_attr(not(test), allow(dead_code))]
pub const MF_SERIES: usize = 5;

/// 8-bit clip value: the top-left block carries the frame number, and the body is asymmetric
/// (different slopes in x and y).
pub fn mf8(clip: u32, f: u32, x: usize, y: usize) -> u8 {
    if y < 8 && x < 16 {
        (12 + 24 * f + clip) as u8
    } else {
        ((x * 2 + y * 3 + (x * y) % 7 + f as usize * 11 + clip as usize * 5) % 170 + 40) as u8
    }
}

/// 16-bit signed clip value.
pub fn mf16(f: u32, x: usize, y: usize) -> i16 {
    if y < 8 && x < 16 {
        (-1500 + 400 * f as i32) as i16
    } else {
        (x as i32 * 13 - y as i32 * 29 + f as i32 * 97 - 300) as i16
    }
}

fn mf_clip(s: &mut Synth, sop: &str, frames: u32) {
    s.ui(0x0008, 0x0016, sop)
        .cs(0x0008, 0x0060, "OT")
        .is(0x0028, 0x0008, &frames.to_string())
        .raw(0x0028, 0x0009, "AT", vec![0x18, 0x00, 0x63, 0x10])
        .ds(0x0018, 0x1063, "83.33")
        .remove(0x0028, 0x1052)
        .remove(0x0028, 0x1053)
        .remove(0x0020, 0x0032)
        .remove(0x0020, 0x0037)
        .remove(0x0028, 0x0030);
}

fn mf_ids(s: &mut Synth, series: u32, sop: &str, instance: usize) {
    let study = format!("{ROOT}.10");
    s.ui(0x0008, 0x0018, &format!("{study}.{series}.{sop}"))
        .ui(0x0020, 0x000D, &study)
        .ui(0x0020, 0x000E, &format!("{study}.{series}"))
        .ui(0x0020, 0x0052, &format!("{study}.0.1"))
        .is(0x0020, 0x0011, &series.to_string())
        .is(0x0020, 0x0013, &instance.to_string());
}

/// A classic 8-bit clip (Multi-frame Grayscale Byte SC).
pub fn mf_byte_clip(clip: u32, frames: u32, lossy: bool) -> Vec<u8> {
    mf_byte_clip_sized(clip, frames, lossy, MF_SIZE)
}

/// Cine measurement clip: a single file, `side`² × `frames` (8-bit).
pub fn mf_bench(side: usize, frames: u32) -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    dir.add(
        "bench-clip.dcm",
        &mf_byte_clip_sized(0, frames, false, (side, side)),
    )?;
    Ok(dir)
}

/// `count` separate clip files (same series), each `side`² × `frames` (8-bit). For testing the
/// catalog clip frame limit against the real limits.
#[cfg(test)]
pub fn mf_many(count: u32, side: usize, frames: u32) -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    for k in 0..count {
        dir.add(
            &format!("klip-{k}.dcm"),
            &mf_byte_clip_sized(k + 1, frames, false, (side, side)),
        )?;
    }
    Ok(dir)
}

fn mf_byte_clip_sized(clip: u32, frames: u32, lossy: bool, (w, h): (usize, usize)) -> Vec<u8> {
    let mut s = Synth::ct();
    mf_ids(&mut s, 1, &format!("9{clip}"), clip as usize);
    mf_clip(&mut s, "1.2.840.10008.5.1.4.1.1.7.2", frames);
    s.shape(h as u16, w as u16, 8, 8, 0)
        .ds(0x0028, 0x1050, "128")
        .ds(0x0028, 0x1051, "256");
    if lossy {
        s.cs(0x0028, 0x2110, "01");
    }
    let mut px = Vec::with_capacity(w * h * frames as usize);
    for f in 0..frames {
        for y in 0..h {
            for x in 0..w {
                px.push(mf8(clip, f, x, y));
            }
        }
    }
    s.pixel_ob(px);
    s.build()
}

/// Multi-frame fixture (a single study):
/// - Series 1: 3 single-frame 8-bit slices + clip A (9 frames) + clip B (8 frames, (0028,2110)=01);
///   same series UID, three separate stacks (the clips merge neither with each other nor with the
///   single frames);
/// - Series 2: a 16-bit signed MONOCHROME1 clip (Word SC, 6 frames);
/// - Series 3: a clip outside the profile (Functional Groups): not displayed, explicit note;
/// - Series 4: a classic series of 6 slices, slice 3 corrupt (pixel length mismatch) — cine error
///   and recovery.
pub fn mf() -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    let (w, h) = MF_SIZE;
    for k in 0..3usize {
        let mut s = Synth::ct();
        mf_ids(&mut s, 1, &format!("1{k}"), 10 + k);
        s.shape(h as u16, w as u16, 8, 8, 0)
            .remove(0x0028, 0x1052)
            .remove(0x0028, 0x1053)
            .ds(0x0020, 0x0032, &format!("0\\0\\{}", k * 2))
            .pixel_ob((0..w * h).map(|i| ((i % w) * 3 + k * 50) as u8).collect());
        dir.add(&format!("c-single-{k}.dcm"), &s.build())?;
    }
    dir.add("a-clip.dcm", &mf_byte_clip(0, MF_FRAMES.0, false))?;
    dir.add("b-clip.dcm", &mf_byte_clip(1, MF_FRAMES.1, true))?;
    let (ww, wh, wf) = MF_WORD;
    let mut s = Synth::ct();
    mf_ids(&mut s, 2, "20", 1);
    mf_clip(&mut s, "1.2.840.10008.5.1.4.1.1.7.3", wf);
    s.shape(wh as u16, ww as u16, 16, 16, 1)
        .cs(0x0028, 0x0004, "MONOCHROME1")
        .ds(0x0028, 0x1050, "0")
        .ds(0x0028, 0x1051, "4000");
    let mut px = Vec::new();
    for f in 0..wf {
        for y in 0..wh {
            for x in 0..ww {
                px.extend_from_slice(&mf16(f, x, y).to_le_bytes());
            }
        }
    }
    s.pixel_ow(px);
    dir.add("d-word.dcm", &s.build())?;
    let mut s = Synth::ct();
    mf_ids(&mut s, 3, "30", 1);
    mf_clip(&mut s, "1.2.840.10008.5.1.4.1.1.7.2", 4);
    s.shape(8, 8, 8, 8, 0)
        .raw(0x5200, 0x9229, "SQ", Vec::new())
        .pixel_ob(vec![7; 256]);
    dir.add("e-enhanced.dcm", &s.build())?;
    SeriesSpec {
        study: 10,
        shape: Some(mf_series_shape),
        ..SeriesSpec::axial(10, 4, MF_SERIES_SLICES, 64)
    }
    .write(&mut dir, "f-", 1)?;
    Ok(dir)
}

fn mf_series_shape(s: &mut Synth, side: usize, k: usize) {
    if k == MF_BROKEN_SLICE {
        // The declared length is shorter than a full frame: no partial image is published.
        s.pixel_ow(vec![0; side * side]);
    }
}

/// Color card (the same 12 colors as the lean-dicom tests): pure channels, black, white, mid gray,
/// saturated and mixed. 64 × 48, 16 × 16 blocks (4 × 3): blocks start at even x, so 422 pairs stay
/// inside a block.
pub const COLOR_CARD: [[u8; 3]; 12] = [
    [255, 0, 0],
    [0, 255, 0],
    [0, 0, 255],
    [0, 0, 0],
    [255, 255, 255],
    [128, 128, 128],
    [255, 128, 0],
    [0, 200, 255],
    [255, 0, 255],
    [255, 255, 0],
    [37, 91, 173],
    [250, 5, 128],
];
pub const CARD_SIZE: (usize, usize) = (64, 48);
/// Color clip (Multi-frame True Color SC, RGB): 61 × 45 × 3 = 8235 bytes per frame (odd), 8 frames.
pub const COLOR_CLIP: (usize, usize, u32) = (61, 45, 8);
/// US multi-frame YBR_FULL_422 clip: 64 × 48, 6 frames.
pub const US_CLIP: (usize, usize, u32) = (64, 48, 6);
/// Stack order in the catalog (series number).
#[cfg_attr(not(test), allow(dead_code))]
pub mod color_stack {
    pub const GRAY: usize = 0;
    pub const RGB: usize = 1;
    pub const YBR: usize = 2;
    pub const YBR422: usize = 3;
    pub const RGB_PLANAR: usize = 4;
    pub const CLIP: usize = 5;
    pub const US: usize = 6;
    pub const ICC: usize = 7;
    pub const WORD: usize = 8;
}

pub fn card_rgb(x: usize, y: usize) -> [u8; 3] {
    COLOR_CARD[(y / 16).min(2) * 4 + (x / 16).min(3)]
}

fn round_clamp(v: f64) -> u8 {
    (v + 0.5).floor().clamp(0.0, 255.0) as u8
}
/// Fixture-side (independent of production code) f64 RGB → YBR_FULL.
pub fn ybr_of(p: [u8; 3]) -> [u8; 3] {
    let (r, g, b) = (f64::from(p[0]), f64::from(p[1]), f64::from(p[2]));
    [
        round_clamp(0.299 * r + 0.587 * g + 0.114 * b),
        round_clamp(-0.168736 * r - 0.331264 * g + 0.5 * b + 128.0),
        round_clamp(0.5 * r - 0.418688 * g - 0.081312 * b + 128.0),
    ]
}
/// A separate f64 YBR_FULL → RGB reference (PS3.3 C.7.6.3.1.2).
pub fn rgb_of_ybr(q: [u8; 3]) -> [u8; 3] {
    let (y, cb, cr) = (
        f64::from(q[0]),
        f64::from(q[1]) - 128.0,
        f64::from(q[2]) - 128.0,
    );
    [
        round_clamp(y + 1.402 * cr),
        round_clamp(y - 0.344136 * cb - 0.714136 * cr),
        round_clamp(y + 1.772 * cb),
    ]
}

/// Color clip pixel: the top-left 16 × 8 block carries the frame number, and the body is
/// asymmetric.
pub fn clip_rgb(f: u32, x: usize, y: usize) -> [u8; 3] {
    if y < 8 && x < 16 {
        [(20 + 28 * f) as u8, (230 - 25 * f) as u8, 90]
    } else {
        [
            ((x * 4 + f as usize * 3) % 256) as u8,
            ((y * 5 + x) % 256) as u8,
            ((x + y * 2 + f as usize * 9) % 256) as u8,
        ]
    }
}

/// Raw pair of the US 422 clip (Y1, Y2, Cb, Cr): `x` is the even column.
pub fn us_pair(f: u32, x: usize, y: usize) -> [u8; 4] {
    let f = f as usize;
    if y < 8 && x < 16 {
        [
            (40 + 30 * f) as u8,
            (40 + 30 * f) as u8,
            110,
            (150 + 10 * f) as u8,
        ]
    } else {
        [
            ((x * 3 + y + f * 7) % 256) as u8,
            ((x * 3 + 3 + y + f * 7) % 256) as u8,
            ((x * 2 + 60) % 256) as u8,
            ((y * 4 + 70 + f * 5) % 256) as u8,
        ]
    }
}

fn color_ids(s: &mut Synth, series: u32, instance: usize) {
    let study = format!("{ROOT}.11");
    s.ui(0x0008, 0x0018, &format!("{study}.{series}.{instance}"))
        .ui(0x0020, 0x000D, &study)
        .ui(0x0020, 0x000E, &format!("{study}.{series}"))
        .ui(0x0020, 0x0052, &format!("{study}.0.1"))
        .is(0x0020, 0x0011, &series.to_string())
        .is(0x0020, 0x0013, &instance.to_string());
}

/// Common tags of a color object: 8/8/7 unsigned, 3 samples; geometry and calibration are removed.
fn color_tags(s: &mut Synth, sop: &str, (w, h): (usize, usize), photo: &str, planar: u16) {
    s.ui(0x0008, 0x0016, sop)
        .cs(0x0008, 0x0060, "OT")
        .shape(h as u16, w as u16, 8, 8, 0)
        .remove(0x0028, 0x1052)
        .remove(0x0028, 0x1053)
        .remove(0x0020, 0x0032)
        .remove(0x0020, 0x0037)
        .remove(0x0028, 0x0030)
        .cs(0x0028, 0x0004, photo)
        .us(0x0028, 0x0002, 3)
        .us(0x0028, 0x0006, planar);
}

fn card_pixels(planar: bool, f: impl Fn([u8; 3]) -> [u8; 3]) -> Vec<u8> {
    let (w, h) = CARD_SIZE;
    let px: Vec<[u8; 3]> = (0..h)
        .flat_map(|y| (0..w).map(move |x| card_rgb(x, y)))
        .map(f)
        .collect();
    if planar {
        (0..3).flat_map(|k| px.iter().map(move |p| p[k])).collect()
    } else {
        px.into_iter().flatten().collect()
    }
}

/// Color fixture (a single study, each series a single stack): 1 gray, 6 slices (a gray series
/// suitable for MPR) · 2 SC RGB planar 0 card · 3 SC YBR_FULL planar 1 card · 4 SC YBR_FULL_422
/// card · 5 SC RGB planar 1 card · 6 True Color SC RGB clip (8 frames, odd-byte frames) · 7 US
/// multi-frame YBR_FULL_422 clip (has Pixel Spacing and US regions, which are not applied) · 8 RGB
/// with an ICC profile (out of scope) · 9 16-bit RGB (out of scope).
pub fn color() -> std::io::Result<DemoDir> {
    const SC: &str = "1.2.840.10008.5.1.4.1.1.7";
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    SeriesSpec {
        study: 11,
        ..SeriesSpec::axial(11, 1, 6, 64)
    }
    .write(&mut dir, "a-", 1)?;
    let card = |series: u32, photo: &str, planar: u16, px: Vec<u8>| {
        let mut s = Synth::ct();
        color_ids(&mut s, series, 1);
        color_tags(&mut s, SC, CARD_SIZE, photo, planar);
        s.pixel_ob(px);
        s
    };
    dir.add(
        "b-rgb.dcm",
        &card(2, "RGB", 0, card_pixels(false, |p| p)).build(),
    )?;
    dir.add(
        "c-ybr.dcm",
        &card(3, "YBR_FULL", 1, card_pixels(true, ybr_of)).build(),
    )?;
    let (w, h) = CARD_SIZE;
    let mut raw422 = Vec::with_capacity(w * h * 2);
    for y in 0..h {
        for x in (0..w).step_by(2) {
            let (a, b) = (ybr_of(card_rgb(x, y)), ybr_of(card_rgb(x + 1, y)));
            // A pair within the same block: shared chroma (the source card is constant within a
            // block).
            raw422.extend_from_slice(&[a[0], b[0], a[1], a[2]]);
        }
    }
    dir.add("d-ybr422.dcm", &card(4, "YBR_FULL_422", 0, raw422).build())?;
    dir.add(
        "e-rgb-planar.dcm",
        &card(5, "RGB", 1, card_pixels(true, |p| p)).build(),
    )?;
    let (cw, ch, cf) = COLOR_CLIP;
    let mut s = Synth::ct();
    color_ids(&mut s, 6, 1);
    color_tags(&mut s, "1.2.840.10008.5.1.4.1.1.7.4", (cw, ch), "RGB", 0);
    s.is(0x0028, 0x0008, &cf.to_string())
        .raw(0x0028, 0x0009, "AT", vec![0x18, 0x00, 0x63, 0x10])
        .ds(0x0018, 0x1063, "40")
        .cs(0x0028, 0x2110, "01");
    let mut px = Vec::with_capacity(cw * ch * 3 * cf as usize);
    for f in 0..cf {
        for y in 0..ch {
            for x in 0..cw {
                px.extend_from_slice(&clip_rgb(f, x, y));
            }
        }
    }
    s.pixel_ob(px);
    dir.add("f-clip.dcm", &s.build())?;
    let (uw, uh, uf) = US_CLIP;
    let mut s = Synth::ct();
    color_ids(&mut s, 7, 1);
    color_tags(
        &mut s,
        "1.2.840.10008.5.1.4.1.1.3.1",
        (uw, uh),
        "YBR_FULL_422",
        0,
    );
    s.is(0x0028, 0x0008, &uf.to_string())
        .raw(0x0028, 0x0009, "AT", vec![0x18, 0x00, 0x63, 0x10])
        .ds(0x0018, 0x1063, "50")
        .ds(0x0028, 0x0030, "0.3\\0.3")
        .raw(0x0018, 0x6011, "SQ", Vec::new());
    let mut px = Vec::with_capacity(uw * uh * 2 * uf as usize);
    for f in 0..uf {
        for y in 0..uh {
            for x in (0..uw).step_by(2) {
                px.extend_from_slice(&us_pair(f, x, y));
            }
        }
    }
    s.pixel_ob(px);
    dir.add("g-us422.dcm", &s.build())?;
    let mut s = card(8, "RGB", 0, card_pixels(false, |p| p));
    s.raw(0x0028, 0x2000, "OB", vec![0; 16]);
    dir.add("h-icc.dcm", &s.build())?;
    let mut s = card(9, "RGB", 0, vec![0; w * h * 6]);
    s.shape(h as u16, w as u16, 16, 16, 0);
    dir.add("i-rgb16.dcm", &s.build())?;
    Ok(dir)
}

/// Color measurement clip: Multi-frame True Color SC, RGB planar 0, `side`² × `frames`.
pub fn color_bench(side: usize, frames: u32) -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    let mut s = Synth::ct();
    color_ids(&mut s, 1, 1);
    color_tags(
        &mut s,
        "1.2.840.10008.5.1.4.1.1.7.4",
        (side, side),
        "RGB",
        0,
    );
    s.is(0x0028, 0x0008, &frames.to_string())
        .raw(0x0028, 0x0009, "AT", vec![0x18, 0x00, 0x63, 0x10])
        .ds(0x0018, 0x1063, "33.33");
    let mut px = Vec::with_capacity(side * side * 3 * frames as usize);
    for f in 0..frames {
        for y in 0..side {
            for x in 0..side {
                px.extend_from_slice(&clip_rgb(f % 9, x % 61, y % 45));
            }
        }
    }
    s.pixel_ob(px);
    dir.add("bench-color.dcm", &s.build())?;
    Ok(dir)
}

/// Fake identity tokens for the audit: NONE of them may appear in the audit output. All of them are
/// invented.
#[cfg(test)]
pub const AUDIT_TOKENS: [&str; 7] = [
    "SAHTEHASTA",
    "SAHTEID",
    "SAHTEKURUM",
    "SAHTEACIKLAMA",
    "SAHTEKLASOR",
    "SAHTEDOSYA",
    "42424242",
];
/// Number of the study that carries the identity tokens (goes into the UID).
const AUDIT_STUDY: u32 = 42_424_242;

fn audit_pii(s: &mut Synth, _: usize, _: usize) {
    s.raw(0x0010, 0x0010, "PN", b"SAHTEHASTA^AHMET".to_vec())
        .lo(0x0010, 0x0020, "SAHTEID-99")
        .lo(0x0008, 0x0080, "SAHTEKURUM HASTANESI")
        .lo(0x0008, 0x103E, "SAHTEACIKLAMA SERI");
}

fn audit_pii_rle(s: &mut Synth, side: usize, k: usize) {
    rle_tags(s, side, k);
    audit_pii(s, side, k);
}

/// Mixed audit tree (root; the `SAHTEKLASOR_IKINCI` subfolder only with `--recursive`): series 1
/// native gray, 5 slices (regular stack) · series 2 RLE, 7 slices, slice 1 really corrupt (samples
/// 0/3/6 pass; a full scan catches it) · study 11 series 6 color clip (8 frames) · JPEG Extended (`.51`,
/// out of scope) · 32-bit pixels (unsupported profile) · non-DICOM text · a file truncated in the
/// middle of an identity tag · a byte copy of series 1 slice 0 (duplicate) · in the subfolder,
/// different content with the same SOP UID (identity collision; must not be merged) and a valid
/// series 3 of 3 slices. The expectations are in `tools/11a/manifest.json`.
pub fn audit() -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    let side = 64;
    let gray = SeriesSpec {
        shape: Some(audit_pii),
        ..SeriesSpec::axial(AUDIT_STUDY, 1, 5, side)
    };
    gray.write(&mut dir, "SAHTEDOSYA_", 1)?;
    SeriesSpec {
        number: 2,
        slices: 7,
        shape: Some(audit_pii_rle),
        rle: Some(Some(1)),
        ..gray
    }
    .write(&mut dir, "SAHTEDOSYA_", 1)?;
    let (cw, ch, cf) = COLOR_CLIP;
    let mut s = Synth::ct();
    color_ids(&mut s, 6, 1);
    color_tags(&mut s, "1.2.840.10008.5.1.4.1.1.7.4", (cw, ch), "RGB", 0);
    s.is(0x0028, 0x0008, &cf.to_string())
        .raw(0x0028, 0x0009, "AT", vec![0x18, 0x00, 0x63, 0x10])
        .ds(0x0018, 0x1063, "40");
    audit_pii(&mut s, 0, 0);
    let mut px = Vec::with_capacity(cw * ch * 3 * cf as usize);
    for f in 0..cf {
        for y in 0..ch {
            for x in 0..cw {
                px.extend_from_slice(&clip_rgb(f, x, y));
            }
        }
    }
    s.pixel_ob(px);
    dir.add("klip.dcm", &s.build())?;
    let study = format!("{ROOT}.{AUDIT_STUDY}");
    let mut ls = Synth::ct();
    ls.transfer_syntax("1.2.840.10008.1.2.4.51")
        .ui(0x0008, 0x0018, &format!("{study}.20.1"))
        .ui(0x0020, 0x000D, &study)
        .ui(0x0020, 0x000E, &format!("{study}.20"))
        .is(0x0020, 0x0011, "20")
        .pixel_encapsulated(vec![0xFF, 0xD8, 0xFF, 0xD9]);
    audit_pii(&mut ls, 0, 0);
    dir.add("jpeg-ls.dcm", &ls.build())?;
    let mut wide = Synth::ct();
    wide.ui(0x0008, 0x0018, &format!("{study}.21.1"))
        .ui(0x0020, 0x000D, &study)
        .ui(0x0020, 0x000E, &format!("{study}.21"))
        .is(0x0020, 0x0011, "21")
        .shape(4, 3, 32, 32, 0)
        .pixel_ob(vec![0; 4 * 3 * 4]);
    audit_pii(&mut wide, 0, 0);
    dir.add("bit32.dcm", &wide.build())?;
    dir.add("SAHTEDOSYA_notlar.txt", b"SAHTEHASTA notu; DICOM degil\r\n")?;
    let first = gray.file(0, 1);
    let at = first
        .windows(10)
        .position(|w| w == b"SAHTEHASTA")
        .expect("token");
    dir.add("kesik.dcm", &first[..at + 5])?;
    dir.add("SAHTEDOSYA_kopya.dcm", &first)?;
    dir.subdir("SAHTEKLASOR_IKINCI")?;
    dir.add(
        "SAHTEKLASOR_IKINCI/cakisan.dcm",
        &SeriesSpec { side: 128, ..gray }.file(1, 1),
    )?;
    SeriesSpec {
        number: 3,
        slices: 3,
        ..gray
    }
    .write(&mut dir, "SAHTEKLASOR_IKINCI/", 1)?;
    Ok(dir)
}

const GEOMETRY_STUDY: u32 = 31;
type ShapeFn = fn(&mut Synth, usize, usize);

fn geo_wobble_lowest(s: &mut Synth, _: usize, k: usize) {
    // The physically lowest slice (k = 5, InstanceNumber 1) is rotated in-plane by ~1e-6 rad.
    if k == 5 {
        s.ds(0x0020, 0x0037, "1\\0.000001\\0\\-0.000001\\1\\0");
    }
}
fn geo_order_mixed(s: &mut Synth, _: usize, k: usize) {
    s.is(0x0020, 0x0013, &([3, 0, 5, 1, 4, 2][k] + 1).to_string());
}
fn geo_normal_varies(s: &mut Synth, _: usize, k: usize) {
    if k == 3 {
        s.ds(0x0020, 0x0032, "-100\\-100\\-5.1");
    }
}
fn geo_inplane(s: &mut Synth, _: usize, k: usize) {
    if k == 3 {
        s.ds(0x0020, 0x0032, "-99.7\\-100\\-6");
    }
}
fn geo_gap(s: &mut Synth, _: usize, k: usize) {
    if k >= 4 {
        s.ds(
            0x0020,
            0x0032,
            &format!("-100\\-100\\{}", -2.0 * k as f64 - 2.0),
        );
    }
}
fn geo_mixed_orientation(s: &mut Synth, _: usize, k: usize) {
    if k == 3 {
        s.ds(0x0020, 0x0037, "1\\0\\0\\0\\0.984808\\0.173648");
    }
}
fn geo_localizer(s: &mut Synth, _: usize, _: usize) {
    s.cs(0x0008, 0x0008, "ORIGINAL\\PRIMARY\\LOCALIZER");
}

/// Geometry package (study 31, axial, 2 mm, 64x64; default position `z = -2k`, InstanceNumber
/// against the physical order). The expectations were computed by hand in `tools/11a/manifest.json`
/// (`geometri_*`): series 1 regular · 2 shuffled InstanceNumber · 3 an orientation difference of
/// ~1e-6 rad in the lowest slice · 4 constant in-plane shear of 0.4 mm per slice (accepted,
/// sheared) · 5 k=3 moved +0.9 mm along the normal (0.9/0.02 = 45 times the tolerance) · 6 k=3
/// moved +0.3 mm in-plane (15 times) · 7 an extra 2 mm for k>=4 (the spacing pattern is consistent
/// with a possible gap; 7 slices, 6 intervals) · 8 k=3 with an orientation about 10 degrees off · 9
/// localizer · study 11 series 40, a single RGB image. Generated data only.
pub fn geometry() -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    let base = SeriesSpec::axial(GEOMETRY_STUDY, 1, 6, 64);
    let specs: [(u32, usize, Option<ShapeFn>); 9] = [
        (1, 6, None),
        (2, 6, Some(geo_order_mixed)),
        (3, 6, Some(geo_wobble_lowest)),
        (4, 6, None),
        (5, 6, Some(geo_normal_varies)),
        (6, 6, Some(geo_inplane)),
        (7, 7, Some(geo_gap)),
        (8, 6, Some(geo_mixed_orientation)),
        (9, 3, Some(geo_localizer)),
    ];
    for (number, slices, shape) in specs {
        let place = (number == 4).then_some(([-100.0, -100.0, 0.0], [0.0, 0.4, -2.0]));
        SeriesSpec {
            number,
            slices,
            shape,
            place,
            mark_base: number as usize * 10,
            ..base
        }
        .write(&mut dir, "geo_", 1)?;
    }
    let mut s = Synth::ct();
    color_ids(&mut s, 40, 1);
    color_tags(&mut s, "1.2.840.10008.5.1.4.1.1.7", (4, 3), "RGB", 0);
    s.pixel_ob(vec![128; 4 * 3 * 3]);
    dir.add("geo_renk.dcm", &s.build())?;
    Ok(dir)
}

const SPACING_STUDY: u32 = 32;

/// Axial position `[-100, -100, -t[k]]` of display index k (top to bottom).
fn spacing_ipp(s: &mut Synth, t: &[f64], k: usize) {
    s.ds(0x0020, 0x0032, &format!("-100\\-100\\{}", -t[k]));
}
fn sp_single(s: &mut Synth, _: usize, k: usize) {
    spacing_ipp(s, &[0.0, 2.0, 4.0, 6.0, 8.0, 10.3, 12.3, 14.3], k);
}
fn sp_single_mixed(s: &mut Synth, side: usize, k: usize) {
    sp_single(s, side, k);
    s.is(
        0x0020,
        0x0013,
        &([3, 0, 7, 1, 6, 2, 5, 4][k] + 1).to_string(),
    );
}
fn sp_plateaus(s: &mut Synth, _: usize, k: usize) {
    spacing_ipp(s, &[0.0, 2.0, 4.0, 6.0, 8.0, 10.5, 13.0, 15.5, 18.0], k);
}
fn sp_alternating(s: &mut Synth, _: usize, k: usize) {
    spacing_ipp(s, &[0.0, 2.0, 5.0, 7.0, 10.0, 12.0, 15.0], k);
}
fn sp_drift(s: &mut Synth, _: usize, k: usize) {
    spacing_ipp(
        s,
        &[
            0.0, 2.008, 4.016, 6.024, 8.032, 10.024, 12.016, 14.008, 16.0,
        ],
        k,
    );
}
fn sp_few(s: &mut Synth, _: usize, k: usize) {
    spacing_ipp(s, &[0.0, 2.0, 4.0, 7.0], k);
}
fn sp_gap(s: &mut Synth, _: usize, k: usize) {
    spacing_ipp(s, &[0.0, 2.0, 4.0, 6.0, 10.0, 12.0, 14.0], k);
}
fn sp_inplane(s: &mut Synth, _: usize, k: usize) {
    if k == 3 {
        s.ds(0x0020, 0x0032, "-99.7\\-100\\-6");
    }
}
fn sp_widespread(s: &mut Synth, _: usize, k: usize) {
    spacing_ipp(s, &[0.0, 2.0, 4.2, 6.0, 8.3, 10.3, 12.0, 14.1], k);
}
fn sp_pair(s: &mut Synth, _: usize, k: usize) {
    spacing_ipp(s, &[0.0, 2.0, 4.0, 6.3, 8.0, 10.0, 12.0, 14.0], k);
}

/// Spacing package (study 32, axial, 32x32, median step m = 2 mm, step tolerance max(0.02, m*0.01)
/// = 0.02 mm). The expectations were computed by hand in `tools/11a/manifest.json` (`aralik_*`) and
/// are not produced by the classifier: 1 regular and 2 constant linear shear (accepted) · 3 a
/// single outlier step (2.3) · 4 two plateaus (2 ×4, 2.5 ×4) · 5 alternating (2, 3, ...) · 6
/// cumulative drift (2.008 ×4, 1.992 ×4; end-to-end line 2, residual 0.032) · 7 four slices (3
/// steps: not enough) · 8 a possible gap (2, 2, 2, 4, 2, 2: `missing_slices`, a single outlier +
/// multiple flag) · 9 only +0.3 mm in-plane (the normal is regular) · 10 series 3 with shuffled
/// InstanceNumber · 11 widespread (5/7 outliers) · 12 one slice moved +0.3 mm (a short / long
/// pair). Generated data only.
pub fn spacing() -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    let base = SeriesSpec::axial(SPACING_STUDY, 1, 6, 32);
    let specs: [(u32, usize, Option<ShapeFn>); 12] = [
        (1, 6, None),
        (2, 6, None),
        (3, 8, Some(sp_single)),
        (4, 9, Some(sp_plateaus)),
        (5, 7, Some(sp_alternating)),
        (6, 9, Some(sp_drift)),
        (7, 4, Some(sp_few)),
        (8, 7, Some(sp_gap)),
        (9, 6, Some(sp_inplane)),
        (10, 8, Some(sp_single_mixed)),
        (11, 8, Some(sp_widespread)),
        (12, 8, Some(sp_pair)),
    ];
    for (number, slices, shape) in specs {
        let place = (number == 2).then_some(([-100.0, -100.0, 0.0], [0.0, 0.4, -2.0]));
        SeriesSpec {
            number,
            slices,
            shape,
            place,
            mark_base: number as usize * 10,
            ..base
        }
        .write(&mut dir, "ara_", 1)?;
    }
    Ok(dir)
}

/// A smoothly varying step `1.5 + 0.015 cos(πi/38)` (cumulative drift); the position of display
/// index k is `-t_k` (top to bottom), rounded to 1e-4 mm.
fn irregular_drift(s: &mut Synth, _: usize, k: usize) {
    let mut t = 0.0f64;
    for i in 0..k {
        t += 1.5 + 0.015 * (std::f64::consts::PI * i as f64 / 38.0).cos();
        t = (t * 1e4).round() / 1e4;
    }
    s.ds(0x0020, 0x0032, &format!("-100\\-100\\{}", -t));
}
/// Varying spacing + 0.4 mm in-plane shear per slice (as with a tilted gantry).
fn irregular_shear(s: &mut Synth, _: usize, k: usize) {
    let t: f64 = (0..k).map(|i| if i % 3 == 2 { 2.0 } else { 1.5 }).sum();
    s.ds(
        0x0020,
        0x0032,
        &format!("-100\\{}\\{}", -100.0 + 0.4 * k as f64, -t),
    );
}
fn irregular_gap(s: &mut Synth, _: usize, k: usize) {
    let t = 1.5 * k as f64 + if k >= 5 { 1.5 } else { 0.0 };
    s.ds(0x0020, 0x0032, &format!("-100\\-100\\{}", -t));
}

/// Experimental MPR fixture (study 33): 1 cumulative drift 512² × 40 (opens with the experimental
/// path), 2 regular 512² × 24 (regular path), 3 a real gap 64² × 10 (`missing_slices`, closed on
/// both paths), 4 regular with shear 64² × 20 (0.4 mm per slice; regular path, independent of the
/// option), 5 varying spacing + shear 64² × 12 (closed on both paths). Generated data only.
pub fn irregular_mpr() -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    SeriesSpec {
        shape: Some(irregular_drift),
        mark_base: 10,
        ..SeriesSpec::axial(33, 1, 40, 512)
    }
    .write(&mut dir, "irr_", 1)?;
    SeriesSpec {
        mark_base: 20,
        place: Some(([-100.0, -100.0, 0.0], [0.0, 0.0, -1.5])),
        ..SeriesSpec::axial(33, 2, 24, 512)
    }
    .write(&mut dir, "irr_", 1)?;
    SeriesSpec {
        shape: Some(irregular_gap),
        mark_base: 30,
        ..SeriesSpec::axial(33, 3, 10, 64)
    }
    .write(&mut dir, "irr_", 1)?;
    SeriesSpec {
        mark_base: 40,
        place: Some(([-100.0, -100.0, 0.0], [0.0, 0.4, -1.5])),
        ..SeriesSpec::axial(33, 4, 20, 64)
    }
    .write(&mut dir, "irr_", 1)?;
    SeriesSpec {
        shape: Some(irregular_shear),
        mark_base: 50,
        ..SeriesSpec::axial(33, 5, 12, 64)
    }
    .write(&mut dir, "irr_", 1)?;
    Ok(dir)
}

fn even(v: &str) -> Vec<u8> {
    let mut b = v.as_bytes().to_vec();
    if b.len() % 2 == 1 {
        b.push(b' ');
    }
    b
}

/// Expectation for the multi-patient folder (independent of the fixture, by hand): 3 patients, 4
/// studies; the 2024 CT study of A has 3 series in different planes (axial in the root, coronal and
/// sagittal in the lower levels).
pub const PATIENTS: usize = 3;
pub const PATIENT_STUDIES: usize = 4;
/// (study number, expected series count, patient letter).
pub const PATIENT_LAYOUT: [(u32, usize, char); 4] =
    [(51, 3, 'A'), (52, 1, 'A'), (53, 1, 'B'), (54, 1, 'C')];

/// Planes with the same SeriesNumber. Study 61, number 5: under UID .5 two separate planes, coronal
/// (09:00:00.25) and axial (09:20); the different UIDs .5001 (09:10), .5002 (09:10, equal), .5004
/// (ContentDate/Time 09:05 only), .5003 (no time). Number 7: .7 (13 March 00:05) and .7001 (12
/// March 23:55, around midnight). Two unnumbered series. Study 62 number 5 (08:00) does not join
/// the group. File names and InstanceNumber are inversely related to time. The planes are told
/// apart by slice count (`PLANS`).
pub fn plans() -> std::io::Result<DemoDir> {
    fn tm(s: &mut Synth, date: &str, time: &str) {
        s.raw(0x0008, 0x0022, "DA", even(date))
            .raw(0x0008, 0x0032, "TM", even(time));
    }
    fn uid(s: &mut Synth, suffix: &str) {
        s.ui(0x0020, 0x000E, &format!("{ROOT}.61.{suffix}"));
    }
    fn coronal(s: &mut Synth, _: usize, _: usize) {
        tm(s, "20240312", "090000.25");
    }
    fn axial(s: &mut Synth, _: usize, _: usize) {
        tm(s, "20240312", "092000");
    }
    fn b(s: &mut Synth, _: usize, _: usize) {
        uid(s, "5001");
        tm(s, "20240312", "091000");
    }
    fn equal(s: &mut Synth, _: usize, _: usize) {
        uid(s, "5002");
        tm(s, "20240312", "091000");
    }
    fn none(s: &mut Synth, _: usize, _: usize) {
        uid(s, "5003");
    }
    fn content(s: &mut Synth, _: usize, _: usize) {
        uid(s, "5004");
        s.raw(0x0008, 0x0023, "DA", even("20240312"))
            .raw(0x0008, 0x0033, "TM", even("090500"));
    }
    fn late(s: &mut Synth, _: usize, _: usize) {
        tm(s, "20240313", "000500");
    }
    fn before_midnight(s: &mut Synth, _: usize, _: usize) {
        uid(s, "7001");
        tm(s, "20240312", "235500");
    }
    fn unnumbered(s: &mut Synth, _: usize, k: usize) {
        s.remove(0x0020, 0x0011);
        tm(s, "20240312", if k == 0 { "070000" } else { "070001" });
    }
    fn other(s: &mut Synth, _: usize, _: usize) {
        tm(s, "20240312", "080000");
    }
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    for d in ["koronal", "z", "a", "numarasiz", "baska"] {
        dir.subdir(d)?;
    }
    let base = |number: u32, slices: usize, shape: fn(&mut Synth, usize, usize)| SeriesSpec {
        patient: Some(["SENT-P", "YEREL", "19700101"]),
        date: Some("20240312"),
        shape: Some(shape),
        ..SeriesSpec::axial(61, number, slices, 16)
    };
    SeriesSpec {
        x: [1.0, 0.0, 0.0],
        y: [0.0, 0.0, -1.0],
        place: Some(([0.0, 0.0, 0.0], [0.0, 2.0, 0.0])),
        ..base(5, 3, coronal)
    }
    .write(&mut dir, "koronal/", 1)?;
    // Same UID, separate plane: a different FrameOfReference makes a separate candidate (stack).
    base(5, 4, axial).write(&mut dir, "a/", 9)?;
    base(5, 5, b).write(&mut dir, "z/", 2)?;
    base(5, 6, equal).write(&mut dir, "a/", 3)?;
    base(5, 2, none).write(&mut dir, "", 4)?;
    base(5, 7, content).write(&mut dir, "z/", 5)?;
    base(7, 8, late).write(&mut dir, "a/", 1)?;
    base(7, 9, before_midnight).write(&mut dir, "z/", 6)?;
    base(8, 10, unnumbered).write(&mut dir, "numarasiz/", 7)?;
    SeriesSpec {
        study: 62,
        ..base(5, 11, other)
    }
    .write(&mut dir, "baska/", 1)?;
    Ok(dir)
}

/// `plans()`: the expected card order of study 61, by slice count: acquisition order when on.
pub const PLANS_ON: [usize; 9] = [3, 7, 5, 6, 4, 2, 9, 8, 10];

/// A synthetic root with several patients and several levels. The root itself contains DICOM; paths
/// with Turkish characters and spaces; patient C has the same name as A but a different PatientID
/// (must not merge); a duplicate copy and a non-DICOM file. Subfolder names: `A`, `A/2024
/// BT/koronal`, `A/2024 BT/sagital ğüş`, `A/2025 MR`, `B/x/y/z derin`, `C aynı ad`, `kopya`.
pub fn patients() -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-hastalar")?;
    for d in [
        "A",
        "A/2024 BT",
        "A/2024 BT/koronal",
        "A/2024 BT/sagital ğüş",
        "A/2025 MR",
        "B",
        "B/x",
        "B/x/y",
        "B/x/y/z derin",
        "C aynı ad",
        "kopya",
    ] {
        dir.subdir(d)?;
    }
    let a = ["SENT-A", "YEREL", "19700101"];
    let ct = |study: u32, number: u32, slices: usize| SeriesSpec {
        patient: Some(a),
        name: Some("SENTETIK^AYNI"),
        date: Some("20240312"),
        modality: Some("CT"),
        place: Some(([0.0, 0.0, 0.0], [0.0, 0.0, 2.0])),
        ..SeriesSpec::axial(study, number, slices, 32)
    };
    ct(51, 1, 6).write(&mut dir, "", 1)?;
    SeriesSpec {
        x: [1.0, 0.0, 0.0],
        y: [0.0, 0.0, -1.0],
        place: Some(([0.0, 0.0, 0.0], [0.0, 2.0, 0.0])),
        ..ct(51, 2, 5)
    }
    .write(&mut dir, "A/2024 BT/koronal/", 1)?;
    SeriesSpec {
        x: [0.0, 1.0, 0.0],
        y: [0.0, 0.0, -1.0],
        place: Some(([0.0, 0.0, 0.0], [2.0, 0.0, 0.0])),
        ..ct(51, 3, 5)
    }
    .write(&mut dir, "A/2024 BT/sagital ğüş/", 1)?;
    SeriesSpec {
        date: Some("20250105"),
        modality: Some("MR"),
        ..ct(52, 1, 4)
    }
    .write(&mut dir, "A/2025 MR/", 1)?;
    SeriesSpec {
        patient: Some(["SENT-B", "YEREL", "19800202"]),
        name: Some("SENTETIK^BASKA"),
        date: Some("20230707"),
        ..ct(53, 1, 4)
    }
    .write(&mut dir, "B/x/y/z derin/", 1)?;
    SeriesSpec {
        patient: Some(["SENT-C", "YEREL", "19700101"]),
        date: Some("20240312"),
        ..ct(54, 1, 4)
    }
    .write(&mut dir, "C aynı ad/", 1)?;
    // Duplicate copy: one slice of 51/1 with the same content in another folder.
    dir.add("kopya/s51-1-1-00002.dcm", &ct(51, 1, 6).file(3, 1))?;
    dir.add("notlar.txt", b"DICOM olmayan dosya\n")?;
    Ok(dir)
}

/// Consecutive planes on one card. Study 63 (patient SENT-Q), SeriesNumber 2: two planes under the
/// SAME SeriesInstanceUID `.63.2` and the same FrameOfReference, "PLAN A AKSIYEL" with 12 slices
/// (10:00) and "PLAN B KORONAL" with 8 slices (10:05), with different orientation, different SOPs
/// and pixel patterns (marker bases 100 and 300). Number 3: the different UIDs `.63.3` with 5
/// slices (11:00) and `.63.3001` with 6 slices (10:30). Two unnumbered series (4 and 3 slices), and
/// a 6-frame clip under the same UID as number 2 (must stay separate). Study 64 (same patient),
/// number 2, 4 slices: another study, does not join the group. File names and InstanceNumber are
/// unrelated to time. Generated data only.
pub fn one_card() -> std::io::Result<DemoDir> {
    fn at(s: &mut Synth, time: &str, name: &str) {
        s.raw(0x0008, 0x0022, "DA", even("20240315"))
            .raw(0x0008, 0x0032, "TM", even(time))
            .lo(0x0008, 0x103E, name);
    }
    fn a(s: &mut Synth, _: usize, _: usize) {
        at(s, "100000", "PLAN A AKSIYEL");
    }
    fn b(s: &mut Synth, side: usize, k: usize) {
        // Same series UID and FrameOfReference, separate SOPs; a vertical stripe pattern in the
        // middle (diagonal in A).
        s.ui(0x0008, 0x0018, &format!("{ROOT}.63.2.7.{k}"));
        at(s, "100500", "PLAN B KORONAL");
        let mut px = pixels(300 + k, side);
        for y in side / 8..side {
            for x in 0..side {
                let hu: i32 = if (x / 4) % 2 == 0 { 300 } else { -800 };
                let at = (y * side + x) * 2;
                px[at..at + 2].copy_from_slice(&((hu + 1024) as u16).to_le_bytes());
            }
        }
        s.pixel_ow(px);
    }
    fn late(s: &mut Synth, _: usize, _: usize) {
        at(s, "110000", "UC GEC");
    }
    fn early(s: &mut Synth, _: usize, _: usize) {
        s.ui(0x0020, 0x000E, &format!("{ROOT}.63.3001"));
        at(s, "103000", "UC ERKEN");
    }
    fn bare(s: &mut Synth, _: usize, _: usize) {
        s.remove(0x0020, 0x0011);
        at(s, "090000", "NUMARASIZ");
    }
    fn other(s: &mut Synth, _: usize, _: usize) {
        at(s, "080000", "BASKA TETKIK");
    }
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    for d in ["b", "uc", "klip", "baska"] {
        dir.subdir(d)?;
    }
    let base =
        |study: u32, number: u32, slices: usize, shape: fn(&mut Synth, usize, usize)| SeriesSpec {
            patient: Some(["SENT-Q", "YEREL", "19700101"]),
            date: Some("20240315"),
            shape: Some(shape),
            mark_base: 100 * number as usize,
            ..SeriesSpec::axial(study, number, slices, 32)
        };
    SeriesSpec {
        mark_base: 100,
        ..base(63, 2, 12, a)
    }
    .write(&mut dir, "", 1)?;
    SeriesSpec {
        x: [1.0, 0.0, 0.0],
        y: [0.0, 0.0, -1.0],
        place: Some(([-100.0, -40.0, 0.0], [0.0, 2.0, 0.0])),
        mark_base: 300,
        ..base(63, 2, 8, b)
    }
    .write(&mut dir, "b/", 1)?;
    base(63, 3, 5, late).write(&mut dir, "uc/", 1)?;
    SeriesSpec {
        mark_base: 500,
        ..base(63, 3, 6, early)
    }
    .write(&mut dir, "uc/", 2)?;
    SeriesSpec {
        mark_base: 700,
        ..base(63, 8, 4, bare)
    }
    .write(&mut dir, "", 3)?;
    SeriesSpec {
        mark_base: 800,
        ..base(63, 9, 3, bare)
    }
    .write(&mut dir, "", 4)?;
    base(64, 2, 4, other).write(&mut dir, "baska/", 1)?;
    // Number 2: a clip under the same UID.
    let mut c = Synth::ct();
    let study = format!("{ROOT}.63");
    c.ui(0x0008, 0x0018, &format!("{study}.2.91"))
        .ui(0x0020, 0x000D, &study)
        .ui(0x0020, 0x000E, &format!("{study}.2"))
        .ui(0x0020, 0x0052, &format!("{study}.0.1"))
        .is(0x0020, 0x0011, "2")
        .is(0x0020, 0x0013, "99")
        .lo(0x0010, 0x0020, "SENT-Q")
        .lo(0x0010, 0x0021, "YEREL")
        .raw(0x0010, 0x0030, "DA", even("19700101"))
        .raw(0x0008, 0x0020, "DA", even("20240315"));
    mf_clip(&mut c, "1.2.840.10008.5.1.4.1.1.7.2", 6);
    let (w, h) = MF_SIZE;
    c.shape(h as u16, w as u16, 8, 8, 0)
        .ds(0x0028, 0x1050, "128")
        .ds(0x0028, 0x1051, "256");
    let mut px = Vec::with_capacity(w * h * 6);
    for f in 0..6 {
        for y in 0..h {
            for x in 0..w {
                px.push(mf8(3, f, x, y));
            }
        }
    }
    c.pixel_ob(px);
    dir.add("klip/klip-2.dcm", &c.build())?;
    Ok(dir)
}

/// `one_card()`: the expected cards of study 63 (when on), with the slice counts of the planes:
/// Series 2 (axial 12, coronal 8), the clip, Series 3 (early 6, late 5), two unnumbered.
pub const ONE_CARD_ON: [&[usize]; 5] = [&[12, 8], &[6], &[6, 5], &[4], &[3]];

/// Comparison example. `HASTA BIR` is three studies of the same person: 2023 CT (71, lesion on the
/// left of the image), 2025 CT (72, same series numbers, lesion on the right and larger) and 2025
/// MR on the same day (73). `HASTA IKI` (74): another person. `BELIRSIZ`: the same ID as SENT-K1
/// but another issuer (75) or another birth date (76), a study without identity (77), the same name
/// with another ID (78). All values are invented.
pub fn compare() -> std::io::Result<DemoDir> {
    fn body(side: usize, k: usize, at: f64, r: f64, hot: i32) -> Vec<u8> {
        let mut px = pixels(k, side);
        let n = side as f64;
        for y in side / 8..side {
            for x in 0..side {
                let (u, v) = ((x as f64 + 0.5) / n, (y as f64 + 0.5) / n);
                let inside = |cx: f64, cy: f64, a: f64, b: f64| {
                    ((u - cx) / a).powi(2) + ((v - cy) / b).powi(2) < 1.0
                };
                let mid = 1.0 - (k as f64 - 6.0).abs() / 14.0;
                let hu: i32 = if inside(at, 0.5, r, r) {
                    hot
                } else if inside(0.5, 0.86, 0.06, 0.06) {
                    600
                } else if inside(0.32, 0.5, 0.14 * mid, 0.22 * mid)
                    || inside(0.68, 0.5, 0.14 * mid, 0.22 * mid)
                {
                    -800
                } else if inside(0.5, 0.55, 0.44, 0.38) {
                    40
                } else {
                    -1000
                };
                let i = (y * side + x) * 2;
                px[i..i + 2].copy_from_slice(&((hu + 1024) as u16).to_le_bytes());
            }
        }
        px
    }
    fn header(s: &mut Synth, time: &str, note: &str) {
        s.raw(0x0008, 0x0030, "TM", even(time))
            .lo(0x0008, 0x1030, note);
    }
    fn old(s: &mut Synth, side: usize, k: usize) {
        header(s, "101500", "TORAKS BT (ESKI)");
        s.pixel_ow(body(side, k, 0.36, 0.05, 300));
    }
    fn new(s: &mut Synth, side: usize, k: usize) {
        header(s, "090500", "TORAKS BT (YENI)");
        s.pixel_ow(body(side, k, 0.64, 0.09, 300));
    }
    fn mr(s: &mut Synth, side: usize, k: usize) {
        header(s, "143000", "TORAKS MR");
        s.pixel_ow(body(side, k, 0.5, 0.12, 180));
    }
    fn nameless(s: &mut Synth, _: usize, _: usize) {
        s.remove(0x0010, 0x0020).remove(0x0010, 0x0021);
    }
    let mut dir = DemoDir::empty("lean-viewer-karsilastirma")?;
    let one = ["SENT-K1", "YEREL", "19650315"];
    let ct = |study: u32, number: u32, slices: usize| SeriesSpec {
        patient: Some(one),
        name: Some("ORNEK^BIR"),
        date: Some("20230310"),
        modality: Some("CT"),
        place: Some(([0.0, 0.0, 0.0], [0.0, 0.0, 2.0])),
        ..SeriesSpec::axial(study, number, slices, 128)
    };
    for d in [
        "HASTA BIR",
        "HASTA BIR/2023 BT",
        "HASTA BIR/2025 BT",
        "HASTA BIR/2025 MR",
        "HASTA IKI",
        "BELIRSIZ",
    ] {
        dir.subdir(d)?;
    }
    for (number, slices) in [(1, 14), (2, 9)] {
        SeriesSpec {
            shape: Some(old),
            ..ct(71, number, slices)
        }
        .write(&mut dir, "HASTA BIR/2023 BT/", 1)?;
        SeriesSpec {
            date: Some("20250110"),
            shape: Some(new),
            ..ct(72, number, slices + 2)
        }
        .write(&mut dir, "HASTA BIR/2025 BT/", 1)?;
    }
    SeriesSpec {
        date: Some("20250110"),
        modality: Some("MR"),
        shape: Some(mr),
        ..ct(73, 1, 10)
    }
    .write(&mut dir, "HASTA BIR/2025 MR/", 1)?;
    SeriesSpec {
        patient: Some(["SENT-K2", "YEREL", "19800202"]),
        name: Some("ORNEK^IKI"),
        date: Some("20240505"),
        shape: Some(mr),
        ..ct(74, 1, 10)
    }
    .write(&mut dir, "HASTA IKI/", 1)?;
    for (study, patient) in [
        (75, ["SENT-K1", "BASKA", "19650315"]),
        (76, ["SENT-K1", "YEREL", "19660315"]),
        (78, ["SENT-K9", "YEREL", "19650315"]),
    ] {
        SeriesSpec {
            patient: Some(patient),
            ..ct(study, 1, 3)
        }
        .write(&mut dir, "BELIRSIZ/", 1)?;
    }
    SeriesSpec {
        shape: Some(nameless),
        ..ct(77, 1, 3)
    }
    .write(&mut dir, "BELIRSIZ/", 1)?;
    Ok(dir)
}

/// 3×5 digits (row by row; the top row is the three most significant bits).
const DIGITS: [u16; 10] = [
    0b111_101_101_101_111,
    0b010_110_010_010_111,
    0b111_001_111_100_111,
    0b111_001_111_001_111,
    0b101_101_111_001_001,
    0b111_100_111_001_111,
    0b111_100_111_101_111,
    0b111_001_001_001_001,
    0b111_101_111_101_111,
    0b111_101_111_001_111,
];

/// The index is written over the slice in large digits: visible evidence of the order in the grid.
/// The corner markers (`read_mark`) carry `mark + k`.
fn numbered(side: usize, mark: usize, k: usize) -> Vec<u8> {
    let mut px = pixels(mark + k, side);
    let text = (k + 1).to_string().into_bytes();
    let u = side / 16;
    let left = side / 2 - text.len() * 2 * u;
    for y in side / 8..side {
        for x in 0..side {
            let (cx, cy) = (x as f64 / side as f64 - 0.5, y as f64 / side as f64 - 0.58);
            let mut hu: i32 = if (cx / 0.44).powi(2) + (cy / 0.36).powi(2) < 1.0 {
                40
            } else {
                -1000
            };
            let top = side * 58 / 100 - 5 * u / 2;
            if x >= left && y >= top && y < top + 5 * u {
                let (col, row) = ((x - left) / u, (y - top) / u);
                if let Some(d) = text.get(col / 4)
                    && col % 4 < 3
                    && DIGITS[usize::from(d - b'0')] >> (14 - (row * 3 + col % 4)) & 1 == 1
                {
                    hu = 300;
                }
            }
            let i = (y * side + x) * 2;
            px[i..i + 2].copy_from_slice(&((hu + 1024) as u16).to_le_bytes());
        }
    }
    px
}

/// Side length of the angiography clip (pixels).
pub const ANGIO_SIDE: usize = 128;

/// The 8-bit pixel of a clip frame. The two top-left blocks are numeric markers: `20 + 8·frame` and
/// `20 + 20·letter`; in the middle the same information is readable by eye as a capital letter and
/// the 1-based frame number.
pub fn angio_pixels(letter: usize, f: usize) -> Vec<u8> {
    const LETTERS: [u16; 10] = [
        0b010_101_111_101_101,
        0b110_101_110_101_110,
        0b111_100_100_100_111,
        0b110_101_101_101_110,
        0b111_100_110_100_111,
        0b111_100_110_100_100,
        0b111_100_101_101_111,
        0b101_101_111_101_101,
        0b111_010_010_010_111,
        0b001_001_001_101_111,
    ];
    let side = ANGIO_SIDE;
    let mut glyphs = vec![LETTERS[letter], 0];
    for d in (f + 1).to_string().bytes() {
        glyphs.push(DIGITS[usize::from(d - b'0')]);
    }
    let u = 6;
    let (left, top) = (side / 2 - glyphs.len() * 2 * u, side / 2 - 5 * u / 2);
    let mut px = Vec::with_capacity(side * side);
    for y in 0..side {
        for x in 0..side {
            // A dark band that resembles a vessel and advances with the frame; the body has a
            // different brightness per clip.
            let wave = side as f64 * 0.78 + 8.0 * ((x + 4 * f) as f64 / 14.0).sin();
            let body = 150 - 25 * (letter % 2) + x / 8;
            let mut v = if (y as f64 - wave).abs() < 4.0 {
                60
            } else {
                body
            };
            if y < 8 && x < 8 {
                v = 20 + 8 * f;
            } else if y < 8 && x < 16 {
                v = 20 + 20 * letter;
            } else if x >= left && y >= top && y < top + 5 * u {
                let (col, row) = ((x - left) / u, (y - top) / u);
                if let Some(g) = glyphs.get(col / 4)
                    && col % 4 < 3
                    && g >> (14 - (row * 3 + col % 4)) & 1 == 1
                {
                    v = 20;
                }
            }
            px.push(v as u8);
        }
    }
    px
}

struct AngioClip {
    patient: &'static str,
    study: u32,
    date: &'static str,
    number: u32,
    /// Series UID suffix; the same suffix means the same SeriesInstanceUID.
    uid: u32,
    letter: usize,
    frames: usize,
    name: Option<&'static str>,
    time: &'static str,
    inverted: bool,
}

impl AngioClip {
    fn build(&self) -> Vec<u8> {
        let study = format!("{ROOT}.{}", self.study);
        let mut s = Synth::ct();
        mf_clip(&mut s, "1.2.840.10008.5.1.4.1.1.12.1", self.frames as u32);
        s.cs(0x0008, 0x0060, "XA")
            .ui(
                0x0008,
                0x0018,
                &format!("{study}.{}.{}", self.uid, 900 + self.letter),
            )
            .ui(0x0020, 0x000D, &study)
            .ui(0x0020, 0x000E, &format!("{study}.{}", self.uid))
            .remove(0x0020, 0x0052)
            .is(0x0020, 0x0011, &self.number.to_string())
            .is(0x0020, 0x0013, &(self.letter + 1).to_string())
            .lo(0x0010, 0x0020, self.patient)
            .lo(0x0010, 0x0021, "YEREL")
            .raw(0x0010, 0x0030, "DA", even("19600101"))
            .raw(0x0010, 0x0010, "PN", even("ORNEK^ANJIYO"))
            .raw(0x0008, 0x0020, "DA", even(self.date))
            .raw(0x0008, 0x0022, "DA", even(self.date))
            .raw(0x0008, 0x0032, "TM", even(self.time));
        match self.name {
            Some(n) => s.lo(0x0008, 0x103E, n),
            None => s.remove(0x0008, 0x103E),
        };
        s.shape(ANGIO_SIDE as u16, ANGIO_SIDE as u16, 8, 8, 0)
            .ds(0x0028, 0x1050, "110")
            .ds(0x0028, 0x1051, "220");
        if self.inverted {
            s.cs(0x0028, 0x0004, "MONOCHROME1");
        }
        s.pixel_ob(
            (0..self.frames)
                .flat_map(|f| angio_pixels(self.letter, f))
                .collect(),
        );
        s.build()
    }
}

/// Angiography clips (XA, 8-bit, synthetic). Study 91 (SENT-X1): Series 5 A and B (25 frames each,
/// separate SeriesInstanceUID, different names) and 4 static CT slices with the same number; Series
/// 6 C and D (25 and 12 frames, the SAME SeriesInstanceUID, different names, D is MONOCHROME1);
/// Series 7 E (a single clip, 10 frames); Series 8 F, G, H (unnamed, 8 frames each); Series 9
/// static, 20 slices. Study 92 (same person, another date) and 93 (another person): one clip each
/// in Series 5 (I, J), which must not join the group. Letter and frame number are in the pixels.
pub fn angio() -> std::io::Result<DemoDir> {
    fn still(s: &mut Synth, side: usize, k: usize) {
        s.ui(0x0020, 0x000E, &format!("{ROOT}.91.5500"))
            .raw(0x0008, 0x0032, "TM", even("095000"))
            .lo(0x0008, 0x103E, "DURAGAN KESITLER");
        s.pixel_ow(numbered(side, 100, k));
    }
    fn slices(s: &mut Synth, side: usize, k: usize) {
        s.lo(0x0008, 0x103E, "TORAKS AKSIYEL");
        s.pixel_ow(numbered(side, 200, k));
    }
    let mut dir = DemoDir::empty("lean-viewer-anjiyo")?;
    for d in [
        "KISI BIR",
        "KISI BIR/2024 ANJIYO",
        "KISI BIR/2025 KONTROL",
        "KISI IKI",
    ] {
        dir.subdir(d)?;
    }
    let one = "KISI BIR/2024 ANJIYO/";
    let clip = |number, uid, letter, frames, name, time| AngioClip {
        patient: "SENT-X1",
        study: 91,
        date: "20240415",
        number,
        uid,
        letter,
        frames,
        name,
        time,
        inverted: false,
    };
    let list = [
        clip(5, 5, 0, 25, Some("AORTA ARKI HAM"), "100000"),
        clip(5, 5001, 1, 25, Some("AORTA ARKI KEMIK BASKILI"), "100030"),
        clip(6, 6, 2, 25, Some("SAG KAROTIS HAM"), "101000"),
        AngioClip {
            inverted: true,
            ..clip(6, 6, 3, 12, Some("SAG KAROTIS KISA"), "101030")
        },
        clip(7, 7, 4, 10, Some("TEK KLIP"), "102000"),
        clip(8, 8, 5, 8, None, "103000"),
        clip(8, 8001, 6, 8, None, "103010"),
        clip(8, 8002, 7, 8, None, "103020"),
    ];
    for c in &list {
        dir.add(
            &format!(
                "{one}seri{}-{}.dcm",
                c.number,
                (b'A' + c.letter as u8) as char
            ),
            &c.build(),
        )?;
    }
    dir.add(
        "KISI BIR/2025 KONTROL/seri5-I.dcm",
        &AngioClip {
            study: 92,
            date: "20250420",
            ..clip(5, 5, 8, 25, Some("KONTROL"), "090000")
        }
        .build(),
    )?;
    dir.add(
        "KISI IKI/seri5-J.dcm",
        &AngioClip {
            patient: "SENT-X2",
            study: 93,
            ..clip(5, 5, 9, 25, Some("BASKA KISI"), "080000")
        }
        .build(),
    )?;
    let base = |number, slices: usize, shape: fn(&mut Synth, usize, usize)| SeriesSpec {
        patient: Some(["SENT-X1", "YEREL", "19600101"]),
        name: Some("ORNEK^ANJIYO"),
        date: Some("20240415"),
        modality: Some("CT"),
        place: Some(([0.0, 0.0, 0.0], [0.0, 0.0, -2.0])),
        shape: Some(shape),
        ..SeriesSpec::axial(91, number, slices, 128)
    };
    base(5, 4, still).write(&mut dir, one, 1)?;
    base(9, 20, slices).write(&mut dir, one, 1)?;
    Ok(dir)
}

/// `sheets()`: the mA value of slice `k` in the CT series; slice 7 has no such field.
pub fn sheet_ma(k: usize) -> Option<usize> {
    (k != 7).then_some(100 + 10 * k)
}
/// TE in the MR series; the field is absent in slice 4.
pub fn sheet_te(k: usize) -> Option<usize> {
    (k != 4).then_some(10 + k)
}

/// Tiled slices and the plane tree. `HASTA BIR`: 2024 CT (81): Series 1 (20 slices; mA varies from
/// slice to slice, missing in the 7th, mAs 0 in the 3rd), Series 5 (axial 12 and coronal 10, two
/// planes), Series 6 (two frames each at the same four positions: phases); 2025 MR (82): Series 1
/// (10 slices; TE varies, missing in the 4th, b = 0). `HASTA IKI` (83): Series 1 (9 slices) and
/// again a two-plane Series 5. Invented values only.
pub fn sheets() -> std::io::Result<DemoDir> {
    fn at(s: &mut Synth, time: &str, name: &str) {
        s.raw(0x0008, 0x0032, "TM", even(time))
            .lo(0x0008, 0x103E, name);
    }
    fn ct(s: &mut Synth, side: usize, k: usize) {
        at(s, "101500", "TORAKS AKSIYEL");
        s.pixel_ow(numbered(side, 100, k))
            .remove(0x0018, 0x1151)
            .remove(0x0018, 0x1152)
            .is(0x0018, 0x1150, "500")
            .ds(0x0018, 0x9311, "0.984")
            .ds(0x0018, 0x9345, "7.25");
        if let Some(ma) = sheet_ma(k) {
            s.is(0x0018, 0x1151, &ma.to_string());
        }
        s.is(0x0018, 0x1152, if k == 3 { "0" } else { "180" });
    }
    fn plan_a(s: &mut Synth, side: usize, k: usize) {
        at(s, "102000", "BOYUN AKSIYEL PLAN");
        s.pixel_ow(numbered(side, 200, k));
    }
    fn plan_b(s: &mut Synth, side: usize, k: usize) {
        s.ui(0x0020, 0x000E, &format!("{ROOT}.81.5001"));
        at(s, "102500", "BOYUN IKINCI PLAN");
        s.pixel_ow(numbered(side, 300, k));
    }
    fn phases(s: &mut Synth, side: usize, k: usize) {
        at(s, "103000", "DINAMIK");
        s.ds(0x0020, 0x0032, &format!("0\\0\\-{}", 2 * (k / 2)));
        s.pixel_ow(numbered(side, 600, k));
    }
    fn mr(s: &mut Synth, side: usize, k: usize) {
        at(s, "143000", "T1 AKSIYEL");
        s.pixel_ow(numbered(side, 400, k))
            .remove(0x0018, 0x0081)
            .ds(0x0018, 0x9087, "0");
        if let Some(te) = sheet_te(k) {
            s.ds(0x0018, 0x0081, &te.to_string());
        }
    }
    fn other(s: &mut Synth, side: usize, k: usize) {
        at(s, "090000", "KRANYUM");
        s.pixel_ow(numbered(side, 500, k));
    }
    fn other_b(s: &mut Synth, side: usize, k: usize) {
        s.ui(0x0020, 0x000E, &format!("{ROOT}.83.5001"));
        at(s, "093000", "KRANYUM IKINCI");
        s.pixel_ow(numbered(side, 700, k));
    }
    let mut dir = DemoDir::empty("lean-viewer-ardisik")?;
    for d in [
        "HASTA BIR",
        "HASTA BIR/2024 BT",
        "HASTA BIR/2025 MR",
        "HASTA IKI",
    ] {
        dir.subdir(d)?;
    }
    let base =
        |study: u32, number: u32, slices: usize, shape: fn(&mut Synth, usize, usize)| SeriesSpec {
            patient: Some(["SENT-S1", "YEREL", "19700101"]),
            name: Some("ARDISIK^BIR"),
            date: Some("20240312"),
            modality: Some("CT"),
            place: Some(([0.0, 0.0, 0.0], [0.0, 0.0, -2.0])),
            shape: Some(shape),
            ..SeriesSpec::axial(study, number, slices, 128)
        };
    let (bt, coronal) = (
        "HASTA BIR/2024 BT/",
        ([1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 2.0, 0.0]),
    );
    base(81, 1, 20, ct).write(&mut dir, bt, 1)?;
    base(81, 5, 12, plan_a).write(&mut dir, bt, 1)?;
    SeriesSpec {
        x: coronal.0,
        y: coronal.1,
        place: Some(([0.0, 0.0, 0.0], coronal.2)),
        ..base(81, 5, 10, plan_b)
    }
    .write(&mut dir, bt, 2)?;
    base(81, 6, 8, phases).write(&mut dir, bt, 1)?;
    SeriesSpec {
        date: Some("20250110"),
        modality: Some("MR"),
        ..base(82, 1, 10, mr)
    }
    .write(&mut dir, "HASTA BIR/2025 MR/", 1)?;
    for (number, slices, shape, uid) in [
        (1, 9, other as fn(&mut Synth, usize, usize), 1),
        (5, 4, other, 1),
        (5, 6, other_b, 2),
    ] {
        SeriesSpec {
            patient: Some(["SENT-S2", "YEREL", "19800202"]),
            name: Some("ARDISIK^IKI"),
            date: Some("20240505"),
            ..base(83, number, slices, shape)
        }
        .write(&mut dir, "HASTA IKI/", uid)?;
    }
    Ok(dir)
}

/// A named fixture; `None` for an unknown name.
pub fn by_name(name: &str) -> Option<std::io::Result<DemoDir>> {
    Some(match name {
        "matrix" => matrix(),
        "conflict" => conflict(),
        "mpr" => mpr(),
        "p57" => p57(),
        "p50" => p50(),
        "mf" => mf(),
        // The names after `|` are those of earlier versions; scripts still pass them.
        "color" | "renk" => color(),
        "codec" => codec::codec(),
        // Cinematic Render trial (synthetic chest CT + a small MR).
        "chest" | "toraks" => crate::cinematic::check::chest(256, 236),
        "volumetry" => crate::volumetry::demo::studies(),
        "audit" | "denetim" => audit(),
        "geometry" | "geometri" => geometry(),
        "spacing" | "aralik" => spacing(),
        "patients" | "hastalar" => patients(),
        "planes" | "planlar" => plans(),
        "one-card" | "tek-kart" => one_card(),
        "compare" | "karsilastirma" => compare(),
        "tiled" | "ardisik" => sheets(),
        "angio" | "anjiyo" => angio(),
        "muscle" | "kas" => muscles(256, 160),
        "irregular-mpr" | "duzensiz-mpr" => irregular_mpr(),
        "long100" => bulk(1, 100),
        "long1000" => bulk(1, 1000),
        "short100" => bulk(20, 5),
        "short1000" => bulk(200, 5),
        _ => return None,
    })
}

/// The slice count is passed on to `anatomy_shape` (`SeriesSpec::shape` cannot capture).
static ANATOMY_SLICES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
/// Field of view and length of the phantom, mm.
const ANATOMY_FOV: f64 = 256.0;
const ANATOMY_LENGTH: f64 = 270.0;

fn segment(p: [f64; 3], a: [f64; 3], b: [f64; 3]) -> f64 {
    let ab: [f64; 3] = std::array::from_fn(|i| b[i] - a[i]);
    let ap: [f64; 3] = std::array::from_fn(|i| p[i] - a[i]);
    let dot = |u: [f64; 3], v: [f64; 3]| u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
    let t = (dot(ap, ab) / dot(ab, ab)).clamp(0.0, 1.0);
    let d: [f64; 3] = std::array::from_fn(|i| ap[i] - t * ab[i]);
    dot(d, d).sqrt()
}

/// Synthetic torso: HU value; `None` is outside the scan field (padding). `x` toward the patient's
/// left, `y` toward the back, `z` toward the head, mm. Not a diagnostic image; only a 3D test
/// object.
pub fn anatomy_hu(x: f64, y: f64, z: f64) -> Option<i32> {
    if x.hypot(y) > 125.0 {
        return None;
    }
    let p = [x, y, z];
    let ball = |c: [f64; 3], r: [f64; 3]| -> f64 {
        (0..3).map(|i| ((p[i] - c[i]) / r[i]).powi(2)).sum::<f64>()
    };
    // Left marker: a dense "L"-shaped bar on the patient's left (+x).
    if (112.0..120.0).contains(&x) && y.abs() < 4.0 {
        let stem = (190.0..222.0).contains(&z) && x < 115.0;
        let foot = (190.0..196.0).contains(&z);
        if stem || foot {
            return Some(1500);
        }
    }
    // Aorta: up from the heart, arching to the back, the descending aorta, the iliac bifurcation.
    let mut vessel = segment(p, [12.0, -20.0, 150.0], [13.0, -20.0, 195.0]) - 11.0;
    let (ry, rz) = (y - 1.0, z - 195.0);
    if rz >= 0.0 {
        vessel = vessel.min((x - 13.0).hypot(ry.hypot(rz) - 21.0) - 10.0);
    }
    vessel = vessel
        .min(segment(p, [13.0, 22.0, 195.0], [12.0, 22.0, 45.0]) - 10.0)
        .min(segment(p, [12.0, 22.0, 45.0], [42.0, 4.0, 2.0]) - 7.0)
        .min(segment(p, [12.0, 22.0, 45.0], [-30.0, 4.0, 2.0]) - 7.0)
        // Head and neck branches and the renal arteries.
        .min(segment(p, [13.0, -12.0, 213.0], [26.0, -10.0, 266.0]) - 4.5)
        .min(segment(p, [13.0, -2.0, 216.0], [-22.0, -8.0, 266.0]) - 4.5)
        .min(segment(p, [13.0, 22.0, 82.0], [44.0, 30.0, 76.0]) - 3.5)
        .min(segment(p, [13.0, 22.0, 80.0], [-44.0, 30.0, 72.0]) - 3.5);
    if vessel <= 0.0 {
        return Some(350);
    }
    // Spine: vertebrae 28 mm apart, discs, canal and processes.
    let r = x.hypot(y - 45.0);
    let in_body = (z % 28.0) < 22.0;
    if r < 17.0 && (20.0..262.0).contains(&z) {
        return Some(match in_body {
            true if r > 14.0 || (z % 28.0) < 2.5 || (z % 28.0) > 19.5 => 900,
            true => 350,
            false => 90,
        });
    }
    if in_body && (20.0..262.0).contains(&z) {
        let zc = (z % 28.0) - 11.0;
        let spinous = segment([x, y, zc], [0.0, 58.0, 0.0], [0.0, 76.0, -7.0]) < 4.0;
        let transverse = segment([x.abs(), y, zc], [10.0, 52.0, 0.0], [28.0, 56.0, 0.0]) < 3.5;
        let arch = (x.hypot(y - 60.0) - 8.0).abs() < 2.5 && zc.abs() < 7.0;
        if spinous || transverse || arch {
            return Some(700);
        }
    }
    // Ribs: elliptical rings that slope down toward the front; the sternum in front.
    let ring = ((x / 90.0).hypot(y / 66.0) - 1.0) * 74.0;
    if ring.abs() < 4.0 && !(y < 0.0 && x.abs() < 22.0) {
        for n in 0..7 {
            let at = 108.0 + 22.0 * f64::from(n) + 20.0 * (y / 66.0);
            if (z - at).abs() < 4.5 {
                return Some(650);
            }
        }
    }
    if x.abs() < 14.0 && (-69.0..-60.0).contains(&y) && (112.0..228.0).contains(&z) {
        return Some(550);
    }
    // Iliac wings.
    let wing = ball([x.signum() * 56.0, 18.0, 30.0], [34.0, 30.0, 40.0]);
    if (0.72..1.0).contains(&wing) && x.abs() > 34.0 && z > 8.0 {
        return Some(750);
    }
    if ball([14.0, -24.0, 138.0], [34.0, 28.0, 32.0]) <= 1.0 {
        return Some(180);
    }
    if ball([x.signum() * 45.0, 30.0, 74.0], [17.0, 13.0, 28.0]) <= 1.0 {
        return Some(160);
    }
    // Three spheres of different density on the right side.
    for (c, hu) in [
        ([-58.0, -30.0, 100.0], 100),
        ([-55.0, -28.0, 70.0], 250),
        ([-50.0, -34.0, 42.0], 500),
    ] {
        if ball(c, [11.0; 3]) <= 1.0 {
            return Some(hu);
        }
    }
    let body = (x / 106.0).hypot(y / 84.0);
    if body > 1.0 {
        return Some(-1000);
    }
    // 11E: trachea and main bronchi (air inside the body) for the airway surface.
    let airway = (segment(p, [-14.0, -8.0, 160.0], [-14.0, -8.0, 262.0]) - 7.0)
        .min(segment(p, [-14.0, -8.0, 160.0], [-40.0, -6.0, 138.0]) - 4.0)
        .min(segment(p, [-14.0, -8.0, 160.0], [24.0, -6.0, 142.0]) - 4.0);
    if airway <= 0.0 {
        return Some(-1000);
    }
    if ball([x.signum() * 46.0, -6.0, 176.0], [33.0, 46.0, 72.0]) <= 1.0 {
        return Some(-750);
    }
    // 11E: a thin skin over the fat layer.
    Some(if body > 0.975 {
        40
    } else if body > 0.92 {
        -90
    } else {
        40
    })
}

/// 12A.8: the 3D harness opens the skeleton phantom ([`skeleton_hu`]) instead of [`anatomy_hu`].
pub static SKELETON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Partial-volume coverage of a structure at signed distance `d` (mm, negative inside): a
/// linear edge 0.9 mm wide, like a CT point spread.
fn coverage(d: f64) -> f64 {
    (0.5 - d / 0.9).clamp(0.0, 1.0)
}

/// Puts a bone over `hu`: outer surface at signed distance `d`, cortex `cortex` HU `t` mm thick,
/// inside `inner` HU.
fn bone_over(hu: f64, d: f64, t: f64, cortex: f64, inner: f64) -> f64 {
    let outer = coverage(d);
    if outer <= 0.0 {
        return hu;
    }
    let core = coverage(d + t);
    hu * (1.0 - outer) + cortex * (outer - core) + inner * core
}

/// Uniform noise in [-1, 1] of a point (deterministic).
fn noise(x: f64, y: f64, z: f64) -> f64 {
    let q = |v: f64| (v * 100.0).round() as i64 as u64;
    let mut h = q(x).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ q(y).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ q(z).wrapping_mul(0x1656_67B1_9E37_79F9);
    h ^= h >> 29;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 32;
    (h >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
}

/// 12A.8: synthetic skeleton for the bone surface (not a diagnostic image): partial volume at
/// every edge and ±35 HU noise; thin, partly weak cortices over trabecular insides near the
/// classic 220 HU threshold (humeral heads, ribs, vertebral bodies), a 2 mm rib fracture gap, a
/// 7 mm opening in the left scapula, femoral heads 2.5 mm from their sockets, and a
/// contrast-filled aorta of 260 HU (not bone). `x` to the patient's left, `y` posterior, `z`
/// cranial, mm.
pub fn skeleton_hu(x: f64, y: f64, z: f64) -> Option<i32> {
    if x.hypot(y) > 125.0 {
        return None;
    }
    let p = [x, y, z];
    let body = (x / 116.0).hypot(y / 88.0);
    let arm = |sx: f64| (x - sx * 106.0).hypot(y - 10.0) < 30.0 && z > 110.0;
    let mut hu: f64 = if body <= 1.0 || arm(1.0) || arm(-1.0) {
        if body > 0.97 || body < 0.9 {
            40.0
        } else {
            -90.0
        }
    } else {
        -1000.0
    };
    // Lungs.
    for sx in [-1.0, 1.0] {
        let q = ((x - sx * 52.0) / 38.0)
            .hypot(y / 52.0)
            .hypot((z - 185.0) / 60.0);
        if q < 1.0 {
            hu = -820.0;
        }
    }
    // Aorta with contrast, a small calcification in its wall.
    if (x - 10.0).hypot(y - 15.0) < 11.0 && (20.0..240.0).contains(&z) {
        hu = 260.0;
    }
    let speck = ((x - 20.5).powi(2) + (y - 15.0).powi(2) + (z - 120.0).powi(2)).sqrt() - 1.5;
    hu = bone_over(hu, speck, 9.0, 450.0, 450.0);
    // Spine: bodies (thin cortex, trabecular inside), discs, arches and processes.
    if (5.0..255.0).contains(&z) {
        let zc = z.rem_euclid(26.0);
        let radial = x.hypot(y - 42.0) - 15.0;
        if radial < 2.0 {
            let d = radial.max((zc - 13.0).abs() - 10.0);
            if !(3.0..23.0).contains(&zc) && radial < 0.0 {
                hu = 85.0;
            }
            hu = bone_over(hu, d, 1.0, 700.0, 200.0);
        }
        if y > 45.0 && y < 100.0 && x.abs() < 40.0 {
            let arch = ((x.hypot(y - 64.0) - 10.0).abs() - 2.2).max((zc - 13.0).abs() - 7.0);
            let zz = [x, y, zc];
            let spinous = segment(zz, [0.0, 72.0, 13.0], [0.0, 92.0, 5.0]) - 3.5;
            let processes = (segment([x.abs(), y, zc], [8.0, 56.0, 13.0], [30.0, 60.0, 13.0])
                - 3.2)
                .min(spinous)
                .min(arch);
            hu = bone_over(hu, processes, 1.2, 650.0, 220.0);
        }
    }
    // Ribs: elliptic arcs, lower in front; the cortex thins along each rib. Rib 6 on the left
    // has a 2 mm fracture gap.
    let q = (x / 98.0).hypot((y - 8.0) / 74.0);
    let radial = (q - 1.0) * 86.0;
    if radial.abs() < 8.0
        && (100.0..260.0).contains(&z)
        && y < 54.0
        && !(y < -45.0 && x.abs() < 30.0)
    {
        let phi = (y - 8.0).atan2(x);
        for n in 0..11 {
            let centre = 128.0 + 11.5 * f64::from(n) - 9.0 * (1.0 - (y - 8.0) / 74.0);
            let dz = z - centre;
            if dz.abs() > 8.0 {
                continue;
            }
            if n == 5 && x > 0.0 && ((phi + 2.3).abs() * 86.0) < 1.0 {
                continue;
            }
            let d = ((radial / 3.2).hypot(dz / 5.5) - 1.0) * 3.2;
            let t = 0.45 + 0.45 * (0.5 + 0.5 * (phi * 7.0 + f64::from(n)).sin());
            hu = bone_over(hu, d, t, 560.0, 140.0);
        }
    }
    // Sternum.
    if (130.0..245.0).contains(&z) && y < -60.0 {
        let d = (x.abs() - 15.0)
            .max((y + 73.0).abs() - 7.0)
            .max((z - 188.0).abs() - 48.0);
        hu = bone_over(hu, d, 0.8, 600.0, 190.0);
    }
    // Clavicles.
    if z > 225.0 {
        for sx in [-1.0, 1.0] {
            let d = segment(p, [sx * 14.0, -70.0, 240.0], [sx * 55.0, -62.0, 247.0]).min(segment(
                p,
                [sx * 55.0, -62.0, 247.0],
                [sx * 96.0, -22.0, 252.0],
            )) - 6.0;
            hu = bone_over(hu, d, 1.4, 850.0, 230.0);
        }
    }
    // Scapulae: thin curved plates behind the ribs; a 7 mm opening on the left.
    if (160.0..252.0).contains(&z) && y > 55.0 {
        let ax = x.abs();
        let plate = 74.0 + 0.006 * (ax - 78.0).powi(2);
        let mut d = ((y - plate).abs() - 1.3)
            .max((ax - 79.0).abs() - 31.0)
            .max((z - 206.0).abs() - 42.0);
        if x > 0.0 {
            d = d.max(3.5 - (x - 78.0).hypot(z - 200.0));
        }
        hu = bone_over(hu, d, 9.0, 560.0, 560.0);
    }
    // Humeri: shaft (thick cortex, fatty marrow) and head (thin, partly weak cortex over a
    // trabecular inside just under 220 HU).
    if z > 110.0 {
        for sx in [-1.0, 1.0] {
            let c = [sx * 104.0, 10.0, 226.0];
            let shaft = segment(p, c, [sx * 108.0, 12.0, 120.0]) - 11.0;
            hu = bone_over(hu, shaft, 2.5, 1100.0, -40.0);
            let v = [x - c[0], y - c[1], z - c[2]];
            let r = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            if r < 23.0 {
                let (theta, psi) = ((v[2] / r.max(1e-9)).acos(), v[1].atan2(v[0]));
                let t = 0.25 + 0.75 * (0.5 + 0.5 * (3.0 * theta).sin() * (2.0 * psi).cos());
                hu = bone_over(hu, r - 20.0, t, 520.0, 170.0);
            }
        }
    }
    // Pelvis: iliac wings (two cortical plates around a trabecular inside), sacrum, sockets and
    // femoral heads with a 2.5 mm joint space.
    if z < 95.0 {
        for sx in [-1.0, 1.0] {
            if x * sx > 30.0 && y > -10.0 && z > 10.0 {
                let q = ((x - sx * 58.0) / 32.0)
                    .hypot((y - 20.0) / 26.0)
                    .hypot((z - 45.0) / 38.0);
                let d = ((q - 1.0) * 28.0 + 3.0).abs() - 3.0;
                hu = bone_over(hu, d, 1.0, 700.0, 180.0);
            }
            let c = [sx * 80.0, -5.0, 12.0];
            let r = ((x - c[0]).powi(2) + (y - c[1]).powi(2) + (z - c[2]).powi(2)).sqrt();
            if z > 8.0 && r < 29.0 {
                let d = (r - 25.0).abs() - 2.0;
                hu = bone_over(hu, d, 1.0, 650.0, 200.0);
            }
            hu = bone_over(hu, r - 20.0, 0.9, 650.0, 200.0);
        }
        let d = (x.abs() - 22.0)
            .max((y - 50.0).abs() - 10.0)
            .max((z - 40.0).abs() - 30.0);
        hu = bone_over(hu, d, 1.0, 650.0, 200.0);
    }
    if hu > -900.0 {
        hu += 35.0 * noise(x, y, z);
    }
    Some(hu.round() as i32)
}

fn anatomy_shape(s: &mut Synth, side: usize, k: usize) {
    let slices = ANATOMY_SLICES.load(std::sync::atomic::Ordering::Relaxed);
    let mm = ANATOMY_FOV / side as f64;
    let z = k as f64 * ANATOMY_LENGTH / slices as f64;
    let half = side as f64 / 2.0;
    s.cs(0x0028, 0x1054, "HU")
        // Stored 0 is padding; everything else is HU + 1024.
        .us(0x0028, 0x0120, 0)
        .pixel_ow(words(side, |x, y| {
            let shape = if SKELETON.load(std::sync::atomic::Ordering::Relaxed) {
                skeleton_hu
            } else {
                anatomy_hu
            };
            shape((x as f64 - half) * mm, (y as f64 - half) * mm, z)
                .map_or(0, |hu| (hu + 1024).clamp(0, 65535) as u16)
        }));
}

/// Soft-tissue phantom, HU; `None` is outside the scan field (padding). Skin, fat, muscle-like
/// bodies of different thickness and density with fat clefts between them, bone and a vessel
/// nearby; it has CT noise and partial-volume edges. It is not an anatomical model and only serves
/// to compare rendering paths.
pub fn muscle_hu(x: f64, y: f64, z: f64) -> Option<i32> {
    if x.hypot(y) > 125.0 {
        return None;
    }
    let p = [x, y, z];
    // Approximate distance to the ellipse surface (mm, negative inside).
    let blob = |c: [f64; 3], r: [f64; 3]| -> f64 {
        let q: f64 = (0..3).map(|i| ((p[i] - c[i]) / r[i]).powi(2)).sum();
        let g: f64 = (0..3)
            .map(|i| ((p[i] - c[i]) / (r[i] * r[i])).powi(2))
            .sum();
        let q = q.sqrt();
        q * (q - 1.0) / g.sqrt().max(1e-9)
    };
    let ellipse = |a: f64, b: f64| ((x / a).hypot(y / b) - 1.0) * a.min(b);
    let mut hu = -1000.0;
    let mut put = |d: f64, v: f64| {
        let c = coverage(d);
        hu += (v - hu) * c;
    };
    put(ellipse(98.0, 74.0), 30.0);
    put(ellipse(96.0, 72.0), -100.0);
    // A thick deep muscle and two muscles at the back.
    put(blob([0.0, -8.0, 120.0], [58.0, 24.0, 112.0]), 48.0);
    put(
        segment(p, [-34.0, 38.0, 10.0], [-30.0, 40.0, 230.0]) - 20.0,
        62.0,
    );
    put(
        segment(p, [34.0, 38.0, 10.0], [30.0, 40.0, 230.0]) - 20.0,
        52.0,
    );
    // Two flat muscles of different density at the front right and left, with fat between them.
    put(blob([-34.0, -43.0, 150.0], [30.0, 10.0, 62.0]), 42.0);
    put(blob([34.0, -43.0, 150.0], [30.0, 13.0, 62.0]), 66.0);
    // A diagonal strap muscle and a thin strap below it.
    put(
        segment(p, [-58.0, -44.0, 30.0], [52.0, -50.0, 84.0]) - 8.0,
        72.0,
    );
    put(
        segment(p, [-50.0, -42.0, 62.0], [10.0, -46.0, 92.0]) - 4.0,
        55.0,
    );
    // Nearby bones: cortex and marrow.
    for (d, t) in [
        (segment(p, [0.0, 22.0, 0.0], [0.0, 22.0, 240.0]) - 13.0, 3.0),
        (
            segment(p, [-60.0, -20.0, 205.0], [60.0, -24.0, 215.0]) - 6.0,
            2.0,
        ),
    ] {
        put(d, 1000.0);
        put(d + t, 250.0);
    }
    put(
        segment(p, [16.0, -52.0, 96.0], [62.0, -30.0, 225.0]) - 2.5,
        190.0,
    );
    let grain = (noise(x, y, z) + noise(y, z, x) + noise(z, x, y)) * 9.0;
    Some((hu + grain).round() as i32)
}

fn muscle_shape(s: &mut Synth, side: usize, k: usize) {
    let slices = ANATOMY_SLICES.load(std::sync::atomic::Ordering::Relaxed);
    let mm = ANATOMY_FOV / side as f64;
    let z = k as f64 * ANATOMY_LENGTH / slices as f64;
    let half = side as f64 / 2.0;
    s.cs(0x0028, 0x1054, "HU")
        .us(0x0028, 0x0120, 0)
        .pixel_ow(words(side, |x, y| {
            muscle_hu((x as f64 - half) * mm, (y as f64 - half) * mm, z)
                .map_or(0, |hu| (hu + 1024).clamp(1, 65535) as u16)
        }));
}

/// `muscle_hu` series.
pub fn muscles(side: usize, slices: usize) -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    ANATOMY_SLICES.store(slices, std::sync::atomic::Ordering::Relaxed);
    let mm = ANATOMY_FOV / side as f64;
    let corner = -ANATOMY_FOV / 2.0;
    SeriesSpec {
        spacing: (mm, mm),
        place: Some((
            [corner, corner, 0.0],
            [0.0, 0.0, ANATOMY_LENGTH / slices as f64],
        )),
        shape: Some(muscle_shape),
        ..SeriesSpec::axial(1, 1, slices, side)
    }
    .write(&mut dir, "", 1)?;
    Ok(dir)
}

/// A synthetic torso of `side`²×`slices` and a small second series for the series change.
pub fn anatomy(side: usize, slices: usize) -> std::io::Result<DemoDir> {
    let mut dir = DemoDir::empty("lean-viewer-fixture")?;
    ANATOMY_SLICES.store(slices, std::sync::atomic::Ordering::Relaxed);
    let mm = ANATOMY_FOV / side as f64;
    let corner = -ANATOMY_FOV / 2.0;
    SeriesSpec {
        spacing: (mm, mm),
        // Axial: toward the head as `k` increases.
        place: Some((
            [corner, corner, 0.0],
            [0.0, 0.0, ANATOMY_LENGTH / slices as f64],
        )),
        shape: Some(anatomy_shape),
        ..SeriesSpec::axial(1, 1, slices, side)
    }
    .write(&mut dir, "", 1)?;
    SeriesSpec {
        shape: Some(measure_a),
        ..SeriesSpec::axial(1, 2, 24, 128)
    }
    .write(&mut dir, "", 1)?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// HU rule of the C++ program (`mpr_volume.cpp:114-118`): without RescaleType, an ORIGINAL,
    /// non-LOCALIZER, non-multi-energy CT is HU too; an explicit other unit, a localizer and
    /// multi-energy data do not count as HU.
    #[test]
    fn implicit_hounsfield_follows_the_cpp_rule() {
        use crate::slab::state::SeriesKind;
        fn original(s: &mut Synth, _: usize, _: usize) {
            s.cs(0x0008, 0x0008, "ORIGINAL\\PRIMARY\\AXIAL");
        }
        fn localizer(s: &mut Synth, _: usize, _: usize) {
            s.cs(0x0008, 0x0008, "ORIGINAL\\PRIMARY\\LOCALIZER");
        }
        fn derived(s: &mut Synth, _: usize, _: usize) {
            s.cs(0x0008, 0x0008, "DERIVED\\SECONDARY\\AXIAL");
        }
        fn energy(s: &mut Synth, k: usize, n: usize) {
            original(s, k, n);
            s.cs(0x0018, 0x9361, "YES");
        }
        fn explicit(s: &mut Synth, _: usize, _: usize) {
            s.lo(0x0028, 0x1054, "HU");
        }
        fn other(s: &mut Synth, k: usize, n: usize) {
            original(s, k, n);
            s.lo(0x0028, 0x1054, "US");
        }
        type Shape = fn(&mut Synth, usize, usize);
        let cases: [(Shape, SeriesKind); 6] = [
            (original, SeriesKind::VerifiedHuCt),
            (explicit, SeriesKind::VerifiedHuCt),
            (localizer, SeriesKind::UnverifiedCt),
            (derived, SeriesKind::UnverifiedCt),
            (energy, SeriesKind::UnverifiedCt),
            (other, SeriesKind::UnverifiedCt),
        ];
        for (i, (shape, want)) in cases.into_iter().enumerate() {
            let mut dir = DemoDir::empty("lean-viewer-hu").expect("folder");
            SeriesSpec {
                shape: Some(shape),
                ..SeriesSpec::axial(1, 1, 3, 8)
            }
            .write(&mut dir, "", 1)
            .expect("yaz");
            let c = crate::open::scan(
                dir.path(),
                false,
                true,
                &CancellationToken::new(),
                None,
                |_, _| {},
            )
            .expect("tarama")
            .expect("not cancelled");
            let key = c.studies[0].stacks[0].volume.clone().expect("seri");
            assert_eq!(crate::slab::series_kind(&c.index, &key), want, "case {i}");
        }
    }

    /// Multi-patient root. Expectations from `PATIENT_LAYOUT` (by hand); a patient with the same
    /// name but a different PatientID is not merged; the copy counts as a duplicate and does not
    /// become a separate stack; when the upper and lower roots are given together, the study and
    /// series counts do not change.
    /// Card title: SeriesDescription → ProtocolName → "Series n"; the technical classification is
    /// not on the card.
    #[test]
    fn series_titles_come_from_dicom_text() {
        let dir = patients().expect("fixture");
        let token = lean_index::CancellationToken::new();
        let c = crate::open::scan(dir.path(), true, true, &token, None, |_, _| {})
            .expect("tarama")
            .expect("not cancelled");
        let study = c
            .studies
            .iter()
            .find(|s| s.stacks.len() == 3)
            .expect("study 51 has three series");
        let labels: Vec<&str> = study.stacks.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(
            labels,
            ["AKSIYEL 2.0 mm +C", "LOCALIZER", "SENTETIK PROTOKOL"]
        );
        assert!(
            study
                .stacks
                .iter()
                .all(|s| s.named && s.warnings().is_empty())
        );
        assert_eq!(
            crate::catalog::series_title(Some(" \u{1} "), Some("T2  TSE\tAX")),
            Some("T2 TSE AX".to_string())
        );
        assert_eq!(crate::catalog::series_title(None, None), None);
    }

    /// Patient / study text is shown on screen but does not leak into Debug output, errors or the
    /// scan summary. Two different fake identities (A and B) and the study name are searched for.
    #[test]
    fn shown_identity_does_not_leak_into_debug_output() {
        let dir = patients().expect("fixture");
        let token = lean_index::CancellationToken::new();
        let c = crate::open::scan(dir.path(), true, true, &token, None, |_, _| {})
            .expect("tarama")
            .expect("not cancelled");
        // The viewer catalog does not derive `Debug`; the index and its records do.
        let texts = [
            format!("{:?}", c.index),
            format!(
                "{:?}",
                c.studies
                    .iter()
                    .map(|s| &s.demographics)
                    .collect::<Vec<_>>()
            ),
        ];
        for t in &texts {
            for token in [
                "SENTETIK", "AYNI", "BASKA", "SENT-A", "SENT-B", "19700101", "19800202",
            ] {
                assert!(!t.contains(token), "{token} in the Debug output");
            }
        }
        // Read for the screen (the owner's decision); only through explicit access.
        let names: Vec<String> = c
            .studies
            .iter()
            .filter_map(|s| {
                s.demographics
                    .patient_name
                    .as_ref()
                    .map(|n| n.as_str().to_string())
            })
            .collect();
        assert!(names.iter().any(|n| n == "SENTETIK^AYNI"));
        assert!(names.iter().any(|n| n == "SENTETIK^BASKA"));
    }

    #[test]
    fn several_patients_in_one_root_are_grouped_by_identity() {
        use lean_index::StudyPatient;
        let dir = patients().expect("fixture");
        let token = lean_index::CancellationToken::new();
        let shallow = crate::open::scan(dir.path(), false, true, &token, None, |_, _| {})
            .expect("tarama")
            .expect("not cancelled");
        assert_eq!(
            shallow.studies.iter().filter(|s| s.images() > 0).count(),
            1,
            "without subfolders only the series in the root"
        );
        for roots in [
            vec![dir.path().to_path_buf()],
            vec![
                dir.path().to_path_buf(),
                dir.path().join("A").join("2024 BT"),
            ],
            vec![dir.path().join("B"), dir.path().to_path_buf()],
        ] {
            let c = crate::open::scan_roots(&roots, true, true, &token, None, |_, _| {})
                .expect("tarama")
                .expect("not cancelled");
            let studies: Vec<_> = c.studies.iter().filter(|s| s.images() > 0).collect();
            assert_eq!(studies.len(), PATIENT_STUDIES, "{roots:?}");
            let mut groups: Vec<StudyPatient> = Vec::new();
            for s in &studies {
                assert!(matches!(s.patient, StudyPatient::Known(_)));
                if !groups.contains(&s.patient) {
                    groups.push(s.patient);
                }
            }
            assert_eq!(
                groups.len(),
                PATIENTS,
                "A, B and C are separate; the name of C is the \
                                                same as that of A"
            );
            let by_number = |n: u32| {
                studies
                    .iter()
                    .find(|s| s.key.uid().is_some_and(|u| u.ends_with(&format!(".{n}"))))
                    .expect("tetkik")
            };
            for (n, series, letter) in PATIENT_LAYOUT {
                let s = by_number(n);
                assert_eq!(s.stacks.len(), series, "study {n}");
                let same_as_a = s.patient == by_number(51).patient;
                assert_eq!(same_as_a, letter == 'A', "study {n} patient {letter}");
            }
            assert!(c.counts.duplicate >= 1, "duplicate copy");
            assert_eq!(
                by_number(51)
                    .stacks
                    .iter()
                    .map(|s| s.slices.len())
                    .sum::<usize>(),
                16
            );
        }
    }
    use lean_index::CancellationToken;

    #[test]
    fn matrix_keeps_studies_stacks_and_reports_unsupported() {
        let dir = matrix().expect("fixture");
        let token = CancellationToken::new();
        let catalog = crate::open::scan(dir.path(), false, true, &token, None, |_, _| {})
            .expect("tarama")
            .expect("no cancellation");
        assert_eq!(
            catalog.studies.len(),
            2,
            "the same series number does not merge"
        );
        let stacks = &catalog.studies[0].stacks;
        let c = catalog.counts;
        assert_eq!(c.unsupported + c.invalid + c.failed + c.skipped, 2, "{c:?}");
        assert_eq!(stacks.iter().filter(|s| s.displayable).count(), 10);
        assert!(
            stacks
                .iter()
                .any(|s| !s.displayable && s.notes == ["unsupported pixel format"])
        );
        // Expected presentation order: k = 0 is the top (largest z) slice for axial.
        let z: Vec<_> = stacks[0]
            .slices
            .iter()
            .map(|s| s.expected.image_position.expect("konum")[2])
            .collect();
        assert_eq!(z, [0.0, -2.0, -4.0, -6.0, -8.0, -10.0, -12.0]);
    }

    /// `.50` is displayable only in the `jpeg-baseline` build; the twins equal the decoded bytes,
    /// the corrupt slice is rejected, and with the feature off `.50` stays unsupported.
    #[test]
    fn mf_word_clip_frames_decode_to_the_generator_values() {
        let dir = mf().expect("fixture");
        let path = dir.path().join("d-word.dcm");
        let reader = lean_dicom::DicomReader::default();
        let meta = reader.read_metadata(&path).expect("metadata");
        let (w, h, frames) = MF_WORD;
        for f in [0, frames - 1, 2] {
            let file = std::fs::File::open(&path).expect("dosya");
            let len = file.metadata().expect("boyut").len();
            let (frame, read) = reader
                .decode_frame_at_controlled(
                    file,
                    len,
                    &meta,
                    f,
                    &lean_dicom::DecodeControl::new(&|| false),
                )
                .expect("kare");
            assert_eq!(read, (w * h * 2) as u64);
            let want: Vec<i16> = (0..h)
                .flat_map(|y| (0..w).map(move |x| mf16(f, x, y)))
                .collect();
            assert_eq!(
                frame.pixels,
                lean_dicom::PixelBuffer::I16(want),
                "frame {f}"
            );
        }
    }

    #[test]
    fn mf_clips_are_separate_stacks_with_one_slice_per_frame_and_no_geometry() {
        let dir = mf().expect("fixture");
        let token = CancellationToken::new();
        let catalog = crate::open::scan(dir.path(), false, true, &token, None, |_, _| {})
            .expect("tarama")
            .expect("no cancellation");
        let stacks = &catalog.studies[0].stacks;
        let view: Vec<_> = stacks
            .iter()
            .map(|s| (s.label.as_str(), s.slices.len(), s.displayable, s.clip))
            .collect();
        assert_eq!(
            view,
            [
                // "stack i/n" and "clip · N frames" are no longer part of the label; equal titles
                // are told apart with " · k".
                ("Synthetic series 1 · 1", 3, true, false),
                ("Synthetic series 1 · 2", 9, true, true),
                ("Synthetic series 1 · 3", 8, true, true),
                ("Synthetic series 2", 6, true, true),
                ("Synthetic series 3", 4, false, true),
                ("Synthetic series 4", MF_SERIES_SLICES, true, false),
            ]
        );
        assert!(
            stacks[MF_UNSUPPORTED]
                .notes
                .contains(&"unsupported pixel format")
        );
        for k in [MF_CLIP_A, MF_CLIP_B, MF_CLIP_WORD] {
            let clip = &stacks[k];
            assert!(clip.notes.contains(&"multi-frame clip"));
            let path = &clip.slices[0].key.path;
            for (i, slice) in clip.slices.iter().enumerate() {
                // A single file; the frame index is 0-based and in file order; no geometry, frame
                // of reference or mm.
                assert_eq!(&slice.key.path, path);
                assert_eq!(slice.key.frame, i as u32);
                assert!(slice.plane.is_none() && slice.frame.is_none() && slice.spacing_assumed);
                assert!(slice.expected.image_position.is_none());
            }
            // Volume / MPR is rejected with an explicit reason.
            let key = clip.volume.clone().expect("anahtar");
            let err = lean_series_volume::assess(&catalog.index, &key).unwrap_err();
            assert!(err.to_string().contains("multi-frame clip"), "{err}");
        }
        // The single-frame stack and the classic series are unchanged (frame 0, a plane exists).
        for k in [MF_SINGLES, MF_SERIES] {
            assert!(
                stacks[k]
                    .slices
                    .iter()
                    .all(|s| s.key.frame == 0 && s.plane.is_some())
            );
        }
        // Independent expectation: from the generator function (not from reader code).
        let reader = lean_dicom::DicomReader::default();
        let clip = &stacks[MF_CLIP_B];
        for f in [7u32, 0, 4, 7, 1] {
            let p = &clip.slices[f as usize].key.path;
            let meta = reader.read_metadata(p).expect("metadata");
            let file = std::fs::File::open(p).expect("dosya");
            let len = file.metadata().expect("boyut").len();
            let (frame, read) = reader
                .decode_frame_at_controlled(
                    file,
                    len,
                    &meta,
                    f,
                    &lean_dicom::DecodeControl::new(&|| false),
                )
                .expect("kare");
            assert_eq!(read, (MF_SIZE.0 * MF_SIZE.1) as u64);
            let want: Vec<u8> = (0..MF_SIZE.1)
                .flat_map(|y| (0..MF_SIZE.0).map(move |x| mf8(1, f, x, y)))
                .collect();
            assert_eq!(frame.pixels, lean_dicom::PixelBuffer::U8(want), "frame {f}");
            assert_eq!(meta.lossy_history, lean_dicom::LossyHistory::Lossy);
        }
    }

    #[test]
    fn p50_is_displayable_only_with_the_feature_and_equals_its_native_twin() {
        let dir = p50().expect("fixture");
        let token = CancellationToken::new();
        let catalog = crate::open::scan(dir.path(), false, true, &token, None, |_, _| {})
            .expect("tarama")
            .expect("no cancellation");
        let stacks = &catalog.studies[0].stacks;
        assert_eq!(stacks.len(), 5);
        let on = cfg!(feature = "jpeg-baseline");
        let shown: Vec<_> = stacks.iter().map(|s| s.displayable).collect();
        assert_eq!(shown, [true, on, true, on, on]);
        let mut names: Vec<_> = std::fs::read_dir(dir.path())
            .expect("folder")
            .map(|e| e.expect("girdi").path())
            .collect();
        names.sort();
        let reader = lean_dicom::DicomReader::default();
        let series = |n: u32| -> Vec<_> {
            let prefix = format!("s1-{n}-");
            names
                .iter()
                .filter(|p| {
                    p.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with(&prefix)
                })
                .map(|p| reader.read_frame(p))
                .collect()
        };
        for (twin, lossy, count) in [(1, 2, P50_SLICES), (3, 4, 4)] {
            let native = series(twin);
            assert_eq!(native.len(), count);
            for (a, b) in native.iter().zip(series(lossy)) {
                let a = &a.as_ref().expect("native").1.pixels;
                match b {
                    Ok((_, frame)) => assert!(on && frame.pixels == *a, "series {lossy}"),
                    Err(e) => assert!(
                        !on && matches!(e, lean_dicom::DicomError::UnsupportedTransferSyntax(_)),
                        "series {lossy}: {e}"
                    ),
                }
            }
        }
        let broken: Vec<_> = series(5).into_iter().map(|r| r.is_ok()).collect();
        assert_eq!(broken, [on, false, on]);
    }

    /// `.57` is displayable only in the `jpeg-lossless` build; with the feature off it stays
    /// unsupported.
    #[test]
    fn p57_is_displayable_only_with_the_feature_and_equals_native() {
        let dir = p57().expect("fixture");
        let token = CancellationToken::new();
        let catalog = crate::open::scan(dir.path(), false, true, &token, None, |_, _| {})
            .expect("tarama")
            .expect("no cancellation");
        let stacks = &catalog.studies[0].stacks;
        assert_eq!(stacks.len(), 3);
        let on = cfg!(feature = "jpeg-lossless");
        let shown: Vec<_> = stacks.iter().map(|s| s.displayable).collect();
        assert_eq!(shown, [true, on, on]);
        if !on {
            assert!(stacks[1..].iter().all(|s| s.notes
                == [
                    "unsupported pixel format",
                    "needs a build with jpeg-lossless"
                ]));
        }
        // Stored pixels: every `.57` (and `.70`) slice equals the native one or (with the feature
        // off) is unsupported.
        let mut names: Vec<_> = std::fs::read_dir(dir.path())
            .expect("folder")
            .map(|e| e.expect("girdi").path())
            .collect();
        names.sort();
        let reader = lean_dicom::DicomReader::default();
        let series = |n: u32| -> Vec<_> {
            let prefix = format!("s1-{n}-");
            names
                .iter()
                .filter(|p| {
                    p.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with(&prefix)
                })
                .map(|p| reader.read_frame(p))
                .collect()
        };
        let native = series(1);
        assert_eq!(native.len(), RLE_SLICES);
        for n in [2, 3] {
            for (a, b) in native.iter().zip(series(n)) {
                let a = &a.as_ref().expect("native").1.pixels;
                match b {
                    Ok((_, frame)) => assert!(on && frame.pixels == *a, "series {n}"),
                    Err(e) => assert!(
                        !on && matches!(e, lean_dicom::DicomError::UnsupportedTransferSyntax(_)),
                        "series {n}: {e}"
                    ),
                }
            }
        }
    }

    pub(super) fn decode_rgb(path: &std::path::Path, f: u32) -> Vec<u8> {
        let reader = lean_dicom::DicomReader::default();
        let meta = reader.read_metadata(path).expect("metadata");
        let file = std::fs::File::open(path).expect("dosya");
        let len = file.metadata().expect("boyut").len();
        let (frame, _) = reader
            .decode_frame_at_controlled(
                file,
                len,
                &meta,
                f,
                &lean_dicom::DecodeControl::new(&|| false),
            )
            .expect("kare");
        match frame.pixels {
            lean_dicom::PixelBuffer::Rgb8(v) => v,
            _ => panic!("not color"),
        }
    }

    #[test]
    fn color_fixture_stacks_values_and_rejections() {
        let dir = color().expect("fixture");
        let token = CancellationToken::new();
        let catalog = crate::open::scan(dir.path(), false, true, &token, None, |_, _| {})
            .expect("tarama")
            .expect("no cancellation");
        let stacks = &catalog.studies[0].stacks;
        let view: Vec<_> = stacks
            .iter()
            .map(|s| (s.label.as_str(), s.slices.len(), s.displayable))
            .collect();
        assert_eq!(
            view,
            [
                ("Synthetic series 1", 6, true),
                ("Synthetic series 2", 1, true),
                ("Synthetic series 3", 1, true),
                ("Synthetic series 4", 1, true),
                ("Synthetic series 5", 1, true),
                ("Synthetic series 6", 8, true),
                ("Synthetic series 7", 6, true),
                ("Synthetic series 8", 1, false),
                ("Synthetic series 9", 1, false),
            ]
        );
        use color_stack as c;
        for k in [c::RGB, c::YBR, c::YBR422, c::RGB_PLANAR, c::CLIP, c::US] {
            assert!(stacks[k].notes.contains(&"color"), "{k}");
            // A color stack does not go into a volume (explicit reason).
            let key = stacks[k].volume.clone().expect("anahtar");
            let err = lean_series_volume::assess(&catalog.index, &key).unwrap_err();
            assert!(
                err.to_string().contains("color") || err.to_string().contains("multi-frame"),
                "{err}"
            );
        }
        assert!(
            stacks[c::US]
                .notes
                .contains(&"US calibration not applied (pixels)")
        );
        // US: Pixel Spacing is present but not applied (pixel units).
        assert!(stacks[c::US].slices.iter().all(|s| s.spacing_assumed));
        // Card: RGB planar 0 and 1 exactly; the YBR kinds at most 1 away from the f64 reference.
        let want: Vec<u8> = (0..CARD_SIZE.1)
            .flat_map(|y| (0..CARD_SIZE.0).flat_map(move |x| card_rgb(x, y)))
            .collect();
        let path = |k: usize| stacks[k].slices[0].key.path.clone();
        assert_eq!(decode_rgb(&path(c::RGB), 0), want);
        assert_eq!(decode_rgb(&path(c::RGB_PLANAR), 0), want);
        let ybr_want: Vec<u8> = (0..CARD_SIZE.1)
            .flat_map(|y| (0..CARD_SIZE.0).flat_map(move |x| rgb_of_ybr(ybr_of(card_rgb(x, y)))))
            .collect();
        for k in [c::YBR, c::YBR422] {
            let got = decode_rgb(&path(k), 0);
            let worst = got.iter().zip(&ybr_want).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(worst <= Some(1), "{k}: {worst:?}");
        }
        // Clip: first, middle and last frame.
        let (cw, ch, cf) = COLOR_CLIP;
        for f in [0, cf / 2, cf - 1] {
            let want: Vec<u8> = (0..ch)
                .flat_map(|y| (0..cw).flat_map(move |x| clip_rgb(f, x, y)))
                .collect();
            assert_eq!(decode_rgb(&path(c::CLIP), f), want, "frame {f}");
        }
        // US 422: shared chroma per pair.
        let (uw, uh, _) = US_CLIP;
        let got = decode_rgb(&path(c::US), 2);
        for (y, x) in [(0, 0), (20, 30), (47, 62), (9, 17)] {
            let q = us_pair(2, x - x % 2, y);
            let yy = q[x % 2];
            let want = rgb_of_ybr([yy, q[2], q[3]]);
            let at = (y * uw + x) * 3;
            let px = &got[at..at + 3];
            assert!(
                px.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 1),
                "{x},{y}: {px:?} {want:?}"
            );
        }
        assert_eq!(got.len(), uw * uh * 3);
        assert!(stacks[c::ICC].notes.contains(&"unsupported pixel format"));
        assert!(!stacks[c::WORD].displayable);
        assert!(!stacks[c::GRAY].notes.contains(&"color"));
    }
}
