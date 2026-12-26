use std::sync::Arc;

use lean_dicom::{
    Calibration, DisplayInfo, GeometryTags, PixelBuffer, PixelFormat, PixelPadding, Rescale,
};
use lean_resources::{ByteCount, TrackedBuffer};

use crate::request::FrameKey;

/// Raw stored values (the modality transform is NOT APPLIED), at the source width.
#[derive(Debug)]
pub enum FramePixels {
    U8(TrackedBuffer<u8>),
    I8(TrackedBuffer<i8>),
    U16(TrackedBuffer<u16>),
    I16(TrackedBuffer<i16>),
    /// 3 bytes of RGB per pixel (the conversion is applied once, in `lean_dicom::color`). The gray
    /// window/VOI/HU/statistics paths do not accept this kind.
    Rgb8(TrackedBuffer<u8>),
}

impl FramePixels {
    /// Number of pixels (bytes / 3 for color).
    pub fn len(&self) -> usize {
        match self {
            Self::U8(b) => b.len(),
            Self::Rgb8(b) => b.len() / 3,
            Self::I8(b) => b.len(),
            Self::U16(b) => b.len(),
            Self::I16(b) => b.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn byte_len(&self) -> ByteCount {
        match self {
            Self::U8(b) => b.reserved_bytes(),
            Self::I8(b) => b.reserved_bytes(),
            Self::U16(b) => b.reserved_bytes(),
            Self::I16(b) => b.reserved_bytes(),
            Self::Rgb8(b) => b.reserved_bytes(),
        }
    }
    pub fn get(&self, i: usize) -> Option<i32> {
        match self {
            Self::U8(b) => b.as_slice().get(i).map(|&v| i32::from(v)),
            Self::I8(b) => b.as_slice().get(i).map(|&v| i32::from(v)),
            Self::U16(b) => b.as_slice().get(i).map(|&v| i32::from(v)),
            Self::I16(b) => b.as_slice().get(i).map(|&v| i32::from(v)),
            Self::Rgb8(_) => None,
        }
    }
    /// COPIES (for tests/comparison); not used on the production path.
    pub fn to_pixel_buffer(&self) -> PixelBuffer {
        match self {
            Self::U8(b) => PixelBuffer::U8(b.as_slice().to_vec()),
            Self::I8(b) => PixelBuffer::I8(b.as_slice().to_vec()),
            Self::U16(b) => PixelBuffer::U16(b.as_slice().to_vec()),
            Self::I16(b) => PixelBuffer::I16(b.as_slice().to_vec()),
            Self::Rgb8(b) => PixelBuffer::Rgb8(b.as_slice().to_vec()),
        }
    }
}

/// The IMMUTABLE summary of the source identity kept with the frame: the values REALLY read from
/// the file during decoding. Every subscriber's expectation (`ExpectedIdentity`) is compared with
/// it; a user's expectation is never copied into it. The Debug output contains no UID or position.
#[derive(Clone, PartialEq)]
pub struct FrameIdentity {
    pub study_instance_uid: Option<Box<str>>,
    pub series_instance_uid: Option<Box<str>>,
    pub sop_instance_uid: Option<Box<str>>,
    pub rows: u16,
    pub columns: u16,
    pub image_position: Option<[f64; 3]>,
}

impl std::fmt::Debug for FrameIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameIdentity")
            .field("rows", &self.rows)
            .field("columns", &self.columns)
            .field("uids", &"<hidden>")
            .field("position", &"<hidden>")
            .finish()
    }
}

/// A decoded raw frame. Shared through `Arc` (`FrameHandle`); the payload reservation lives until
/// the last owner drops it.
///
/// Only the decode engine produces it and it is read-only from outside: `instance` and the content
/// cannot change apart, so plans and statistics tied to `instance` cannot be applied to other
/// pixels or calibration.
///
/// ```
/// fn read(f: &lean_decode::DecodedFrame) -> (u64, usize) {
///     (f.instance(), f.pixels().len())
/// }
/// ```
///
/// ```compile_fail,E0616
/// fn write(f: &mut lean_decode::DecodedFrame) {
///     f.instance = 1;
/// }
/// ```
///
/// ```compile_fail,E0616
/// fn write(a: &mut lean_decode::DecodedFrame, b: &mut lean_decode::DecodedFrame) {
///     std::mem::swap(&mut a.pixels, &mut b.pixels);
/// }
/// ```
pub struct DecodedFrame {
    /// The series context is NOT EMBEDDED in the frame (the same immutable data can serve several
    /// series); series membership is kept at the level of the cache entry and the subscription.
    pub(crate) key: FrameKey,
    pub(crate) format: PixelFormat,
    pub(crate) pixels: FramePixels,
    /// The raw calibration tags of the file; the transform is NOT applied EARLY (the buffer is not
    /// converted to f32/f64).
    pub(crate) calibration: Calibration,
    /// The display tags of the file (WC/WW presets, VOI LUT function, Presentation LUT Shape).
    /// Copied once at decode time; the file is not read again for every render.
    pub(crate) display: DisplayInfo,
    /// For reference only: image plane/spacing tags (to compare with the geometry in the index).
    pub(crate) geometry: GeometryTags,
    /// The immutable identity summary read from the file (the expectation check for every
    /// subscriber).
    pub(crate) identity: FrameIdentity,
    /// A decode instance id that is UNIQUE for the whole process (never reused). Caches derived per
    /// frame (for example the auto window statistics) are tied to it: different content decoded
    /// again with the same path/size/mtime is another instance.
    pub(crate) instance: u64,
    /// The transfer syntax of the file this frame was decoded from was lossy (`.50`). The label is
    /// published on screen together with the frame; it is read from the file at decode time.
    pub(crate) lossy: Option<lean_dicom::PixelCodec>,
    /// The file declares (0028,2110) = "01" (the method is unknown; Native included).
    pub(crate) lossy_recorded: bool,
}

static NEXT_INSTANCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A new, unique decode instance id.
pub(crate) fn next_instance() -> u64 {
    NEXT_INSTANCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl std::fmt::Debug for DecodedFrame {
    /// The path, UID and position are not written.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecodedFrame")
            .field("instance", &self.instance)
            .field("frame", &self.key.frame)
            .field("format", &self.format)
            .field("payload", &self.payload_bytes())
            .field("identity", &self.identity)
            .finish_non_exhaustive()
    }
}

pub type FrameHandle = Arc<DecodedFrame>;

impl DecodedFrame {
    pub fn key(&self) -> &FrameKey {
        &self.key
    }
    pub fn format(&self) -> &PixelFormat {
        &self.format
    }
    pub fn pixels(&self) -> &FramePixels {
        &self.pixels
    }
    pub fn calibration(&self) -> &Calibration {
        &self.calibration
    }
    pub fn display(&self) -> &DisplayInfo {
        &self.display
    }
    pub fn geometry(&self) -> &GeometryTags {
        &self.geometry
    }
    pub fn identity(&self) -> &FrameIdentity {
        &self.identity
    }
    /// The decode instance id, unique for the whole process.
    pub fn instance(&self) -> u64 {
        self.instance
    }
    /// Decoded from a lossy compressed source (JPEG Baseline `.50`). `false` for other formats;
    /// this is not a "lossless" claim (the history of the source is unknown).
    pub fn lossy(&self) -> bool {
        self.lossy.is_some()
    }
    /// The codec behind `lossy`; `.91` counts although its stream may be lossless.
    pub fn lossy_codec(&self) -> Option<lean_dicom::PixelCodec> {
        self.lossy
    }
    /// The file declares a history of lossy compression (0028,2110 = 01). The method is unknown; if
    /// the field is missing the value is `false`, and that is no guarantee of losslessness.
    pub fn lossy_recorded(&self) -> bool {
        self.lossy_recorded
    }

    /// A color frame (gray operations do not apply).
    pub fn is_color(&self) -> bool {
        self.format.is_color()
    }

    pub fn payload_bytes(&self) -> ByteCount {
        self.pixels.byte_len()
    }
    pub fn rows(&self) -> u32 {
        self.format.rows()
    }
    pub fn columns(&self) -> u32 {
        self.format.columns()
    }
    pub fn rescale(&self) -> lean_dicom::Result<Option<Rescale>> {
        self.calibration.rescale()
    }
    pub fn padding(&self) -> lean_dicom::Result<Option<PixelPadding>> {
        self.calibration.padding(&self.format)
    }
}
