# Central resource management (`lean-resources`, iteration 05A)

`lean-resources` is independent of the UI, the file system, the network, the GPU and the other `lean-*` crates. It uses only `std`, has `forbid(unsafe_code)`, and has no external dependencies.

## Ownership and lifecycle
- `ResourceManager` is shared through an `Arc`. **No global variables**; tests create independent instances. A separate instance can later be used for a separate VRAM pool (VRAM is not counted as RAM; no GPU API integration).
- `try_reserve(ResourceRequest)` → `Reservation`. `Reservation` is **not Clone**. Dropping it returns the budget: on normal return, on `?`, on panic unwinding, on channel disconnect, on queue drop, on cancellation, and after manager shutdown. The reservation holds the manager's `Arc`, so the manager is not destroyed before it.
- `try_reserve_many`: all or nothing. The total is checked in the same critical section, and a failure changes no counter. Because multiple budgets are not taken one by one, there is no lock-order deadlock.
- `reserve_interruptible(req, timeout, cancelled)`: only foreground priorities (Critical, Interactive, Visible) wait, and it must be used only on worker threads. While waiting, cancellation, shutdown, timeout and limit changes are noticed (in 10 ms slices). Optional work (Prefetch, Background) never waits.

## Admission rules (one lock, one operation)
| Rule | Behavior |
|---|---|
| Never fits (`bytes > hard` or `> class limit`) | Immediate `RequestTooLarge`; does not enter the wait queue (512 MiB ceiling, 800 MiB request) |
| Critical / Interactive | `used + request ≤ hard` |
| Visible | `≤ min(soft target, hard)` |
| Prefetch / Background | `≤ background_allowance = soft − foreground_headroom`; `BackgroundRestricted` while a foreground request is waiting |
| Class limit | `ClassLimitReached` |
| Job count (`counts_as_job`) | Total and per class; `JobLimitReached` |
| Overflow | `ArithmeticOverflow`; counter unchanged |
| Waiters | Ordered by (priority, arrival). Higher priority first; FIFO for equal priority. While a waiter exists, a new foreground `try_reserve` request with the same or lower priority is refused (starvation prevention) |

The hard limit is never exceeded in normal operation. The only case where it can be exceeded is when the hard limit is lowered later: active buffers are not forcibly freed, counters are not artificially reduced, new work is refused, and `over_hard_limit` / `over_soft_target` become visible. The cache manager reads this as an eviction request.

## Shared buffer
`TrackedBuffer<T>` (u8, u16, i16, f32 etc., `Copy`) takes the budget BEFORE allocation, allocates with `try_reserve_exact`, checks the capacity (shrinks it if too large, rejects it if that is not possible), and has a fixed length (there is no grow API). `Arc<TrackedBuffer<T>>` (`SharedBuffer`) is shared between the viewer, the cache, MPR and MIP. Clones do not increase the budget; the reservation is released when the last owner drops. On allocation failure the reservation is returned (`inject_allocation_failures` test hook). Only the **payload** (`len × size_of::<T>()`) is counted; the `Arc`, the `Vec` header and allocator fragmentation are not. It is not claimed that all allocations in the process are tracked.

## Real RAM and reservations
Metrics are **reservation** statistics. Real process memory (working set) is a separate concept. A safe Windows provider was not written at this stage (see below).

## Provider (Windows)
The `MemoryProvider` interface and `MockProvider` exist. **The real Windows provider was NOT written.** The `GlobalMemoryStatusEx` / `GetProcessMemoryInfo` calls need `unsafe` FFI or a new dependency. Because of the project rule (`forbid(unsafe_code)`, no new dependencies) and the scope of this stage, it was not added. Safe candidates to evaluate: `sysinfo` (MIT, large dependency tree; features can be disabled) and `windows-sys` (needs only `unsafe` calls). It must be added in a separate, isolated crate that does not collect network, user, disk or process inventory, and only with separate approval. When the provider is missing, fails or is invalid, conservative configured fallback limits are used (no invented hardware data).

## lean-index integration
`ScanOptions.resources: Option<Arc<ResourceManager>>` (default `None`; the 04A path is unchanged). When `Some`, each worker takes a central reservation in the `MetadataWorking` class with `Visible` priority, after its **local** `Admission` permit. Both are released after the file is read. Local `ScanLimits` apply as before. The two budgets do not count the same byte twice (local: per scan; central: all scans). There is no circular wait: the local permit holder waits only for the central budget, and the central holder waits for nothing else. If a request is above the central ceiling, it is clamped to the ceiling (same as local behavior). Cancelling a scan wakes the waiting worker. If the manager shuts down, the scan ends as `Cancelled`. The final index of scans sharing the central budget is deterministic (tested).

## Known limits
- Priority inversion: a waiting high-priority request waits until the low-priority owner releases its reservation. There is no forced cancellation of the owner (by design: active buffers are not forcibly freed).
- No full task scheduler, LRU/ARC cache, predictive preload or volume loading (05B+).
- Counters sit under a single `Mutex`: contention increases with 8–16 threads (`RESOURCE_BENCHMARK.md`). Reservation frequency is at file or frame level, not pixel level.
- Waiting polls for cancellation and limit changes in 10 ms slices. `wake_waiters()` removes the delay for external cancellation.
- Work held in a queue: if a reservation is taken while the job enters the queue, the queued job is also counted (`counts_as_job`). The lean-index worker takes its reservation when the job starts.

## 05B additions
- `reserve_many_interruptible(&[ResourceRequest], timeout, cancelled)`: waits for and takes several resource classes **in one operation** (no hold-and-wait). The wait priority is the best of the requests. `reserve_interruptible` delegates to it. `lean-decode` uses it for payload + `DecodeWorking`.
- `OwnUsage { reserved, allocated, reclaimable }`: the capacity calculation adds back only bytes that were really allocated and are in the working set. Reserved but unallocated bytes are not added. Details in `MEMORY_POLICY.md`.
- `TrackedBuffer::adopt(reservation, Vec)`: takes over an existing `Vec` without copying it.
- `PressureSampler::spawn(manager, interval)`: a thread that samples the provider at intervals and calls `update_pressure`. It stops and joins on `Drop`. Real Windows provider: `WINDOWS_MEMORY_PROVIDER.md`.
- Engine shutdown does not close the shared manager.

## 05C and 05C.1 additions
- **Permanently impossible group**: `try_reserve_many` and `reserve_many_interruptible` first check the group's byte total (against the hard limit), the class total and the job count, using checked arithmetic. A group that cannot fit even in an empty manager is rejected at once with `GroupNeverFits`, without waiting. The soft target changes over time and is not part of this check. If a single request exceeds the hard or class limit, the old `RequestTooLarge` is kept.
- **`adopt` accounting**: the `allocated` counter follows the real payload bytes (Vec length). The large permit stays in `reserved` until the buffer drops. `reserved` ≠ `allocated`.
- **Reclaimable byte owners**: `register_reclaim_owner`, `set_reclaimable_for`, `remove_reclaim_owner`. Each engine writes only its own contribution; the total is `reclaimable`. `set_reclaimable` is the old single-owner shortcut (owner 0).
- **`shortfall(reqs, reclaim_class)`**: returns `Fits`, `Reclaim(bytes)` or `Unreclaimable`. The missing bytes are computed from the manager's real counters and the tightest ceiling (soft target for Visible, hard limit for the others). Optional priority, a permanently impossible group, another class's limit, the job count limit and shutdown all count as `Unreclaimable`. Only a shortfall that can be resolved by releasing the caller's own class (`DecodedFrame` in the cache) becomes `Reclaim`.
- **Wait hook** `reserve_many_with_stall_hook`: the hook is called at most once per wait round, while the manager lock is RELEASED. The hook may enter the cache; lock order is not reversed. The wait order and the single timeout budget are kept (not reset on each retry).
- Lock order (decode): `reclaim_gate` → `core`. Neither is held while the manager is waiting.
