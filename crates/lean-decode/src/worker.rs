//! The decode pipeline for one frame (on a worker thread; with NO engine lock held).
//!
//! Order: verify the source revision → read the metadata → memory accounting (controlled) → reserve
//! the `DecodedFrame` payload + the `DecodeWorking` temporary memory in ONE operation → decode →
//! adopt the buffer without a copy (`adopt`) → verify the source again. No copy: `lean-dicom` reads
//! the payload into its own `Vec` and `TrackedBuffer` adopts it. Because the payload reservation is
//! taken in advance, the allocation is unbudgeted; `lean-dicom` makes only one allocation (an extra
//! conversion buffer for an 8-bit signed frame: charged to the temporary budget).

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use lean_dicom::{
    DecodeControl, DicomError, DicomReader, InvalidReason, LimitKind, PixelBuffer, PixelCodec,
    PixelFormat, ScratchGuard, TransferSyntax,
};
use lean_resources::{
    AdmissionError, ByteCount, ResourceClass, ResourcePriority, ResourceRequest, TrackedBuffer,
};

use crate::engine::Inner;
use crate::error::{DecodeError, SourceProblem};
use crate::frame::{DecodedFrame, FrameIdentity, FramePixels};
use crate::request::FrameKey;
use crate::source::SourceRevision;

/// The read chunk size of `read_pixels` (the same as in lean-dicom).
const CHUNK: u64 = 64 * 1024;

pub(crate) struct Decoded {
    pub result: Result<std::sync::Arc<DecodedFrame>, DecodeError>,
    pub bytes_read: u64,
    /// `decode_frame` was really called.
    pub physical: bool,
}

fn dicom(e: &DicomError) -> DecodeError {
    DecodeError::Dicom(crate::error::DicomFailure::new(e))
}

/// A color object out of scope is `Unsupported(reason)`; the others are `Dicom`.
fn color_error(e: &DicomError) -> DecodeError {
    match e {
        DicomError::UnsupportedColorProfile(r) => DecodeError::Unsupported(r),
        e => dicom(e),
    }
}

fn stat_problem(path: &Path, expected: &SourceRevision) -> Option<DecodeError> {
    match SourceRevision::probe(path) {
        Ok(now) if expected.matches(&now) => None,
        Ok(_) => Some(DecodeError::Source(SourceProblem::Changed)),
        Err(p) => Some(DecodeError::Source(p)),
    }
}

/// Controlled re-admission: if the job was promoted to the foreground during the admission attempt
/// (the shared priority cell rose), it is tried again with the new priority; this also covers a job
/// that waits for promotion or was refused because of the speculative budget. The priority only
/// rises and there are at most 5 levels: the number of retries is bounded and there is no busy
/// loop. Without a promotion the error is returned as it is.
fn admit<T>(
    cell: &std::sync::atomic::AtomicU8,
    cancelled: &dyn Fn() -> bool,
    f: impl Fn(ResourcePriority, &dyn Fn() -> bool) -> Result<T, AdmissionError>,
) -> Result<T, DecodeError> {
    loop {
        let used_code = cell.load(Ordering::Acquire);
        let used = crate::engine::prio_from_code(used_code);
        let promoted = || cell.load(Ordering::Acquire) < used_code;
        let c = || cancelled() || promoted();
        match f(used, &c) {
            Ok(v) => return Ok(v),
            Err(e) if promoted() && !cancelled() && !matches!(e, AdmissionError::Shutdown) => {
                continue;
            }
            Err(e) => return Err(DecodeError::from(e)),
        }
    }
}

pub(crate) fn decode(
    inner: &Inner,
    reader: &DicomReader,
    key: &FrameKey,
    prio_cell: &std::sync::atomic::AtomicU8,
    abandon: &AtomicBool,
) -> Decoded {
    let mut bytes_read = 0u64;
    let mut physical = false;
    let r = (|| -> Result<std::sync::Arc<DecodedFrame>, DecodeError> {
        let cancelled = || abandon.load(Ordering::Acquire);
        if cancelled() {
            return Err(DecodeError::Cancelled);
        }
        let path: &Path = &key.path;
        // 1) ONE file handle: metadata and pixels are read from the same open file; even if the
        // path is pointed at another file between opening and reading, old metadata is never
        // combined with new pixels.
        let file = std::fs::File::open(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => DecodeError::Source(SourceProblem::NotFound),
            _ => DecodeError::Source(SourceProblem::Io),
        })?;
        let hmeta = file
            .metadata()
            .map_err(|_| DecodeError::Source(SourceProblem::Io))?;
        let handle_rev = SourceRevision::new(hmeta.len(), hmeta.modified().ok());
        if !key.revision.matches(&handle_rev) {
            return Err(DecodeError::Source(SourceProblem::Changed));
        }
        let flen = hmeta.len();
        let cfg = &inner.cfg;
        let mgr = &inner.manager;
        // 2) a small temporary budget for the metadata
        let deadline = cfg.reserve_timeout.map(|t| std::time::Instant::now() + t);
        let remaining = || deadline.map(|d| d.saturating_duration_since(std::time::Instant::now()));
        let clip = crate::clip_index::ForFile {
            all: &inner.indexes,
            manager: mgr,
            path: &key.path,
            revision: key.revision,
        };
        // `head` describes the whole object and is used to find the pixels; `meta` describes the
        // wanted frame.
        let head = match clip.head() {
            Some(head) => head,
            None => {
                let meta_bytes =
                    ByteCount::new(key.revision.size.min(cfg.read_limits.max_metadata_bytes));
                let meta_res = admit(prio_cell, &cancelled, |priority, c| {
                    let reqs = [ResourceRequest::new(
                        ResourceClass::MetadataWorking,
                        priority,
                        meta_bytes,
                    )];
                    let mut v = mgr.reserve_many_with_stall_hook(&reqs, remaining(), c, &|| {
                        inner.reclaim_for(&reqs, c)
                    })?;
                    Ok(v.remove(0))
                })?;
                let (head, st) = reader
                    .read_metadata_from(&file, flen)
                    .map_err(|e| dicom(&e))?;
                bytes_read += st.scan_bytes + st.parse_bytes;
                drop(meta_res);
                let head = std::sync::Arc::new(head);
                clip.keep_head(&head);
                head
            }
        };
        let view = head.enhanced.is_some().then(|| head.frame_view(key.frame));
        let meta = view.as_ref().unwrap_or(&head);
        if cancelled() {
            return Err(DecodeError::Cancelled);
        }
        if meta.file.file_size != key.revision.size {
            return Err(DecodeError::Source(SourceProblem::Changed));
        }
        // The expected identity is NOT CHECKED here: one job serves several subscribers and each
        // subscriber is compared with its own expectation (`engine::complete`, cache hit,
        // verification waiters).
        let identity = FrameIdentity {
            study_instance_uid: meta
                .identity
                .study_instance_uid
                .as_ref()
                .map(|u| u.as_str().into()),
            series_instance_uid: meta
                .identity
                .series_instance_uid
                .as_ref()
                .map(|u| u.as_str().into()),
            sop_instance_uid: meta
                .identity
                .sop_instance_uid
                .as_ref()
                .map(|u| u.as_str().into()),
            rows: meta.image.as_ref().map_or(0, |i| i.rows),
            columns: meta.image.as_ref().map_or(0, |i| i.columns),
            image_position: meta.geometry.image_position_patient,
        };
        // 3) controlled memory accounting
        let desc = meta
            .image
            .ok_or(DecodeError::Unsupported("no image pixel module"))?;
        // A color frame with its own verified layout; the payload is the decoded RGB bytes (not raw
        // × 3/2).
        let format = if meta.color_route() {
            // frame_view deliberately drops the functional groups. Check the original object.
            head.color_support()
                .and_then(|l| PixelFormat::color(desc.rows, desc.columns, l, &cfg.read_limits))
        } else {
            PixelFormat::from_descriptor(&desc, &cfg.read_limits)
        }
        .map_err(|e| color_error(&e))?;
        let payload = ByteCount::new(format.decoded_bytes().map_err(|e| dicom(&e))?);
        // temporary: the read chunk + the (8-bit signed) conversion buffer
        // The RLE path converts 8-bit signed data in place; the only temporary buffer is the read
        // chunk.
        let conv = if meta.file.transfer_syntax.pixel_codec() == Some(PixelCodec::Native)
            && format.signed()
            && format.bits_allocated() == 8
        {
            payload
        } else {
            ByteCount::ZERO
        };
        let working = ByteCount::new(CHUNK)
            .checked_add(conv)
            .ok_or(DecodeError::Resource(AdmissionError::ArithmeticOverflow))?;
        let mut res = admit(prio_cell, &cancelled, |priority, c| {
            let reqs = [
                ResourceRequest::new(ResourceClass::DecodedFrame, priority, payload),
                ResourceRequest::new(ResourceClass::DecodeWorking, priority, working),
            ];
            mgr.reserve_many_with_stall_hook(&reqs, remaining(), c, &|| inner.reclaim_for(&reqs, c))
        })?;
        let working_res = res.pop().ok_or(DecodeError::Allocation)?;
        let payload_res = res.pop().ok_or(DecodeError::Allocation)?;
        if let Some(h) = &cfg.hooks.before_decode {
            h(path);
        }
        if mgr.take_injected_failure() {
            // test hook: allocation failure; the reservations are dropped
            return Err(DecodeError::Allocation);
        }
        // 4) decode. A native read that has started is completed; RLE checks for cancellation at
        // intervals.
        physical = true;
        // The decoder's own temporary (compressed data) allocation: the size is known only after
        // the container structure has been read; so it is taken from the engine budget JUST before
        // the allocation. The real error is stored separately so that it is not lost through the
        // refusal.
        let scratch_error = std::cell::RefCell::new(None::<DecodeError>);
        let scratch = |bytes: u64| -> Result<Box<dyn ScratchGuard + '_>, DicomError> {
            let held = admit(prio_cell, &cancelled, |priority, c| {
                let reqs = [ResourceRequest::new(
                    ResourceClass::DecodeWorking,
                    priority,
                    ByteCount::new(bytes),
                )];
                mgr.reserve_many_with_stall_hook(&reqs, remaining(), c, &|| {
                    inner.reclaim_for(&reqs, c)
                })
            });
            match held {
                Ok(guard) => Ok(Box::new(guard)),
                Err(e) => {
                    let sentinel = match e {
                        DecodeError::Cancelled => DicomError::Cancelled,
                        _ => DicomError::ResourceLimitExceeded {
                            limit: LimitKind::CompressedPixelBytes,
                            value: bytes,
                            max: 0,
                        },
                    };
                    *scratch_error.borrow_mut() = Some(e);
                    Err(sentinel)
                }
            }
        };
        let control = DecodeControl {
            cancelled: &cancelled,
            scratch: &scratch,
            index: Some(&clip),
        };
        let decoded = reader
            .decode_frame_at_controlled(&file, flen, &head, key.frame, &control)
            .map_err(|e| {
                if let Some(held) = scratch_error.take() {
                    return held;
                }
                match e {
                    DicomError::Cancelled => DecodeError::Cancelled,
                    DicomError::InvalidRle(d) => DecodeError::Rle(d),
                    DicomError::InvalidJpegLossless(r) => DecodeError::Jpeg(r),
                    DicomError::UnsupportedJpegLossless(r) => DecodeError::Unsupported(r),
                    DicomError::InvalidJpegBaseline(r) => DecodeError::JpegBaseline(r),
                    DicomError::UnsupportedJpegBaseline(r) => DecodeError::Unsupported(r),
                    DicomError::InvalidCodestream(r) => DecodeError::Codestream(r),
                    DicomError::UnsupportedCodestream(r) => DecodeError::Unsupported(r),
                    DicomError::UnsupportedMultiframeProfile(r) => DecodeError::Unsupported(r),
                    DicomError::UnsupportedColorProfile(r) => DecodeError::Unsupported(r),
                    DicomError::InvalidDicom(InvalidReason::FileChanged)
                    | DicomError::TruncatedData => DecodeError::Source(SourceProblem::Changed),
                    e => dicom(&e),
                }
            });
        drop(working_res); // the temporary budget is released at the end of the job
        let (decoded, pixel_bytes) = decoded?;
        bytes_read += pixel_bytes;
        if let Some(h) = &cfg.hooks.after_decode {
            h(path);
        }
        // 5) if the source changed during decoding, the result is not used under the old identity
        if let Some(e) = stat_problem(path, &key.revision) {
            return Err(e);
        }
        // 6) adopt without a copy
        let adopt = |e| DecodeError::from(e);
        let pixels = match decoded.pixels {
            PixelBuffer::U8(v) => {
                FramePixels::U8(TrackedBuffer::adopt(payload_res, v).map_err(adopt)?)
            }
            PixelBuffer::I8(v) => {
                FramePixels::I8(TrackedBuffer::adopt(payload_res, v).map_err(adopt)?)
            }
            PixelBuffer::U16(v) => {
                FramePixels::U16(TrackedBuffer::adopt(payload_res, v).map_err(adopt)?)
            }
            PixelBuffer::I16(v) => {
                FramePixels::I16(TrackedBuffer::adopt(payload_res, v).map_err(adopt)?)
            }
            PixelBuffer::Rgb8(v) => {
                FramePixels::Rgb8(TrackedBuffer::adopt(payload_res, v).map_err(adopt)?)
            }
        };
        Ok(std::sync::Arc::new(DecodedFrame {
            key: key.clone(),
            format: decoded.format,
            pixels,
            calibration: meta.calibration.clone(),
            display: meta.display.clone(),
            geometry: meta.geometry.clone(),
            identity,
            instance: crate::frame::next_instance(),
            // A color `.50` picture is decoded without the feature that makes `.50` a codec of
            // gray pictures; it is as lossy as they are.
            lossy: match meta.file.transfer_syntax {
                TransferSyntax::JpegBaseline => Some(PixelCodec::JpegBaseline),
                ts => ts.pixel_codec().filter(|c| c.lossy()),
            },
            lossy_recorded: meta.lossy_history == lean_dicom::LossyHistory::Lossy,
        }))
    })();
    // On an error the file may have been deleted or changed: classify the reason more precisely.
    let result = match r {
        Err(
            e @ (DecodeError::Dicom(_)
            | DecodeError::Rle(_)
            | DecodeError::Jpeg(_)
            | DecodeError::JpegBaseline(_)
            | DecodeError::Codestream(_)),
        ) => match stat_problem(&key.path, &key.revision) {
            Some(s @ DecodeError::Source(_)) => Err(s),
            _ => Err(e),
        },
        other => other,
    };
    Decoded {
        result,
        bytes_read,
        physical,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::prio_code;
    use std::cell::Cell;
    use std::sync::atomic::AtomicU8;

    fn cell(p: ResourcePriority) -> AtomicU8 {
        AtomicU8::new(prio_code(p))
    }

    #[test]
    fn speculative_rejection_without_promotion_is_not_retried() {
        let c = cell(ResourcePriority::Prefetch);
        let calls = Cell::new(0);
        let r: Result<(), _> = admit(&c, &|| false, |_, _| {
            calls.set(calls.get() + 1);
            Err(AdmissionError::BackgroundRestricted)
        });
        assert_eq!(calls.get(), 1, "no promotion: one attempt");
        assert!(matches!(
            r,
            Err(DecodeError::Resource(AdmissionError::BackgroundRestricted))
        ));
    }

    #[test]
    fn promotion_during_optional_rejection_is_readmitted_once_at_new_priority() {
        let c = cell(ResourcePriority::Prefetch);
        let seen = std::cell::RefCell::new(Vec::new());
        let r = admit(&c, &|| false, |p, _| {
            seen.borrow_mut().push(p);
            if p.is_optional() {
                // a foreground subscriber joins during the refusal
                c.store(prio_code(ResourcePriority::Critical), Ordering::Release);
                Err(AdmissionError::BackgroundRestricted)
            } else {
                Ok(7)
            }
        });
        assert_eq!(r.ok(), Some(7));
        assert_eq!(
            *seen.borrow(),
            [ResourcePriority::Prefetch, ResourcePriority::Critical]
        );
    }

    #[test]
    fn promotion_while_waiting_interrupts_the_wait_and_retries() {
        let c = cell(ResourcePriority::Visible);
        let n = Cell::new(0);
        let r = admit(&c, &|| false, |p, cancelled| {
            n.set(n.get() + 1);
            if n.get() == 1 {
                assert_eq!(p, ResourcePriority::Visible);
                assert!(!cancelled());
                c.store(prio_code(ResourcePriority::Critical), Ordering::Release);
                assert!(cancelled(), "Promotion must cut the wait.");
                Err(AdmissionError::Cancelled)
            } else {
                assert_eq!(p, ResourcePriority::Critical);
                Ok(())
            }
        });
        assert!(r.is_ok());
        assert_eq!(n.get(), 2);
    }

    #[test]
    fn real_cancellation_is_never_retried() {
        let c = cell(ResourcePriority::Visible);
        let n = Cell::new(0);
        let r: Result<(), _> = admit(&c, &|| true, |_, _| {
            n.set(n.get() + 1);
            c.store(prio_code(ResourcePriority::Critical), Ordering::Release);
            Err(AdmissionError::Cancelled)
        });
        assert_eq!(n.get(), 1);
        assert!(matches!(
            r,
            Err(DecodeError::Cancelled | DecodeError::Resource(AdmissionError::Cancelled))
        ));
    }
}
