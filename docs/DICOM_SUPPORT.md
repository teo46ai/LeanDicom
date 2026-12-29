# DICOM Support

For education, research, and software development. Not for clinical use.

What the program can open, and what it does with it. This page describes the code of this version.
It is not a DICOM Conformance Statement, and a "yes" is a technical statement about a profile, not a
promise about the files of a particular scanner. The tests behind each row are listed in
[DICOM_SUPPORT_MATRIX.md](DICOM_SUPPORT_MATRIX.md); limits that are not about formats are in
[KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md).

How a row was checked: **S** = automatic tests with synthetic files made by this project; some are
also compared with pydicom. No row was checked with the files of a real scanner as part of the
tests. Nothing on this page is a clinical validation.

## Transfer syntaxes

The default build is what `cargo build` and the release script make. The two monochrome JPEG features exist only in a
program you build yourself; both are experimental.

| Transfer syntax | Default Windows program | With `jpeg-lossless` | With `jpeg-baseline` | Checked |
|---|---|---|---|---|
| Implicit VR Little Endian, `1.2.840.10008.1.2` | yes | yes | yes | S |
| Explicit VR Little Endian, `…1.2.1` | yes | yes | yes | S |
| RLE Lossless, `…1.2.5` | monochrome, single frame; 8-bit color, single frame and clips | same | same | S |
| JPEG Baseline, `…1.2.4.50` | 8-bit color, single frame and clips, lossy, 2D only (`jpeg-color`, on by default) | same | also single frame, 8-bit monochrome, lossy, 2D only | S |
| JPEG Extended, `…1.2.4.51` | no | no | no | – |
| JPEG Lossless Process 14, `…1.2.4.57` | no | single frame, monochrome | no | S |
| JPEG Lossless SV1, `…1.2.4.70` | no | single frame, monochrome | no | S |
| JPEG-LS Lossless, `…1.2.4.80` | monochrome 8 to 16 bit and 8-bit color, single frame and clips (`jpeg-ls`, on by default) | same | same | S |
| JPEG-LS Near-Lossless, `…1.2.4.81` | the same, unsigned only, lossy, 2D only | same | same | S |
| JPEG 2000 Lossless Only, `…1.2.4.90` | monochrome 8 to 16 bit and 8-bit color, single frame and clips (`jpeg-2000`, on by default) | same | same | S |
| JPEG 2000, `…1.2.4.91` | the same, possibly lossy, 2D only | same | same | S |
| HTJ2K, MPEG, H.264, H.265 and others | no | no | no | – |
| Explicit VR Big Endian, Deflated | no, the header is refused too | no | no | – |

"no" means that the file is listed as unsupported with the reason. It is never shown as something
else.

## Images

| Property | Shown | Not shown |
|---|---|---|
| Monochrome | MONOCHROME1 and MONOCHROME2, 8 or 16 bits allocated, 1 to 16 stored, signed or unsigned, high bit = bits stored − 1 | 32-bit, float and double pixel data, shifted high bit |
| Color | 8-bit RGB, YBR_FULL, YBR_FULL_422 in the SOP classes named below; which of them in which syntax: next table | palette color, 16-bit color, ICC profiles, color JPEG Lossless, YBR_ICT, YBR_RCT, YBR_PARTIAL |
| Values | rescale slope and intercept, pixel padding, window presets, VOI LUT function | Modality LUT and VOI LUT sequences |
| Several frames | classic objects with Frame Time or a Frame Time Vector, no mask subtraction: uncompressed, JPEG-LS and JPEG 2000; color also as RLE Lossless and JPEG Baseline. Enhanced CT and MR: [ENHANCED.md](ENHANCED.md) | functional groups of other classes; monochrome RLE, JPEG Baseline and JPEG Lossless clips |

### Color, by transfer syntax

"Beyond" marks a combination that the standard does not list for new files; it is read because the
meaning of the data is certain.

| Object | Uncompressed | RLE Lossless | JPEG Baseline |
|---|---|---|---|
| Secondary Capture | RGB, YBR_FULL, YBR_FULL_422 | RGB, YBR_FULL | YBR_FULL_422; YBR_FULL (beyond); RGB when the stream itself says RGB |
| Ultrasound, single frame and clip | RGB, YBR_FULL, YBR_FULL_422 | RGB, YBR_FULL (interleaved tag: beyond) | YBR_FULL_422; YBR_FULL (beyond) |
| Enhanced MR Color | RGB, interleaved | RGB, YBR_FULL | YBR_FULL_422 |
| Multi-frame True Color SC | RGB, interleaved | RGB, YBR_FULL | YBR_FULL_422; YBR_FULL (beyond) |

- JPEG: 8 bit, SOF0, 4:4:4, 4:2:2, 4:4:0 and 4:2:0, one common scan or one scan per component, restart
  intervals. The sampling is taken from the stream, whatever the tag says (PS3.5 8.2.1). A stream whose
  JFIF or Adobe segment, or whose component names, contradict the color space of the file is refused.
- Clips: a Basic Offset Table, an Extended Offset Table, or no table. Without a table the frames must
  be separable: one fragment per frame, or JPEG streams that begin and end at fragment borders. RLE
  always has one fragment per frame.

## By kind of image

A monochrome single-frame image is judged by its pixel format, not by its SOP class or modality. A
kind that is missing here was not looked at; that does not mean that it is refused.

| Kind | 2D | Cine | Millimeters in 2D | MPR, MIP, 3D |
|---|---|---|---|---|
| CT Image, MR Image | yes | – | yes, when position, orientation and Pixel Spacing are valid | yes, for a regular stack |
| PET Image | yes, as rescaled values; **no SUV** | – | as CT and MR | as CT and MR, without the CT presets |
| CR, DX, Mammography (single frame) | yes, uncompressed | – | only from Pixel Spacing (0028,0030); see below | no |
| Breast tomosynthesis (several frames) | no | no | – | no |
| Ultrasound, single frame | monochrome; color RGB or YBR | – | **no, pixels**: region calibration is not read | no |
| Ultrasound, several frames | color RGB, YBR_FULL or YBR_FULL_422; a monochrome clip is not in the profile | yes | no, pixels | no |
| XA, RF (classic) | monochrome, uncompressed | yes | no, pixels | no |
| Secondary Capture, single frame | monochrome or 8-bit color | – | only when the file states position and spacing | normally not |
| Secondary Capture, several frames | grayscale byte and word; true color | yes | no, pixels | no |
| Enhanced CT, Enhanced MR, one or several frames | yes, monochrome | slices; phases when the object states their times | yes, when the frame states position, orientation and spacing | yes, for each phase, echo or other group that is a regular stack |
| Enhanced MR Color | yes, 8-bit color in the encodings of the standard ([list](ENHANCED.md#enhanced-mr-color)) | slices | no, color | no |
| Legacy Converted Enhanced CT, MR and PET, Enhanced PET, Enhanced XA and XRF | no, the list gives the reason | no | – | no |
| Structured report, PDF, presentation state, segmentation, RT, waveform, DICOMDIR | no, not an image for this program | – | – | – |

Things that are easy to misread:

- **Projection images** (CR, DX, MG): Imager Pixel Spacing (0018,1164) is not used. Without Pixel
  Spacing the program measures in pixels. When Pixel Spacing is present, the length is that of the
  plane the file calibrates, usually the detector, not that of the object: magnification is not
  corrected.
- **Several clips with one series number**: XA and RF clips of one study that carry the same number
  share one card. The card lists them one after the other as separate clips; their frames are not
  mixed. Other clips (ultrasound, Secondary Capture) have their own cards. No clip becomes a volume.
- **HU** is named in 2D statistics only when the file states the rescale type HU. A CT without it
  shows "value" or "raw value".

## What each tool needs

| Tool | Needs | Checked |
|---|---|---|
| Distance, angle, area in millimeters | valid spacing in the file, otherwise pixels | S |
| Statistics | monochrome; no Modality LUT sequence | S |
| MPR, thick slab, MIP, MinIP, Average | one stack of monochrome images (single-frame objects, or one group of an Enhanced object) with the same orientation, size, pixel spacing and frame of reference, at regular positions, none missing, none twice; not a localizer; not `.50` | S |
| Classic 3D | the same stack; skin, bone and airway presets need CT with verified HU | S |
| Cinematic Render (experimental) | the same stack; for MR a signal appearance only | S |
| Vessel Analysis (experimental) | the same stack; density statistics need CT with verified HU | S |
| Virtual Endoscopy (experimental) | the same stack and CT with verified HU | S |
| Volumetry (experimental) | the same stack; presets and the unit HU need CT with verified HU | S |
| MPR of a stack with smoothly drifting spacing | only with `--experimental-irregular-mpr`; CPU, MPR only | S |

"Verified HU" means modality CT and either the rescale type HU, or no rescale type in an original,
non-localizer, single-energy image.

A stack that does not qualify stays a 2D stack, and the volume button gives the reason. The
tolerances are not widened to accept more series, because a wrong grid gives wrong distances. One
card in the series list is not a statement that its images form one physical volume.

## DICOM Segmentation

Read and written by [Volumetry](VOLUMETRY.md) only, for the series that is open.

| | Written | Read |
|---|---|---|
| Kind | binary | binary, fractional (from one half), label map |
| Transfer syntax | Explicit VR Little Endian | Explicit and Implicit VR Little Endian, uncompressed |
| Place | position, orientation and spacing of every frame, and the image it was drawn on | the same; it has to match the voxels of the open series |

A file that names another frame of reference or other images is refused or named, never moved to fit.

## Why a file may not open

| Message group | Meaning |
|---|---|
| Unsupported transfer syntax | the compression is not in the table above |
| Feature disabled | the JPEG feature is not in this program |
| Unsupported pixel format, color or multi-frame profile | outside the tables above |
| Not an image | a valid DICOM object without pixels for this program |
| Invalid or damaged | the file contradicts itself or ends too early |
| Source missing or changed | the file was there during the scan and is not the same now |

`LeanDicom.exe --compat-audit "FOLDER" "NEW_OUTPUT_FOLDER" --recursive` counts these groups for a
local folder without opening a window. It writes counts only: no names, paths or UIDs. The default
mode, `inventory`, decodes nothing and therefore says nothing about success; `--mode full` decodes
every suitable frame, and `--verify-volumes` also builds the volumes and compares sample points
with the source.

## Reporting a file that does not open

Do **not** attach a DICOM file, a screenshot of a patient, a file name or a UID. Useful and safe:

1. the version of LeanDicom and of Windows,
2. the message of the program,
3. the kind of image, the transfer syntax UID, and from the header only Rows, Columns, Bits
   Allocated/Stored, Samples per Pixel, Photometric Interpretation and Number of Frames,
4. a synthetic file with the same properties, if you can make one.

Read [PRIVACY.md](PRIVACY.md) before you share the summary of a scan: it is coarse, but it is not an
automatic anonymization.
