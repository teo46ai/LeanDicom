# Changelog

## 0.3.0 (2026-12-30)

### Added

- **Volumetry** (experimental): a window for marking structures and measuring them. Brush, Smart Brush, contours
  with live wire and interpolation between slices, threshold, region growing, growing from seeds, cutting,
  morphology and combining; volume, surface, diameters, statistics, histogram and area by slice; undo.
  Views in three directions and 3D.
- Volumes of several examinations side by side, with changes and a chart.
- Project files; DICOM Segmentation and NIfTI in both directions; STL, OBJ, PLY, CSV and JSON.
- Enhanced MR Color objects open as slices in color: uncompressed, RLE Lossless, JPEG Baseline, JPEG-LS
  and JPEG 2000 in the combinations the standard names. 2D only.
- When a file or a folder has no image that can be shown, the message gives the reason; for a folder
  with several reasons, the number of files for each.

### Fixed

- MPR opens again after its first upload to the graphics adapter has failed under Vulkan.
- Saving over a file that another program holds for a moment no longer fails at once.

### Faster

- Color JPEG Baseline frames decode in 54 % of the time at 512 × 512, with the same bytes.
- Folders of files with many private elements and sequences are indexed in about three quarters of the
  time. Files with short headers take as long as before.

## 0.2.0 (2026-12-27)

### Added

- Enhanced CT and Enhanced MR objects, uncompressed or in RLE Lossless, JPEG-LS and JPEG 2000. One file
  opens as one card; its phases, echoes, b-values, directions, frame types and stacks are separate
  stacks with selectors on the image. Changing the phase keeps the physical place; when there is no
  slice at that place, the image says so.
- MPR, projections, 3D and the analysis windows use the group they were opened from and name it.
- Phases with stated times can be played at one place.
- Objects divided into several files (concatenations) are joined when all parts are there.
- Objects with functional groups that are not supported say which class they are.

### Fixed

- RLE Lossless frames whose segments GDCM left at an odd length are read; they were refused.
- Opening an MPR or other second window could, rarely, end the program: Windows had not accepted the
  new window's surface yet. The program now tries again.
- Color JPEG Baseline pictures are labelled "Lossy JPEG" in the published build. In 0.1.0 the label
  appeared only when the file itself recorded a lossy compression.

What is covered and what is not: [docs/ENHANCED.md](docs/ENHANCED.md).

## 0.1.0 (2026-12-26)

The first version with a Windows package. Everything the version holds is described in
[docs/RELEASE_NOTES.md](docs/RELEASE_NOTES.md); the lists below name the changes since the source was
published.

### Added

- Clips in JPEG-LS and JPEG 2000 decode up to four frames ahead while they play; a 1024 x 1024 color
  JPEG 2000 clip went from about 10 to about 29 frames per second on the development computer.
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
