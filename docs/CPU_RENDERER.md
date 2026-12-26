# CPU grayscale rendering engine (`lean-render`, iteration 06A)

The CPU path is the numerical reference. Future SIMD/GPU work is compared exactly against it. The crate is independent of the UI, the file system and the network (`#![forbid(unsafe_code)]`). Dependencies: `lean-pixel`, `lean-dicom`, `lean-decode`, `lean-resources`; `lean-index` is used only for tests and examples.

## Architecture
| Module | Responsibility |
|---|---|
| `calibration` | `CalibrationPlan`: no rescale (`Uncalibrated`) or `slope/intercept`; f64 overflow check at the ends of the stored range |
| `padding` | `PaddingPolicy`, classification of padding in the stored-value domain |
| `window` | `WindowSpec` (validated), `WindowSource`, DICOM presets (`dicom_presets`), VOI LUT Function mapping |
| `presentation` | MONOCHROME1/2, Presentation LUT Shape and the user's inversion resolved into one boolean |
| `automatic` | min/max scan excluding padding, automatic window, fixed/all-padding policy |
| `output` | `OutputFormat`, `RenderTarget`, `RenderedFrame` (tracked buffer), the ONE quantization point |
| `lut`, `lut_cache` | combined calibrated LUT and bounded cache |
| `pipeline` | `CpuRenderer`: `plan` (all validation), `render`, `render_into`, scalar/LUT application |
| `cancellation` | `RenderCancellation` |

## Public API
- `CpuRenderer::new(manager, lut_entries, lut_bytes)`
- `plan(&DecodedFrame, &RenderOptions, &RenderCancellation) -> (RenderPlan, scanPerformed)`
- `render(..) -> (RenderedFrame, RenderStats)` (output tracked under `ResourceClass::RenderedFrame`); `render_into(.., &mut RenderTarget, ..)`
- `render_scalar_into`, `render_with_lut_into`, `build_lut` (separate paths for tests and measurement)
- `RenderOptions { window, curve, user_invert, padding, presentation, output, mode, priority }`;
  `WindowSource::{Manual, DicomFirst, DicomPreset(i), AutoMinMax}`; `RenderMode::{Auto, Scalar, Lut}`
- `voi_unit` and `valid_window_params` were added to `lean-pixel` (f64, [0,1], no 1e-9 clamping). `Window`, `build_table` and other Stage-1 API are UNCHANGED.
- `DecodedFrame` now carries `display: DisplayInfo`; the file is not read again for each render.

## Pixel pipeline
`StoredValue → Padding → ModalityValue(f64) → VOI(f64, 0..1) → Presentation → quantization (Gray8/Gray16)`. Details: `DICOM_DISPLAY_PIPELINE.md`.

## Scalar reference and combined LUT
- Scalar: for each pixel, the stages run in order (`lut::level16`): padding → calibration → `voi_unit` → inversion → `quantize16`.
- LUT: `LUT[stored - stored_lo] = output of the same function`. Length `2^BitsStored`: 8 bit → 256, 12 bit → 4096, 16 bit → 65 536. The `stored_lo` offset prevents a negative index for signed values. The pixel loop has no allocation, no lock, no `Arc` copy, no f64 computation and no metadata check; validation is done in `plan`. An out-of-range pixel (`StoredOutOfRange`) is a controlled error. There is no silent clamping.
- The LUT is built from the SAME single-pixel function as the scalar path. Independence evidence: separate formulas in the tests and pydicom/numpy (see `RENDER_PARITY.md`).
- `RenderMode::Auto`: if the pixel count is `AUTO_LUT_PIXELS_PER_ENTRY (2) × table entries` (256/4096/65536 → 512/8192/131 072 pixels) or more, the LUT is used; below that, scalar. The threshold comes from the `RENDER_BENCHMARK.md` measurement: building a 65 536-entry LUT takes about 95 µs, scalar takes about 1.6 ns/pixel. If the LUT cannot be built (no resources), the scalar path is used and the `build_failures` counter increases.

## LUT cache
- Key `LutKey`: BitsStored, sign, calibration `Option<(slope, intercept)>` (canonical f64 bits, `-0.0 → 0.0`), curve, center, width, FINAL inversion (MONOCHROME1 ⊕ shape ⊕ user), output format, padding policy and padding range. Row/column and file path are NOT in the key: identically transformed slices share one LUT; different calibrations never share one; uncalibrated ≠ identity calibration.
- Invalid parameters (NaN/Inf/≤0) are rejected in `plan` and are not cached.
- Limit: default 8 entries / byte upper bound; LRU eviction. Under the lock only the map operation runs; LUT generation and allocation are outside the lock; evicted tables are dropped outside the lock. For the same key arriving concurrently, the first inserted entry stays (`insert` returns the existing one).
- Memory: `TrackedBuffer`, `ResourceClass::WindowLut` (new), non-blocking reservation.

## Memory and cancellation
- Output is a `TrackedBuffer` (RenderedFrame class); there is no intermediate full-image buffer. Caller buffer: size/format errors are `BufferSize`/`FormatMismatch`. `rows × cols` is computed in u64; a conversion error to `usize` is `SizeOverflow`.
- Cancellation is checked in row blocks of about 64K pixels and in the LUT and statistics loops. On cancel, `render` drops the buffer (a partial image is never delivered). In `render_into`, the target content is UNDEFINED and an error is returned. No waiting on the UI thread; the render scheduler and image LRU do not exist in this iteration.

## Automatic window
Excluding padding (except WindowAsPixel), the stored min/max is converted to modality values by `CalibrationPlan` (with a negative slope the ends are swapped).
- LINEAR: `w = hi-lo+1`, `c = (lo+hi+1)/2` → `lo` is full black and `hi` is full white (LINEAR's half unit is taken into account).
- LINEAR_EXACT: `w = hi-lo`, `c = (lo+hi)/2`. SIGMOID uses the same c/w (asymptotic: the ends never reach exactly 0/1).
- Constant image (`lo == hi`): LINEAR_EXACT, `c = lo`, `w = 1` → all valid pixels are MID GRAY (0.5); `RenderStats::auto_constant`.
- All padding: LINEAR_EXACT, `c = 0`, `w = 1`; the output is already painted by the padding policy; `auto_all_padding`.
- Statistics cache (about 16 entries; key: decode sample `instance` + padding + whether included): a second automatic render does not rescan; the calculation runs outside the lock.
- No percentile or histogram method (out of scope).

## Unsupported and limits
Modality LUT Sequence, VOI LUT Sequence (alone), Presentation LUT Sequence, Unknown VOI LUT Function and Presentation LUT Shape: controlled error. If VOI LUT Sequence is present together with WC/WW, WC/WW is used and `voi_lut_sequence_ignored` is flagged. There is no RGBA, color, MPR/MIP, SIMD/Rayon or GPU support.

## Changes in 06A.1
- **Plan–frame binding:** `RenderPlan` fields are private (getters: `window()`, `calibration()`, `padding()`, `invert()`, ...) and the plan carries the decode sample (`DecodedFrame::instance`) it was taken from. `render_scalar_into` and `render_with_lut_into` reject a plan taken from another frame with `PlanMismatch` and DO NOT change the buffer (tests: 256×512 ↔ 512×256, slope/intercept, sign, BitsStored, padding, polarity). `bits_stored` cannot be passed from outside: the shift overflow in table-length computation (`attempt to shift left with overflow` in the old code) is now unreachable.
  Equivalent transforms of different frames still share a LUT through the key; the plan–frame binding applies only to the low-level entry points.
- **Automatic window statistics** are bound to the decode sample (`instance`), not to `FrameKey`; they do not hold the frame; a cancelled scan is not included. `WindowAsPixel` padding IS included in the statistics (documented). The default `BackgroundBlack` and `BackgroundWhite` are excluded.
- **Gray16 identity path:** `is_full_range_identity` — BitsStored 16, no calibration or identity calibration, LINEAR_EXACT `c=(lo+hi)/2, w=hi-lo` or LINEAR `c=(lo+hi+1)/2, w=hi-lo+1`. In this case the level is `stored - lo` (integer). Evidence: `y = (x-lo)/65535` and `trunc(y·65535) = x-lo`.
  The general clipping policy, the `lean-pixel` API and `referans/lut.bin` are unchanged.
- **LUT cache:** `max_entries = 0` or `max_bytes = 0` means no cache. A table that alone exceeds the limit is returned to the caller only; it does not empty the existing tables. The configured `entries`/`bytes` limits are kept in every case.
  `peek` lets Auto mode use an already READY LUT even below the threshold.
- **Presets:** `DicomFirst` picks the first VALID pair (`first_valid_preset`). An explicitly requested `DicomPreset(i)` that is invalid returns an error; it is not skipped. The description remains `FreeText` (masked in Debug; explicit access with `as_str()`).
- **Cancellation:** after a cancel or error in `render_into`, the target buffer content is UNDEFINED and must not be shown. The next successful render does not depend on the previous partial buffer content (test: `successful_render_never_depends_on_previous_partial_buffer_contents`).

## Changes in 06B
- `RenderSurface` (`surface.rs`): front and back traced output owned by the caller. A new frame is written to the back buffer; if the whole write succeeds it becomes the front. On cancel or error the last successful frame is unchanged. No global pool, list, wait or frame copy. Details in section "06B.1".
- `CpuRenderer::render_into_frame`: writes into a `RenderedFrame` that matches the plan (size/format check). On cancel or error the content is UNDEFINED (a partial write is possible); a caller that uses it directly must not present it. The safe path is `RenderSurface`. The same warning applies to `render_into` with a raw slice.
- The Auto cold-table threshold is tied to the table length (see `RENDER_BENCHMARK_06B.md`). `AUTO_LUT_MIN_PIXELS` was removed and replaced by `AUTO_LUT_PIXELS_PER_ENTRY`.
- Rejected experiments: fixed array, 8-wide unrolling and masked-check LUT loop (≤5%, within noise); multithreaded row processing (slow on small frames; needs a pool design). Details: `RENDER_BENCHMARK_06B.md`.

## Changes in 06B.1
- **Surface reuse:** on publish, the old front frame's `Arc` becomes the back buffer. The next draw reuses it only if the surface is its SOLE owner. If the UI keeps only the last frame and replaces it after `render` returns, two full frame buffers are enough (0 new allocations after warm-up; no `Arc` control-block allocation either). If an external owner keeps an older frame, that frame is not changed; the surface drops its reference and every draw allocates a new buffer. If the budget is not enough, a `Resource` error is returned and the front frame is kept.
- The back buffer is not kept when size, format or `ResourceManager` changes. Renderers that share the same manager share the buffer. A call that is cancelled beforehand allocates and releases nothing. The back buffer stays reserved on the surface even if the external owner releases it (`release_spare`).
