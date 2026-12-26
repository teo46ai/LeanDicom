//! Reader: limits → structural preflight → back-end metadata decoding → pixel decoding (separate
//! call).
//!
//! The metadata path never touches PixelData: the stream given to the back end ends at the pixel
//! header. Metadata success does NOT show that the pixel payload is sound; pixel validity is
//! checked only inside `decode_frame` (length + file bound).

use std::cell::RefCell;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::rc::Rc;

use crate::backend::{Backend, DicomRs};
use crate::color::{Carrier, ColorSource};
use crate::error::{DicomError, InvalidReason, LimitKind, PixelFormatIssue, Result, RleDefect};
use crate::frames::{self, Start};
use crate::limits::ReadLimits;
use crate::metadata::{DicomMetadata, FileInfo, build};
use crate::pixel::{DecodedFrame, PixelBuffer, PixelFormat, stored_value};
use crate::scan::{DOUBLE_FLOAT_PIXEL_DATA, FLOAT_PIXEL_DATA, PIXEL_DATA, scan};
use crate::transfer_syntax::PixelCodec;

/// Measures reads from the source. It sits below `BufReader`, so it sees the real amount of buffer
/// fills. Measured: bytes returned, bytes requested, call count, and the highest file offset
/// reached in the source (shows whether read-ahead spilled into the pixel region).
#[derive(Default)]
struct Meter {
    returned: u64,
    requested: u64,
    calls: u64,
    pos: u64,
    high_water: u64,
}

struct CountingReader<R> {
    inner: R,
    meter: Rc<RefCell<Meter>>,
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        let mut m = self.meter.borrow_mut();
        m.returned += n as u64;
        m.requested += buf.len() as u64;
        m.calls += 1;
        m.pos += n as u64;
        m.high_water = m.high_water.max(m.pos);
        Ok(n)
    }
}

impl<R: Seek> Seek for CountingReader<R> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let p = self.inner.seek(pos)?;
        self.meter.borrow_mut().pos = p;
        Ok(p)
    }
}

/// Measurements of one read. Byte values are the amounts returned from the SOURCE (the file
/// stream); OS cache and physical disk reads are NOT included in these numbers.
///
/// Two separate concepts: (1) building PixelData in memory (never done) and (2) the `BufReader`
/// buffer reading ahead in the file beyond the metadata (`read_ahead_past_metadata`). Bytes read
/// ahead stay in the buffer and are discarded; they are not parsed or stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadStats {
    pub file_size: u64,
    /// Bytes returned from the source during the structural preflight.
    pub scan_bytes: u64,
    /// EXTRA bytes returned from the source during back-end decoding. 0 if the header is in the
    /// preflight buffer.
    pub parse_bytes: u64,
    /// Total bytes requested in `read` calls to the source (buffer size × calls).
    pub requested_bytes: u64,
    /// Number of `read` calls made to the source.
    pub source_reads: u64,
    /// Length of the metadata region (up to the PixelData header).
    pub metadata_region: u64,
    /// Highest file offset reached in the source.
    pub high_water: u64,
    /// `high_water - metadata_region`: bytes the buffer read ahead beyond the metadata.
    pub read_ahead_past_metadata: u64,
}

/// The metadata without the functional group sequences: their values were collected by the scanner,
/// and as a data set tree they would take many times their size in memory.
struct Spliced<'a, R> {
    inner: &'a mut BufReader<R>,
    pos: u64,
    end: u64,
    /// Ascending file ranges to leave out.
    cuts: &'a [(u64, u64)],
}

impl<R: Read + Seek> Read for Spliced<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while let Some((&(from, to), rest)) = self.cuts.split_first() {
            if self.pos < from {
                break;
            }
            let gap = i64::try_from(to - self.pos).map_err(std::io::Error::other)?;
            self.inner.seek_relative(gap)?;
            self.pos = to;
            self.cuts = rest;
        }
        let stop = self.cuts.first().map_or(self.end, |c| c.0.min(self.end));
        let left = usize::try_from(stop.saturating_sub(self.pos)).unwrap_or(usize::MAX);
        let n = left.min(buf.len());
        let n = self.inner.read(&mut buf[..n])?;
        self.pos += n as u64;
        Ok(n)
    }
}

/// Owner of temporary memory: when dropped, the reservation is returned. The full decoder path
/// keeps it.
pub trait ScratchGuard {}
impl<T> ScratchGuard for T {}

/// Caller control during decoding: cancellation and acceptance of temporary (compressed data)
/// memory.
///
/// `scratch(bytes)` is called BEFORE EVERY temporary allocation; if it returns an error, no
/// allocation is made and decoding ends with that error. The returned guard for temporary memory is
/// held until it is released.
pub struct DecodeControl<'a> {
    pub cancelled: &'a dyn Fn() -> bool,
    pub scratch: &'a dyn Fn(u64) -> Result<Box<dyn ScratchGuard + 'a>>,
    /// Where the frame index of an encapsulated object is kept between two calls (optional).
    pub index: Option<&'a dyn crate::frames::FrameIndexStore>,
}

impl<'a> DecodeControl<'a> {
    /// Unlimited temporary memory acceptance (only the `ReadLimits` limits apply).
    pub fn new(cancelled: &'a dyn Fn() -> bool) -> Self {
        Self {
            cancelled,
            scratch: &|_| Ok(Box::new(())),
            index: None,
        }
    }
}

/// File reader. `B` is the back end (default `dicom-rs`); static dispatch.
#[derive(Debug, Clone, Copy)]
pub struct DicomReader<B: Backend = DicomRs> {
    backend: B,
    limits: ReadLimits,
}

impl Default for DicomReader<DicomRs> {
    fn default() -> Self {
        Self::new(ReadLimits::default())
    }
}

impl DicomReader<DicomRs> {
    pub fn new(limits: ReadLimits) -> Self {
        Self {
            backend: DicomRs,
            limits,
        }
    }
}

fn open(path: &Path) -> Result<(File, u64)> {
    let f = File::open(path)?;
    let len = f.metadata()?.len();
    Ok((f, len))
}

impl<B: Backend> DicomReader<B> {
    pub fn with_backend(backend: B, limits: ReadLimits) -> Self {
        Self { backend, limits }
    }

    pub fn limits(&self) -> &ReadLimits {
        &self.limits
    }

    /// Metadata only. The file size limit is checked before the file is opened.
    pub fn read_metadata(&self, path: &Path) -> Result<DicomMetadata> {
        self.read_metadata_with_stats(path).map(|(m, _)| m)
    }

    pub fn read_metadata_with_stats(&self, path: &Path) -> Result<(DicomMetadata, ReadStats)> {
        let len = std::fs::metadata(path)?.len();
        self.limits.check_file(len, true)?;
        let (f, len) = open(path)?;
        self.read_metadata_from(f, len)
    }

    /// From any `Read + Seek` source. `len` is the total length of the source.
    pub fn read_metadata_from<R: Read + Seek>(
        &self,
        source: R,
        len: u64,
    ) -> Result<(DicomMetadata, ReadStats)> {
        self.limits.check_file(len, true)?;
        let meter = Rc::new(RefCell::new(Meter::default()));
        let mut br = BufReader::new(CountingReader {
            inner: source,
            meter: Rc::clone(&meter),
        });
        let layout = scan(&mut br, len, &self.limits)?;
        if !layout.transfer_syntax.walkable() {
            return Err(DicomError::UnsupportedTransferSyntax(
                layout.transfer_syntax,
            ));
        }
        let scan_bytes = meter.borrow().returned;
        // Rewinding does NOT discard the buffer: `seek_relative` does not touch the source if the
        // target is inside the buffer. (`seek(Start(0))` used to discard the buffer and read the
        // same header a second time.)
        let here = br.stream_position()?;
        br.seek_relative(-i64::try_from(here).map_err(|_| DicomError::ArithmeticOverflow)?)?;
        let data = self.backend.read_header(Spliced {
            inner: &mut br,
            pos: 0,
            end: layout.metadata_end,
            cuts: &layout.groups.ranges,
        })?;
        let m = meter.borrow();
        let parse_bytes = m.returned - scan_bytes;
        let file = FileInfo {
            transfer_syntax: layout.transfer_syntax,
            file_size: len,
            pixel_data: layout.pixel,
        };
        let meta = build(&data, file, layout.groups, &self.limits)?;
        self.limits.check_file(len, meta.enhanced.is_some())?;
        Ok((
            meta,
            ReadStats {
                file_size: len,
                scan_bytes,
                parse_bytes,
                requested_bytes: m.requested,
                source_reads: m.calls,
                metadata_region: layout.metadata_end,
                high_water: m.high_water,
                read_ahead_past_metadata: m.high_water.saturating_sub(layout.metadata_end),
            },
        ))
    }

    /// Metadata + single frame.
    pub fn read_frame(&self, path: &Path) -> Result<(DicomMetadata, DecodedFrame)> {
        let (meta, _) = self.read_metadata_with_stats(path)?;
        let frame = self.decode_frame(path, &meta)?;
        Ok((meta, frame))
    }

    /// Decodes a single frame. Only single-frame, uncompressed little-endian or RLE Lossless,
    /// MONOCHROME1/2, 8/16-bit integer are supported; others are not silently interpreted and raise
    /// an error.
    pub fn decode_frame(&self, path: &Path, meta: &DicomMetadata) -> Result<DecodedFrame> {
        let (f, len) = open(path)?;
        self.decode_frame_from(f, len, meta)
    }

    pub fn decode_frame_from<R: Read + Seek>(
        &self,
        source: R,
        len: u64,
        meta: &DicomMetadata,
    ) -> Result<DecodedFrame> {
        self.decode_frame_cancellable(source, len, meta, &|| false)
            .map(|(frame, _)| frame)
    }

    /// Version without temporary memory acceptance; for `cancelled`, see `decode_frame_controlled`.
    pub fn decode_frame_cancellable<R: Read + Seek>(
        &self,
        source: R,
        len: u64,
        meta: &DicomMetadata,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(DecodedFrame, u64)> {
        self.decode_frame_controlled(source, len, meta, &DecodeControl::new(cancelled))
    }

    /// Decoding by frame index (0-based). In a single-frame object only `frame == 0` is valid, and
    /// all existing codec paths are used unchanged. A multi-frame object is accepted only in the
    /// classic Native profile (`DicomMetadata::multiframe_support`) or in the color profile
    /// (`color_support`); only the bytes of the target frame are read.
    pub fn decode_frame_at_controlled<R: Read + Seek>(
        &self,
        mut source: R,
        len: u64,
        meta: &DicomMetadata,
        frame: u32,
        control: &DecodeControl<'_>,
    ) -> Result<(DecodedFrame, u64)> {
        let desc = meta.image.ok_or(DicomError::UnsupportedPixelFormat(
            PixelFormatIssue::NoPixelData,
        ))?;
        let frames = desc.number_of_frames;
        if frame >= frames {
            return Err(DicomError::FrameIndexOutOfRange { frame, frames });
        }
        if frames == 1 {
            return self.decode_frame_controlled(source, len, meta, control);
        }
        self.limits.check_file(len, meta.enhanced.is_some())?;
        if len != meta.file.file_size {
            return Err(DicomError::InvalidDicom(InvalidReason::FileChanged));
        }
        if meta.color_route() && meta.enhanced.is_none() {
            return self.decode_color(source, len, meta, frame, control);
        }
        meta.multiframe_support()
            .map_err(DicomError::UnsupportedMultiframeProfile)?;
        let px = meta
            .file
            .pixel_data
            .ok_or(DicomError::UnsupportedPixelFormat(
                PixelFormatIssue::NoPixelData,
            ))?;
        if px.tag != PIXEL_DATA {
            return Err(DicomError::UnsupportedMultiframeProfile("piksel-etiketi"));
        }
        #[cfg(any(feature = "jpeg-ls", feature = "jpeg-2000"))]
        if let Some(codec) = meta.file.transfer_syntax.pixel_codec()
            && codec.codestream()
        {
            return self.decode_stream(source, len, meta, (codec, frame), control);
        }
        if px.length.is_none() && meta.enhanced.is_some() {
            return self.decode_enhanced(source, len, meta, frame, control);
        }
        let Some(declared) = px.length else {
            return Err(DicomError::UnsupportedMultiframeProfile(
                "sikistirilmis-cok-kare",
            ));
        };
        let format = PixelFormat::from_descriptor(&desc, &self.limits)?;
        let frame_bytes = format.frame_bytes()?;
        ReadLimits::check(
            LimitKind::DecodedPixelBytes,
            frame_bytes,
            self.limits.max_decoded_pixel_bytes,
        )?;
        // Frames are contiguous; even-length padding only at the end of the whole Pixel Data (PS3.5
        // §8).
        let total = frame_bytes
            .checked_mul(u64::from(frames))
            .ok_or(DicomError::ArithmeticOverflow)?;
        let padded = total
            .checked_add(total & 1)
            .ok_or(DicomError::ArithmeticOverflow)?;
        let declared = u64::from(declared);
        if declared != total && declared != padded {
            return Err(DicomError::InvalidPixelLength {
                expected: total,
                found: declared,
            });
        }
        let end = px
            .value_offset
            .checked_add(declared)
            .ok_or(DicomError::ArithmeticOverflow)?;
        if end > len {
            return Err(DicomError::TruncatedData);
        }
        let start = frame_bytes
            .checked_mul(u64::from(frame))
            .and_then(|o| px.value_offset.checked_add(o))
            .ok_or(DicomError::ArithmeticOverflow)?;
        if (control.cancelled)() {
            return Err(DicomError::Cancelled);
        }
        source.seek(SeekFrom::Start(start))?;
        let count = usize::try_from(u64::from(format.rows()) * u64::from(format.columns()))
            .map_err(|_| DicomError::ArithmeticOverflow)?;
        let pixels = read_pixels(&mut (&mut source).take(frame_bytes), &format, count)?;
        Ok((DecodedFrame { format, pixels }, frame_bytes))
    }

    /// Same as `decode_frame_from`; `control.cancelled` interrupts RLE, JPEG Lossless and JPEG
    /// Baseline decoding at intervals (if native pixel reading has started, it completes). The
    /// second value is the source byte count parsed for the pixels.
    pub fn decode_frame_controlled<R: Read + Seek>(
        &self,
        mut source: R,
        len: u64,
        meta: &DicomMetadata,
        control: &DecodeControl<'_>,
    ) -> Result<(DecodedFrame, u64)> {
        let cancelled = control.cancelled;
        self.limits.check_file(len, meta.enhanced.is_some())?;
        if len != meta.file.file_size {
            return Err(DicomError::InvalidDicom(InvalidReason::FileChanged));
        }
        if meta.part_of_object {
            return Err(DicomError::UnsupportedMultiframeProfile(
                "a frame view has no pixels of its own",
            ));
        }
        if let Some(Err(why)) = meta.enhanced_support() {
            return Err(DicomError::UnsupportedMultiframeProfile(why));
        }
        let codestream = meta.file.transfer_syntax.pixel_codec();
        if meta.enhanced.is_some()
            && meta.file.pixel_data.is_some_and(|p| p.length.is_none())
            && !codestream.is_some_and(PixelCodec::codestream)
        {
            return self.decode_enhanced(source, len, meta, 0, control);
        }
        // A color photometric interpretation has its own narrow profile and its own codec choice.
        if meta.color_route() && meta.image.is_some_and(|d| d.number_of_frames == 1) {
            return self.decode_color(source, len, meta, 0, control);
        }
        let ts = meta.file.transfer_syntax;
        let codec = ts
            .pixel_codec()
            .ok_or(DicomError::UnsupportedTransferSyntax(ts))?;
        let desc = meta.image.ok_or(DicomError::UnsupportedPixelFormat(
            PixelFormatIssue::NoPixelData,
        ))?;
        let px = meta
            .file
            .pixel_data
            .ok_or(DicomError::UnsupportedPixelFormat(
                PixelFormatIssue::NoPixelData,
            ))?;
        if desc.number_of_frames != 1 {
            return Err(DicomError::UnsupportedMultiframe {
                frames: desc.number_of_frames,
            });
        }
        let issue = |i| Err(DicomError::UnsupportedPixelFormat(i));
        if px.tag == FLOAT_PIXEL_DATA {
            return issue(PixelFormatIssue::FloatPixelData);
        }
        if px.tag == DOUBLE_FLOAT_PIXEL_DATA {
            return issue(PixelFormatIssue::DoubleFloatPixelData);
        }
        debug_assert_eq!(px.tag, PIXEL_DATA);
        #[cfg(any(feature = "jpeg-ls", feature = "jpeg-2000"))]
        if codec.codestream() {
            return self.decode_stream(source, len, meta, (codec, 0), control);
        }
        if codec == PixelCodec::Rle {
            if px.length.is_some() {
                return Err(DicomError::InvalidRle(RleDefect::NotEncapsulated));
            }
            let format = PixelFormat::from_descriptor(&desc, &self.limits)?;
            ReadLimits::check(
                LimitKind::DecodedPixelBytes,
                format.frame_bytes()?,
                self.limits.max_decoded_pixel_bytes,
            )?;
            if px.extended_offsets || px.extended_lengths {
                // Both may be present together (A.4); on their own, one of them is invalid.
                return if px.extended_offsets && px.extended_lengths {
                    issue(PixelFormatIssue::ExtendedOffsetTable)
                } else {
                    Err(DicomError::InvalidRle(RleDefect::OffsetTableConflict))
                };
            }
            let (pixels, parsed) = crate::rle::decode_encapsulated(
                &mut source,
                px.header_offset,
                len,
                &format,
                &self.limits,
                cancelled,
            )?;
            return Ok((DecodedFrame { format, pixels }, parsed));
        }
        if codec == PixelCodec::JpegBaseline {
            if px.length.is_some() {
                return Err(DicomError::InvalidJpegBaseline("kapsullenmemis"));
            }
            let format = PixelFormat::from_descriptor(&desc, &self.limits)?;
            ReadLimits::check(
                LimitKind::DecodedPixelBytes,
                format.frame_bytes()?,
                self.limits.max_decoded_pixel_bytes,
            )?;
            if px.extended_offsets || px.extended_lengths {
                return if px.extended_offsets && px.extended_lengths {
                    issue(PixelFormatIssue::ExtendedOffsetTable)
                } else {
                    Err(DicomError::InvalidJpegBaseline("uzatilmis-ofset-celiskisi"))
                };
            }
            #[cfg(feature = "jpeg-baseline")]
            {
                let (pixels, parsed) = crate::jpeg_baseline::decode_encapsulated(
                    &mut source,
                    px.header_offset,
                    len,
                    &format,
                    &self.limits,
                    control,
                )?;
                return Ok((DecodedFrame { format, pixels }, parsed));
            }
            #[cfg(not(feature = "jpeg-baseline"))]
            return Err(DicomError::UnsupportedTransferSyntax(ts));
        }
        if codec.jpeg_lossless() {
            if px.length.is_some() {
                return Err(DicomError::InvalidJpegLossless("kapsullenmemis"));
            }
            let format = PixelFormat::from_descriptor(&desc, &self.limits)?;
            ReadLimits::check(
                LimitKind::DecodedPixelBytes,
                format.frame_bytes()?,
                self.limits.max_decoded_pixel_bytes,
            )?;
            if px.extended_offsets || px.extended_lengths {
                return if px.extended_offsets && px.extended_lengths {
                    issue(PixelFormatIssue::ExtendedOffsetTable)
                } else {
                    Err(DicomError::InvalidJpegLossless("uzatilmis-ofset-celiskisi"))
                };
            }
            #[cfg(feature = "jpeg-lossless")]
            {
                let (pixels, parsed) = crate::jpeg_lossless::decode_encapsulated(
                    crate::jpeg_lossless::syntax(codec),
                    &mut source,
                    px.header_offset,
                    len,
                    &format,
                    &self.limits,
                    control,
                )?;
                return Ok((DecodedFrame { format, pixels }, parsed));
            }
            #[cfg(not(feature = "jpeg-lossless"))]
            return Err(DicomError::UnsupportedTransferSyntax(ts));
        }
        let Some(declared) = px.length else {
            return issue(PixelFormatIssue::EncapsulatedPixelData);
        };
        let format = PixelFormat::from_descriptor(&desc, &self.limits)?;
        let expected = format.frame_bytes()?;
        ReadLimits::check(
            LimitKind::DecodedPixelBytes,
            expected,
            self.limits.max_decoded_pixel_bytes,
        )?;
        let declared = u64::from(declared);
        // DICOM even length: a single-byte 8-bit frame may have 1 byte of padding (the padding is
        // NOT a pixel padding VALUE).
        let padded = expected + (expected & 1);
        if declared != expected && declared != padded {
            return Err(DicomError::InvalidPixelLength {
                expected,
                found: declared,
            });
        }
        let end = px
            .value_offset
            .checked_add(declared)
            .ok_or(DicomError::ArithmeticOverflow)?;
        if end > len {
            return Err(DicomError::TruncatedData);
        }
        source.seek(SeekFrom::Start(px.value_offset))?;
        let count = usize::try_from(u64::from(format.rows()) * u64::from(format.columns()))
            .map_err(|_| DicomError::ArithmeticOverflow)?;
        let pixels = read_pixels(&mut source, &format, count)?;
        Ok((DecodedFrame { format, pixels }, expected))
    }
}

impl<B: Backend> DicomReader<B> {
    /// An RLE or JPEG Lossless frame of an Enhanced object. JPEG-LS and JPEG 2000 have been handled
    /// before.
    fn decode_enhanced<R: Read + Seek>(
        &self,
        mut source: R,
        len: u64,
        meta: &DicomMetadata,
        frame: u32,
        control: &DecodeControl<'_>,
    ) -> Result<(DecodedFrame, u64)> {
        let ts = meta.file.transfer_syntax;
        let (Some(desc), Some(px)) = (meta.image, meta.file.pixel_data) else {
            return Err(DicomError::UnsupportedPixelFormat(
                PixelFormatIssue::NoPixelData,
            ));
        };
        let format = PixelFormat::from_descriptor(&desc, &self.limits)?;
        ReadLimits::check(
            LimitKind::DecodedPixelBytes,
            format.frame_bytes()?,
            self.limits.max_decoded_pixel_bytes,
        )?;
        let frames = desc.number_of_frames;
        match ts.pixel_codec() {
            Some(PixelCodec::Rle) => {
                let bad = crate::rle::index_defect;
                let kind = Start::Fragment;
                let index = frames::index(&mut source, &px, len, frames, kind, control, bad)?;
                let at = frames::single(&index, frame, bad)?;
                let pixels = crate::rle::decode_frame(&mut source, at, &format, control.cancelled)?;
                Ok((DecodedFrame { format, pixels }, at.1))
            }
            #[cfg(feature = "jpeg-lossless")]
            Some(codec) if codec.jpeg_lossless() => {
                let bad = DicomError::InvalidJpegLossless;
                let kind = Start::Soi;
                let index = frames::index(&mut source, &px, len, frames, kind, control, bad)?;
                let (pixels, read) = crate::jpeg_lossless::decode_frame(
                    crate::jpeg_lossless::syntax(codec),
                    &mut source,
                    (&index, frame),
                    &format,
                    &self.limits,
                    control,
                )?;
                Ok((DecodedFrame { format, pixels }, read))
            }
            _ => Err(DicomError::UnsupportedTransferSyntax(ts)),
        }
    }

    /// A gray JPEG-LS or JPEG 2000 frame of a single image or a clip.
    #[cfg(any(feature = "jpeg-ls", feature = "jpeg-2000"))]
    fn decode_stream<R: Read + Seek>(
        &self,
        mut source: R,
        len: u64,
        meta: &DicomMetadata,
        (codec, frame): (PixelCodec, u32),
        control: &DecodeControl<'_>,
    ) -> Result<(DecodedFrame, u64)> {
        use crate::codestream as stream;
        let no_pixels = DicomError::UnsupportedPixelFormat(PixelFormatIssue::NoPixelData);
        let (Some(desc), Some(px)) = (meta.image, meta.file.pixel_data) else {
            return Err(no_pixels);
        };
        if px.length.is_some() {
            return Err(stream::bad("kapsullenmemis"));
        }
        let format = PixelFormat::from_descriptor(&desc, &self.limits)?;
        ReadLimits::check(
            LimitKind::DecodedPixelBytes,
            format.frame_bytes()?,
            self.limits.max_decoded_pixel_bytes,
        )?;
        let kind = stream::start(codec);
        let frames = desc.number_of_frames;
        let index = frames::index(&mut source, &px, len, frames, kind, control, stream::bad)?;
        let (pixels, read) = stream::decode_gray(
            &mut source,
            (&index, frame),
            codec,
            &format,
            &self.limits,
            control,
        )?;
        Ok((DecodedFrame { format, pixels }, read))
    }

    /// 8-bit color frame. Only the bytes of the target frame are read (for encapsulated Pixel Data
    /// also the Item headers, once per `FrameIndexStore`); YBR becomes RGB in ONE place only,
    /// `color::ybr_full_to_rgb`. The second value is the number of pixel bytes read.
    fn decode_color<R: Read + Seek>(
        &self,
        mut source: R,
        len: u64,
        meta: &DicomMetadata,
        frame: u32,
        control: &DecodeControl<'_>,
    ) -> Result<(DecodedFrame, u64)> {
        let layout = meta.color_support()?;
        let desc = meta.image.ok_or(DicomError::UnsupportedPixelFormat(
            PixelFormatIssue::NoPixelData,
        ))?;
        let px = meta
            .file
            .pixel_data
            .ok_or(DicomError::UnsupportedPixelFormat(
                PixelFormatIssue::NoPixelData,
            ))?;
        let format = PixelFormat::color(desc.rows, desc.columns, layout, &self.limits)?;
        let raw = format.frame_bytes()?;
        ReadLimits::check(
            LimitKind::DecodedPixelBytes,
            format.decoded_bytes()?,
            self.limits.max_decoded_pixel_bytes,
        )?;
        let frames = desc.number_of_frames;
        if frame >= frames {
            return Err(DicomError::FrameIndexOutOfRange { frame, frames });
        }
        let count = usize::try_from(u64::from(format.rows()) * u64::from(format.columns()))
            .map_err(|_| DicomError::ArithmeticOverflow)?;
        let carrier = meta.color_carrier()?;
        if carrier == Carrier::Rle {
            let bad = crate::rle::index_defect;
            let index =
                frames::index(&mut source, &px, len, frames, Start::Fragment, control, bad)?;
            let at = frames::single(&index, frame, bad)?;
            let mut rgb = crate::rle::decode_color(
                &mut source,
                at,
                usize::from(desc.columns),
                count,
                control.cancelled,
            )?;
            if layout.source == ColorSource::YbrFull {
                crate::color::ybr_in_place(&mut rgb, control.cancelled)?;
            }
            let pixels = PixelBuffer::Rgb8(rgb);
            return Ok((DecodedFrame { format, pixels }, at.1));
        }
        #[cfg(feature = "jpeg-color")]
        if carrier == Carrier::Jpeg {
            use crate::jpeg_color as jpeg;
            let index = frames::index(
                &mut source,
                &px,
                len,
                frames,
                Start::Soi,
                control,
                jpeg::bad,
            )?;
            let (rgb, read) = jpeg::decode(
                &mut source,
                &index,
                frame,
                (desc.columns, desc.rows),
                layout,
                &self.limits,
                control,
            )?;
            let pixels = PixelBuffer::Rgb8(rgb);
            return Ok((DecodedFrame { format, pixels }, read));
        }
        #[cfg(any(feature = "jpeg-ls", feature = "jpeg-2000"))]
        if let Carrier::Stream(codec) = carrier {
            use crate::codestream as stream;
            let kind = stream::start(codec);
            let index = frames::index(&mut source, &px, len, frames, kind, control, stream::bad)?;
            let (rgb, read) = stream::decode_color(
                &mut source,
                (&index, frame),
                codec,
                ((format.columns(), format.rows()), layout.source),
                &self.limits,
                control,
            )?;
            let pixels = PixelBuffer::Rgb8(rgb);
            return Ok((DecodedFrame { format, pixels }, read));
        }
        let declared = px
            .length
            .ok_or(DicomError::UnsupportedColorProfile("sikistirilmis-renk"))?;
        // Frames are contiguous, no padding between frames or planes; even-length padding only at
        // the end (PS3.5 §8).
        let total = raw
            .checked_mul(u64::from(frames))
            .ok_or(DicomError::ArithmeticOverflow)?;
        let padded = total
            .checked_add(total & 1)
            .ok_or(DicomError::ArithmeticOverflow)?;
        let declared = u64::from(declared);
        if declared != total && declared != padded {
            return Err(DicomError::InvalidPixelLength {
                expected: total,
                found: declared,
            });
        }
        let end = px
            .value_offset
            .checked_add(declared)
            .ok_or(DicomError::ArithmeticOverflow)?;
        if end > len {
            return Err(DicomError::TruncatedData);
        }
        let start = raw
            .checked_mul(u64::from(frame))
            .and_then(|o| px.value_offset.checked_add(o))
            .ok_or(DicomError::ArithmeticOverflow)?;
        if (control.cancelled)() {
            return Err(DicomError::Cancelled);
        }
        source.seek(SeekFrom::Start(start))?;
        let rgb = crate::color::read_rgb(
            &mut (&mut source).take(raw),
            layout,
            count,
            control.cancelled,
        )?;
        Ok((
            DecodedFrame {
                format,
                pixels: PixelBuffer::Rgb8(rgb),
            },
            raw,
        ))
    }
}

fn alloc<T>(n: usize) -> Result<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n)
        .map_err(|_| DicomError::ResourceLimitExceeded {
            limit: LimitKind::DecodedPixelBytes,
            value: (n * size_of::<T>()) as u64,
            max: 0,
        })?;
    Ok(v)
}

/// Reads from the file in 64 KiB chunks directly into the target type; there is no intermediate
/// full-size byte buffer.
fn read_pixels<R: Read>(r: &mut R, f: &PixelFormat, count: usize) -> Result<PixelBuffer> {
    const CHUNK: usize = 64 * 1024;
    let (bs, signed) = (f.bits_stored(), f.signed());
    let mut chunk = vec![0u8; CHUNK];
    if f.bits_allocated() == 8 {
        let mut out: Vec<u8> = alloc(count)?;
        let mut left = count;
        while left > 0 {
            let n = left.min(CHUNK);
            r.read_exact(&mut chunk[..n])?;
            out.extend_from_slice(&chunk[..n]);
            left -= n;
        }
        // Mask + sign extension in a single pass.
        if signed {
            let v: Vec<i8> = out
                .iter()
                .map(|&b| stored_value(u16::from(b), bs, true) as i8)
                .collect();
            return Ok(PixelBuffer::I8(v));
        }
        if bs < 8 {
            let mask = (1u8 << bs) - 1;
            out.iter_mut().for_each(|b| *b &= mask);
        }
        return Ok(PixelBuffer::U8(out));
    }
    let mut left = count;
    let lo = |chunk: &[u8], n: usize, f: &mut dyn FnMut(u16)| {
        let (pairs, _) = chunk[..n * 2].as_chunks::<2>();
        for p in pairs {
            f(u16::from_le_bytes(*p));
        }
    };
    if signed {
        let mut out: Vec<i16> = alloc(count)?;
        while left > 0 {
            let n = left.min(CHUNK / 2);
            r.read_exact(&mut chunk[..n * 2])?;
            lo(&chunk, n, &mut |raw| {
                out.push(stored_value(raw, bs, true) as i16)
            });
            left -= n;
        }
        Ok(PixelBuffer::I16(out))
    } else {
        let mut out: Vec<u16> = alloc(count)?;
        while left > 0 {
            let n = left.min(CHUNK / 2);
            r.read_exact(&mut chunk[..n * 2])?;
            lo(&chunk, n, &mut |raw| {
                out.push(stored_value(raw, bs, false) as u16)
            });
            left -= n;
        }
        Ok(PixelBuffer::U16(out))
    }
}
