# Enhanced CT and MR

What LeanDicom does with Enhanced CT Image Storage (`1.2.840.10008.5.1.4.1.1.2.1`) and Enhanced MR
Image Storage (`1.2.840.10008.5.1.4.1.1.4.1`), and where it stops. The automatic tests use
synthetic objects only. A comparison with public test files of real scanners is
[below](#files-of-real-scanners). For education, research, and software development. Not for clinical use.

## In short

- One file with 300 slices opens as one spatial series; a single-frame Enhanced object opens too.
- 30 slices in 4 phases are one card, "30 slices × 4 phases", and four separate stacks. The wheel
  changes the slice; the selector at the top right of the image changes the phase and keeps the
  physical place.
- Phases, echoes, b-values, directions, frame types (such as ADC), stacks and unknown dimensions never
  share a stack, so MPR, projections, 3D and the analysis windows hold only the group they were opened
  from. The title of such a window names the group, and the window stays with it.

## Reading

- The Shared and Per-frame Functional Groups are read once per object into a compact table. Each frame
  gets its own position, orientation, spacing, thickness, rescale, window, times, exposure values, echo
  time, b-value and direction. Missing values stay missing.
- The same macro both shared and per frame, two items where one is allowed, or two sources that
  contradict each other are not resolved in silence. The affected value counts as broken: broken
  geometry prevents a volume, a frame with broken calibration is not shown, because its values would
  be a guess.
- The number of items must equal Number of Frames. Depth, number of elements, bytes and memory are
  bounded; damaged or cut files end in an error.
- HU is named only when Rescale Type says `HU`. MR values are never HU. Real World Value Mapping is not
  applied; the image says so.

## Grouping

- The order of slices comes from orientation and position. File order, Instance Number and Series
  Description do not decide.
- Dimension Index values are used as order only, never as millimeters, seconds or b-values. The values
  shown come from the attributes themselves.
- A dimension that LeanDicom does not know, but whose value changes, separates its frames and prevents
  a volume.
- Two frames of one group at one position stay visible and prevent a volume. Nothing is dropped.
- A missing slice in one phase affects that phase only. When the chosen group has no slice at the
  place, the nearest one is shown together with its distance; no image is taken from another phase.
- The geometry tolerances are the same as for classic series.
- Parts of a concatenation form one object when all parts are there and fit together. With a part
  missing the frames can be viewed, without a volume. Overlapping parts are not merged.
- Different objects of one series are not merged, except single-frame objects that form a stack.

## Playing

"Play" next to the phase selector plays the phases at one place, at the speed chosen for cine; that is
not the acquisition time. It is offered only when the object states times for its phases. The usual
cine (Space) plays the slices of the phase shown.

## Saving

- PNG holds the view on screen.
- Export DICOM copies whole files. A file of several phases is written once, with all its phases; the
  dialog says so. Nothing is anonymised.

## Pixel data

| Transfer syntax | Enhanced CT and MR, monochrome 8 to 16 bit |
|---|---|
| Uncompressed, Explicit and Implicit VR Little Endian | yes |
| RLE Lossless | yes |
| JPEG-LS `.80`, JPEG 2000 `.90` | yes |
| JPEG-LS `.81`, JPEG 2000 `.91` | 2D only, labelled |
| JPEG Lossless `.57`, `.70` | only with the feature `jpeg-lossless`, off by default |
| JPEG Baseline and Extended, HTJ2K, other syntaxes | no |

Frames are found through a Basic or Extended Offset Table, or without one when each frame is one
fragment. Only the frame that is needed is read and decoded.

## Enhanced MR Color

Enhanced MR Color Image Storage (`1.2.840.10008.5.1.4.1.1.4.3`) opens as a stack of slices, with the
same grouping, order, orientation and scale as Enhanced MR.

| | |
|---|---|
| The standard (PS3.3 A.36.4.3, C.8.13.1) | 8 bits unsigned, 3 samples, Planar Configuration 0, Pixel Presentation TRUE_COLOR, and one color space for each compression |
| Read by LeanDicom | uncompressed RGB; RLE Lossless RGB and YBR_FULL; JPEG-LS `.80` RGB; JPEG 2000 `.90` YBR_RCT and `.91` YBR_ICT; JPEG Baseline YBR_FULL_422 |
| Not read | every other combination, ICC profiles, a missing shared or per-frame group, near-lossless JPEG-LS, the MPEG and HTJ2K forms |

- The colors are converted to RGB once and shown as they are. There is no window, no gray
  statistics, no MPR, no projection, no 3D and no analysis window for them.
- Some files say TRUE_COLOR for the object and MONOCHROME for its frames. The pixels decide what is
  shown, and the image carries the note "color image whose frames are marked as monochrome".
- JPEG color samples of 4:2:0 and 4:2:2 are repeated, not smoothed. A program that smooths them shows
  slightly other colors at sharp edges.
- One file of this kind, 64 slices in JPEG Baseline, was compared outside this repository with
  libjpeg-turbo. With color samples repeated on both sides the largest difference of a channel was 3 of
  255 and 98.8 % of the pixels were equal. With the smoothing of libjpeg-turbo the mean difference was
  0.84 and the largest 71.

## Not supported

Legacy Converted Enhanced CT and MR, Enhanced PET, Enhanced XA and XRF, Segmentation, Parametric Map and other classes with functional groups are listed with their name and
the reason. An object of these classes with a single plain monochrome frame is shown with its stored
values only, with a warning, without geometry and without volume tools. Palette and supplemental
color, color frames in Enhanced CT and Enhanced MR, float pixels, Modality LUT and VOI LUT sequences
are not supported either. ADC maps are shown when the file holds them; they are not computed.

## Tests

| What | Where |
|---|---|
| Values, refusals, bounds, compressed layouts | `crates/lean-dicom/tests/enhanced.rs` |
| Grouping, order, concatenation | `crates/lean-index/tests/enhanced.rs` |
| Frame identity, one header read | `crates/lean-decode/tests/enhanced.rs` |
| Volume of a phase against its classic twin | `crates/lean-series-volume/tests/enhanced.rs` |
| Cards and exported files | `crates/lean-viewer/src/catalog/enhanced_tests.rs` |
| Colors of every encoding, wrong channel order, neighbouring frames, refusals | `crates/lean-dicom/tests/enhanced_color.rs` |
| The window: 43 checks read from the pixels on screen; 11 for one color file | `--enhanced-smoke FOLDER`, `--enhanced-smoke FILE` |
| Independent samples written and read with pydicom | `tools/14c/enhanced.py` |
| Thirteen deliberate mistakes, each caught by a test | `tools/14c/mutate.py` |

## Measurements

One development computer (Windows 11, NVIDIA GeForce RTX 5070 Ti, Direct3D 12), release build, files
in the cache of the operating system, 512 × 512 at 16 bit. Median / 95th percentile in milliseconds.

| | Enhanced 300 | Classic 300 | Enhanced 1000 | 75 × 4 | 75 × 4, JPEG 2000 |
|---|---|---|---|---|---|
| Folder to first picture | 15 | 23 | 18 | 12 | 24 |
| Jump to a new slice | 1.7 / 2.2 | 1.9 / 2.5 | 1.5 / 1.8 | 1.8 / 2.3 | 14 / 16 |
| Change to a new phase | – | – | – | 1.5 / 1.9 | 15 / 16 |
| Slices or phases at 30 per second | 29.7 | 29.3 | 29.3 | 29.3 | 29.3 |
| Private memory of the process, MiB | 285 | 286 | 287 | 272 | 269 |

The first opening of files that the system has not cached takes longer; for 1000 new classic files it
was 0.7 seconds. Classic series and compressed clips were measured against version 0.1.0 with the same
method; the differences were within the noise.

Color, 300 slices of 512 × 512 in JPEG Baseline 4:2:0 (a synthetic file of 6 MB), before and after the
faster decoder of 0.2.1; median of 7 paired runs:

| | Before | 0.2.1 |
|---|---|---|
| Jump to a new slice, median / 95th percentile | 2.7 / 3.0 | 1.8 / 2.1 |
| Last of 20 fast wheel steps | 5.2 | 3.4 |
| Slices at 30 per second | 29.7 | 29.3 |
| Compressed bytes read for a frame | 20 500 | 20 500 |

## Files of real scanners

Compared on 2026-12-27 with [pydicom](https://pydicom.github.io/) 3.0.2, frame by frame: stored values,
Image Position (Patient) and rescale. The files are test scans that Chris Rorden and
others publish for dcm2niix under the BSD 2-Clause license. They are not part of this repository.

| Files | Frames | Result |
| --- | --- | --- |
| [dcm_qa_enh](https://github.com/neurolabusc/dcm_qa_enh): Canon, Philips, Siemens XA10; uncompressed | 928 | all equal |
| [dcm_qa_enh_compressed](https://github.com/neurolabusc/dcm_qa_enh_compressed): uncompressed, RLE, JPEG-LS, JPEG 2000 | 4 x 780 | all equal |
| [dcm_qa_canon_enh](https://github.com/neurolabusc/dcm_qa_canon_enh): Canon diffusion | 5720 | all equal |
| [dcm_qa_xa30](https://github.com/neurolabusc/dcm_qa_xa30): Siemens XA30 | 2985 | all equal |
| [dcm_qa_philips_enh](https://github.com/neurolabusc/dcm_qa_philips_enh): Philips, the same scans as Enhanced and as classic objects | 7355 + 7355 | all equal |

What came out besides:

- RLE frames written by GDCM leave segments at an odd length. They were refused and are read now, in
  classic objects too.
- Siemens marks its diffusion and similar echo-planar frames as `DISTORTED` (Volumetric Properties).
  Such a stack opens in 2D; MPR, projections and 3D stay closed for it and say why.
- Philips arterial spin labeling keeps label and control apart as an unknown dimension; it opens in 2D.
- Enhanced MR Color outside the table above and supplemental color are refused with a message.
- JPEG Lossless (`.70`, a build option) refuses files whose precision differs from Bits Stored.
- All of these are MR. The only Enhanced CT tried that this project did not generate is a sample object
  with supplemental color, which is refused. No Enhanced CT of a real scanner has been tried.

This says that these files are read correctly, not that every file of these manufacturers is.
`cargo run --release -p lean-index --example frames_report -- FOLDER` and `tools/14c1/compare.py` repeat
the comparison.
