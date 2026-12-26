# Changelog

## Unreleased

Version in the source: 0.1.0. No version has been released yet. What the first version holds is
described in [docs/RELEASE_NOTES.md](docs/RELEASE_NOTES.md); this file will list the changes
between released versions.

### Added

- 8-bit color in RLE Lossless and JPEG Baseline for Secondary Capture and Ultrasound, single pictures
  and clips. Color JPEG is the feature `jpeg-color`, on by default in the viewer; monochrome JPEG stays
  off by default.
- Direct access to one frame of a compressed clip through a Basic or Extended Offset Table, or through
  separable fragments.
- A series that needs another build says which feature is missing.

### Fixed

- The warning sign in the series list was drawn as an empty box.
