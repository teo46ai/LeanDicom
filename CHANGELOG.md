# Changelog

## Unreleased

Version in the source: 0.1.0. No version has been released yet. What the first version holds is
described in [docs/RELEASE_NOTES.md](docs/RELEASE_NOTES.md); this file will list the changes
between released versions.

### Added

- JPEG-LS (`.80`, `.81`) and JPEG 2000 Part 1 (`.90`, `.91`) for monochrome and 8-bit color, single
  pictures and clips. `.80` and `.90` also open MPR, projections and 3D; `.81` and `.91` stay in 2D and
  are labelled.
- Check for Updates in Settings › About: reads the releases of this repository, verifies the signature
  and every file, installs after your confirmation and puts the old version back if the new one does
  not start. The automatic daily check is off by default.

- 8-bit color in RLE Lossless and JPEG Baseline for Secondary Capture and Ultrasound, single pictures
  and clips. Color JPEG is the feature `jpeg-color`, on by default in the viewer; monochrome JPEG stays
  off by default.
- Direct access to one frame of a compressed clip through a Basic or Extended Offset Table, or through
  separable fragments.
- A series that needs another build says which feature is missing.

### Fixed

- The warning sign in the series list was drawn as an empty box.
