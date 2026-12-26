# 12H — Virtual Endoscopy (virtual bronchoscopy)

Status: done, awaiting user acceptance. Development prototype. For education, research, and software development. Not for clinical use. Tested only with synthetic data. Delivery: `artifacts/12H`.

## 1. What it does

The fifth toolbar button, "Virtual Endoscopy" (to the right of Vessel Analysis), opens a separate window. One click on the trachea in a calibrated CT series gives a perspective view from inside the airway and shows the camera's position on the three source cross-sections. The window always shows "Virtual bronchoscopy · CT reconstruction · Experimental" and "Representative color · not true tissue color". No tissue color, mucosa, vessels or lesions are invented; color is only the lit wall surface.

To try it: `lean-viewer.exe --endoscopy-show` (synthetic chest). "Place sample points" is visible only with this flag.

## 2. Who does what

| Automatic | Semi-automatic | Manual |
|---|---|---|
| Centering the clicked spot in the middle of the lumen | Branch selection at a fork (marker, "Branch N" button, or keys 1–9) | Start point |
| Forward exploration and extension from the end of the path | Route suggestion to the target; accept with "Approve Route" | Target point |
| Search for branches leaving to the side (every 4 mm) | Forcing the route through an intermediate point | View direction, view angle, light |
| Detection of forks and blind ends; the camera stops | Clicking in the inside view to move in that direction | Wall sensitivity |
| Source cross-sections following the camera | | PNG saving |

There is no segmentation, no precomputation of the whole tree, and no branch names. Branches are referred to by number only.

## 3. Method

- **Air.** The connected region below the HU threshold grows from the clicked spot within a budget (`lean-volume/src/endo/air.rs`). The wall threshold is selected with "Wall sensitivity": Low −600, Normal −700, High −800 HU. Soft tissue, bone, lung tissue and anything outside the body are rejected; the reason is written in one short sentence.
- **Centering.** The clicked point is moved to the middle of the lumen; how far it moved and the approximate radius are shown in the panel.
- **Route** (`route.rs`). A path between two points that passes only through air and favors staying away from the wall; sampled at 0.5 mm steps. If no target is given, there is no route, only exploration.
- **Exploration** (`look.rs`, `lean-viewer/src/endo/state.rs`). When the camera gets within 14 mm of the end of the path, a depth look is taken ahead with a fisheye lens (half angle 1.5 rad, 81×81 rays). If there is a single opening, the path extends by at most 30 mm; two or more openings form a fork; no opening: "path could not be verified here". Also, along the path, the sides are checked every 4 mm: an opening that deviates more than 0.7 rad from the path and extends beyond the path's radius is marked as a side-branch fork. The camera cannot advance past a place that was not checked to the side.
- **Fork.** The selected branch is added to the path; "Back to Fork" returns the camera to the fork, and the other branch can be selected. A branch outside the field of view is attached to the picture's edge with an arrow and is clickable.
- **Inside view** (`picture.rs`, `lean-gpu/.../endo.wgsl`). The camera is inside the volume; rays are perspective. The first wall hit is refined by splitting it in two; the normal comes from the corner differences of the two cubes around the hit; the light is at the camera (headlamp). The CPU and GPU paths perform the same calculation; the difference is limited by a test (depth ≤ 0.033 mm).
- **Untrusted area.** Outside the volume is painted dark blue; where the camera is inside the wall, it is painted dark red; it is not shown as wall.

## 4. Coordinates, camera and linking

- Patient coordinates in millimeters (LPS), via `lean-geometry`; series with unequal slice spacing are handled by the volume provider's rule. The edge letters A/P/R/L/S/I on the inside view are computed from the view direction.
- View angle 45°–110°, default 75°. Dragging looks around; "Look Along Path" and "Look Back" reset the direction. The position is always kept as a millimeter value along the path; changes of view, color, light and angle do not start a geometry search.
- Source cross-sections (axial, coronal, sagittal) follow the camera or are released; the camera, path, start, target and branch markers are drawn over them. Clicking the path in a cross-section moves the camera there. The camera is not moved outside the data.
- The wheel moves 1 mm; with Shift, 5 mm. Flight speeds 2/5/10/20 mm/s; flight follows real time (a frame delayed by up to 0.3 s keeps its speed). Loss of focus, minimizing, and every user action stop the flight.
- PNG: screen, 1024/2048/4096 frame inside view, and the combined sheet. Patient information is not written into the file name or the image.

## 5. Shared parts

The volume texture is the same `DvrVolume` record as classic 3D and Cinematic Render: while the window is open, the volume is uploaded to the graphics card once; opening Cinematic Render at the same time does not cause a new upload (verified by the check). The volume provider, reservation ledger, `reaper`, cross-section painting (`vessel::views`), the saving path (`saving`) and the window check scaffold are shared with Vessel Analysis and Cinematic. No new dependency, `unsafe` or FFI.

## 6. Measurements (synthetic, RTX 5070 Ti, 175% screen, single run)

Details in `artifacts/12H/perf/OLCUM.txt`. 512×512×300, inside view 1188×1269 pixels:

| | DX12 | Vulkan |
|---|---|---|
| First inside image from a ready volume | 49 ms | 17 ms |
| Route preparation (201 mm) | 267 ms | 266 ms |
| Navigation, wheel step → presentation p50 / p95 | 6.5 / 9.5 ms | 6.3 / 6.7 ms |
| Window's own GPU memory | 6.0 MB | 6.0 MB |
| Extra CPU reservation outside the volume | 0.7 MB | 0.7 MB |
| Volume uploads to the GPU | 1 | 1 |

512×512×1000 (DX12): route 1172 ms, navigation p95 11.6 ms, first image 28 ms. In earlier runs of the same measurement, DX12 p95 was 7.5–7.6 ms; that is the run-to-run difference. 16.7 ms is a design target; the figures above are measurements. When idle, at most one draw per second; `--endoscopy-show` uses 0 CPU seconds when idle.

## 7. Tested

- `crates/lean-volume/tests/endo.rs` (6 tests): air search, route, timely detection of forks, and zero samples outside the lumen on a 201 mm chest route.
- `crates/lean-gpu/tests/endo.rs`: CPU and GPU images, DX12 and Vulkan.
- `--endoscopy-smoke` (delivered EXE, real window): DX12 137/137, Vulkan 137/137, software presentation (CPU preview) 133/133. Events are given to the application's window event handler as real `WindowEvent`s (press, drag, release, wheel, key, focus). **Physical mouse and keyboard were not tested.**
- Wall passage was tested in these scenes: wheel and flight along the trachea, stopping at the carina, right and left main bronchus, side branch on the right main bronchus, in front of an occluded branch, 200 mm flight from inside a narrowing to the target (camera in air at every frame), and 201 steps on 512×512×300 and 512×512×1000.

## 8. Known limits and failing examples

- **Not verified with real CT.** The synthetic chest consists of regular tubes; cartilage rings in real bronchi, mucus, motion blur, thick slices and noise were not tested. Thresholds and look angles were not tuned for them.
- The path does not pass beyond a fully blocked branch, and a marker does not open the blockage either. This is by design, but in real data partial volume can make a thin branch look "closed". In that case, "Wall sensitivity: Low" can be tried; there is no guarantee.
- In branches with a radius of a few voxels, the wall looks stepped (images 07 and 08). The source is the voxel grid of the sharp-edged synthetic volume; it was not hidden by smoothing.
- An opening within 6 mm of a known fork path is not counted as a separate branch; branches that split very often one after another, and forks with more than three paths, were not tested.
- In the inside view, a click that lands on the edge between two depths, or right in front of the wall, does not move the camera; the window says why.
- Without a graphics card, the inside view is a labeled CPU preview enlarged from 288 pixels (flight frame p95 ≈ 240 ms). A bug in which a preview finishing on this path did not redraw the window was found by the check and fixed.
- No colon, sinus or intravascular use; only air-filled, calibrated CT. MR and uncalibrated series are rejected.
- `cargo check -p lean-viewer --no-default-features` does not compile (`slab/volume3d.rs`, `model_budget`); this was already the case before 12H and was not addressed in this phase.
- On close, the provider keeps the finished volume for the next window (same behavior as earlier windows); the window's own allocations are returned.
