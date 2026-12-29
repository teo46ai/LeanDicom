//! `lean-geometry` integration. The geometry math is not written here; only DICOM tags are
//! converted into `ImagePlane::new` inputs. Missing or invalid geometry is not filled with
//! defaults.

use lean_geometry::{ImagePlane, PatientPoint, PixelSpacing, Vec3};

use crate::error::{DicomError, GeometryProblem, Result};
use crate::metadata::{AnatomicalOrientation, DicomMetadata};
use crate::pixel::PixelFormat;
use crate::transfer_syntax::PixelCodec;

/// A separate answer to what the file is sufficient for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// Metadata could be read (always true when this structure exists).
    pub metadata_readable: bool,
    /// Pixel data can be displayed in this version (format + transfer syntax + single frame or
    /// classic multi-frame profile, `multiframe_support`).
    pub pixel_displayable: bool,
    /// Verified geometry is available; measurement in mm is possible.
    pub measurable: bool,
    /// Regular 3D volume candidate: measurable, single frame, BIPED, and FrameOfReference present.
    /// (The actual volume decision is made at stack level with `lean_geometry::analyze_stack`.)
    pub volume_candidate: bool,
}

/// Builds the verified image plane. The row/column spacing is read with `PixelSpacing::from_dicom`
/// in DICOM order (`[0]` row, `[1]` column).
pub fn image_plane(meta: &DicomMetadata) -> Result<ImagePlane> {
    use GeometryProblem as G;
    let bad = |p| Err(DicomError::InvalidGeometry(p));
    let img = meta
        .image
        .ok_or(DicomError::InvalidGeometry(G::MissingSpacing))?;
    if img.number_of_frames > 1 {
        return bad(G::Multiframe);
    }
    if meta.is_ultrasound() {
        return bad(G::Ultrasound);
    }
    let g = &meta.geometry;
    if g.malformed {
        return bad(G::Malformed);
    }
    if g.anatomical_orientation == Some(AnatomicalOrientation::Other) {
        return bad(G::NonBiped);
    }
    let pos = g
        .image_position_patient
        .ok_or(DicomError::InvalidGeometry(G::MissingPosition))?;
    let o = g
        .image_orientation_patient
        .ok_or(DicomError::InvalidGeometry(G::MissingOrientation))?;
    let ps = g
        .pixel_spacing
        .ok_or(DicomError::InvalidGeometry(G::MissingSpacing))?;
    ImagePlane::new(
        PatientPoint::new(pos[0], pos[1], pos[2]),
        Vec3::new(o[0], o[1], o[2]),
        Vec3::new(o[3], o[4], o[5]),
        PixelSpacing::from_dicom(ps),
        u32::from(img.rows),
        u32::from(img.columns),
    )
    .map_err(|e| DicomError::InvalidGeometry(G::Plane(e)))
}

impl DicomMetadata {
    /// Why the pixels are not shown, as one fixed sentence without any value of the file. `None`:
    /// they are shown, or the reason is only the pixel format or the compression.
    pub fn refusal(&self, limits: &crate::limits::ReadLimits) -> Option<&'static str> {
        if self.capabilities(limits).pixel_displayable {
            return None;
        }
        if self.color_route() && self.enhanced.is_none() {
            return self
                .color_support()
                .err()
                .map(|e| crate::color::refusal_text(&e));
        }
        match self.enhanced_support() {
            Some(result) => Some(result.err().unwrap_or("the image is too large")),
            None => crate::enhanced::unsupported_class(
                self.identity.sop_class_uid.as_ref().map(|u| u.as_str()),
            ),
        }
    }

    pub fn capabilities(&self, limits: &crate::limits::ReadLimits) -> Capabilities {
        let color = self.color_route();
        let displayable = self.image.is_some_and(|d| {
            if color {
                // Narrow color profile; the size limits are the same as for decoding.
                return self
                    .color_support()
                    .and_then(|l| PixelFormat::color(d.rows, d.columns, l, limits))
                    .is_ok();
            }
            if let Some(support) = self.enhanced_support() {
                return support.is_ok() && PixelFormat::from_descriptor(&d, limits).is_ok();
            }
            (d.number_of_frames == 1 || self.multiframe_support().is_ok())
                && self.file.pixel_data.is_some_and(|p| {
                    p.tag == crate::scan::PIXEL_DATA
                        && match self.file.transfer_syntax.pixel_codec() {
                            Some(PixelCodec::Native) => p.length.is_some(),
                            Some(
                                PixelCodec::Rle
                                | PixelCodec::JpegLosslessSv1
                                | PixelCodec::JpegLossless,
                            ) => p.length.is_none() && !p.extended_offsets && !p.extended_lengths,
                            // `.50` narrow profile: single 8-bit unsigned sample (otherwise out of
                            // scope for the reader).
                            Some(PixelCodec::JpegBaseline) => {
                                p.length.is_none()
                                    && !p.extended_offsets
                                    && !p.extended_lengths
                                    && d.bits_allocated == 8
                                    && d.bits_stored == 8
                                    && d.pixel_representation == 0
                            }
                            Some(c) if c.codestream() => p.length.is_none(),
                            _ => false,
                        }
                })
                && PixelFormat::from_descriptor(&d, limits).is_ok()
        });
        let measurable = image_plane(self).is_ok();
        let single = self.image.is_some_and(|d| d.number_of_frames == 1);
        Capabilities {
            metadata_readable: true,
            pixel_displayable: displayable,
            measurable,
            volume_candidate: measurable
                && single
                && !color
                && self.identity.frame_of_reference_uid.is_some(),
        }
    }
}
