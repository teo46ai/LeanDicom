# GPU memory and ownership (07A)

## Accounting
| item | bytes | where it is counted |
|---|---|---|
| texture | `width*bpp*height` | `CacheConfig::gpu_budget` (default 256 MiB) |
| staging | `row rounded up to 256 × height` | `ResourceManager`, class `GpuTransfer`, until completion |
| readback + copy | staging + texture | `GpuTransfer`, only for the duration of the call |
| texture in shared memory | texture bytes | additionally `GpuTransfer` (RAM) |

All calculations are checked. Bounds checks run before allocation. On error, the reservation is fully returned via RAII. Default concurrent transfers: 4; entry count: 64.

**Discrete and shared:** `device_type != DiscreteGpu` counts as shared (integrated, virtual, other). There the texture is also system RAM: the GPU budget is not independent extra capacity; the same bytes are also written to the RAM budget. On a discrete GPU the VRAM amount is not read, and `max_buffer_size` is not counted as VRAM; `gpu_budget` is a cautious, configurable limit.

**Measurement scope:** the numbers are requested logical bytes, not physical driver memory. Not counted: driver alignment and heaps, `wgpu` internal allocator blocks and command buffers, `wgpu`'s deferred release after invalidation, and the single-row temporary `Vec` during upload.

## Lock, ownership and completion
- Key: `SourceKey` (decode `instance`, or the synthetic source's own identity). The device generation and the manager belong to the cache. WC/WW, presentation and viewport are not in the key.
- Under the state lock, only the check, hit, eviction plan, reservation and recording are done. Staging fill, `wgpu` calls, error-scope waits and GPU object drops are outside the lock.
- Prepared jobs count toward `max_in_flight`, `max_entries` and the byte budgets. `InProgress` is returned while the same key is being prepared.
- If shutdown or loss races with preparation, a late record does not enter the cache. Errors and panics roll the counters back.
- The staging and texture reservation of a submitted job is tied to `Completion`: it is held until the job finishes (or the callback is dropped), even if the cache drops the entry; `Drop` does not wait. It is released on verified device loss. The driver's internal ownership is separate.
- A frame texture owned externally keeps its reservation even after the cache drops it.
- Eviction is LRU; only completed and externally unowned entries are evicted. The plan comes first: if the GPU budget, entry count or RAM shortfall (`ResourceManager::shortfall`) cannot be closed by eviction, NO entry is removed; if it can be closed, only as many as needed are removed. In shared memory, staging and texture are requested atomically with `try_reserve_many`.
- `readback`: the transfer buffer is held until the copy job finishes (even on timeout); the returned copy counts for as long as the `Readback` lives.

## Presentation
`View::begin` produces a single-use `Ticket` tied to the view, the order, the expected source and the device generation. `present` is valid only for the latest, non-cancelled ticket and a matching completed frame; a rejected ticket is not consumed. `cancel` drops only that view's pending work; `clear` drops the pending work and the frame on screen. `front(&cache)` returns `None` on a lost, closed or foreign device. In 07B, different window requests on the same frame will get separate tickets through separate `begin` calls.
