# Desktop architecture (08B, before decision)

No dependency was added and no code was written at this stage. **K** = seen in the repository; **D** = not verified,
to be proven in 08C. No network was used, so egui/winit version and feature information was not refreshed.

## 1. Current state (K)
- `lean-gpu` opens its own `wgpu::Instance`, adapter and device. It does not know about the surface
  (`crates/lean-gpu/src/wgpu_backend.rs:143`, `244-250`).
- Limits are based on `downlevel_defaults`. Device-loss and uncaptured-error handlers are tied to the device
  (`253-261`).
- The draw target is an off-screen texture of `R8Uint` / `R16Uint` (`235-243`).
- `Cargo.toml` note: egui-wgpu 0.38 requires `wgpu ^30` (`crates/lean-gpu/Cargo.toml:16`). Whether this is current: D.
- CPU rendering works without a GPU (`lean-render`).

## 2. Window layer options
| Option | Device sharing | Machine without GPU | Cost |
|---|---|---|---|
| A. winit + egui + egui-wgpu, the application owns the device | One device | Only if a software adapter (WARP, DX12) exists (D) | External device input to `lean-gpu` |
| B. A + a separate CPU presenter (GDI `StretchDIBits` etc.) | One device; the CPU path works without a device | Works | Drawing the UI without a GPU needs a software egui rasteriser: a new dependency or our own code |
| C. eframe | Partial; the lifecycle is inside the frame (D) | Same as A | Quick start; little multi-window and device-loss control |
| D. egui + OpenGL (glow) | None; a `wgpu` texture cannot be transferred and goes through the CPU | Depends on the driver | Two GPU stacks |
| E. Win32 + GDI, own controls | Not needed | Works | Most work; the UI is built from scratch |

**A CPU render being ready is not enough:** if the window layer requires a GPU, no pixel reaches the screen on a
machine without an adapter.

**Recommendation:** in 08C, try A and prove, with WARP forced in the same window, that it runs. If WARP does not open
or is not sufficient, B or E becomes an open decision. Before adding a dependency, the license process in CONTRIBUTING.md and
user approval are required.

## 3. Shared device (A)
- A texture that belongs to a separate `Device` cannot be used directly. The application opens, in order: `Instance`
  → surface → `compatible_surface` adapter → `Device`, and gives it to `lean-gpu`.
- Limits are the combination of the two consumers. The loss and error handler stays in one place and distributes
  events to both sides.
- DX12 and Vulkan are both kept. Adapter verification (07B.1) is also done with the surface.
- On device loss: the CPU frame keeps being shown and the device is rebuilt in the background. Because the surface is
  also tied to the device, presentation to the screen may stop during this time in A (D).

## 4. Presentation and gray values
- CPU path: `lean-render` Gray8 → upload to an `R8` texture → full-screen quad.
- GPU path: `R8Uint` target → sampled in the egui paint callback → surface. **Zero copies** is not claimed until the
  number of copies and their cost are measured.
- The surface format is preferably non-sRGB `Bgra8Unorm`, so the gray value is written as is. Only if the sRGB format
  is the only one available does the shader apply the inverse conversion. Acceptance: the bytes read from the
  off-screen target, in the same format, are equal to the CPU result on a 0–255 ramp.
- Gray16 is an internal calculation format; it does not mean the screen shows 10/16 bits. The reduction rule for an
  8-bit surface is defined in one place. No bit-depth claim is made until a 10-bit surface, the desktop compositor and
  the monitor are each verified separately.

## 5. Thread ownership
| Work | Owner |
|---|---|
| Events, layout, draw commands, `queue.submit` | UI |
| Disk, scan, decode, auto window, LUT setup | Worker pool |
| Adapter/device opening, shader compilation | GPU preparation worker |
| Readback, `device.poll(Wait)` | Worker only; the UI never waits |

`get_current_texture` may wait for vertical sync (D). It is measured. If it waits, a separate draw thread is considered
(open decision AK-03).

First frame (07C candidate): the CPU frame is shown immediately; the GPU is prepared in the background and used from
the next request onward, once it is ready.

## 6. Atomic presentation
Each request carries an identity: `{study generation, series, slice, window version, view version}`. The worker returns
the image, the overlay text and the geometry as **a single value**. The UI gets all of them or none of them.
- While a new slice in the same series is awaited, the old image stays with its old number (`UI-LOAD-01`).
- When the study or patient changes, the generation increases and the pane is cleared at once. The old image never
  appears with the new patient information.
- Results from an old generation are discarded.

## 7. Intermediate frames during continuous WL
Per pane: **one job in flight + one pending request**. A new movement only replaces the pending request; the job in
flight is not cancelled. A finished result is shown if it belongs to the same study, series and slice and its version
is greater than the one on screen (same idea as C++ `ip:327-343`). The requested W/L is not rolled back by an
intermediate result. On release, the last request is always processed. No FPS guarantee (scenario `S36`).

## 8. Window, monitor, DPI
- MPR and MIP can be separate windows in their own modes (K, C++). Each window has its own surface on the shared device.
- On scale change or monitor move, the surface is rebuilt and the logical layout is kept, recalculated for 1:1 physical
  pixels. When minimised (size 0), no surface is created.
- When a saved geometry is restored, it is clipped to the visible workspace. Fill keeps the taskbar visible; F11 makes
  it full screen on the monitor it is on.

## 9. Event priority
1. An open modal or dropdown list.
2. A focused text or number field.
3. An ongoing operation (measurement draft, area zoom, rotation): Esc only cancels it (`KEY-C-06`).
4. Window shortcuts.
5. Canvas movement (`MOU-*` priority order).

When no operation is active, Esc is a separate decision (AK-01). If the drag threshold has been exceeded, a release is
not counted as a click (`MOU-SEL-04`).

## 10. Test plan (08C)
- Pure unit tests: identity and generation rejection, single pending request, event priority, layout calculation (no
  GPU).
- Off-screen: byte equality of the gray ramp, sRGB path.
- Manual: DX12, Vulkan, WARP, device-loss simulation, 100/125/150/200%, two monitors, minimise and restore.
- Measurement: first-frame time, longest wait in the UI frame loop. No target is declared before numbers are measured.
