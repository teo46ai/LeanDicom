# 12F.1 — Cinematic Render: camera, image quality, stability

Base: `docs/CINEMATIC_RENDER_12F.md`. Only the difference is written. This is a development prototype, not for clinical use.

## 1. Bug left from 12F
Rotating with the real mouse, wheel zoom and clipping over the image **did not start**. `is_pointer_over_egui()` inside `over_image()` returns `true` over the image as well, because the center panel consumes the root area. The 12F tests called the functions directly, so they missed it. Now the egui layer under the cursor is checked, and it is tested with window events.

## 2. Camera
There is one camera: `lean_volume::dvr::Camera` (unit orthogonal right/up). The `lean_volume::orbit` angles read from it and write to it.

| Angle | Meaning |
|---|---|
| Horizontal | 0° front; + patient's right (90° right); − left; 180° back |
| Vertical | + from above (90° up); − from below (−90° down) |
| Rotation | In the image plane; + clockwise |

- Order of application: horizontal, vertical, rotation. At the pole the horizontal angle cannot be read from the direction; the last value is kept and the basis is not broken.
- The rounded number on screen is not written back to the camera. Comma and point are accepted; invalid text is ignored.
- "Top" now puts the camera at the head end. In 12F the "Top" button called `View::Superior` (the radiological axis, viewed from standing). The "Top"/"Bottom" buttons in the classic 3D panel kept the old naming in this work; 13D corrected them, and `View::Superior` now is the camera at the head end in both windows.
- The cube is clicked only on the visible face: the middle is a straight view, edges and corners are oblique, and dragging is free rotation. It is not included in PNG.
- "Keep upright" holds the long axis upright and stops at the pole.
- "Reset camera" keeps light, view, cut and clipping. R also clears clipping.
- View presets (4) keep only the camera or, if requested, light, cut and view. They do not touch clipping; clipping is not touched and follows the window.
- Perspective (0–60°): the eye stays fixed outside the volume; zoom enlarges the image. Clipping controls have a third divider row.

### Rotation center
`lean_volume::pick`: a single ray through the on-screen camera, cut and clipping; sampling is not random. The densest 4 mm layer where at least 30% of the light is spent is searched for. If none is found, the selection is rejected and the window says so. The point is visual, not a measurement.

## 3. Image: proven causes
Analytic scenes (`--cinematic-study DIR analytic[-hard|-aniso|-skin]`) separate the phantom from the rendering.

| Defect | Cause | Fix |
|---|---|---|
| Rib/vertebra steps, dark lines | The shadow and reflection ray started inside the blurred edge of the surface; the surface shadowed itself according to the voxel phase. It also appears on a smooth cylinder | The ray starts one voxel outside |
| Red–ivory band in Vessel | The same shadow, plus a single random read for color (480 HU red, 640 HU ivory) | The first density peak going inward is read; truncated and out-of-slice samples give no color |
| Skin/muscle rings | The "how much surface" share depended on where the edge lay inside the voxel | The share is measured along the whole edge |
| Grain at 384 samples | The filter switched off all at once; the error increased | The filter decreases continuously; the last pass fades out with an error estimate |

Density, transparency tables and empty-space boundaries did not change. Lamps were weakened (studio 4.0 → 2.6), because surfaces no longer darken themselves.

| Measure | 12F | 12F.1 |
|---|---|---|
| Ripple on smooth cylinder (image) | 1.46% | 0.27% |
| Ring on analytic skin | 13.7% | 5.9% |
| GPU test, ripple p95 (threshold 4%) | 11.1% | 3.6% |
| Muscle, 384 samples: difference from the unfiltered 1024-sample image | 2.11 | 1.99 |
| Normal direction, 0.6×0.6×1.8 mm | – | mean 1.1°, p95 1.9° |

Remaining: rings are visible on the skin shell (Muscle); the phantom's 27-point edge also contributes. A faint pattern remains on the sternum from the thin cortex/marrow boundary. At the coarse voxel (2.7 mm) the rib is red in Vessel: partial volume. The images are brighter than 12F (average gray including the black background: Muscle 42→52, Bone 50→63, Vessel 49→57); this can be reduced with exposure.

## 4. Performance and stability
`artifacts/12F1/perf/OLCUM.txt`. Compared the same day, with the same script, against the 12F EXE.
- Improved: reopening (512²×1000) 1.19 s → 0.56 s; slice preparation and body boundaries on multiple threads.
- **Regressed:** first image 0.3–0.4 s (the DX12 compiler compiles the growing shader longer); refinement after stopping 10–54%; PNG on DX12 18–27%. This is the cost of extra reads per surface.
- Unchanged: camera p95 under 16.7 ms, single load, memory peak.
- SSD "Soft": in 12E the default for soft tissue became layered; the test compared against the first surface reference. Not a product bug. The test now requires the first surface (0 deviation); the negative check shows that the two views are separate (`a905015`).
- The wgpu-core 30.0.2 timed-wait crash stays in the library (in 6000 waits: DX12 10, Vulkan 13). The product uses `settle()`: 0 in the same run. The root cause is not solved. (13D: the start of the main window, added in 12H.2, still used the timed wait; it now waits in the same way as `settle()`.)
- One 512²×1000 measurement hit the 60 s limit in the cold-open step; it did not repeat in the next three runs. The cause is unknown; the stuck test now writes the window state.

## 5. Not tried
Physical mouse (tests send window events), real patient CT, integrated graphics card, device loss.
