# DICOM reader (`lean-dicom`)

`lean-pixel` and `lean-geometry` stay dependency-free. External dependencies exist only inside `lean-dicom` (see `DEPENDENCIES.md`).

## Architecture
```
file ──► limits (file size) ──► scan (structural pre-scan) ──► Backend (metadata) ──► DicomMetadata
                                          │
                                          └─► PixelDataInfo ──► decode_frame ──► DecodedFrame
```
- `backend.rs`: the `Backend` (byte stream → `Dataset`) and `Dataset` (library-independent access) traits. The only implementation is `DicomRs` (dicom-object 0.10.1). External library types are not in the public API. Static dispatch, no `Box<dyn>`. A new reader implements the two traits and is passed to `DicomReader::with_backend`.
- `scan.rs` (extra module): a hand-written structural pre-scan that does not depend on the library. The reason is explained below.
- `metadata.rs`, `identity.rs`, `calibration.rs`, `pixel.rs`, `geometry.rs`, `limits.rs`, `transfer_syntax.rs`, `error.rs`: the domain model.
- Patient name, patient ID and direct personal identifiers are NOT in the model. `Uid` and `FreeText` values: `Debug` does not show the raw value (`as_str()` must be called on purpose).

## Metadata-only reading
1. The file length is checked against `max_file_bytes` before the file is opened or parsed.
2. `scan`: walks the preamble, the file meta and the top-level element headers; skips defined lengths with seek and enters sequences. It stops at the PixelData / FloatPixelData / DoubleFloatPixelData header and records its position and length. It does not read value bytes.
3. The backend reads the bytes from the start of the file up to the PixelData header, through a stream limited by `Read::take`. Pixel bytes are never shown to the backend.
4. Successful metadata reading does not show that the pixel data is sound. A truncated or length-inconsistent PixelData passes the metadata stage and returns `TruncatedData` or `InvalidPixelLength` inside `decode_frame`.

Why a pre-scan: `dicom-parser` allocates and zeroes memory for the declared value length in advance (`try_reserve_exact` + `resize`). A corrupt element that declares 4 GiB becomes a 4 GiB allocation request, even if the file is small. `scan` checks, before the backend runs, that every defined length fits inside its container and inside the file. The test `huge_declared_lengths_never_reach_the_backend` shows that this returns `TruncatedData`, not a backend error.

Status of the limits:
| Limit | Where | Note |
|---|---|---|
| max_file_bytes | `fs::metadata` before opening | enforced |
| max_metadata_bytes | scan (position before PixelData) | enforced |
| max_sequence_depth | scan | enforced |
| max_rows/columns | `PixelFormat::from_descriptor` | before allocation |
| max_frames | metadata | enforced |
| max_decoded_pixel_bytes | decode, before allocation | enforced |
### Pre-scan and backend consistency (Iteration 04A hardening)
Guaranteed (tested in `tests/prescan.rs` and `tests/negative.rs`):
- Every element header passed to the backend has been walked by the pre-scan over the same stream, using the SAME rules. An unrecognized VR ("XX") is rejected, because the width of the length field is unknown and the stream could shift.
- Every defined length must fit inside its container and inside the file. Therefore, for a single primitive value, the memory the backend allocates is ≤ the verified length ≤ `max_metadata_bytes`.
- The budget is enforced AFTER EVERY element, including the end of the file or container. An overrun by the last element is now caught.
- The element count is limited by `max_data_elements` (default 200,000), and the depth is limited by `max_sequence_depth`.
- An undefined length is accepted only for SQ, UN (with Implicit VR content), or OB/OW (nested encapsulated fragments). Any other VR is rejected.
- The backend sees only the `Take` stream up to the `metadata_end` offset. It does not see the PixelData header or anything after it.

NOT guaranteed:
- It is not proven that the backend's total memory use is linearly bounded by the byte budget. The per-element object overhead (dicom-rs `InMemElement`, `Vec`/`SmallVec`, character-set conversion) does not depend on the byte count. The element-count limit bounds it, but it is not a measured upper bound. The actual peak memory has not been measured.
- In Implicit VR, if the first 4 bytes of a private tag that is not in the dictionary are an Item tag, the pre-scan treats it as a sequence and checks its inner structure. The backend may read the same bytes as a primitive. Because the pre-scan is stricter, the result can be an unnecessary rejection (rare), but not a missed allocation. If this ambiguous structure has no valid inner structure, it is rejected with `MalformedElement`.
- Character-set conversion and text decoding inside dicom-rs do not produce unbounded extra memory, but the bound has not been measured.
- dicom-rs internal `tracing` logs are out of scope.

## Measurement (not a benchmark)
512x512 and 2048x2048 16-bit synthetic files, same metadata (a 666-byte region): file size 524,966 B and 8,389,286 B; pre-scan source reads 8,192 B and 8,192 B; backend reads 8,192 B and 8,192 B. The payload grew 16 times while the metadata read stayed the same. The values are at the granularity of the `BufReader` (8 KiB) buffer. The actual metadata is 666 bytes. OS cache and physical disk reads are not measured. No general performance claim is drawn from a single measurement. dicom-rs `read_until` alone also read 8,192 B (without a bound).

## Pixel decoding
- Supported: Explicit/Implicit VR Little Endian, single frame, MONOCHROME1/2, SamplesPerPixel=1, 8/16 bit, signed/unsigned, `HighBit = BitsStored-1`.
- `PixelFormat::from_descriptor` validates the format. A shifted HighBit (legacy encoding) is NOT silently corrected; it is rejected (`UnsupportedPixelFormat(HighBit)`).
- Expected length = rows·columns·bytes_per_sample (overflow-checked). The length in the file must equal this value, or this value plus a one-byte pad (+1). Any excess or shortfall gives `InvalidPixelLength`.
- The file is read directly into the target type in 64 KiB chunks. There is no intermediate full-size byte buffer. A pad byte is not PixelPaddingValue.

### Stored value
`stored = sign_extend(raw & ((1<<BitsStored)-1), BitsStored)` (if signed). 12-bit unsigned `0xF123 → 291`; 12-bit signed `0x0800 → -2048`. At BitsStored=16 there is no shift overflow. Test: the task tables plus 16 BitsStored × 2 signs × 65,536 raw codes, checked against an independent `rem_euclid`-based reference.

### Storage and memory ownership
`PixelBuffer::{U8,I8,U16,I16}`: the source width is kept, and the values are stored values. There is no `Vec<f32>/<f64>/<i32>`. After reading, the buffer capacity equals the pixel count (measured). The metadata object and the pixels are not in memory at the same time: the metadata path does not read pixels, and decoding does not keep the metadata object. No zero-copy claim: there is one copy from the file into the buffer. For `lean-pixel`, the `I16` code is passed as a bit pattern with `as u16` (`signed = true`). An 8-bit buffer can be uploaded directly to the GPU as `R8`. The whole series is not loaded into memory; the call is made once per frame.

## Rescale / modality
`ModalityValue = stored * slope + intercept` (f64, no clamping). `Calibration::rescale()`: `Ok(None)` = tags absent (uncalibrated, NOT identity, no HU claim); `Ok(Some)` = valid (including a negative slope); errors: non-finite values, zero slope, partial (only one of the two present), or Modality LUT Sequence. `lean-pixel` expects input that has already been through the modality transform. Rescale must be applied only once. For a different rescale per slice, `Calibration` is carried in each file's metadata.

## Pixel padding
`Calibration::padding(&PixelFormat)`: the value and the range limit (if present) are in the STORED-value domain, before the modality transform. Ends are inclusive. If the limit is smaller than the value, the two are sorted. A limit outside the format's stored range, or a limit without a value → `InvalidCalibration(Padding)`. `PixelState`: `Image`, `Padding` (produced here). `Missing` and `Invalid` are separate states reserved for MPR/MIP. The padding VR is read as the value in the file for US/SS. In a signed image, a negative padding written as US is treated as outside the range and rejected.

## Geometry
`image_plane(&DicomMetadata)` only converts the tags into the input for `lean_geometry::ImagePlane::new` (`PixelSpacing::from_dicom`: `[0]` is the row, `[1]` is the column). Missing or invalid geometry is not filled in: `InvalidGeometry(MissingPosition|MissingOrientation|MissingSpacing|Malformed|NonBiped|Plane(..))`. If `AnatomicalOrientationType` is not BIPED, the result is `NonBiped`. `Capabilities` separates four abilities: metadata readable / pixels displayable / measurable / volume candidate. The actual volume decision is made at stack level, by `analyze_stack`.

## Error handling
`DicomError` is programmatic. No panic or unwrap occurs in any state caused by file content. `Display` and `Debug` carry no path, UID or patient information (`Io` carries only `ErrorKind`). `tracing` (a dicom-rs dependency) writes nothing when there is no subscriber. If the application adds a subscriber, dicom-rs's internal logs are outside the scope of this document.

## Differences from the C++ reference
- C++ DCMTK uses `loadFileUntilTag(4096)`; here: pre-scan + bounded stream. C++ file limit 512 MiB (same), 10000 per frame (same), 32 megapixels (here: a 16384×16384 limit and 128 MiB of decoded bytes).
- The C++ `DicomLegacyPixel` repair (NumberOfFrames empty or "0" → 1, SamplesPerPixel 0 → 1, classic single-frame monochrome) is NOT PRESENT AT THIS STAGE. Rust rejects these cases: frame count `0` → `InvalidTagValue`; SamplesPerPixel missing or 0 → missing/unsupported. If an explicit, SOP-class-restricted compatibility mode is needed later, it should be added as a separate `LegacyRepair` option.
- C++ accepts 32-bit BitsAllocated; Rust accepts 8/16.
- The C++ tool does windowing with DCMTK `DicomImage`. Here it is not present (Stage 1 is separate).
- GDCM fallback (JPEG2000, etc.): no equivalent at this stage. Compressed data other than RLE → `UnsupportedTransferSyntax`.
- RLE Lossless (08G.2): our own streaming decoder. The support decision is `TransferSyntax::pixel_codec`. Acceptance and rejection rules are in `RLE_08G2.md`. `decode_frame_cancellable` can cancel RLE decoding and returns the pixel bytes that were parsed.
