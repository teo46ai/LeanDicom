<div align="center">

# LeanDicom

**A local, GPU-accelerated DICOM viewer for Windows, written in Rust.**<br>
2D viewing, linked MPR, MIP / MinIP, segmentation and volumetry, 3D surfaces and path-traced volume rendering.

[![CI](https://github.com/teo46ai/LeanDicom/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/teo46ai/LeanDicom/actions/workflows/ci.yml)
[![Current version](https://img.shields.io/github/v/release/teo46ai/LeanDicom?label=version&color=2ea44f)](https://github.com/teo46ai/LeanDicom/releases/latest)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)
![Platform: Windows 10 and 11, x64](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011%20x64-0078D4)
![Rust 1.100.1](https://img.shields.io/badge/Rust-1.100.1-B7410E)

[![Download for Windows](https://img.shields.io/badge/Download_for_Windows-portable_ZIP,_64_bit-0078D4?style=for-the-badge)](https://github.com/teo46ai/LeanDicom/releases/latest)

[Quick Start](#quick-start) · [Features](#features) · [What It Opens](#what-it-opens) ·
[Limitations](#known-limitations) · [Development](#development) · [Contributing](CONTRIBUTING.md) ·
[Projects We Use](#projects-we-use)

<a href="docs/images/cinematic-render.png"><img src="docs/images/cinematic-render.png" width="820" alt="Cinematic Render: CT of a torso under soft light, on the left with soft tissue, on the right the bones only"></a>

</div>

> **For education, research, and software development. Not for clinical use.**
> Not clinically validated and not a medical device. See [DISCLAIMER.md](DISCLAIMER.md).

LeanDicom opens a folder of DICOM files and shows it. There is no server and no account,
and viewing works offline; only the check for updates, when you ask for it, contacts GitHub. *Four pictures on this page (Cinematic Render, Vessel Analysis, Virtual Endoscopy and
MPR) show an anonymized CT study, used with permission. The others show synthetic data generated
by the program itself.*

## Features

<table>
<tr>
<td colspan="2" valign="top">
<a href="docs/images/volumetry.png"><img src="docs/images/volumetry.png" alt="Volumetry: five colored segments of a generated abdomen on three linked slices and in 3D, with their volumes in a list and the measurements of one of them on the right"></a>
<br><b>Volumetry</b> <sup>experimental</sup><br>
Mark structures with brushes, contours, thresholds, region growing or a few seed strokes; correct them, measure
them and compare them over time. DICOM Segmentation and NIfTI in and out, surfaces and tables out.
<a href="docs/VOLUMETRY.md">How to use it</a> · <a href="docs/VOLUMETRY_VALIDATION.md">How exact it is, and where it fails</a>
</td>
</tr>
<tr>
<td width="50%" valign="top">
<a href="docs/images/vessel-analysis.png"><img src="docs/images/vessel-analysis.png" alt="Vessel Analysis: straightened aorta in two directions, its cross-section with contour and a diameter curve"></a>
<br><b>Vessel Analysis</b> <sup>experimental</sup><br>
Centerline, straightened vessel, cross-sections, diameter and area along the vessel.
</td>
<td width="50%" valign="top">
<a href="docs/images/virtual-endoscopy.png"><img src="docs/images/virtual-endoscopy.png" alt="Virtual Endoscopy: view into the windpipe where it branches in two, with three linked slices"></a>
<br><b>Virtual Endoscopy</b> <sup>experimental</sup><br>
Fly through air-filled structures, with three linked slices beside the view.
</td>
</tr>
<tr>
<td width="50%" valign="top">
<a href="docs/images/mpr.png"><img src="docs/images/mpr.png" alt="MPR: axial, sagittal and coronal planes of a chest CT, linked by a colored crosshair"></a>
<br><b>Multiplanar Reconstruction</b><br>
Three linked planes with a crosshair, oblique planes and slabs.
</td>
<td width="50%" valign="top">
<a href="docs/images/volume-3d.png"><img src="docs/images/volume-3d.png" alt="3D window: shaded surface of the bones of a generated torso, seen at an angle"></a>
<br><b>3D Surface and Volume Rendering</b><br>
Presets and cutting tools.
</td>
</tr>
</table>

| | |
|---|---|
| **Cinematic Render** <sup>experimental</sup> | Path-traced volume rendering with soft light and shadows (picture at the top) |
| **MIP / MinIP** | Projections with adjustable slab thickness |
| **Multi-study comparison** | Two studies of one patient side by side in one tab |
| **Enhanced CT / MR** | Phases, echoes, b-values and directions of one file as separate stacks, with selectors on the image |
| **Cine playback** | Stacks, phases and classic multi-frame clips |
| **Linked navigation** | Synchronized scrolling, reference lines and "same point" across the series of one study |
| **Measurements** | Distance, angle, Cobb angle, regions with statistics, free-hand ink |
| **2D viewing** | Pane grid, window/level presets, zoom, pan, rotation, mirroring, tiled slices |
| **Export** | Save as PNG; Export DICOM (a copy of the source files) |
| **Workspace** | Profiles, themes, toolbar layout, keyboard and mouse assignments |

Experimental features have been checked with synthetic phantoms only, Volumetry also with seven cases of a public
dataset. Studies are put in the same
tab only when patient ID, issuer and birth date give a reliable match. Positions are never
matched between different studies, because nothing proves that they share a coordinate system.

## Quick Start

**Windows 10 or 11, 64 bit:** open the
[latest release](https://github.com/teo46ai/LeanDicom/releases/latest), download
`LeanDicom-v…-windows-x86_64.zip`, unpack all of it into a folder of your own and start
`LeanDicom.exe`. Nothing is installed and no administrator rights are needed. The program has no
Windows code signing certificate, so Windows may warn at the first start; `SHA256SUMS.txt` on the same
page lets you check the download. Later versions come through *Settings › About › Check for Updates…*,
only when you ask for them. More in [docs/WINDOWS_RELEASE.md](docs/WINDOWS_RELEASE.md).

**From source:** you need [Rust](https://rustup.rs) with the MSVC toolchain and the Visual Studio C++
build tools.

```
git clone https://github.com/teo46ai/LeanDicom.git
cd LeanDicom
cargo run --release --locked -p lean-viewer -- --demo
```

`--demo` opens a generated study, so you need no files of your own:

![Main window: toolbar on top, two generated series as cards on the left, a test phantom in the image pane](docs/images/main-window.png)

- **Open Folder**, or drag a folder onto the window, opens your data. Each patient gets a tab;
  the studies are listed there under their dates, with one card per series.
- The mouse wheel scrolls through slices, the right mouse button changes window/level.
- **MPR** and **3D / MIP / MinIP** are in the toolbar. Tools, mouse buttons and shortcuts can be
  changed under **Settings**.

## What It Opens

What opens, by transfer syntax, kind of image and tool: [docs/DICOM_SUPPORT.md](docs/DICOM_SUPPORT.md).
The tests behind every row: [docs/DICOM_SUPPORT_MATRIX.md](docs/DICOM_SUPPORT_MATRIX.md).

Read by the default build:

- DICOM Part 10 files, Explicit and Implicit VR Little Endian, uncompressed
- RLE Lossless: monochrome (single frame) and 8-bit color, clips included
- Monochrome images, 8 to 16 bit, signed or unsigned, with rescale, pixel padding and window
  presets
- 8-bit color for Secondary Capture and Ultrasound, uncompressed or as RLE Lossless: RGB, YBR_FULL
  and (uncompressed) YBR_FULL_422
- Color JPEG Baseline (`.50`, lossy) for the same kinds of image, single pictures and clips; 4:4:4,
  4:2:2, 4:4:0 and 4:2:0 sampling, restart intervals
- JPEG-LS (`.80` lossless, `.81` near-lossless) and JPEG 2000 Part 1 (`.90` lossless, `.91`): 8 to 16
  bit monochrome and 8-bit color, single pictures and clips. `.80` and `.90` open MPR, projections
  and 3D as uncompressed files do. `.81` and `.91` are labelled as lossy or possibly lossy and stay
  in 2D
- Classic multi-frame clips (Secondary Capture, XA, RF, Ultrasound), shown as time series
- Enhanced CT and Enhanced MR objects, monochrome, one or many frames, uncompressed or in the lossless
  syntaxes above: grouped by phase, echo, b-value, direction, frame type and stack. What is and is not
  covered: [docs/ENHANCED.md](docs/ENHANCED.md)
- Enhanced MR Color objects, 8-bit color in the encodings of the standard, as slices in 2D

Color JPEG (`jpeg-color`), JPEG-LS (`jpeg-ls`) and JPEG 2000 (`jpeg-2000`) are features that are on
by default. Color JPEG does not open monochrome JPEG. Two further
features are experimental and off by default:

| Feature | Transfer syntax | Notes |
|---|---|---|
| `jpeg-lossless` | JPEG Lossless, Process 14 (`.57`) and SV1 (`.70`) | monochrome: single frames and Enhanced CT/MR |
| `jpeg-baseline` | JPEG Baseline (`.50`) | lossy, 8-bit monochrome; no MPR, projections or 3D |

Not read: HTJ2K, JPEG 2000 Part 2, MPEG, other JPEG processes, images with an ICC color profile, 16-bit
color, Enhanced objects other than CT, MR and MR Color, Big Endian and Deflated transfer syntaxes. Such files are listed as
unsupported; they are not shown as something else.

## System Requirements

- Windows 10 or Windows 11, 64 bit
- A graphics adapter with Direct3D 12 or Vulkan
- Memory in proportion to the data: a volume is held uncompressed

## Privacy

- LeanDicom shows patient and study text of the files you open, as a clinical viewer would.
- **Export DICOM does not de-identify.** It writes copies of the source files, byte for byte.
- **Save as PNG writes what is on screen.** That can include the patient text of the overlay
  and any text burned into the pixels. Hiding the overlay does not remove burned-in text.
- Settings, profiles and window positions are stored in `%LOCALAPPDATA%\LeanDicom-RS`. They hold
  no patient data. Exported settings hold no paths and no names of your studies.
- Do not upload real patient files, logs of real studies or screenshots that identify a person
  to GitHub, whether in an issue, a pull request or a discussion. Use the synthetic generators
  (`--demo`, `--make-fixture`) to show a problem.

More in [docs/PRIVACY.md](docs/PRIVACY.md) and [SECURITY.md](SECURITY.md).

## Known Limitations

- Windows only; no installer and no code signing.
- Not validated clinically. Measurements, reconstructions and renderings may contain errors.
- Cinematic Render, Vessel Analysis, Virtual Endoscopy and the optional JPEG decoders are
  experimental. They have been checked with synthetic phantoms only; no real scanner file has
  been used to validate them. Volumetry is experimental too: small lung tumors and structures that
  touch others often need corrections by hand ([results](docs/VOLUMETRY_VALIDATION.md)).
- No PACS, no DICOMweb, no DICOMDIR, no printing, no reports, no structured reports
  and no presentation states. DICOM Segmentation opens in Volumetry only.
- Series with irregular spacing, mixed orientation or missing slices are shown in 2D; volume
  views are refused for them, with the reason.
- English interface only.

The list with details is in [docs/KNOWN_LIMITATIONS.md](docs/KNOWN_LIMITATIONS.md).

## Development

The project is built and tested with Rust 1.100.1; the Python scripts in `tools/` need Python 3.12
or newer and nothing else.

```
cargo build --release --locked -p lean-viewer
cargo test --workspace --locked
python -m unittest discover -s tools -p "test_*.py"
```

The program is `target\release\lean-viewer.exe`; `--help` lists its options. To include the
optional decoders, add `--features jpeg-lossless,jpeg-baseline`. The tests generate their own data;
those that need a graphics adapter are left out unless you ask for them.

A program built this way holds the folder names of your Cargo and Rust installation, which usually
include your user name. To pass a program on, build it with the release script, which writes neutral
names instead and collects the license files:

```
cargo fetch --locked
python tools/release.py all
```

Details: [docs/BUILDING.md](docs/BUILDING.md). How the parts fit together:
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

**Bug reports and suggestions are welcome** as issues. Code from others is not merged for now; see
[CONTRIBUTING.md](CONTRIBUTING.md). No issue may contain patient data. Security problems:
[SECURITY.md](SECURITY.md). Changes: [CHANGELOG.md](CHANGELOG.md).

## License and Attribution

LeanDicom is licensed under the Apache License, Version 2.0. See [LICENSE](LICENSE) and
[NOTICE](NOTICE). Copyright 2026 teo46ai. Project home: <https://github.com/teo46ai/LeanDicom>

The packages it is built with stay under their own licenses. Their license texts and notices
are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and under
[docs/licenses](docs/licenses); the notices of the packages linked into the Windows program are
in [docs/licenses/THIRD_PARTY_NOTICES-windows-exe.md](docs/licenses/THIRD_PARTY_NOTICES-windows-exe.md).
Where the code comes from, and which published methods it uses, is described in
[docs/PROVENANCE.md](docs/PROVENANCE.md).

### Citation

If LeanDicom helped your work, a citation is appreciated; it is not a condition of the license.
The data is in [CITATION.cff](CITATION.cff), for example:

```bibtex
@software{leandicom,
  author  = {{teo46ai}},
  title   = {LeanDicom},
  version = {0.3.0},
  year    = {2026},
  url     = {https://github.com/teo46ai/LeanDicom}
}
```

DICOM® is the registered trademark of the National Electrical Manufacturers Association for its
Standards publications relating to digital communications of medical information. LeanDicom is
not affiliated with, or endorsed by, NEMA.

## Projects We Use

LeanDicom stands on the work of others. Thank you to everyone behind these projects. None of them endorses LeanDicom.

### In the program

| Project | What it does here | License |
|---|---|---|
| [DICOM-rs](https://github.com/Enet4/dicom-rs) | Reads the structure and the attributes of DICOM files. Its attribute dictionary is adapted from [DCMTK](https://github.com/DCMTK/dcmtk). | MIT or Apache-2.0; DCMTK notice |
| [egui](https://github.com/emilk/egui) | Windows, panels, buttons and dialogs | MIT or Apache-2.0 |
| [winit](https://github.com/rust-windowing/winit) | Opens the windows; mouse and keyboard | Apache-2.0 |
| [wgpu](https://github.com/gfx-rs/wgpu) | Draws images, 3D and Cinematic Render on the graphics adapter, through DirectX 12 or Vulkan | MIT or Apache-2.0 |
| [hayro-jpeg2000](https://github.com/LaurenzV/hayro) | Decodes JPEG 2000 | Apache-2.0 or MIT |
| [windows-rs](https://github.com/microsoft/windows-rs) | Windows functions: file dialogs, clipboard, download and signature check of updates | MIT or Apache-2.0 |
| [Fontations](https://github.com/googlefonts/fontations) and [Vello](https://github.com/linebender/vello) | Text, through egui | MIT or Apache-2.0 |
| [Rust](https://github.com/rust-lang/rust) | Language and standard library | MIT or Apache-2.0 |

Two small pieces of published work are in the shaders of Cinematic Render: the random numbers of
[PCG](https://www.pcg-random.org) (Melissa O'Neill, Apache-2.0 or MIT) and the
[film curve](https://knarkowicz.wordpress.com/2016/01/06/aces-filmic-tone-mapping-curve/) of Krzysztof Narkowicz
(CC0 or MIT).

These are the direct building blocks. The [full list](docs/licenses/THIRD_PARTY_NOTICES-windows-exe.md) has every
package in the Windows program with its license text.

### For testing only

Not part of the program or its download. They show whether LeanDicom gets the same result as other software.

| Project | What we compare with it |
|---|---|
| [pydicom](https://github.com/pydicom/pydicom) and [NumPy](https://github.com/numpy/numpy) | Attributes, pixel values and positions; writing test files |
| [CharLS](https://github.com/team-charls/charls), through [pyjpegls](https://github.com/pydicom/pyjpegls) | JPEG-LS |
| [OpenJPEG](https://github.com/uclouvain/openjpeg), through [pylibjpeg-openjpeg](https://github.com/pydicom/pylibjpeg-openjpeg) | JPEG 2000 |
| [pylibjpeg-libjpeg](https://github.com/pydicom/pylibjpeg-libjpeg) and [Pillow](https://github.com/python-pillow/Pillow) | The other JPEG formats |
| [highdicom](https://github.com/ImagingDataCommons/highdicom), [NiBabel](https://github.com/nipy/nibabel), [ITK](https://github.com/InsightSoftwareConsortium/ITK) and [3D Slicer](https://github.com/Slicer/Slicer) | Segmentations saved by Volumetry, as DICOM or NIfTI |

### Public test data

Used on the development computer; not in this repository or in the download.

| Data | What for |
|---|---|
| dcm_qa: [enh](https://github.com/neurolabusc/dcm_qa_enh), [canon_enh](https://github.com/neurolabusc/dcm_qa_canon_enh), [xa30](https://github.com/neurolabusc/dcm_qa_xa30), [philips_enh](https://github.com/neurolabusc/dcm_qa_philips_enh) | Enhanced MR files of Canon, Philips and Siemens scanners |
| [Medical Segmentation Decathlon](https://doi.org/10.1038/s41467-022-30695-9) (Antonelli et al. 2022, CC BY-SA 4.0) | Seven CT cases with borders drawn by experts, to judge Volumetry |
