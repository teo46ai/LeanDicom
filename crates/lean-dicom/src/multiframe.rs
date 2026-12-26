//! Narrow profile for classic (non-Enhanced) multi-frame monochrome objects.
//!
//! Accepted: the SOP classes below, Native (uncompressed) transfer syntax, single-sample
//! MONOCHROME1/2, 8/16 bit (subset of the current `PixelFormat`), a pixel definition common to all
//! frames, calibration and presentation (one value in the file). Frame Increment Pointer can only
//! be Frame Time (0018,1063) or Frame Time Vector (0018,1065): frames are arranged in logical order
//! on a single time axis.
//!
//! Enhanced CT and MR have their own path (`enhanced`).
//!
//! Refused (explicit reason): other objects with Functional Groups, Dimension Index, mask subtraction,
//! compressed multi-frame, color/palette, 1 bit, SOP class not in the list, frame increment on
//! another axis (for example NM vectors), Frame Time Vector whose length does not match the frame
//! count. If NumberOfFrames is missing, the object is single-frame (PS3.3 C.7.6.6); a zero or
//! non-numeric value is rejected at metadata level with `InvalidTagValue`.
//!
//! Source timing (Frame Time / Vector) is here ONLY for profile checks; playback speed is manual.

use crate::error::TagId;
use crate::metadata::{DicomMetadata, Photometric};
use crate::transfer_syntax::PixelCodec;

/// Accepted classic multi-frame SOP classes: (UID, name).
pub const CLASSIC_MULTIFRAME_SOP_CLASSES: [(&str, &str); 4] = [
    (
        "1.2.840.10008.5.1.4.1.1.7.2",
        "Multi-frame Grayscale Byte Secondary Capture",
    ),
    (
        "1.2.840.10008.5.1.4.1.1.7.3",
        "Multi-frame Grayscale Word Secondary Capture",
    ),
    ("1.2.840.10008.5.1.4.1.1.12.1", "X-Ray Angiographic Image"),
    (
        "1.2.840.10008.5.1.4.1.1.12.2",
        "X-Ray Radiofluoroscopic Image",
    ),
];

const FRAME_TIME: TagId = TagId(0x0018, 0x1063);
const FRAME_TIME_VECTOR: TagId = TagId(0x0018, 0x1065);

impl DicomMetadata {
    /// Whether the image carries more than one frame (`NumberOfFrames` > 1).
    pub fn is_multiframe(&self) -> bool {
        self.image.is_some_and(|d| d.number_of_frames > 1)
    }

    /// Whether the multi-frame object matches this version's classic profile. For a single-frame
    /// object: `Ok`. The error is a short reason that can be shown to the user (contains no path or
    /// UID).
    pub fn multiframe_support(&self) -> Result<(), &'static str> {
        let Some(d) = self.image else {
            return Err("piksel-modulu-yok");
        };
        if d.number_of_frames <= 1 {
            return Ok(());
        }
        if self.color_route() {
            // Color multi-frame is evaluated in its own profile (`color_support`).
            return self.color_support().map(|_| ()).map_err(|e| match e {
                crate::error::DicomError::UnsupportedColorProfile(r) => r,
                _ => "renk-bozuk",
            });
        }
        if let Some(result) = self.enhanced_support() {
            return result;
        }
        if self.multiframe.functional_groups
            && let Some(why) = crate::enhanced::unsupported_class(
                self.identity.sop_class_uid.as_ref().map(|u| u.as_str()),
            )
        {
            return Err(why);
        }
        self.classic_structure()?;
        let sop = self.identity.sop_class_uid.as_ref().map(|u| u.as_str());
        let Some(class) = sop.and_then(|s| {
            CLASSIC_MULTIFRAME_SOP_CLASSES
                .iter()
                .position(|(uid, _)| *uid == s)
        }) else {
            return Err("sop-sinifi");
        };
        match self.file.transfer_syntax.pixel_codec() {
            Some(PixelCodec::Native)
                if self.file.pixel_data.is_some_and(|p| p.length.is_some()) => {}
            Some(c)
                if c.codestream() && self.file.pixel_data.is_some_and(|p| p.length.is_none()) => {}
            _ => return Err("sikistirilmis-cok-kare"),
        }
        if d.samples_per_pixel != 1 {
            return Err("renk");
        }
        match d.photometric {
            Photometric::Monochrome1 | Photometric::Monochrome2 => {}
            Photometric::PaletteColor => return Err("palet"),
            _ => return Err("renk"),
        }
        if d.bits_allocated == 1 {
            return Err("1-bit");
        }
        // Byte SC 8/8 and Word SC 16-bit are reserved (PS3.3 A.8.3/A.8.4).
        match (class, d.bits_allocated, d.bits_stored) {
            (0, 8, 8) | (1, 16, 9..=16) | (2 | 3, 8 | 16, _) => {}
            _ => return Err("bit-derinligi"),
        }
        self.classic_timing(d.number_of_frames)
    }

    /// Classic multi-frame structure: no functional groups, Dimension Index or mask subtraction
    /// (common to both profiles).
    pub(crate) fn classic_structure(&self) -> Result<(), &'static str> {
        let m = &self.multiframe;
        if m.functional_groups {
            return Err("fonksiyonel-gruplar");
        }
        if m.dimension_index {
            return Err("cok-boyutlu");
        }
        if m.mask_subtraction {
            return Err("maske-cikarma");
        }
        Ok(())
    }

    /// Frame Increment Pointer can only be Frame Time, or a Frame Time Vector whose length equals
    /// the frame count.
    pub(crate) fn classic_timing(&self, frames: u32) -> Result<(), &'static str> {
        let m = &self.multiframe;
        if m.frame_increment_malformed {
            return Err("kare-artim-isaretcisi");
        }
        match m.frame_increment_pointer.as_deref() {
            Some([FRAME_TIME]) => {
                if m.frame_time_malformed {
                    return Err("kare-suresi");
                }
            }
            Some([FRAME_TIME_VECTOR]) => {
                if m.frame_time_vector_len != Some(frames as usize) {
                    return Err("zaman-vektoru");
                }
            }
            None => return Err("kare-artim-isaretcisi-eksik"),
            Some(_) => return Err("zamanlama-profili"),
        }
        Ok(())
    }
}
