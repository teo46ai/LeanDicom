# Architecture

LeanDicom is a Cargo workspace of 14 crates and one root package. The rule that shapes it: the
core does not know about the user interface, the file system layout of a study, or a network.
Everything below `lean-viewer` can be built and tested without a window or a graphics adapter.

For education, research, and software development. Not for clinical use.

## Layers

```
                         lean-viewer            the application: windows, input, settings
                              |
        +----------+----------+-----------+-----------+
        |          |                      |           |
     lean-gpu   lean-mpr          lean-series-volume  lean-index
        |          |                      |           |
   lean-render  lean-volume ------------- +      (metadata only)
        |          |                      |
   lean-decode ----+----------------------+
        |
    lean-dicom ---- lean-jpeg-ll, lean-jpeg-baseline (optional features)
        |
   lean-geometry        lean-resources ---- lean-platform-windows
```

An arrow points from a crate to one it depends on. `lean-resources` is used by almost every
layer and is drawn apart for that reason.

## Crates

| Crate | What it does | External dependencies |
|---|---|---|
| `lean-geometry` | Patient-space geometry: vectors, image planes, slice ordering, volume geometry, plane intersections, measurement and region math | none |
| `lean-dicom` | Reads DICOM Part 10 files: bounded metadata reading, pixel decoding for the supported transfer syntaxes, calibration and padding | `dicom-object`, `dicom-core`, `dicom-dictionary-std` |
| `lean-jpeg-ll` | JPEG Lossless (Process 14 and SV1) decoder, used only with the `jpeg-lossless` feature | none |
| `lean-jpeg-baseline` | A narrow JPEG Baseline decoder, used only with the `jpeg-baseline` feature | none |
| `lean-index` | Finds DICOM files in a folder and indexes their metadata, in parallel and cancellable; groups them into studies and series | none |
| `lean-resources` | Memory budgets: reservations, priorities and the reaction to memory pressure | none |
| `lean-platform-windows` | Reads the memory state of Windows for `lean-resources`; the folder picker and clipboard (`shell` feature) | `windows` (with `shell`) |
| `lean-decode` | Decode engine: shared pixel cache, one decode per frame however many panes ask, cancellation by request generation, prefetch | none |
| `lean-render` | CPU grayscale rendering, the reference the GPU path is compared with | none |
| `lean-pixel` (root package) | Window/level lookup tables shared by the CPU and GPU paths | none |
| `lean-gpu` | Uploads raw frames and volumes, windowing and projections on the GPU | `wgpu` (with the `gpu` feature) |
| `lean-volume` | Volumes on the CPU: MPR sampling, slabs, surface and volume rendering, vessel and airway analysis | none |
| `lean-series-volume` | Decides whether a series can become a volume, and builds it | none |
| `lean-mpr` | MPR session: three linked planes with one cursor in patient coordinates | none |
| `lean-volumetry` | Segmentation and measuring: masks, tools, measurements, surfaces, undo, project files, DICOM Segmentation and NIfTI | none |
| `lean-deflate` | gzip for NIfTI files | none |
| `lean-viewer` | The program: windows, toolbar, panes, tools, settings, self-checks | `egui`, `egui-winit`, `egui-wgpu`, `winit`, `wgpu` |

The complete list of packages, with versions and licenses, is in
[DEPENDENCIES.md](DEPENDENCIES.md) and [../THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md).

## The path of an image

1. **Scan.** `lean-index` walks the folder, reads the metadata of each file through `lean-dicom`
   and groups the files into studies and series ([INDEXING.md](INDEXING.md),
   [SERIES_GROUPING.md](SERIES_GROUPING.md)). No pixel is decoded at this point.
2. **Decode.** A pane asks `lean-decode` for a frame. The engine decodes it once, keeps the stored
   values in a cache with a byte budget, and drops requests that a newer one has replaced
   ([DECODE_ENGINE.md](DECODE_ENGINE.md), [PIXEL_CACHE.md](PIXEL_CACHE.md)).
3. **Display.** The stored values go to the GPU unchanged. Rescale, window/level and inversion
   are applied there through a lookup table that `lean-pixel` builds; the same table drives the
   CPU renderer, so both paths can be compared value by value
   ([DICOM_DISPLAY_PIPELINE.md](DICOM_DISPLAY_PIPELINE.md), [GPU_RENDERER.md](GPU_RENDERER.md),
   [CPU_RENDERER.md](CPU_RENDERER.md)).
4. **Volumes.** `lean-series-volume` checks the geometry of a series: one orientation, one pixel
   spacing, regular positions. Only then does it build a volume; otherwise it gives the reason and
   the series stays a 2D stack ([GEOMETRY.md](GEOMETRY.md)). MPR, projections, 3D views and the
   experimental windows work on that volume.

## Principles

- **Stored values are never changed.** Decoding gives the values of the file. Everything that
  changes how they look happens at display time.
- **Unsupported is said, not guessed.** A file outside the supported profiles is listed with a
  reason code; it is not shown with a best effort
  ([DICOM_SUPPORT_MATRIX.md](DICOM_SUPPORT_MATRIX.md)).
- **Bounded work.** Readers have limits for lengths, counts and nesting; scans and decodes can be
  cancelled; memory is reserved before it is used ([RESOURCE_MANAGER.md](RESOURCE_MANAGER.md),
  [MEMORY_POLICY.md](MEMORY_POLICY.md)).
- **`unsafe` in one place.** Only `lean-platform-windows` contains `unsafe` code, for its calls
  to the Windows API.
- **Network in one place.** Only the update (`lean-update`, with WinHTTP in
  `lean-platform-windows`) makes requests, only to GitHub and only when asked or switched on.

## The application

`lean-viewer` draws its interface with egui on wgpu (Direct3D 12 or Vulkan). The layout of the
code is described in [UI_ARCHITECTURE.md](UI_ARCHITECTURE.md). The separate windows have their own
documents: [VOLUME_RENDERING_09I.md](VOLUME_RENDERING_09I.md),
[CINEMATIC_RENDER_12F.md](CINEMATIC_RENDER_12F.md),
[VESSEL_ANALYSIS_12G.md](VESSEL_ANALYSIS_12G.md) and
[VIRTUAL_ENDOSCOPY_12H.md](VIRTUAL_ENDOSCOPY_12H.md).

The program checks itself with synthetic data: `--smoke` and the other `--*-smoke` options open a
window, run a fixed list of checks on generated phantoms and write a JSON report
(`lean-viewer --help`).

## Names kept from earlier versions

The interface was first written in Turkish. Some names that are stored on disk or read by scripts
keep their first wording, so that existing installations and tools keep working:

- the keys and values of the preference file (`tercihler.txt`, for example `surum=`, `profil=`),
  and the folder `%LOCALAPPDATA%\LeanDicom-RS`;
- reason codes of unsupported or corrupt data (for example `fonksiyonel-gruplar`, `palet`);
- keys of the JSON reports that the self-checks and benchmarks write;
- names of synthetic test data, screenshots and checks inside the self-checks.

Command-line values have English names; the earlier Turkish ones are still accepted. Some
documents carry the number of the development phase they were written in (for example `12G`) in
their file name. Comments in the code sometimes name such a document that is not published; it was a
working note or a measurement of one machine.
