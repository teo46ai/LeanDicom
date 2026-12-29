# Release Notes

## 0.3.0 (2026-12-30)

**For education, research, and software development. Not for clinical use.**

- New window **Volumetry** (experimental): mark structures by hand or with help, measure them, compare them over time.
  Projects can be saved; DICOM Segmentation and NIfTI open and save, surfaces and tables export.
  [How to use it](VOLUMETRY.md), [how exact it is and where it fails](VOLUMETRY_VALIDATION.md).
- MPR opens again after a failed upload under Vulkan.
- Enhanced MR Color objects open as slices in color, 2D only. The encodings and the limits are in
  [ENHANCED.md](ENHANCED.md#enhanced-mr-color).
- When nothing can be shown, the message says why.
- Color JPEG Baseline frames and folders with long DICOM headers are read faster.

## 0.2.0 (2026-12-27)

**For education, research, and software development. Not for clinical use.**

- Enhanced CT and Enhanced MR objects: one file opens as one card, with its phases, echoes, b-values,
  directions, frame types and stacks as separate stacks. Selectors at the top right of the image change
  them and keep the physical place.
- MPR, projections, 3D and the analysis windows hold only the group they were opened from.
- Uncompressed, RLE Lossless, JPEG-LS and JPEG 2000; monochrome.
- Compared frame by frame with pydicom on public test files of Canon, Philips and Siemens MR scanners.
  No Enhanced CT of a real scanner has been tried. The limits are in [ENHANCED.md](ENHANCED.md).
- RLE Lossless files written by GDCM with segments of odd length open now.
- Fixed: opening an MPR or other second window could, rarely, end the program.
- Settings of 0.1.0 are kept.

## 0.1.0

The first version with a [Windows package](https://github.com/teo46ai/LeanDicom/releases/tag/v0.1.0).

**For education, research, and software development. Not for clinical use.** LeanDicom has not
been clinically validated and is not a medical device. See [DISCLAIMER.md](../DISCLAIMER.md).

### What it is

A local DICOM viewer for Windows 10 and 11 (64 bit), written in Rust. No installation. It
works offline; only the check for updates contacts GitHub, and only when you ask for it.

### In this version

- 2D viewing: pane grid, window/level with presets, zoom, pan, rotation and mirroring, cine,
  tiled slices, side-by-side comparison. Synchronized scrolling and reference lines work within one
  study; positions are not matched between different studies.
- Several studies of one patient in one tab when the identity fields match reliably, otherwise in
  separate tabs.
- Measurements: distance, angle, Cobb angle, regions with statistics, free-hand ink.
- MPR with three linked planes, oblique planes and slabs; MIP and MinIP.
- 3D: Shaded Surface and Volume Rendering with presets and cutting tools.
- Experimental windows: Cinematic Render, Vessel Analysis, Virtual Endoscopy.
- Save as PNG and Export DICOM.
- Settings: workspace profiles, themes, toolbar layout, keyboard and mouse assignments, window
  presets; import and export of settings.
- English interface.

### DICOM support

Uncompressed Explicit and Implicit VR Little Endian and RLE Lossless; monochrome 8 to 16 bit;
8-bit color (RGB, YBR_FULL, YBR_FULL_422), also as RLE Lossless and JPEG Baseline; classic
multi-frame clips; JPEG-LS and JPEG 2000 Part 1 for monochrome and color, pictures and clips. Monochrome JPEG Lossless and a narrow monochrome JPEG Baseline profile are optional build features, experimental and off by default. The
table is in [DICOM_SUPPORT_MATRIX.md](DICOM_SUPPORT_MATRIX.md).

### Please know before you use it

- Everything was tested with synthetic data only. No file of a real scanner is part of the tests.
- Export DICOM copies files and does **not** de-identify them. Saved PNG files can contain
  patient text. See [PRIVACY.md](PRIVACY.md).
- The program is not code-signed; Windows may warn when it is started.
- More in [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md).

### Upgrading from a development build

Settings of earlier development builds in `%LOCALAPPDATA%\LeanDicom-RS` are read as they are.
Command-line values that had Turkish names are still accepted. Exported settings are now named
`LeanDicom-settings.txt`; files with the earlier name can still be imported.

### License

Apache License, Version 2.0. Copyright 2026 teo46ai. Third-party packages keep their own
licenses; their texts are in `THIRD_PARTY_NOTICES.md`.

## Draft description of the repository

Short description (GitHub "About"):

> LeanDicom: a local DICOM viewer for Windows written in Rust, with MPR, MIP and 3D volume
> views. For education, research, and software development; not for clinical use.

Suggested topics: `dicom`, `medical-imaging`, `viewer`, `rust`, `wgpu`, `egui`, `mpr`,
`volume-rendering`, `windows`.
