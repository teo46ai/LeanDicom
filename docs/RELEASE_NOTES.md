# Release Notes

## 0.1.0 (draft, not released)

This is the text prepared for the first public version. No version has been released yet; only the source is public.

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
