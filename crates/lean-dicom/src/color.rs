//! The narrow profile for 8-bit color pixels (RGB, YBR_FULL, YBR_FULL_422; Native, RLE Lossless and,
//! with the `jpeg-color` feature, JPEG Baseline) and the ONE color conversion.
//!
//! Acceptance table for Native (SOP × Photometric × Planar Configuration × frames). Source: PS3.3 C.7.6.3
//! (Image Pixel), C.8.5.6 (US Image), C.8.6 (SC modules), A.8 (SC IODs) and PS3.5 §8 (pixel
//! encoding).
//!
//! | SOP class | Frames | RGB p0 | RGB p1 | YBR_FULL p0 | YBR_FULL p1 | YBR_FULL_422 p0 |
//! |---|---|---|---|---|---|---|
//! | Secondary Capture (…7) | 1 | yes | yes | yes | yes | yes |
//! | US Image (…6.1) | 1 | yes | yes | no (US: YBR_FULL → planar 1) | yes | yes |
//! | US Multi-frame (…3.1) | ≥1 | yes | yes | no | yes | yes |
//! | Multi-frame True Color SC (…7.4) | ≥1 | yes | no | no | no | no |
//!
//! The same table for the compressed syntaxes (PS3.5 Tables 8.2.2-1 and 8.2.1-1, PS3.3 A.8.5.4 and
//! Table C.8-23). "yes*" goes beyond the text of the standard for the sake of existing files; the
//! stream is unambiguous in these cases.
//!
//! | SOP class | RLE RGB | RLE YBR_FULL | `.50` YBR_FULL_422 | `.50` YBR_FULL | `.50` RGB |
//! |---|---|---|---|---|---|
//! | Secondary Capture | yes | yes | yes | yes* | yes, if the stream says so |
//! | US Image, US Multi-frame | yes | p1 yes, p0 yes* | yes | yes* | no (IOD: YBR_FULL_422) |
//! | Multi-frame True Color SC | p0 | yes | yes | yes* | no (IOD: YBR_FULL_422) |
//! | Enhanced MR Color | p0 | p0 | yes | no | no |
//!
//! RLE streams are always color by plane, so Planar Configuration does not change how they are read.
//! For `.50` it must be 0. An odd width is fine in a JPEG stream; the rule below is for Native.
//!
//! For True Color SC only RGB and Planar 0 are accepted in the Native encoding (the YBR kinds are
//! tied to compression syntaxes in this IOD; a combination that cannot be verified is not opened
//! silently). Common conditions: SamplesPerPixel 3, BitsAllocated = BitsStored = 8, HighBit 7,
//! PixelRepresentation 0, Native (defined length), no ICC profile (out of scope for a stated
//! reason: color management is not applied). For classic clips the structure and timing rules
//! of gray clips (no functional groups, Dimension Index or mask; Frame Increment Pointer only Frame
//! Time or Frame Time Vector) apply unchanged.
//!
//! Layout (per frame; frames are contiguous, no padding between frames or planes, even-length
//! padding only at the end of the whole Pixel Data):
//! - RGB / YBR_FULL planar 0: `R G B R G B …` (Y Cb Cr), Rows × Columns × 3 bytes.
//! - RGB / YBR_FULL planar 1: the frame's own R plane, then G, then B (Y, Cb, Cr).
//! - YBR_FULL_422 (planar 0 only): `Y1 Y2 Cb Cr` for two pixels, Rows × Columns × 2 bytes. The
//!   pairing starts again at the beginning of every row; this profile accepts only an even width.
//!   Two neighboring pixels use the SAME Cb/Cr value (no interpolation: chroma that is not in the
//!   source is not produced).
//!
//! Conversion (YBR_FULL, full range, JFIF; PS3.3 C.7.6.3.1.2): R = Y + 1.402 (Cr−128), G = Y −
//! 0.344136 (Cb−128) − 0.714136 (Cr−128), B = Y + 1.772 (Cb−128). 16-bit fixed-point integer
//! coefficients, round half up, clamp to 0–255. The video (limited range) conversion is not
//! applied.

use std::io::Read;

use crate::error::{DicomError, PixelFormatIssue, Result, RleDefect, TagId};
use crate::metadata::{DicomMetadata, Photometric};
use crate::transfer_syntax::{PixelCodec, TransferSyntax};

const SAMPLES: TagId = TagId(0x0028, 0x0002);
const PLANAR: TagId = TagId(0x0028, 0x0006);
const FRAMES: TagId = TagId(0x0028, 0x0008);

/// The color encoding in the source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorSource {
    Rgb,
    YbrFull,
    YbrFull422,
    /// The component transformations of JPEG 2000; its decoder returns RGB.
    YbrRct,
    YbrIct,
}

/// A verified color layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorLayout {
    pub source: ColorSource,
    /// Planar Configuration 1 (separate planes within the frame).
    pub planar: bool,
}

impl ColorLayout {
    /// Bytes per pixel in the source (in 422 two pixels share 4 bytes).
    pub fn raw_bytes_per_pixel(self) -> u16 {
        match self.source {
            ColorSource::YbrFull422 => 2,
            _ => 3,
        }
    }
    /// The short name shown to the user.
    pub fn label(self) -> &'static str {
        match (self.source, self.planar) {
            (ColorSource::Rgb, false) => "RGB",
            (ColorSource::Rgb, true) => "RGB planar",
            (ColorSource::YbrFull, false) => "YBR_FULL",
            (ColorSource::YbrFull, true) => "YBR_FULL planar",
            (ColorSource::YbrFull422, _) => "YBR_FULL_422",
            (ColorSource::YbrRct, _) => "YBR_RCT",
            (ColorSource::YbrIct, _) => "YBR_ICT",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColorClass {
    SecondaryCapture,
    Ultrasound,
    UltrasoundMultiframe,
    TrueColorMultiframe,
}

/// How the pixels of a color object are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Carrier {
    Native,
    Rle,
    #[cfg(feature = "jpeg-color")]
    Jpeg,
    /// JPEG-LS or JPEG 2000.
    Stream(PixelCodec),
}

/// Classic color classes (UID, name). Enhanced objects have a separate check.
pub const COLOR_SOP_CLASSES: [(&str, &str); 4] = [
    ("1.2.840.10008.5.1.4.1.1.7", "Secondary Capture Image"),
    ("1.2.840.10008.5.1.4.1.1.6.1", "Ultrasound Image"),
    (
        "1.2.840.10008.5.1.4.1.1.3.1",
        "Ultrasound Multi-frame Image",
    ),
    (
        "1.2.840.10008.5.1.4.1.1.7.4",
        "Multi-frame True Color Secondary Capture",
    ),
];

/// US SOP classes (region calibration is not applied in this version; no mm are established).
/// Includes the retired 6 and 3.
pub const ULTRASOUND_SOP_CLASSES: [&str; 4] = [
    "1.2.840.10008.5.1.4.1.1.6.1",
    "1.2.840.10008.5.1.4.1.1.3.1",
    "1.2.840.10008.5.1.4.1.1.6",
    "1.2.840.10008.5.1.4.1.1.3",
];

fn class_of(uid: &str) -> Option<ColorClass> {
    Some(
        match COLOR_SOP_CLASSES.iter().position(|(u, _)| *u == uid)? {
            0 => ColorClass::SecondaryCapture,
            1 => ColorClass::Ultrasound,
            2 => ColorClass::UltrasoundMultiframe,
            _ => ColorClass::TrueColorMultiframe,
        },
    )
}

/// The user's sentence for a color object that is not opened.
pub(crate) fn refusal_text(e: &DicomError) -> &'static str {
    match e {
        DicomError::UnsupportedColorProfile(code) => match *code {
            "icc-profili" => "color with an ICC profile is not supported",
            "16-bit-renk" | "bit-derinligi" | "isaretli-renk" => {
                "color is supported only with 8 unsigned bits per sample"
            }
            "ybr-partial" | "palet" | "renk-yorumu" | "ybr-ict-rct" => {
                "this color space is not supported"
            }
            "sikistirilmis-renk" => "color with this compression is not supported",
            "mr-renk-kodlamasi" => {
                "the color space does not fit the compression of an Enhanced MR Color image"
            }
            "sop-sinifi-renk" | "sop-cok-kare" => "color is not supported for this kind of object",
            // The sentences of `enhanced.rs` pass unchanged; every other code is a profile limit.
            text if text.contains(' ') => text,
            _ => "this combination of color attributes is not supported",
        },
        DicomError::UnsupportedTransferSyntax(_) => "color with this compression is not supported",
        DicomError::MissingRequiredTag(_) | DicomError::InvalidTagValue(_) => {
            "the color attributes are missing or contradict each other"
        }
        DicomError::UnsupportedPixelFormat(PixelFormatIssue::NoPixelData) => "no pixel data",
        _ => "the color image is damaged or too large",
    }
}

fn unsupported(r: &'static str) -> DicomError {
    DicomError::UnsupportedColorProfile(r)
}

impl DicomMetadata {
    /// Whether the object declares a color photometric interpretation (RGB/YBR*). MONOCHROME + 3
    /// samples and palette color stay on the gray path (`UnsupportedPixelFormat`).
    pub fn is_color_candidate(&self) -> bool {
        self.image.is_some_and(|d| {
            matches!(
                d.photometric,
                Photometric::Rgb
                    | Photometric::YbrFull
                    | Photometric::YbrFull422
                    | Photometric::YbrPartial422
                    | Photometric::YbrPartial420
                    | Photometric::YbrIct
                    | Photometric::YbrRct
            )
        })
    }

    /// Whether it goes to the color decode path: a color photometric interpretation AND not a gray
    /// multi-frame SOP (those are still refused in the gray clip profile for the reason "color").
    pub fn color_route(&self) -> bool {
        self.is_color_candidate()
            && !self.identity.sop_class_uid.as_ref().is_some_and(|u| {
                crate::multiframe::CLASSIC_MULTIFRAME_SOP_CLASSES
                    .iter()
                    .any(|(c, _)| *c == u.as_str())
            })
    }

    /// Whether it is a US SOP class (color or gray).
    pub fn is_ultrasound(&self) -> bool {
        self.identity
            .sop_class_uid
            .as_ref()
            .is_some_and(|u| ULTRASOUND_SOP_CLASSES.contains(&u.as_str()))
    }

    pub(crate) fn color_carrier(&self) -> Result<Carrier> {
        let ts = self.file.transfer_syntax;
        let open = self.file.pixel_data.is_some_and(|p| p.length.is_none());
        match ts {
            TransferSyntax::Rle if open => Ok(Carrier::Rle),
            TransferSyntax::Rle => Err(DicomError::InvalidRle(RleDefect::NotEncapsulated)),
            #[cfg(feature = "jpeg-color")]
            TransferSyntax::JpegBaseline if open => Ok(Carrier::Jpeg),
            #[cfg(feature = "jpeg-color")]
            TransferSyntax::JpegBaseline => Err(DicomError::InvalidJpegBaseline("kapsullenmemis")),
            _ => match ts.pixel_codec() {
                Some(PixelCodec::Native) if !open => Ok(Carrier::Native),
                Some(c) if c.codestream() => {
                    if open {
                        Ok(Carrier::Stream(c))
                    } else {
                        Err(DicomError::InvalidCodestream("kapsullenmemis"))
                    }
                }
                None => Err(DicomError::UnsupportedTransferSyntax(ts)),
                // JPEG Lossless, `.50` in a build with the gray feature only, undefined length.
                _ => Err(unsupported("sikistirilmis-renk")),
            },
        }
    }

    /// Whether the color object fits the narrow profile of this version. Out of scope:
    /// `UnsupportedColorProfile(reason)`; a metadata conflict or a missing required field:
    /// `MissingRequiredTag`/`InvalidTagValue`.
    pub fn color_support(&self) -> Result<ColorLayout> {
        let d = self.image.ok_or(DicomError::UnsupportedPixelFormat(
            PixelFormatIssue::NoPixelData,
        ))?;
        let source = match d.photometric {
            Photometric::Rgb => ColorSource::Rgb,
            Photometric::YbrFull => ColorSource::YbrFull,
            Photometric::YbrFull422 => ColorSource::YbrFull422,
            Photometric::YbrPartial422 | Photometric::YbrPartial420 => {
                return Err(unsupported("ybr-partial"));
            }
            Photometric::YbrRct => ColorSource::YbrRct,
            Photometric::YbrIct => ColorSource::YbrIct,
            Photometric::PaletteColor => return Err(unsupported("palet")),
            Photometric::Monochrome1 | Photometric::Monochrome2 => {
                return Err(DicomError::InvalidTagValue(SAMPLES));
            }
            Photometric::Other => return Err(unsupported("renk-yorumu")),
        };
        if d.samples_per_pixel != 3 {
            return Err(DicomError::InvalidTagValue(SAMPLES));
        }
        match self.file.pixel_data {
            None => {
                return Err(DicomError::UnsupportedPixelFormat(
                    PixelFormatIssue::NoPixelData,
                ));
            }
            Some(p) if p.tag != crate::scan::PIXEL_DATA => {
                return Err(DicomError::UnsupportedPixelFormat(
                    PixelFormatIssue::FloatPixelData,
                ));
            }
            Some(_) => {}
        }
        let carrier = self.color_carrier()?;
        let j2k = matches!(
            carrier,
            Carrier::Stream(PixelCodec::Jpeg2000Lossless | PixelCodec::Jpeg2000)
        );
        if matches!(source, ColorSource::YbrRct | ColorSource::YbrIct) && !j2k {
            return Err(unsupported("ybr-ict-rct"));
        }
        match d.bits_allocated {
            8 => {}
            16 => return Err(unsupported("16-bit-renk")),
            _ => return Err(unsupported("bit-derinligi")),
        }
        if d.bits_stored != 8 || d.high_bit != 7 {
            return Err(unsupported("bit-derinligi"));
        }
        if d.pixel_representation != 0 {
            return Err(unsupported("isaretli-renk"));
        }
        if d.rows == 0 || d.columns == 0 {
            return Err(DicomError::UnsupportedPixelFormat(
                PixelFormatIssue::ZeroDimension,
            ));
        }
        let planar = match d.planar_configuration {
            None => return Err(DicomError::MissingRequiredTag(PLANAR)),
            Some(0) => false,
            Some(1) => true,
            Some(_) => return Err(DicomError::InvalidTagValue(PLANAR)),
        };
        // PS3.3 C.7.6.3.1.3: for YBR_FULL_422 the Planar Configuration must be 0.
        if source == ColorSource::YbrFull422 && planar {
            return Err(DicomError::InvalidTagValue(PLANAR));
        }
        if carrier == Carrier::Native && source == ColorSource::YbrFull422 && d.columns % 2 != 0 {
            return Err(unsupported("422-tek-genislik"));
        }
        if self.color.icc_profile {
            return Err(unsupported("icc-profili"));
        }
        // A.36.4.3. This spatial object has functional groups, not a classic clip clock.
        // Run all shared format checks above, including the carrier and the ICC guard.
        if self
            .identity
            .sop_class_uid
            .as_ref()
            .is_some_and(|u| u.as_str() == crate::enhanced::ENHANCED_MR_COLOR)
        {
            let enhanced = self
                .enhanced
                .as_ref()
                .ok_or(unsupported("mr-color-groups"))?;
            if let Some(why) = enhanced.refusal() {
                return Err(unsupported(why));
            }
            if !self.multiframe.frames_tag_present {
                return Err(DicomError::MissingRequiredTag(FRAMES));
            }
            if self.multiframe.mask_subtraction {
                return Err(unsupported("maske-cikarma"));
            }
            // Table C.8-82: Planar Configuration 0 for every color interpretation.
            if planar {
                return Err(DicomError::InvalidTagValue(PLANAR));
            }
            // A.36.4.3 ties each interpretation to its transfer syntaxes. Near-lossless JPEG-LS is
            // not named there.
            let stated = match carrier {
                Carrier::Native | Carrier::Stream(PixelCodec::JpegLsLossless) => {
                    source == ColorSource::Rgb
                }
                Carrier::Rle => matches!(source, ColorSource::Rgb | ColorSource::YbrFull),
                Carrier::Stream(PixelCodec::Jpeg2000Lossless) => source == ColorSource::YbrRct,
                Carrier::Stream(PixelCodec::Jpeg2000) => source == ColorSource::YbrIct,
                #[cfg(feature = "jpeg-color")]
                Carrier::Jpeg => source == ColorSource::YbrFull422,
                Carrier::Stream(_) => false,
            };
            if !stated {
                return Err(unsupported("mr-renk-kodlamasi"));
            }
            return Ok(ColorLayout { source, planar });
        }
        let class = self
            .identity
            .sop_class_uid
            .as_ref()
            .and_then(|u| class_of(u.as_str()))
            .ok_or(unsupported("sop-sinifi-renk"))?;
        let multi_allowed = matches!(
            class,
            ColorClass::UltrasoundMultiframe | ColorClass::TrueColorMultiframe
        );
        if d.number_of_frames > 1 && !multi_allowed {
            return Err(unsupported("sop-cok-kare"));
        }
        match carrier {
            Carrier::Native => native_combination(class, source, planar)?,
            // PS3.5 Table 8.2.2-1: RLE knows no subsampled components.
            Carrier::Rle if source == ColorSource::YbrFull422 => {
                return Err(unsupported("rle-422"));
            }
            Carrier::Rle => {
                if class == ColorClass::TrueColorMultiframe && source == ColorSource::Rgb && planar
                {
                    return Err(unsupported("planar-profili"));
                }
            }
            // PS3.5 Tables 8.2.3-1 and 8.2.4-1. Planar Configuration says nothing here.
            Carrier::Stream(c) => {
                if source == ColorSource::YbrFull422 {
                    return Err(unsupported("422-kod-akisi"));
                }
                if source == ColorSource::YbrIct && c == PixelCodec::Jpeg2000Lossless {
                    return Err(unsupported("ict-kayipsiz-uid"));
                }
            }
            #[cfg(feature = "jpeg-color")]
            Carrier::Jpeg => {
                if planar {
                    return Err(unsupported("jpeg-planar"));
                }
                if source == ColorSource::Rgb && class != ColorClass::SecondaryCapture {
                    return Err(unsupported("jpeg-rgb-iod"));
                }
            }
        }
        if d.number_of_frames > 1 {
            self.classic_structure().map_err(unsupported)?;
            self.classic_timing(d.number_of_frames)
                .map_err(unsupported)?;
        }
        Ok(ColorLayout {
            source,
            planar: planar && !matches!(carrier, Carrier::Stream(_)),
        })
    }
}

/// The Native part of the acceptance table.
fn native_combination(class: ColorClass, source: ColorSource, planar: bool) -> Result<()> {
    match (class, source, planar) {
        (ColorClass::SecondaryCapture, ..) => {}
        (
            ColorClass::Ultrasound | ColorClass::UltrasoundMultiframe,
            ColorSource::YbrFull,
            false,
        ) => {
            return Err(unsupported("us-ybr-planar"));
        }
        (ColorClass::Ultrasound | ColorClass::UltrasoundMultiframe, ..) => {}
        (ColorClass::TrueColorMultiframe, ColorSource::Rgb, false) => {}
        (ColorClass::TrueColorMultiframe, ColorSource::Rgb, true) => {
            return Err(unsupported("planar-profili"));
        }
        (ColorClass::TrueColorMultiframe, ..) => return Err(unsupported("renk-profili")),
    }
    Ok(())
}

/// YBR_FULL → RGB (full range). 16-bit fixed-point coefficients (1.402, 0.344136, 0.714136, 1.772).
#[inline]
pub fn ybr_full_to_rgb(y: u8, cb: u8, cr: u8) -> [u8; 3] {
    chroma(cb, cr).map(|c| shift(y, c))
}

/// What a chroma pair adds to R, G and B. Y counts in whole steps, so the rounding of the sum is
/// the rounding of this part alone.
#[inline(always)]
fn chroma(cb: u8, cr: u8) -> [i32; 3] {
    const KR: i32 = 91_881;
    const KGB: i32 = 22_554;
    const KGR: i32 = 46_802;
    const KB: i32 = 116_130;
    let cb = i32::from(cb) - 128;
    let cr = i32::from(cr) - 128;
    [KR * cr, -KGB * cb - KGR * cr, KB * cb].map(|v| (v + 32_768) >> 16)
}

#[inline(always)]
fn shift(y: u8, by: i32) -> u8 {
    (i32::from(y) + by).clamp(0, 255) as u8
}

/// Converts interleaved full-size Y Cb Cr samples to RGB, once, in place.
pub(crate) fn ybr_in_place(data: &mut [u8], cancelled: &dyn Fn() -> bool) -> Result<()> {
    for part in data.chunks_mut(CHUNK * 3) {
        if cancelled() {
            return Err(DicomError::Cancelled);
        }
        // Neighbours share their chroma sample in 4:2:2 and 4:2:0, the usual case.
        let (pairs, rest) = part.as_chunks_mut::<6>();
        for p in pairs {
            let [y1, cb, cr, y2, cb2, cr2] = *p;
            let [r, g, b] = chroma(cb, cr);
            let [r2, g2, b2] = if (cb2, cr2) == (cb, cr) {
                [r, g, b]
            } else {
                chroma(cb2, cr2)
            };
            *p = [
                shift(y1, r),
                shift(y1, g),
                shift(y1, b),
                shift(y2, r2),
                shift(y2, g2),
                shift(y2, b2),
            ];
        }
        for p in rest.as_chunks_mut::<3>().0 {
            *p = ybr_full_to_rgb(p[0], p[1], p[2]);
        }
    }
    Ok(())
}

const CHUNK: usize = 64 * 1024;

/// Reads the raw bytes of one frame from `r` as a stream and produces 3 bytes of RGB per pixel. The
/// output is allocated with `try_reserve_exact`; the extra temporary memory is at most one 64 KiB
/// chunk. `pixels` = Rows × Columns.
pub(crate) fn read_rgb<R: Read>(
    r: &mut R,
    layout: ColorLayout,
    pixels: usize,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<u8>> {
    let n3 = pixels
        .checked_mul(3)
        .ok_or(DicomError::ArithmeticOverflow)?;
    let mut out: Vec<u8> = Vec::new();
    out.try_reserve_exact(n3)
        .map_err(|_| DicomError::ResourceLimitExceeded {
            limit: crate::error::LimitKind::DecodedPixelBytes,
            value: n3 as u64,
            max: 0,
        })?;
    let check = || {
        if cancelled() {
            Err(DicomError::Cancelled)
        } else {
            Ok(())
        }
    };
    match layout.source {
        ColorSource::YbrFull422 => {
            if !pixels.is_multiple_of(2) {
                return Err(unsupported("422-tek-genislik"));
            }
            let mut chunk = vec![0u8; CHUNK];
            let mut left = pixels * 2;
            while left > 0 {
                check()?;
                let m = left.min(CHUNK);
                r.read_exact(&mut chunk[..m])?;
                let (groups, _) = chunk[..m].as_chunks::<4>();
                for &[y1, y2, cb, cr] in groups {
                    out.extend_from_slice(&ybr_full_to_rgb(y1, cb, cr));
                    out.extend_from_slice(&ybr_full_to_rgb(y2, cb, cr));
                }
                left -= m;
            }
        }
        _ if !layout.planar => {
            out.resize(n3, 0);
            for part in out.chunks_mut(CHUNK) {
                check()?;
                r.read_exact(part)?;
            }
        }
        _ => {
            out.resize(n3, 0);
            let mut chunk = vec![0u8; CHUNK];
            for plane in 0..3 {
                let mut at = 0;
                while at < pixels {
                    check()?;
                    let m = (pixels - at).min(CHUNK);
                    r.read_exact(&mut chunk[..m])?;
                    for (j, &v) in chunk[..m].iter().enumerate() {
                        out[(at + j) * 3 + plane] = v;
                    }
                    at += m;
                }
            }
        }
    }
    if layout.source == ColorSource::YbrFull {
        ybr_in_place(&mut out, cancelled)?;
    }
    Ok(out)
}

/// The test entry at converter level: produces RGB from the raw bytes of one frame in memory. The
/// length must be exact (`InvalidPixelLength`). The production path is the same code as `read_rgb`.
pub fn convert_frame(raw: &[u8], layout: ColorLayout, pixels: usize) -> Result<Vec<u8>> {
    let expected = pixels
        .checked_mul(usize::from(layout.raw_bytes_per_pixel()))
        .ok_or(DicomError::ArithmeticOverflow)?;
    if raw.len() != expected {
        return Err(DicomError::InvalidPixelLength {
            expected: expected as u64,
            found: raw.len() as u64,
        });
    }
    read_rgb(&mut &raw[..], layout, pixels, &|| false)
}
