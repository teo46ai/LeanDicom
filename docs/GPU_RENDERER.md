# GPU windowing (07B)

Scope: off-screen Gray8/Gray16 windowed output from the raw frame on the GPU. There is no surface, GUI, pan/zoom, filtering, MIP/MinIP, MPR or VR.

## Single numeric reference
`CpuRenderer::plan` + `CpuRenderer::build_lut`. The GPU only reads the table: `output = lut[stored - stored_lo]`.
The WGSL has no calibration, sigmoid, quantization, padding or inversion formula; all of them are inside the combined LUT.
The only new access added to `lean-render` is `RenderPlan::stored_lo()` and `RenderPlan::check_frame()`.
The plan and `Lut` fields stay private. An invalid DICOM frame or plan becomes `RenderFailure::Image` and is never hidden by a fallback on any path.

## Shader and formats
- `crates/lean-gpu/src/window.wgsl`; signed/unsigned input × 8/16 bit output = 4 pipelines, compiled ONCE when bound. There is no recompilation when the window changes.
- A single full-screen triangle with `textureLoad` at full-pixel precision; no sampler, filtering, sRGB, normalization or half-pixel offset. Row 0 is at the top (verified with asymmetric patterns). There is no compute stage, so there is no workgroup edge issue.
- The index is computed in i32. There is no boundary masking: the precondition is that the value lies within the BitsStored range. The windowed path accepts only `DecodedFrame` (decode guarantees this); a synthetic frame cannot enter this path.
- Target: `R8Uint` / `R16Uint` color attachment (`RENDER_ATTACHMENT | COPY_SRC | TEXTURE_BINDING`); support is checked when bound. No wider intermediate format is used. Gray16 little-endian is u16; readback strips the row padding.
- LUT: a `R8Uint`/`R16Uint` texture with 256 columns, 2 B per entry; rows = `ceil(entries/256)`; unused area is zero. 65536 entries is 256×256.
- The DX12 compiler is wgpu's default, FXC (a system component); the DXC DLL is not packaged.
