# 09I — GPU-accelerated 3D volume rendering

Development prototype; not for clinical use. Tests were run only with synthetic data.

## What it does

The window opened by the `MIP` button has `[3D] [MIP] [MinIP]` tabs. The 3D page is real direct volume rendering (ray casting on the GPU): orthographic ray–box intersection, front-to-back compositing, early termination, opacity correction by step length, trilinear sampling and gradient lighting.

In an unsuitable case (no GPU, `--pixels cpu`, unsupported geometry) the 3D tab is disabled or refused with a message; MIP/MinIP work. CT with unverified HU is opened in slice MIP, per the earlier decision.

## Parts

| Location | Content |
|---|---|
| `lean-volume/src/dvr.rs` | Pure math: camera, voxel↔patient transform, transfer functions, CPU reference renderer |
| `lean-gpu/src/wgpu_backend/dvr.rs`, `dvr.wgsl` | Volume upload, parameters, render target |
| `lean-viewer/src/slab/volume3d.rs` | Quality scheduling, input, loading thread |
| `lean-viewer/src/slab/check3d.rs` | `--volume-show/-smoke/-bench` |

No new crate, external dependency, `unsafe`, or second device. 2D/MPR/MIP/3D use the same `Arc<Volume>`.

## GPU format and layout

- `R16Uint` 3D texture, columns × rows × slices; stored codes kept as-is (signed data offset by 32768).
- Per-slice `vec4` storage table: slope, intercept, padding below/above. Negative slope and per-slice calibration are kept.
- 1024×1 RGBA transfer texture; target `Rgba8Unorm`, presented directly (no read-back to CPU).
- Oblique/shifted stacks are processed in mm via the voxel→patient linear transform.
- Padding does not take part in sampling; a sample exists only if the valid weight is ≥ 0.5.

The volume is loaded once. Camera and transfer changes only write parameters and the LUT. If it does not fit the GPU budget (`--gpu-budget`, default 192 MiB), a preview is built in steps of 2×2×1, 2×2×2, 3×3×2, 4×4×4, in that order, and the image shows "Low-resolution preview: X×Y×Z".

## Quality

During movement: longest edge ≤ 720, step 1.5 × smallest voxel spacing, nearest-neighbor sampling. 170 ms after the last change: ≤ 2048, step 0.6 ×, trilinear. While a frame is in flight, a new one is not queued; the frame of an old camera is not counted as a result. "Quality: Full" turns off the movement downgrade.

## Usage

| Input | Function |
|---|---|
| Left drag | Rotate (Ctrl: ¼ speed) |
| Middle drag, Space+left | Pan |
| Wheel | Zoom (Ctrl: ¼) |
| Arrow keys | 5° (Ctrl: 1°) |
| + / − | Zoom |
| Double-click, "Fit to Window" | Fit to Window |
| R, "Reset View" | Return camera and settings to the start |
| Esc | Cancel the ongoing drag |
| Ctrl+W | Close window |

Presets: Bone, Contrast vessel, Soft tissue, General density. Only the first three, which use HU thresholds, are enabled with verified HU. "Contrast vessel" relies on density alone; it does not perform vessel separation (segmentation).

To try it with a mouse:

```powershell
cargo build -p lean-viewer --release --locked
target\release\lean-viewer.exe --volume-show
```

For a large phantom and full resolution, add `--volume-size 512x1000 --gpu-budget 1024`. (If `CARGO_TARGET_DIR` is set, the exe is in that folder.)

## Verification

- GPU–CPU reference (48×48×32 asymmetric phantom: anisotropic, shifted, signed, negative slope, padding): four camera/preset combinations, DX12 and Vulkan, worst difference 0.6/255; L/R and nearest-neighbor checks.
- This check found a bug: in flat regions, single-precision gradient noise was lit like a surface. A gradient below one thousandth of the range per mm now counts as flat.
- Unit: range/shift, ray–box, direction letters, rotation stability and reset, opacity correction, transfer points, padding + negative slope, rejection of old frames.
- Window smoke test (DX12: 36 checks; Vulkan: 27 without writing an image): rotation, zoom, Esc/focus, presets, threshold, movement/full quality, 100 camera movements, MIP/MinIP, shared volume with MPR, narrow window, series change, 10 close/open cycles.
- Regression: slab (DX12, Vulkan), MPR, 2D smoke tests; `lean-volume`, `lean-gpu`, `lean-viewer` tests (307 passed, 106 GPU tests skipped by default). The full workspace matrix was not run under the 09I decision.
- In the first batch run, the timing-dependent checks of the slab smoke test failed once (DX12 1, Vulkan 3); all later runs passed. The cause was not investigated further.

## Measurement (RTX 5070 Ti, 9800X3D, DX12, single short series)

`tools/09i/bench.ps1`; raw results in `artifacts/09I/bench/`. Frame times are off-screen drawing + GPU completion (no vsync); 100 movements, 20 full frames.

| Data / GPU budget | 512×300 / 192 | 512×1000 / 192 | 512×1000 / 1024 | 1024×500 / 192 |
|---|---|---|---|---|
| Texture | full | 256×256×1000 | full | 512×512×250 |
| First 3D image (ms) | 487 | 795 | 1114 | 829 |
| Volume preparation (ms) | 64 | 203 | 204 | 373 |
| GPU upload (ms) | 318 | 377 | 665 | 356 |
| Uploaded (MiB) | 150 | 125 | 500 | 125 |
| Movement 512² p50/p95 (ms) | 1.9/2.4 | 3.2/4.4 | 3.5/4.1 | 2.0/2.5 |
| Movement 1024² p50/p95 (ms) | 2.9/3.4 | 6.0/7.0 | 6.9/7.9 | 2.4/3.0 |
| Full 512² p50 (ms) | 17 | 31 | 34 | 16 |
| Full 1024² p50 (ms) | 38 | 75 | 79 | 38 |
| CPU private memory peak (MiB) | 564 | 908 | 1378 | 1433 |
| GPU allocation peak (MiB) | 161 | 136 | 511 | 138 |
| Extra volume upload per camera | 0 | 0 | 0 | 0 |

Return to full quality in the window takes 209–225 ms (including the 170 ms wait). After closing, at most 3 MiB of GPU allocation remains; the volume's RAM is released in the background when the study is closed (on large volumes this may take over 1 s); leak at exit: 0.

## Differences from the original C++

- Missing: clipping (Alt/Shift drag), slab thickness in 3D (Thickness tool, Shift+wheel, PageUp/Down/Home/End), "whole volume" key, HU min/max filter (replaced by threshold slider), "Auto adjust", "Classic surface" window.
- Esc does not close the window; it cancels the ongoing movement (the closing behavior in the original was not verified).
- R resets only the 3D camera and settings.
- Color and opacity curves were redesigned; this is not a one-to-one copy.

## Left for 09J and limits

- The missing tools above; empty-space skipping; out-of-core (chunked) volume.
- No perspective, shadow, or segmentation.
- On a volume that does not fit, only the stepped preview exists; for "Full" detail the GPU budget is raised manually.
- Full quality at 1024² on a large volume is ≈13 FPS; while "Quality: Full" is selected, movement also runs at this rate.
- Not tested with real patient data or manual mouse use.
