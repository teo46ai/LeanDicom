# Windows GPU compatibility

## Selection order
1. DX12, then Vulkan, then CPU (`BackendChoice::Auto`). A forced backend is not counted as successful by another route. When CPU is chosen, the GPU is not started.
2. All adapters inside a backend are listed and sorted by power preference (default: discrete first; `low_power`: integrated first; then virtual/other), with ties in system order. Each one is opened in turn, at most once. The software adapter is not opened.
3. Opening: format/usage support, device request, four pipelines (OOM/validation/internal scopes), loss and out-of-scope error checks.
4. `connect_in_background`: additionally, the startup drawing check (`self_test`): production transfer and shader; signed/unsigned × Gray8/16; negative `stored_lo`; two-row LUT; independent expected values. Resource: 16 KiB RAM reservation. No readback per image.
5. Limits: 4 attempts per backend; no new candidate after 15 s; 5 s per check.

`connect` (low level; tests and measurement) does not run the check. The application path must be `connect_in_background`.

## Error classification
`NoAdapter` (no device, or driver/loader missing; wgpu does not distinguish the two), `SoftwareAdapter`, `UnsupportedFormat`, `DeviceRequest`, `PipelineFailed`, `SelfTestFailed`, `DeviceLost`, `OutOfMemory`, `Internal`, `Timeout`, `Quarantined`. The reason for each attempt is in `attempts`.

## Device loss during operation
- A lost cache permanently returns `DeviceLost`. There is no retry on the same cache and no per-frame backend change.
- `render_once(Auto)` returns the real CPU output and the reason. `WindowView::pump` reports the error; `recover_on_cpu` completes the last valid request.
- The old device's front frame is not presented in the new generation.
- The caller excludes the pair for the rest of the session with `Quarantine::record(adapter, error)`. Only `is_device_fault` errors are recorded. `QueueFull`, `InProgress`, `Cancelled`, `Timeout`, memory/budget errors and DICOM errors are not recorded.
- Automatic reconnection, and the application layer that manages it, do NOT EXIST YET.

## Real hardware and simulation
| state | evidence |
|---|---|
| RTX 5070 Ti, DX12 and Vulkan: probe, self-test, pixel tests, measurement | real |
| Auto and CPU paths (probe) | real |
| Switch to the next backend or CPU after quarantine | real; quarantine was set by hand on the real device |
| Integrated GPU, DX12/Vulkan only, both failing, second adapter, software adapter, identical cards | fake adapter only |
| Wrong self-test result, device loss, timeout | fake device only |
| Intel, AMD, old Windows, RDP, real device loss, multi-GPU machine | NOT TESTED |

## Tested and pending devices (07C measurement)
| device | state |
|---|---|
| NVIDIA RTX 5070 Ti, Windows 11, DX12 32.0.16.2140 / Vulkan 621.40 | measured (`GPU_COMPARISON_07C.md`) |
| Intel integrated, AMD integrated/discrete, older NVIDIA, hybrid laptop, two-GPU system | pending |
| Older Windows 10 versions, RDP, virtual machine | pending |

If the owner wants, the `compare_render` command produces the same report; the thresholds apply only to that device's data.
`tools/render_decision.py` is a simulation; it does not change the production Auto order.

## Limits
- A call stuck inside the driver cannot be forcibly stopped. The `Connecting::wait` timeout only releases the waiter; the thread keeps running.
- With two discrete cards, the order is the system's listing order; the DXGI high-performance preference is no longer used.
- For identical cards with no PCI ID, the key depends on system order. Quarantine is held in memory only.

## Proposed selection criteria for 07C (experimental; not a user requirement)
Stability and accuracy come first: candidates that fail self-test or pixel equality are removed. If the difference is small, the currently working option is kept.
On the same computer, across three independent runs, the automatic preference does not change for the dominant workload unless p95 improves by at least 15% AND by at least 0.5 ms.
A persistent performance profile, a long benchmark at installation, and per-frame adapter switching are not added.
