//! Enhanced CT and Enhanced MR Image Storage (PS3.3 2026e A.38.1, A.36.2): one object, many frames,
//! every frame with its own position, calibration, window and acquisition values.
//!
//! The object keeps one compact [`Record`] per frame. [`DicomMetadata::frame_view`] turns one frame
//! into the metadata of an equivalent single image; geometry, calibration and window code then has
//! one path for classic and Enhanced images.
//!
//! Enhanced MR Color shares the frame table but uses a narrow color profile. Legacy Converted CT/MR,
//! PET, Enhanced XA and others have their own IODs: their functional groups are not applied.

use crate::error::{Result, TagId};
use crate::identity::{FreeText, Uid};
use crate::metadata::{
    Acquisition, DicomMetadata, DisplayInfo, GeometryTags, MrInfo, MultiFrameInfo, Photometric,
    VoiLutFunction, WindowPreset,
};
use crate::scan::groups as tags;
use crate::scan::{Dimension, Groups, Record};
use crate::transfer_syntax::PixelCodec;

pub const ENHANCED_CT: &str = "1.2.840.10008.5.1.4.1.1.2.1";
pub const ENHANCED_MR: &str = "1.2.840.10008.5.1.4.1.1.4.1";

pub const ENHANCED_MR_COLOR: &str = "1.2.840.10008.5.1.4.1.1.4.3";

/// Objects with functional groups that are known but not supported.
const OTHER_CLASSES: [(&str, &str); 13] = [
    (
        "1.2.840.10008.5.1.4.1.1.2.2",
        "Legacy Converted Enhanced CT is not supported",
    ),
    (
        "1.2.840.10008.5.1.4.1.1.4.4",
        "Legacy Converted Enhanced MR is not supported",
    ),
    (
        "1.2.840.10008.5.1.4.1.1.4.2",
        "MR Spectroscopy is not supported",
    ),
    (
        "1.2.840.10008.5.1.4.1.1.130",
        "Enhanced PET is not supported",
    ),
    (
        "1.2.840.10008.5.1.4.1.1.128.1",
        "Legacy Converted Enhanced PET is not supported",
    ),
    (
        "1.2.840.10008.5.1.4.1.1.12.1.1",
        "Enhanced XA is not supported",
    ),
    (
        "1.2.840.10008.5.1.4.1.1.12.2.1",
        "Enhanced XRF is not supported",
    ),
    (
        "1.2.840.10008.5.1.4.1.1.13.1.1",
        "X-Ray 3D Angiographic is not supported",
    ),
    (
        "1.2.840.10008.5.1.4.1.1.13.1.3",
        "Breast Tomosynthesis is not supported",
    ),
    (
        "1.2.840.10008.5.1.4.1.1.66.4",
        "Segmentation is not supported",
    ),
    (
        "1.2.840.10008.5.1.4.1.1.30",
        "Parametric Map is not supported",
    ),
    (
        "1.2.840.10008.5.1.4.1.1.6.2",
        "Enhanced US Volume is not supported",
    ),
    (
        "1.2.840.10008.5.1.4.1.1.77.1.6",
        "Whole Slide Microscopy is not supported",
    ),
];

/// Why an object with functional groups is out of scope; `None` for supported classes and
/// for a class this program does not know by name.
pub fn unsupported_class(sop_class: Option<&str>) -> Option<&'static str> {
    let uid = sop_class?.trim();
    OTHER_CLASSES
        .iter()
        .find(|(u, _)| *u == uid)
        .map(|(_, why)| *why)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnhancedKind {
    Ct,
    Mr,
    MrColor,
}

/// One part of an object that was split for transfer (C.7.6.16.1.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Concatenation {
    pub uid: Box<str>,
    /// In-concatenation Number, from 1.
    pub number: Option<u32>,
    pub parts: Option<u32>,
    /// Logical number of the first frame, from 0.
    pub first_frame: Option<u32>,
    pub total_frames: Option<u32>,
    /// SOP Instance UID of the object before it was split.
    pub source: Option<Box<str>>,
}

/// The functional groups of one Enhanced CT or MR object.
#[derive(Debug, Clone, PartialEq)]
pub struct Enhanced {
    pub kind: EnhancedKind,
    shared: Record,
    /// Empty if the Per-Frame Functional Groups Sequence was left out (allowed if every Item would
    /// be empty).
    frames: Vec<Record>,
    pub dimensions: Vec<Dimension>,
    /// Dimension indices are declared, but cannot be used.
    pub dimensions_unreadable: bool,
    pub concatenation: Option<Concatenation>,
    /// A Real World Value Mapping exists; it is not applied.
    pub real_world_mapping: bool,
    /// The object as a whole cannot be shown.
    refusal: Option<&'static str>,
}

/// Object-level tags the interpretation needs besides the functional groups.
#[derive(Debug, Default)]
pub(crate) struct ObjectTags {
    pub concatenation: Option<Concatenation>,
    pub presentation: Option<String>,
}

impl Enhanced {
    pub(crate) fn new(
        sop_class: Option<&Uid>,
        groups: Groups,
        frames: u32,
        object: ObjectTags,
    ) -> Option<Self> {
        let kind = match sop_class?.as_str().trim() {
            ENHANCED_CT => EnhancedKind::Ct,
            ENHANCED_MR => EnhancedKind::Mr,
            ENHANCED_MR_COLOR => EnhancedKind::MrColor,
            _ => return None,
        };
        let mut shared = groups.shared.into_iter();
        let first = shared.next();
        let refusal = if first.is_none() && groups.frames.is_empty() {
            Some("the functional groups are missing")
        } else if shared.next().is_some() {
            Some("more than one shared functional group item")
        } else if !groups.frames.is_empty() && groups.frames.len() != frames as usize {
            Some("the functional groups do not match the number of frames")
        } else {
            None
        };
        let first_missing = first.is_none();
        let shared = first.unwrap_or_default();
        // Frame Content may not be shared (tables A.36-2 and A.38-2): one index for all frames says
        // nothing about any of them.
        let color = |v: Option<&str>| matches!(v, Some("COLOR" | "MIXED" | "TRUE_COLOR"));
        let refusal = refusal.or_else(|| {
            if kind == EnhancedKind::MrColor {
                // Some objects declare MONOCHROME in their MR frame type.
                // Decode only the verified three-component profile. Surface the discrepancy
                // on the affected group and keep it out of scalar volume tools.
                if object.presentation.as_deref().map(str::trim) != Some("TRUE_COLOR") {
                    return Some("Enhanced MR Color requires TRUE_COLOR presentation");
                }
                if first_missing || groups.frames.is_empty() {
                    return Some("Enhanced MR Color needs shared and per-frame groups");
                }
                let unsupported = |r: &Record| {
                    r.presentation
                        .as_deref()
                        .is_some_and(|v| !matches!(v.trim(), "TRUE_COLOR" | "MONOCHROME"))
                };
                if unsupported(&shared) || groups.frames.iter().any(unsupported) {
                    return Some("unsupported Enhanced MR Color frame presentation");
                }
                return None;
            }
            (color(object.presentation.as_deref().map(str::trim))
                || color(shared.presentation.as_deref()))
            .then_some("supplemental color is not supported")
        });
        let real_world_mapping =
            shared.has(tags::REAL_WORLD) || groups.frames.iter().any(|f| f.has(tags::REAL_WORLD));
        Some(Self {
            kind,
            shared,
            frames: groups.frames,
            dimensions: groups.dimensions,
            dimensions_unreadable: groups.bad_dimensions,
            concatenation: object.concatenation,
            real_world_mapping,
            refusal,
        })
    }

    pub fn refusal(&self) -> Option<&'static str> {
        self.refusal
    }

    /// The values of one frame: per-frame macros over shared ones (`Record::resolve`).
    pub fn frame(&self, k: u32) -> Record {
        match self.frames.get(k as usize) {
            Some(own) => own.resolve(&self.shared),
            None => self.shared.clone(),
        }
    }

    /// Memory of the frame table.
    pub fn bytes(&self) -> u64 {
        let lists = |r: &Record| {
            (r.centers.len() + r.widths.len() + r.inversion.len()) * 8 + r.index_values.len() * 4
        };
        let lists: usize = self.frames.iter().map(lists).sum();
        (self.frames.capacity() * size_of::<Record>() + lists) as u64
    }
}

impl Record {
    /// Position, orientation and spacing cannot be believed.
    pub fn geometry_broken(&self) -> bool {
        [
            tags::MEASURES,
            tags::PLANE_POSITION,
            tags::PLANE_ORIENTATION,
        ]
        .into_iter()
        .any(|m| self.is_broken(m))
    }
    pub fn calibration_broken(&self) -> bool {
        self.is_broken(tags::TRANSFORM)
    }
    /// A value that decides which frames belong together cannot be believed.
    pub fn grouping_broken(&self) -> bool {
        [
            tags::CONTENT,
            tags::CT_FRAME_TYPE,
            tags::MR_FRAME_TYPE,
            tags::CARDIAC,
            tags::RESPIRATORY,
            tags::TEMPORAL,
            tags::MR_ECHO,
            tags::MR_DIFFUSION,
            tags::MR_VELOCITY,
            tags::CT_ENERGY,
        ]
        .into_iter()
        .any(|m| self.is_broken(m))
    }
    /// Volumetric Properties says that the pixels do not lie where the plane attributes put them.
    pub fn distorted(&self) -> bool {
        self.volumetric.as_deref() == Some("DISTORTED")
    }

    fn window(&self) -> DisplayInfo {
        let mut out = DisplayInfo::default();
        let (c, w) = (&self.centers, &self.widths);
        if self.is_broken(tags::VOI) || c.len() != w.len() {
            out.window_malformed = true;
            return out;
        }
        let names: Vec<&str> = self
            .explanations
            .as_deref()
            .map(|e| e.split('\\').map(str::trim).collect())
            .unwrap_or_default();
        for (i, (&center, &width)) in c.iter().zip(w).enumerate() {
            out.windows.push(WindowPreset { center, width });
            let name = names.get(i).filter(|n| !n.is_empty());
            out.window_explanations
                .push(name.map(|n| FreeText::new(*n)));
        }
        out.voi_lut_function = self.voi_function.as_deref().map(|f| match f {
            "LINEAR" => VoiLutFunction::Linear,
            "LINEAR_EXACT" => VoiLutFunction::LinearExact,
            "SIGMOID" => VoiLutFunction::Sigmoid,
            _ => VoiLutFunction::Unknown,
        });
        out
    }

    fn acquisition(&self, base: &Acquisition) -> Acquisition {
        // Values that belong to the whole object (field strength, for example) stay.
        let mut out = *base;
        let one_inversion = match *self.inversion {
            [t] => Some(t),
            _ => None,
        };
        for (field, value) in [
            (Acquisition::THICKNESS, self.thickness),
            (Acquisition::CURRENT_MA, self.current_ma),
            (Acquisition::KVP, self.kvp),
            (Acquisition::EXPOSURE_MS, self.exposure_ms),
            (Acquisition::EXPOSURE_MAS, self.exposure_mas),
            (Acquisition::CTDI_VOL, self.ctdi_vol),
            (Acquisition::PITCH, self.pitch),
            (Acquisition::TR, self.tr),
            (Acquisition::TE, self.echo_time),
            (Acquisition::TI, one_inversion),
            (Acquisition::FLIP, self.flip),
            (Acquisition::AVERAGES, self.averages),
            (Acquisition::BANDWIDTH, self.bandwidth),
            (
                Acquisition::B_VALUE,
                self.diffusion.as_ref().and_then(|d| d.b),
            ),
            (Acquisition::ECHO_TRAIN, self.echo_train),
        ] {
            out.set(field, value.unwrap_or(f64::NAN));
        }
        for (group, fields) in [
            (tags::MEASURES, &[Acquisition::THICKNESS][..]),
            (
                tags::CT_EXPOSURE,
                &[
                    Acquisition::CURRENT_MA,
                    Acquisition::EXPOSURE_MS,
                    Acquisition::EXPOSURE_MAS,
                    Acquisition::CTDI_VOL,
                ],
            ),
            (tags::CT_XRAY, &[Acquisition::KVP]),
            (tags::CT_TABLE, &[Acquisition::PITCH]),
            (
                tags::MR_TIMING,
                &[Acquisition::TR, Acquisition::FLIP, Acquisition::ECHO_TRAIN],
            ),
            (tags::MR_ECHO, &[Acquisition::TE]),
            (tags::MR_MODIFIER, &[Acquisition::TI]),
            (tags::MR_AVERAGES, &[Acquisition::AVERAGES]),
            (tags::MR_IMAGING, &[Acquisition::BANDWIDTH]),
            (tags::MR_DIFFUSION, &[Acquisition::B_VALUE]),
        ] {
            if self.is_broken(group) {
                fields.iter().for_each(|&f| out.set(f, f64::NAN));
            }
        }
        out
    }
}

impl DicomMetadata {
    /// The metadata of frame `k` as if it were a single image. For an object that is not a supported
    /// Enhanced one: a copy of itself.
    ///
    /// Nothing is carried over from a neighbouring frame. A macro that contradicts itself leaves its
    /// values out: the geometry becomes `malformed`, the calibration an error.
    pub fn frame_view(&self, k: u32) -> DicomMetadata {
        let Some(e) = &self.enhanced else {
            return self.clone();
        };
        let f = e.frame(k);
        let mut out = DicomMetadata {
            enhanced: None,
            ..self.clone()
        };
        if let Some(image) = &mut out.image {
            out.part_of_object = image.number_of_frames > 1;
            image.number_of_frames = 1;
        }
        out.multiframe = MultiFrameInfo::default();
        let broken = f.geometry_broken();
        out.geometry = GeometryTags {
            image_position_patient: f.position.filter(|_| !broken),
            image_orientation_patient: f.orientation.filter(|_| !broken),
            pixel_spacing: f.spacing.filter(|_| !broken),
            slice_thickness: f.thickness.filter(|_| !broken),
            spacing_between_slices: f.between.filter(|_| !broken),
            anatomical_orientation: self.geometry.anatomical_orientation,
            malformed: broken,
        };
        let c = &mut out.calibration;
        c.modality_lut_sequence = false;
        c.rescale_type = f.rescale_type.as_deref().map(Into::into);
        (c.slope, c.intercept) = if f.calibration_broken() {
            (Some(f64::NAN), Some(f64::NAN))
        } else {
            (f.slope, f.intercept)
        };
        out.display = DisplayInfo {
            presentation_lut_shape: self.display.presentation_lut_shape,
            presentation_lut_sequence: self.display.presentation_lut_sequence,
            ..f.window()
        };
        out.mr = MrInfo {
            echo_numbers: None,
            echo_time: f.echo_time,
            repetition_time: f.tr,
            temporal_position_identifier: None,
            trigger_time: f.cardiac_delay,
            diffusion_b_value: f.diffusion.as_ref().and_then(|d| d.b),
        };
        let g = &mut out.general;
        g.acquisition = f.acquisition(&self.general.acquisition);
        if let Some(t) = &f.frame_type {
            g.image_type = t.split('\\').map(|v| v.trim().into()).collect();
        }
        if let Some(n) = f.acquisition_number {
            g.acquisition_number = Some(n.into());
        }
        if let Some(t) = &f.acquisition_time {
            // DT: YYYYMMDDHHMMSS.F…; the date and the time of the frame replace those of the object
            // together, so that a frame never gets the time of another one.
            let whole = t.split(['+', '-']).next().unwrap_or(t);
            let part = |r: std::ops::Range<usize>| whole.get(r).filter(|v| v.is_ascii());
            g.acquisition_datetime = Some((&**t).into());
            g.acquisition_date = part(0..8).map(Into::into);
            g.acquisition_time = part(8..whole.len())
                .filter(|v| !v.is_empty())
                .map(FreeText::new);
        }
        out
    }

    /// Whether a supported Enhanced object can be shown.
    pub fn enhanced_support(&self) -> Option<std::result::Result<(), &'static str>> {
        let e = self.enhanced.as_ref()?;
        Some(self.check_enhanced(e))
    }

    fn check_enhanced(&self, e: &Enhanced) -> std::result::Result<(), &'static str> {
        if let Some(why) = e.refusal {
            return Err(why);
        }
        let d = self.image.ok_or("no image pixel module")?;
        if e.kind == EnhancedKind::MrColor {
            return match self.color_support() {
                Ok(_) => Ok(()),
                Err(e) => Err(crate::color::refusal_text(&e)),
            };
        }
        if d.samples_per_pixel != 1
            || !matches!(
                d.photometric,
                Photometric::Monochrome1 | Photometric::Monochrome2
            )
        {
            return Err("color frames are not supported");
        }
        // CT: 16 bits (C.8.15.2); MR: 8 or 16 (C.8.13.1).
        let bits = match e.kind {
            EnhancedKind::Ct => d.bits_allocated == 16,
            EnhancedKind::Mr => matches!(d.bits_allocated, 8 | 16),
            EnhancedKind::MrColor => false,
        };
        if !bits {
            return Err("this bit depth is not supported");
        }
        let px = self.file.pixel_data.ok_or("no pixel data")?;
        if px.tag != TagId(0x7FE0, 0x0010) {
            return Err("floating point pixels are not supported");
        }
        match self.file.transfer_syntax.pixel_codec() {
            Some(PixelCodec::Native) if px.length.is_some() => Ok(()),
            Some(PixelCodec::Rle) if px.length.is_none() => Ok(()),
            Some(c) if c.codestream() && px.length.is_none() => Ok(()),
            #[cfg(feature = "jpeg-lossless")]
            Some(c) if c.jpeg_lossless() && px.length.is_none() => Ok(()),
            _ => Err("this compression is not supported for Enhanced images"),
        }
    }
}

/// Reads the concatenation attributes. An unusable number stays `None`; the caller then does not
/// join the parts.
pub(crate) fn concatenation<D: crate::backend::Dataset>(d: &D) -> Result<Option<Concatenation>> {
    let Some(uid) = d.text(TagId(0x0020, 0x9161))? else {
        return Ok(None);
    };
    let number = |t| {
        let v = d.int(t).ok().flatten()?;
        u32::try_from(v).ok()
    };
    Ok(Some(Concatenation {
        uid: uid.into(),
        number: number(TagId(0x0020, 0x9162)),
        parts: number(TagId(0x0020, 0x9163)),
        first_frame: number(TagId(0x0020, 0x9228)),
        total_frames: number(TagId(0x0020, 0x9168)),
        source: d.text(TagId(0x0020, 0x0242))?.map(Into::into),
    }))
}
