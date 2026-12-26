# DICOM display pipeline: standard requirements and product policy

References: PS3.3 C.7.6.3 (Image Pixel), C.11.1 (Modality LUT), C.11.2 (VOI LUT, LINEAR / LINEAR_EXACT / SIGMOID), C.11.6 (Presentation LUT), PS3.5 (pixel encoding).

## Stages
1. **StoredValue**: `lean-decode` performs the BitsStored/PixelRepresentation normalization (U8/I8/U16/I16). Rendering does NOT apply it again.
2. **Padding** (stored-value domain, BEFORE rescale): `PixelPaddingValue`, and `PixelPaddingRangeLimit` if present (inclusive range; the ends are sorted); signed/unsigned.
3. **ModalityValue = stored × slope + intercept** (f64). No early i16/u16 conversion and NO clamping (`60000×2+10000 = 130000`).
   A missing pair, slope = 0, NaN/Inf, an f64 overflow, or a Modality LUT Sequence → `RenderError::Calibration`. If the tags are absent altogether, the stored value is shown, and `RenderStats::calibrated = false` (no HU or physical unit is claimed).
4. **VOI** (PS3.3 C.11.2.1.2):
   - LINEAR (w ≥ 1): in the range `c-0.5 < x ≤ c-0.5+(w-1)`, `y = ((x-(c-0.5))/(w-1))+0.5`; below the range 0, above it 1. `w = 1` → `x ≤ c-0.5 → 0`, otherwise 1.
   - LINEAR_EXACT (w > 0): `y = ((x-c)/w)+0.5`, clipped.
   - SIGMOID (w > 0): `y = 1/(1+exp(-4(x-c)/w))`, computed in a numerically stable form (no overflow or NaN).
   - An invalid user or metadata window (NaN, Inf, w ≤ 0, or w < 1 for LINEAR) is NOT silently corrected: `InvalidWindow`.
5. **Presentation**: MONOCHROME1 (the low value is white), user inversion, Presentation LUT Shape.
6. **Quantization**: `Gray16 = trunc(y × 65535)`; `Gray8 = Gray16 >> 8`.

## Presets (C.11.2)
`WindowCenter/WindowWidth` are multi-valued; all pairs are kept (`dicom_presets`, with descriptions). `DicomFirst`, `DicomPreset(i)`, `Manual`, `AutoMinMax`.
If the number of pairs does not match or the tags are corrupt → `MalformedWindowTags`; VOI LUT Sequence only → `UnsupportedVoiLutSequence`; none present → `NoWindowAvailable`; out-of-range index → `InvalidPreset{index,count}`. The default curve comes from `VOILUTFunction` (LINEAR if absent). `RenderOptions::curve` overrides it explicitly.

## Presentation polarity
| Photometric | User | Shape | Result |
|---|---|---|---|
| MONOCHROME2 | no | none | normal |
| MONOCHROME2 | yes | none | inverted |
| MONOCHROME1 | no | none | inverted |
| MONOCHROME1 | yes | none | normal |
| MONOCHROME2 | – | IDENTITY / INVERSE | normal / inverted (user XOR) |
| MONOCHROME1 | – | IDENTITY / INVERSE | `AmbiguousPresentation` under the `Standard` policy; `ShapeAuthoritative`: only the shape decides |
| any | – | unknown | `UnsupportedPresentationShape` |

The standard requires that in MONOCHROME1 the lowest value is white. IDENTITY states that the input is already a P-Value. INVERSE states that it must be inverted.
Product policy: in this iteration, an explicit shape combined with MONOCHROME1 is treated as ambiguous (risk of double inversion), and it raises a controlled error.
Presentation LUT Sequence (2050,0010) is not supported: `DisplayInfo::presentation_lut_sequence` is read, and the `UnsupportedPresentationLutSequence` error is raised (no silent ignoring).

## Padding policy (product decision)
Padding is NOT a black pixel. `BackgroundBlack` (default): padding is 0 in the output. `BackgroundWhite`: the highest value. Both are INDEPENDENT of user inversion and of MONOCHROME1 (the background stays fixed). `WindowAsPixel`: the padding value is windowed as a normal pixel (including inversion) and counts toward the automatic window statistics.
In automatic windowing, padding is excluded. If all pixels are padding, the fixed default window is used (`auto_all_padding`).

## Rounding (product policy)
Single point: `output::quantize16` (truncation toward zero, same as C++ `WindowLut`) and `level16_to_8` (`>> 8`, same as Qt Grayscale16→Grayscale8). C++ `Mpr::window` rounds to nearest (`lround`); the difference is in `RENDER_PARITY.md`.
