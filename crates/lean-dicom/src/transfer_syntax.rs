//! Transfer syntax detection. Detection ≠ support: pixel decoding exists only for those with a
//! `pixel_codec` value.

/// Known transfer syntax classes. Does not carry the UID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferSyntax {
    ImplicitVrLittleEndian,
    ExplicitVrLittleEndian,
    DeflatedExplicitVrLittleEndian,
    ExplicitVrBigEndian,
    /// `.50` (SOF0, 8 bit). Decoded only in narrow profiles: gray with the `jpeg-baseline` feature,
    /// three components with `jpeg-color`.
    JpegBaseline,
    JpegExtended,
    /// `.57` (Process 14, predictor 1–7). Decoded only with the `jpeg-lossless` feature and in the
    /// narrow profile.
    JpegLossless,
    /// `.70` (Process 14 SV1). Decoded only with the `jpeg-lossless` feature.
    JpegLosslessSv1,
    JpegLs,
    Jpeg2000,
    JpegXl,
    Rle,
    /// Another encapsulated format.
    OtherEncapsulated,
    /// Unrecognized UID.
    Unknown,
}

/// Formats this version can decode pixels for. The single source of the support decision is
/// `pixel_codec` for gray objects and `DicomMetadata::color_support` for color objects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelCodec {
    /// Uncompressed little-endian, Pixel Data with defined length.
    Native,
    /// Encapsulated RLE Lossless.
    Rle,
    /// Encapsulated JPEG Lossless SV1 (`.70`); produced only when the `jpeg-lossless` feature is
    /// enabled.
    JpegLosslessSv1,
    /// Encapsulated JPEG Lossless Process 14 (`.57`, predictor 1–7); produced only when the
    /// `jpeg-lossless` feature is enabled. Same reader and decoder as `.70`; only the SOS predictor
    /// check differs.
    JpegLossless,
    /// Encapsulated JPEG Baseline (`.50`, lossy); produced only when the `jpeg-baseline` feature is
    /// enabled. Narrow profile: single frame, single component, 8-bit unsigned, SOF0, one
    /// sequential Huffman scan.
    JpegBaseline,
}

impl PixelCodec {
    /// Whether it belongs to the JPEG Lossless (Process 14) family (`.70` or `.57`).
    pub fn jpeg_lossless(self) -> bool {
        matches!(self, Self::JpegLosslessSv1 | Self::JpegLossless)
    }

    /// Lossy compression: the decoded pixels are not the original source values.
    pub fn lossy(self) -> bool {
        matches!(self, Self::JpegBaseline)
    }
}

impl TransferSyntax {
    pub fn pixel_codec(self) -> Option<PixelCodec> {
        match self {
            Self::ImplicitVrLittleEndian | Self::ExplicitVrLittleEndian => Some(PixelCodec::Native),
            Self::Rle => Some(PixelCodec::Rle),
            #[cfg(feature = "jpeg-lossless")]
            Self::JpegLosslessSv1 => Some(PixelCodec::JpegLosslessSv1),
            #[cfg(feature = "jpeg-lossless")]
            Self::JpegLossless => Some(PixelCodec::JpegLossless),
            #[cfg(feature = "jpeg-baseline")]
            Self::JpegBaseline => Some(PixelCodec::JpegBaseline),
            _ => None,
        }
    }

    /// Lossy by definition: decoded pixels are not the values the image was made from.
    pub fn lossy(self) -> bool {
        matches!(self, Self::JpegBaseline | Self::JpegExtended)
    }

    /// Class from the UID. Trailing NUL/space is ignored.
    pub fn from_uid(uid: &str) -> Self {
        match uid.trim_end_matches(['\0', ' ']) {
            "1.2.840.10008.1.2" => Self::ImplicitVrLittleEndian,
            "1.2.840.10008.1.2.1" => Self::ExplicitVrLittleEndian,
            "1.2.840.10008.1.2.1.99" => Self::DeflatedExplicitVrLittleEndian,
            "1.2.840.10008.1.2.2" => Self::ExplicitVrBigEndian,
            "1.2.840.10008.1.2.4.50" => Self::JpegBaseline,
            "1.2.840.10008.1.2.4.51" => Self::JpegExtended,
            "1.2.840.10008.1.2.4.57" => Self::JpegLossless,
            "1.2.840.10008.1.2.4.70" => Self::JpegLosslessSv1,
            "1.2.840.10008.1.2.4.80" | "1.2.840.10008.1.2.4.81" => Self::JpegLs,
            "1.2.840.10008.1.2.4.90" | "1.2.840.10008.1.2.4.91" => Self::Jpeg2000,
            "1.2.840.10008.1.2.4.110" | "1.2.840.10008.1.2.4.111" | "1.2.840.10008.1.2.4.112" => {
                Self::JpegXl
            }
            "1.2.840.10008.1.2.5" => Self::Rle,
            u if u.starts_with("1.2.840.10008.1.2.4.") || u.starts_with("1.2.840.10008.1.2.6.") => {
                Self::OtherEncapsulated
            }
            _ => Self::Unknown,
        }
    }

    /// Pixel data uncompressed, little-endian.
    pub fn native_little_endian(self) -> bool {
        matches!(
            self,
            Self::ImplicitVrLittleEndian | Self::ExplicitVrLittleEndian
        )
    }

    /// Can the data set structure be walked by this version's preflight (Explicit/Implicit
    /// little-endian, including encapsulated ones)?
    pub(crate) fn walkable(self) -> bool {
        !matches!(
            self,
            Self::DeflatedExplicitVrLittleEndian | Self::ExplicitVrBigEndian | Self::Unknown
        )
    }

    pub(crate) fn implicit(self) -> bool {
        self == Self::ImplicitVrLittleEndian
    }

    /// Class that expects encapsulated (fragmented) pixel data.
    pub fn encapsulated(self) -> bool {
        matches!(
            self,
            Self::JpegBaseline
                | Self::JpegExtended
                | Self::JpegLossless
                | Self::JpegLosslessSv1
                | Self::JpegLs
                | Self::Jpeg2000
                | Self::JpegXl
                | Self::Rle
                | Self::OtherEncapsulated
        )
    }
}
