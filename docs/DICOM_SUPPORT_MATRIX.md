# DICOM support matrix

Statuses: **Supported and tested** / **Parsed metadata only** / **Detected but unsupported** / **Not tested**.
Metadata support and pixel decode support are separate columns. Tests = `crates/lean-dicom/tests` (synthetic, hand-written fixtures + pydicom cross-check).

| Format | Metadata reading | Pixel decode | Verified test | Known limitations |
|---|---|---|---|---|
| Part 10, Explicit VR Little Endian | Supported and tested | Supported and tested | valid.rs, stored_values.rs, cross_check.rs (pydicom) | single frame |
| Part 10, Implicit VR Little Endian | Supported and tested | Supported and tested | implicit_vr_little_endian, pydicom | private-tag sequence inference is heuristic |
| MONOCHROME2, 8/16 bit, unsigned/signed | Supported and tested | Supported and tested | s01–s06, all 65,536-code reference | HighBit = BitsStored-1 required |
| MONOCHROME1 | Supported and tested | Supported and tested (raw, NOT inverted; `needs_inversion`) | s20, pydicom | inversion is in the display layer |
| 12-bit (BitsStored<BitsAllocated), signed/unsigned | Supported and tested | Supported and tested | s03, s04, independent reference | upper bits are masked / sign-extended |
| Odd byte count 8-bit (even-length padding) | Supported and tested | Supported and tested | s07 | — |
| Rescale slope/intercept (negative/fractional) | Supported and tested | n/a (modality calculation `Rescale::apply`) | s11, rescale_edge_cases | Modality LUT Sequence is rejected |
| Pixel padding (value/range) | Supported and tested | n/a | s13_s14 | in the stored-value field |
| Multiple window presets, VOI LUT Function, Presentation LUT Shape | Supported and tested | n/a | s15 | VOI LUT Sequence presence only |
| Geometry (IPP/IOP/PixelSpacing) → `ImagePlane` | Supported and tested | n/a | s08–s10, s17, geometry_integration | non-BIPED rejected; single frame |
| MR fields (TE, TR, Echo, Temporal, Trigger, b-value) | Supported and tested | (same as CT/MR) | s19 | optional numbers become `None` if corrupt |
| UTF-8 (ISO_IR 192) text | Supported and tested | n/a | s18 | other character sets depend on dicom-rs and are not tested |
| Multi-frame (NumberOfFrames>1), classic narrow profile (10E: Byte/Word SC, XA, RF; Native, MONOCHROME1/2, no functional groups) | Supported and tested (synthetic) | Per-frame read `decode_frame_at_controlled`; outside the profile `UnsupportedMultiframeProfile(reason)`; single-frame API `UnsupportedMultiframe` | tests/multiframe.rs (lean-dicom, lean-decode), multiframe_float_and_rgb… | Time series: no geometry, mm or volume (`MULTIFRAME_CINE_10E.md`) |
| Enhanced CT / Enhanced MR | Not tested (common fields are read, functional groups are not) | Detected but unsupported (`fonksiyonel-gruplar`) | tests/multiframe.rs (synthetic rejection) | — |
| JPEG Baseline (`.50`; single frame, single component, 8-bit unsigned, MONOCHROME1/2, SOF0, 1×1, single sequential Huffman scan, no restart) | Parsed metadata only | **Off by default** (detected but unsupported); experimental with the `jpeg-baseline` feature, LOSSY, flagged (`JPEG_BASELINE_10D4.md`) | jpeg_baseline.rs (dicom, decode), lean-jpeg-baseline, `--jpeg50-smoke`, `tools/10d3/run.py` | 10D.4; no real vendor file has been tried; 3 known corruption classes cannot be caught; volume/MPR/MIP/3D disabled; not for clinical use |
| JPEG Extended (`.51`) and other lossy JPEG | Parsed metadata only | Detected but unsupported | compressed_and_unsupported… | encapsulated PixelData length is `None` |
| JPEG Lossless Process 14 (`.57`; single frame, MONOCHROME1/2, 8–16 bit, predictor 1–7, Pt=0, no restart) | Parsed metadata only | **Off by default** (detected but unsupported); experimental with the `jpeg-lossless` feature (`JPEG_LOSSLESS_57_10D.md`) | jpeg_lossless.rs (dicom, decode), process14.rs, `--jpegll-smoke`, `tools/10d/cases.py` | 10D; no real vendor file has been tried; not for clinical use |
| JPEG Lossless SV1 (`.70`; single frame, MONOCHROME1/2, 8–16 bit, predictor 1, Pt=0, no restart) | Parsed metadata only | **Off by default**; experimental with the `jpeg-lossless` feature (`JPEG_LOSSLESS_INTEGRATION_08G3D.md`) | jpeg_lossless.rs (dicom, decode), `--jpegll-smoke` | no real vendor file has been tried; no claim is made that there is no silent corruption; not for clinical use |
| JPEG-LS | Parsed metadata only | Detected but unsupported | same | — |
| JPEG 2000 | Parsed metadata only | Detected but unsupported | same | — |
| RLE Lossless (single frame, MONOCHROME1/2, 8/16 bit) | Supported and tested | Supported and tested (strict; `RLE_08G2.md`) | rle.rs (dicom, decode), 934 cases + pydicom, `--rle-smoke` | vendor file not tried; no Extended Offset Table |
| Deflated Explicit VR LE | Detected but unsupported (structure cannot be walked) | Detected but unsupported | same | metadata is also rejected |
| Explicit VR Big Endian | Detected but unsupported | Detected but unsupported | same | metadata is also rejected |
| Unknown transfer syntax UID | Detected but unsupported | Detected but unsupported | same | — |
| Native 8-bit color (10F): RGB planar 0/1, YBR_FULL planar 0/1, YBR_FULL_422 planar 0; SOP: SC 7 (single frame), US 6.1 (single frame), US MF 3.1, Multi-frame True Color SC 7.4 (RGB planar 0 only) | Supported and tested (synthetic) | Converted to RGB at a single point on the CPU; no color texture, W/L/VOI/HU/inversion; outside the profile `UnsupportedColorProfile(reason)` | tests/color.rs (lean-dicom, lean-series-volume), fixture/engine/scan_report tests, `--color-smoke` | Table and reasons in `COLOR_10F.md`; US requires YBR_FULL planar 1; US mm not applied (pixel) |
| YBR_PARTIAL_*, YBR_ICT/RCT, PALETTE COLOR, 16-bit color, signed color, color JPEG Lossless, ICC-profiled color, Enhanced color | Detected but unsupported | Separate reasons: `ybr-partial`, `ybr-ict-rct`, `palet`, `16-bit-renk`, `isaretli-renk`, `sikistirilmis-renk`, `icc-profili`, `fonksiyonel-gruplar` | tests/color.rs, negative.rs, jpeg_*.rs, rle.rs | The features `jpeg-baseline` and `jpeg-lossless` do not accept color JPEG |
| RLE Lossless 8-bit color: RGB, YBR_FULL; SC 7, US 6.1, US MF 3.1, Multi-frame True Color SC 7.4 | Supported and tested (synthetic) | Exact components; YBR converted once; YBR_FULL_422 is refused (`rle-422`); one fragment per frame | tests/color_compressed.rs (lean-dicom), `fixture/codec.rs`, `--codec-smoke`; 15 objects against pydicom (`tools/14a/compare.py`) | US YBR_FULL with Planar Configuration 0 is accepted beyond Table C.8-23 |
| JPEG Baseline (`.50`) 8-bit color, feature `jpeg-color` (default in the viewer): YBR_FULL_422; the same SOP classes; 4:4:4, 4:2:2, 4:4:0, 4:2:0; interleaved or separate scans; restart intervals | Supported and tested (synthetic), lossy | Components within 1 of two independent engines at full size; chroma repeated, not filtered; reasons `jpeg-renk-celiskisi`, `jpeg-rgb-iod`, `jpeg-planar`, `ornekleme`, `bilesen-sayisi` | the same tests; 189 streams against libjpeg-turbo and T. Richter's libjpeg | YBR_FULL (beyond Table 8.2.1-1); RGB only for SC and only when Adobe or the component names say so |
| Frames of compressed color clips: Basic Offset Table, Extended Offset Table, empty table with one fragment per frame or JPEG streams that begin and end at fragment borders | Supported and tested (synthetic) | Only the Item headers and the target frame are read; everything else is refused (`kare-sinirlari`, `ofset-tablosu`, `uzatilmis-ofset-celiskisi`) | tests/color_compressed.rs | PS3.5 A.4, PS3.3 C.7.6.3.1.8 |
| SamplesPerPixel ≠ 1, BitsAllocated 32 | Parsed metadata only | Detected but unsupported | invalid_pixel_module_values | — |
| Float Pixel Data / Double Float Pixel Data | Parsed metadata only (location is found) | Detected but unsupported | same | — |
| Non-Part 10 raw dataset | Detected but unsupported (`NotPart10`) | — | empty_and_non_part10 | — |
| Legacy/shifted HighBit, NumberOfFrames="0" repair | Detected but unsupported | Detected but unsupported | invalid_pixel_module_values, multiframe… | C++ repair mode not carried over |
| Truncated / corrupt / excessively large file | Controlled error | Controlled error | negative.rs (every cut point) | — |

Independent verification: 8 fixtures matched pydicom 3.0.2 (size, bits, sign, transfer syntax, rescale, spacing, IOP, IPP, stored pixels). 1 fixture was verified from entirely hand-written bytes. If pydicom is not on the machine, the test writes "SKIPPED" and does not count as passed. Real (non-synthetic) vendor files have NOT been tested.
