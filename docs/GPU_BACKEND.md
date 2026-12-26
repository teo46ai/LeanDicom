# GPU backend (07A)

Scope: lossless transfer of a single raw frame to the GPU, its reuse, and its release. There is no shader, windowing, surface, GUI, or MPR/MIP/3D. It is a development prototype and is not for clinical use.

## Dependency
`crates/lean-gpu` (`publish = false`, `forbid(unsafe_code)`). The CPU crates do not depend on it. `wgpu` is compiled only with the `gpu` feature; `cargo tree --workspace` (without the feature) contains no `wgpu`. `Cargo.lock` is single.

- `wgpu 30.0.2`, `default-features = false`, `std`, `dx12`, `vulkan`. Reason: `egui-wgpu 0.38` requires `wgpu ^30`; 31.x breaks that compatibility. WGSL, GLES, Metal and WebGPU are not enabled (`naga` is still a mandatory dependency of `wgpu-core`).
- `pollster` was not added: a 10-line `block_on` built on `std::task::Wake` is enough, and it needs no `unsafe`.
- The compiler/driver DLL is not downloaded or packaged. The 07B shader is WGSL, and on DX12 wgpu's default compiles it with FXC (`GPU_RENDERER.md`).
- The 67 existing lock records did not change version; 67 records were added.

## Startup and fallback
`select` order: `Auto` = DX12, Vulkan, CPU. If `Only(..)` fails, no other backend is tried. `Cpu` does not touch the GPU. The software adapter (`device_type == Cpu`) is rejected by default. Power preference: the default is high performance; `low_power` is for integrated GPUs. No additional `wgpu` feature is requested; limits are `downlevel_defaults` plus the adapter's texture size. The four formats (`R8Uint/R8Sint/R16Uint/R16Sint`) are verified at every startup.

`connect_in_background` moves startup to a separate thread. A `Connecting::wait` timeout, or dropping `Connecting`, stops waiting; a call stuck in the driver **cannot be interrupted**, and the thread remains until the process ends. If needed, run the probe with an external process time limit (`timeout 90 cargo run ...`).

Error variants of `GpuError`: `NoAdapter`, `DeviceRequest`, `UnsupportedFormat`, `TooLarge` (before allocation), `GpuBudget`, `HostBudget`, `QueueFull`, `InProgress`, `EntryLimit`, `Validation`, `OutOfMemory`, `Internal`, `DeviceLost`, `ShuttingDown`, `Cancelled`, `Timeout`, `WrongDevice`, `NotReady`, `Mismatch`, `Overflow`. Device loss was simulated only with a fake device; it has not been tried on a real driver.

## Texture contract (for 07B)
The texture holds the stored value: signed values are sign-extended (`R16Sint`/`R8Sint`), and 12-bit BitsStored values are held in a 16-bit texture. The shader reads the integer `v` with `textureLoad`; the CPU LUT index is `v - stored_lo` (`stored_lo = -2^(BitsStored-1)` for signed, 0 for unsigned). There is no normalization, filtering, rescale, windowing or MONOCHROME1 inversion. BitsStored, sign and rescale information come from `DecodedFrame`, not from the texture.

## Commands
~~~powershell
cargo run -p lean-gpu --features gpu --release --example gpu_probe -- auto   # dx12 | vulkan | cpu [--low-power]
cargo test -p lean-gpu --features gpu --release -- --ignored --nocapture --test-threads=1   # real GPU
cargo run -p lean-gpu --features gpu --release --example gpu_bench
~~~
Probe exit codes: 0 verified, 1 difference/error, 2 forced backend could not be opened, 3 timeout, 64 usage. The real-GPU tests are `#[ignore]`: on a run without hardware they are skipped; if they are explicitly requested and no hardware is present, they fail.

## Verification (this machine, RTX 5070 Ti, DiscreteGpu)
| | DX12 | Vulkan |
|---|---|---|
| driver | 32.0.16.2140 | NVIDIA 621.40 |
| max_texture_dimension_2d | 16384 | 32768 |
| device max_buffer_size (not VRAM) | 268435456 | 268435456 |
| sub-layer pixels / differing bytes | 358048 / 0 | 358048 / 0 |
| DICOM → index → strict decode → GPU / differing bytes | 14934 / 0 | 14934 / 0 |
| 100 requests (two views): decode / upload | 1 / 1 | 1 / 1 |
| 8 concurrent threads: upload | 81 | 81 |

On each backend, additionally: an invalid public `upload`, small-budget eviction, `Drop` with pending work, and error scopes across threads. Details: `AUDIT_07A1.md`.

**Not tested:** integrated GPU, AMD/Intel, WARP, real device loss and OOM, and `Auto` falling back on real hardware (only with a fake connector).
