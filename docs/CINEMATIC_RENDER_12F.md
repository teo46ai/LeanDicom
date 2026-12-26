# 12F — Cinematic Render

The main toolbar has three separate buttons: `MPR`, `3D / MIP / MinIP`, `Cinematic Render`. The third one opens the active pane's real series in its own window. Classic 3D is unchanged. This is a development prototype, not for clinical use.

## 1. Transfer from the archive

Source: the user's `render.zip` file (122 521 bytes, SHA-256
`cd0bba3a2bf04249eb1a38d46544bc63a63de3010a7356b5603dc0644cdde73e`, 31 text files). Extracted only under `target/work`. It is not in the repository, the application or the source package; the application does not need it.

`cdvr-engine/src` means `crates/cdvr-engine/src`. New shaders are under `crates/lean-gpu/src/wgpu_backend`.

| Archive | Place in project | Status | Reason |
|---|---|---|---|
| `backend/shaders/cinematic_pt.wgsl` `sample_woodcock_dda` | `cinematic.wgsl` `walk` | Rewritten | The Woodcock idea was taken. The DDA step limit cut long rays; empty cells are skipped using a distance field. Extinction unit mm⁻¹ |
| `estimate_ratio_transmittance` | `cinematic.wgsl` `walk` (shadow mode) | Adapted | Ratio tracking kept; cell skipping added |
| `eval_hg`, `sample_hg`, `sample_cosine_hemisphere`, `sample_ggx_half`, `eval_ggx_spec` | `phase`, `scattered`, `cosine_lobe`, `highlight` | Adapted | Known formulas; volume and surface blending based on the gradient |
| `eval_direct_lamp`, `sample_soft_light_dir` | `trace` | Adapted | Key and rim lamp, soft shadow with angular size |
| `eval_environment_hdr` | `dome` | Rewritten | Plain dome that does not leak light into the background |
| `transfer.rs` `TransferNode`, `ClinicalPreset`, `build_macrocell_majorants` | `lean-volume/src/cinematic.rs`, `cinematic_cells.wgsl` | Rewritten | Presets retuned in mm⁻¹; cell bounds are built on the GPU |
| `denoiser.rs` `denoise_atrous` | `cinematic_film.wgsl` `smooth_out` | Adapted | Moved from CPU to GPU; fades out gradually up to 384 samples |
| `postprocess.rs` `ToneMapper` | `cinematic_film.wgsl` `curve` | Rewritten | No tone mapping or corner darkening on the CPU; lighting is not recalculated when exposure changes |
| `lighting.rs` `SoftDirectionalLight`, `LightingRig` | `cinematic.rs` `Light`, `Rig` | Adapted | Added a choice between camera-bound and fixed in patient |
| `camera.rs` | none | Not taken | Uses the same parallel camera as classic 3D; perspective and depth of field would distort measurements |
| `clipping.rs` | none | Not taken | The project's slice and clipping masks are used |
| `backend/cpu.rs`, `engine.rs`, `wgpu_ctx.rs` | none | Not taken | Would add a second device, a second volume copy and a CPU path |
| `cdvr-dicom` (`loader.rs`, `volume.rs`) | none | Not taken | No second DICOM reader |
| `cdvr-dicom/src/phantom.rs` | none | Not taken | A new chest sample was written for the test volume (`cinematic/phantom.rs`) |
| `apps/cdvr-viewer` | none | Not taken | No second application |

No new dependencies, `unsafe`, or license file changes.

## 2. Lighting and method

| Method | Status |
|---|---|
| Volume shadows | Present. Transmittance to the light is computed from every collision, derived from HU and opacity |
| Scattering | Present. At most three collisions per ray |
| Progressive accumulation | Present. Fast 96, Balanced 384, High 1024 samples |
| Denoising | Present. Color, variance and guided à-trous; fully finished at 384 samples |

- While moving, frame size and source resolution do not change. Only the sample count drops (to 1–3 per frame) and the filter runs.
- When the light is set to "with camera", the lamp rotates with the view. When "fixed in patient" is selected, it stays in place.
- Color is read 1.2 mm (at least one voxel) inside the boundary. This keeps bone edges from appearing in vessel color.
- If the source is downscaled, the panel states this separately.

## 3. Data and budget

1. The series comes from the same provider as MPR and 3D; the verified volume is built once.
2. `resident.rs` shares the GPU copy with classic 3D. Each volume has a unique identity; a new volume at the same address cannot use the old cells.
3. Volume, cells, accumulation and filter buffers are allocated from the shared GPU budget. If there is no room, the window says so and shows the classic 3D button. The classic image is not presented under the name Cinematic.
4. Work is submitted in small batches (9 ms target while moving, 22 ms while still). Once the target sample count is reached, no frame or work is produced. A downscaled window does not accumulate; when it comes back, the image completes (tested).
5. PNG is recomputed from the volume tile by tile (768, 512 or 256 samples), can be cancelled, and contains no panel or identity.

## 4. Two improvements tried

Frames are in `artifacts/12F/comparison/4_iki_iyilestirme.png`; both were kept.

1. **Reading color from inside the boundary.** Previously the spine and ribs were red in the Vessel preset; then they became ivory.
2. **Thinning the fat haze** (General and Muscle). Previously the muscles were behind a yellow haze; then their boundaries were selected.
   The old frames were taken with the same camera, from the version during development.

## 5. Intentional differences

- The camera is parallel. Since the archive does not allow a field of view under 10°, B frames were taken with 10° perspective, with the distance adjusted to the same framing; a few pixels of difference at the edges is normal.
- B frames were produced by the archive's own engine (unchanged engine, a small driver example, Vulkan, 256 samples).
- B is brighter and saturates to white. C is darker and shadowed.

## 6. Limits and open items

- **No segmentation.** The vessel preset looks only at HU: thin or sparse bone (below about 480 HU) may appear red, and dense contrast may appear ivory.
- C shows voxel steps more clearly than A and B. Because the sample volume is noise-free with sharp edges, a "wood-grain vessel" pattern appears. It was not seen in real CT; the volume was deliberately not smoothed.
- On DX12, the first launch of the application includes about 1 s of shader compilation. Vulkan has no such wait.
- For MR, only the signal appearance is available.
- Real patient CT, a physical mouse, windows smaller than 640×420, integrated graphics card, and device loss were not tested.
- The root cause of the concurrent wgpu `poll`/`wait` issue from 12D was not fixed. This window uses a non-blocking `poll`, so it does not enter that path during drawing.
- **Bugs that existed before 12F:** two `surface_matches_the_reference` tests in `lean-gpu/tests/ssd.rs` fail ("Soft" surface, coverage 1105/7680). The numbers are identical in a clean copy of the 12E.1 commit. The expectation was not changed. Building `lean-viewer` without the `projection` feature also stops on two old errors in `volume3d.rs`.

## 7. Reproduction

```
. tools/maintenance/env.sh
cargo build --release --locked --offline -p lean-viewer
cargo test --release --locked --offline -p lean-gpu --features projection --test cinematic -- --ignored --test-threads 1
lean-viewer.exe --cinematic-show --prefs-dir DIR
lean-viewer.exe --cinematic-smoke r.json --volume-size 256x200 --volume-shots DIR --prefs-dir DIR [--present vulkan]
lean-viewer.exe --cinematic-bench r.json --volume-size 512x300 --mpr-size 865x585 --prefs-dir DIR
lean-viewer.exe --cinematic-study DIR chest 768 384
```
Measurements are in `artifacts/12F/perf/OLCUM.txt`; test summary is in `artifacts/12F/logs/OZET.md`.
