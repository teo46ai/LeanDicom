//! Compatibility audit classification: every report field is one of the fixed codes defined here.
//! Source text (UIDs, manufacturer, modality text, error messages) never reaches the report; only
//! known values are mapped to fixed names, and everything else becomes `OTHER` / `UNKNOWN`.
//! Classification works on Rust types; error text is not parsed.

use lean_decode::{DecodeError, DicomFault, SourceProblem};
use lean_dicom::TransferSyntax;
use lean_index::{IssueBucket, StackSignature};

/// The single primary result for an object or frame (reason for rejection or error).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Reason {
    NotDicom,
    NonImage,
    UnsupportedTransferSyntax,
    FeatureDisabled,
    UnsupportedProfile,
    ProfileColor,
    ProfileMultiframe,
    ProfileBits,
    InvalidMetadata,
    CorruptPixels,
    ReadLimit,
    Access,
    FileChanged,
    MetadataMismatch,
    IdentityConflict,
    LostAfterIndex,
    ClipFrameLimit,
    Budget,
    Timeout,
    Cancelled,
    Internal,
    Unknown,
}

/// The broad group used in the priority list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Group {
    /// Codec or build feature.
    Codec,
    /// Unsupported or unknown profile.
    Profile,
    /// Configuration: budget, time, limit.
    Setting,
    /// Source: access, changed file, identity.
    Source,
    /// Corrupt data.
    Corrupt,
    /// An object that is not an image or not DICOM (out of scope; not an error).
    OutOfScope,
    /// Cancelled (by the user).
    Cancel,
    /// An error of the tool itself.
    Internal,
    Unknown,
}

impl Reason {
    pub const fn code(self) -> &'static str {
        match self {
            Self::NotDicom => "NOT_DICOM",
            Self::NonImage => "NON_IMAGE_OBJECT",
            Self::UnsupportedTransferSyntax => "UNSUPPORTED_TRANSFER_SYNTAX",
            Self::FeatureDisabled => "FEATURE_DISABLED",
            Self::UnsupportedProfile => "UNSUPPORTED_PROFILE",
            Self::ProfileColor => "UNSUPPORTED_PROFILE_COLOR",
            Self::ProfileMultiframe => "UNSUPPORTED_PROFILE_MULTIFRAME",
            Self::ProfileBits => "UNSUPPORTED_PROFILE_BITS",
            Self::InvalidMetadata => "INVALID_METADATA",
            Self::CorruptPixels => "CORRUPT_PIXELS",
            Self::ReadLimit => "READ_LIMIT",
            Self::Access => "ACCESS",
            Self::FileChanged => "FILE_CHANGED",
            Self::MetadataMismatch => "METADATA_MISMATCH",
            Self::IdentityConflict => "IDENTITY_CONFLICT",
            Self::LostAfterIndex => "LOST_AFTER_INDEX",
            Self::ClipFrameLimit => "CLIP_FRAME_LIMIT",
            Self::Budget => "BUDGET",
            Self::Timeout => "TIMEOUT",
            Self::Cancelled => "CANCELLED",
            Self::Internal => "INTERNAL",
            Self::Unknown => "UNKNOWN",
        }
    }

    pub const fn text(self) -> &'static str {
        match self {
            Self::NotDicom => "file that could not be confirmed as DICOM",
            Self::NonImage => "DICOM object that is not an image (SR, DICOMDIR, PDF and so on)",
            Self::UnsupportedTransferSyntax => "known but unsupported transfer syntax",
            Self::FeatureDisabled => {
                "build feature disabled (suitability is not yet known for when it is enabled)"
            }
            Self::UnsupportedProfile => "unsupported pixel profile/SOP",
            Self::ProfileColor => "unsupported color profile",
            Self::ProfileMultiframe => "unsupported multi-frame profile",
            Self::ProfileBits => "unsupported bit layout",
            Self::InvalidMetadata => "corrupt metadata",
            Self::CorruptPixels => "corrupt pixel data",
            Self::ReadLimit => "read limit exceeded",
            Self::Access => "access problem",
            Self::FileChanged => "file changed after the scan",
            Self::MetadataMismatch => "metadata read later conflicts with the index",
            Self::IdentityConflict => "identity collision (not opened automatically)",
            Self::LostAfterIndex => "source unreadable after indexing",
            Self::ClipFrameLimit => "catalog clip frame limit",
            Self::Budget => "memory budget",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::Internal => "internal error of the tool",
            Self::Unknown => "unknown (no details)",
        }
    }

    pub const fn group(self) -> Group {
        match self {
            Self::UnsupportedTransferSyntax | Self::FeatureDisabled => Group::Codec,
            Self::UnsupportedProfile
            | Self::ProfileColor
            | Self::ProfileMultiframe
            | Self::ProfileBits => Group::Profile,
            Self::ReadLimit | Self::ClipFrameLimit | Self::Budget | Self::Timeout => Group::Setting,
            Self::Access
            | Self::FileChanged
            | Self::MetadataMismatch
            | Self::IdentityConflict
            | Self::LostAfterIndex => Group::Source,
            Self::InvalidMetadata | Self::CorruptPixels => Group::Corrupt,
            Self::NotDicom | Self::NonImage => Group::OutOfScope,
            Self::Cancelled => Group::Cancel,
            Self::Internal => Group::Internal,
            Self::Unknown => Group::Unknown,
        }
    }
}

impl Group {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Codec => "CODEC",
            Self::Profile => "PROFILE",
            Self::Setting => "SETTING",
            Self::Source => "SOURCE",
            Self::Corrupt => "CORRUPT_DATA",
            Self::OutOfScope => "OUT_OF_SCOPE",
            Self::Cancel => "CANCEL",
            Self::Internal => "INTERNAL",
            Self::Unknown => "UNKNOWN",
        }
    }

    pub const fn text(self) -> &'static str {
        match self {
            Self::Codec => "codec / build feature",
            Self::Profile => "unsupported or unknown profile",
            Self::Setting => "configuration (budget, time, limit)",
            Self::Source => "source problem (access, changed file, identity)",
            Self::Corrupt => "corrupt data",
            Self::OutOfScope => "not an image / not DICOM (not an error)",
            Self::Cancel => "cancelled",
            Self::Internal => "internal error of the tool",
            Self::Unknown => "unknown",
        }
    }
}

/// Discovery / read result of a file that was not indexed.
pub fn issue_reason(b: IssueBucket) -> Option<Reason> {
    Some(match b {
        IssueBucket::NotPart10 => Reason::NotDicom,
        IssueBucket::NonImageObject => Reason::NonImage,
        IssueBucket::UnsupportedTransferSyntax => Reason::UnsupportedTransferSyntax,
        IssueBucket::InvalidDicom => Reason::InvalidMetadata,
        IssueBucket::FileSizeLimit | IssueBucket::ReadLimit => Reason::ReadLimit,
        IssueBucket::Io => Reason::Access,
        IssueBucket::WorkerPanic => Reason::Internal,
        // Items that are not in the file counter, or that come from the discovery policy, are
        // reported separately.
        IssueBucket::DirectoryUnreadable
        | IssueBucket::LinkSkipped
        | IssueBucket::DirectoryDepthLimit
        | IssueBucket::InstanceLimitSkipped
        | IssueBucket::ExtensionSkipped => return None,
    })
}

pub const fn bucket_code(b: IssueBucket) -> &'static str {
    match b {
        IssueBucket::NotPart10 => "NOT_PART10",
        IssueBucket::NonImageObject => "NON_IMAGE_OBJECT",
        IssueBucket::UnsupportedTransferSyntax => "UNSUPPORTED_TRANSFER_SYNTAX",
        IssueBucket::InvalidDicom => "INVALID_DICOM",
        IssueBucket::FileSizeLimit => "FILE_SIZE_LIMIT",
        IssueBucket::ReadLimit => "READ_LIMIT",
        IssueBucket::Io => "IO",
        IssueBucket::DirectoryUnreadable => "DIRECTORY_UNREADABLE",
        IssueBucket::LinkSkipped => "LINK_SKIPPED",
        IssueBucket::DirectoryDepthLimit => "DIRECTORY_DEPTH_LIMIT",
        IssueBucket::InstanceLimitSkipped => "INSTANCE_LIMIT_SKIPPED",
        IssueBucket::ExtensionSkipped => "EXTENSION_SKIPPED",
        IssueBucket::WorkerPanic => "WORKER_PANIC",
    }
}

/// Reason for a decode error (from the type; text is not parsed).
pub fn decode_reason(e: &DecodeError) -> Reason {
    match e {
        DecodeError::Source(SourceProblem::Changed) | DecodeError::Invalidated => {
            Reason::FileChanged
        }
        DecodeError::Source(SourceProblem::NotFound | SourceProblem::Io) => Reason::Access,
        DecodeError::Dicom(f) => match f.fault {
            DicomFault::Io => Reason::Access,
            DicomFault::FileChanged => Reason::FileChanged,
            DicomFault::InvalidDicom | DicomFault::InvalidMetadata => Reason::InvalidMetadata,
            DicomFault::UnsupportedTransferSyntax => Reason::UnsupportedTransferSyntax,
            DicomFault::UnsupportedPixelFormat | DicomFault::UnsupportedProfile => {
                Reason::UnsupportedProfile
            }
            DicomFault::CorruptPixels | DicomFault::FrameOutOfRange => Reason::CorruptPixels,
            DicomFault::ResourceLimit => Reason::ReadLimit,
            DicomFault::Cancelled => Reason::Cancelled,
            DicomFault::Calibration | DicomFault::Geometry => Reason::InvalidMetadata,
        },
        DecodeError::Rle(_)
        | DecodeError::Jpeg(_)
        | DecodeError::JpegBaseline(_)
        | DecodeError::Codestream(_) => Reason::CorruptPixels,
        DecodeError::Unsupported(_) => Reason::UnsupportedProfile,
        DecodeError::Resource(_) | DecodeError::Allocation | DecodeError::QueueFull => {
            Reason::Budget
        }
        DecodeError::Cancelled => Reason::Cancelled,
        DecodeError::Shutdown => Reason::Internal,
        DecodeError::MetadataMismatch(_) => Reason::MetadataMismatch,
    }
}

/// The gray `.50`, the `.57` / `.70` and the color `.50` features of this build.
pub const JPEG_BASELINE: bool = cfg!(feature = "jpeg-baseline");
pub const JPEG_LOSSLESS: bool = cfg!(feature = "jpeg-lossless");
pub const JPEG_COLOR: bool = cfg!(feature = "jpeg-color");
/// `.80` / `.81` and `.90` / `.91`, gray and color.
pub const JPEG_LS: bool = cfg!(feature = "jpeg-ls");
pub const JPEG_2000: bool = cfg!(feature = "jpeg-2000");

/// The features of this build as one line; `mark` writes one state.
pub fn build_line(mark: fn(bool) -> &'static str) -> String {
    [
        ("jpeg-lossless", JPEG_LOSSLESS),
        ("jpeg-baseline", JPEG_BASELINE),
        ("jpeg-color", JPEG_COLOR),
        ("jpeg-ls", JPEG_LS),
        ("jpeg-2000", JPEG_2000),
    ]
    .map(|(name, on)| format!("{name} {}", mark(on)))
    .join(", ")
}

/// The static reason, from metadata, why a stack is not displayable in the catalog
/// (`UnsupportedPixels`).
pub fn static_reason(sig: &StackSignature) -> Reason {
    let color = sig.samples_per_pixel == 3;
    match TsFamily::of(sig.transfer_syntax) {
        // Color has its own feature; no build reads color JPEG Lossless.
        TsFamily::Jpeg50 if color && !JPEG_COLOR => Reason::FeatureDisabled,
        TsFamily::Jpeg50 | TsFamily::Jpeg57 | TsFamily::Jpeg70 if color => Reason::ProfileColor,
        TsFamily::Jpeg50 if !JPEG_BASELINE => Reason::FeatureDisabled,
        TsFamily::Jpeg57 | TsFamily::Jpeg70 if !JPEG_LOSSLESS => Reason::FeatureDisabled,
        TsFamily::JpegLs | TsFamily::JpegLsNear if !JPEG_LS => Reason::FeatureDisabled,
        TsFamily::Jpeg2000Lossless | TsFamily::Jpeg2000 if !JPEG_2000 => Reason::FeatureDisabled,
        TsFamily::Jpeg51
        | TsFamily::JpegXl
        | TsFamily::Deflated
        | TsFamily::BigEndian
        | TsFamily::OtherEncapsulated
        | TsFamily::Unknown => Reason::UnsupportedTransferSyntax,
        _ if color => Reason::ProfileColor,
        _ if sig.frames > 1 => Reason::ProfileMultiframe,
        _ if !matches!(sig.bits_allocated, 8 | 16) => Reason::ProfileBits,
        _ => Reason::UnsupportedProfile,
    }
}

/// Transfer syntax family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TsFamily {
    Native,
    Deflated,
    BigEndian,
    Rle,
    Jpeg50,
    Jpeg51,
    Jpeg57,
    Jpeg70,
    JpegLs,
    JpegLsNear,
    Jpeg2000Lossless,
    Jpeg2000,
    JpegXl,
    OtherEncapsulated,
    Unknown,
}

impl TsFamily {
    pub fn of(ts: TransferSyntax) -> Self {
        match ts {
            TransferSyntax::ImplicitVrLittleEndian | TransferSyntax::ExplicitVrLittleEndian => {
                Self::Native
            }
            TransferSyntax::DeflatedExplicitVrLittleEndian => Self::Deflated,
            TransferSyntax::ExplicitVrBigEndian => Self::BigEndian,
            TransferSyntax::JpegBaseline => Self::Jpeg50,
            TransferSyntax::JpegExtended => Self::Jpeg51,
            TransferSyntax::JpegLossless => Self::Jpeg57,
            TransferSyntax::JpegLosslessSv1 => Self::Jpeg70,
            TransferSyntax::JpegLsLossless => Self::JpegLs,
            TransferSyntax::JpegLsNear => Self::JpegLsNear,
            TransferSyntax::Jpeg2000Lossless => Self::Jpeg2000Lossless,
            TransferSyntax::Jpeg2000 => Self::Jpeg2000,
            TransferSyntax::JpegXl => Self::JpegXl,
            TransferSyntax::Rle => Self::Rle,
            TransferSyntax::OtherEncapsulated => Self::OtherEncapsulated,
            TransferSyntax::Unknown => Self::Unknown,
        }
    }

    pub const fn code(self) -> &'static str {
        match self {
            Self::Native => "NATIVE",
            Self::Deflated => "DEFLATED",
            Self::BigEndian => "BIG_ENDIAN",
            Self::Rle => "RLE",
            Self::Jpeg50 => "JPEG_50",
            Self::Jpeg51 => "JPEG_51",
            Self::Jpeg57 => "JPEG_57",
            Self::Jpeg70 => "JPEG_70",
            Self::JpegLs => "JPEG_LS_80",
            Self::JpegLsNear => "JPEG_LS_81",
            Self::Jpeg2000Lossless => "JPEG_2000_90",
            Self::Jpeg2000 => "JPEG_2000_91",
            Self::JpegXl => "JPEG_XL",
            Self::OtherEncapsulated => "OTHER_ENCAPSULATED",
            Self::Unknown => "UNKNOWN",
        }
    }
}

/// SOP class family: known UIDs are mapped to a fixed name; the UID is not written to the report.
pub fn sop_family(uid: Option<&str>) -> &'static str {
    let Some(uid) = uid else {
        return "UNKNOWN";
    };
    const P: &str = "1.2.840.10008.5.1.4.1.1.";
    let Some(rest) = uid.strip_prefix(P) else {
        return "OTHER";
    };
    match rest {
        "2" => "CT",
        "2.1" | "2.2" => "CT_ENHANCED",
        "4" => "MR",
        "4.1" | "4.2" | "4.3" | "4.4" => "MR_ENHANCED",
        "1" => "CR",
        "1.1" | "1.1.1" => "DX",
        "1.2" | "1.2.1" => "MG",
        "1.3" | "1.3.1" => "IO",
        "6.1" => "US",
        "3.1" => "US_MULTIFRAME",
        "6.2" => "US_ENHANCED",
        "7" => "SC",
        "7.1" | "7.2" | "7.3" | "7.4" => "SC_MULTIFRAME",
        "12.1" => "XA",
        "12.2" => "RF",
        "12.1.1" | "12.2.1" => "XA_RF_ENHANCED",
        "20" => "NM",
        "128" | "130" => "PET",
        "481.1" => "RT_IMAGE",
        "104.1" => "ENCAPSULATED_PDF",
        r if r.starts_with("88.") => "STRUCTURED_REPORT",
        r if r.starts_with("77.1") => "VL",
        _ => "OTHER",
    }
}

/// Modality: only known short codes; free text becomes OTHER / UNKNOWN.
pub fn modality(m: Option<&str>) -> &'static str {
    match m.map(str::trim) {
        None | Some("") => "UNKNOWN",
        Some("CT") => "CT",
        Some("MR") => "MR",
        Some("CR") => "CR",
        Some("DX") => "DX",
        Some("MG") => "MG",
        Some("US") => "US",
        Some("XA") => "XA",
        Some("RF") => "RF",
        Some("NM") => "NM",
        Some("PT") => "PT",
        Some("OT") => "OT",
        Some("SC") => "SC",
        Some("IO") => "IO",
        Some("RTIMAGE") => "RTIMAGE",
        Some(_) => "OTHER",
    }
}

pub fn color_group(sig: &StackSignature) -> &'static str {
    match sig.samples_per_pixel {
        1 => "MONOCHROME",
        3 => "COLOR",
        _ => "OTHER",
    }
}

pub fn bits_group(sig: &StackSignature) -> &'static str {
    match sig.bits_allocated {
        8 => "BITS_8",
        16 => "BITS_16",
        32 => "BITS_32",
        _ => "BITS_OTHER",
    }
}

pub fn frames_group(frames: u32) -> &'static str {
    if frames > 1 {
        "MULTI_FRAME"
    } else {
        "SINGLE_FRAME"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_text_never_passes_through() {
        assert_eq!(sop_family(Some("1.2.3.4.5")), "OTHER");
        assert_eq!(sop_family(Some("1.2.840.10008.5.1.4.1.1.999")), "OTHER");
        assert_eq!(sop_family(None), "UNKNOWN");
        assert_eq!(
            sop_family(Some("1.2.840.10008.5.1.4.1.1.7.4")),
            "SC_MULTIFRAME"
        );
        assert_eq!(modality(Some("HASTA-ADI")), "OTHER");
        assert_eq!(modality(Some(" CT ")), "CT");
    }

    #[test]
    fn every_reason_has_an_uppercase_code_and_a_group() {
        use Reason::*;
        for r in [
            NotDicom,
            NonImage,
            UnsupportedTransferSyntax,
            FeatureDisabled,
            UnsupportedProfile,
            ProfileColor,
            ProfileMultiframe,
            ProfileBits,
            InvalidMetadata,
            CorruptPixels,
            ReadLimit,
            Access,
            FileChanged,
            MetadataMismatch,
            IdentityConflict,
            LostAfterIndex,
            ClipFrameLimit,
            Budget,
            Timeout,
            Cancelled,
            Internal,
            Unknown,
        ] {
            assert!(
                r.code()
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b == b'_' || b.is_ascii_digit())
            );
            let _ = r.group().code();
        }
    }
}
