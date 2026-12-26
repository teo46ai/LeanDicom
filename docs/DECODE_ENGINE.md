# Decode engine (`lean-decode`, Iteration 05B)

Interface, GPU, file picker and network-independent decoding infrastructure. Dependencies: `lean-dicom`, `lean-resources` (dev: `lean-index`, `lean-platform-windows`). No external packages, `#![forbid(unsafe_code)]`, no async runtime (`std::thread` + `Mutex`/`Condvar`).

## Purpose and limits
Decode a real DICOM frame once, share the raw pixels, merge concurrent requests for the same frame, do not serve stale data when the file changes, shrink under memory pressure, and pre-decode frames based on user movement. Window/level, zoom, rotation, color map, thumbnails and MPR/MIP are **not** in this layer. They are built on top of it by sharing the raw frame through `Arc`.

## General flow
```
Viewport::request ─► cache hit? ──yes──► DecodeTicket (ready, same Arc)
        │ no
        ▼
  single-flight record (FrameKey) ─ if an in-flight decode exists: subscribe (+ raise priority)
        │ otherwise
        ▼
  priority queue (ResourcePriority, sequence no) ─► worker thread
        │   stat → metadata → [DecodedFrame + DecodeWorking] reserved in ONE operation
        │   → lean-dicom decode_frame → Vec adopted by TrackedBuffer::adopt (no copy)
        │   → stat (did it change during decoding?) → add to cache (epoch check)
        ▼
  Arc<DecodedFrame> ► deliver to all subscribers
```

## Public API
| Type | Role |
|---|---|
| `Engine`, `DecodeConfig`, `CacheConfig` | Engine, worker count, queue limits, cache capacity, revalidation interval |
| `Viewport` (`ViewportId`) | Per-viewport request generation, prefetch history; `request`, `lookup`, `prefetch`, `navigate`, `switch_series`, `cancel_prefetch_except` |
| `FrameRequest`/`FrameKey`/`SourceRevision` | Path + frame + (size, mtime) |
| `DecodeTicket` | `try_take`, `wait(timeout)`, `cancel`, `is_stale`, `generation` — does not block the UI thread |
| `DecodedFrame`/`FrameHandle(Arc)` | Raw stored pixels, `PixelFormat`, `Calibration`, `GeometryTags`, `FrameKey` |
| `Engine::invalidate_source/series`, `clear_cache`, `sync_with_manager`, `shutdown`, `metrics`, `snapshot` | Management |

`lookup` only reads the in-memory map under the lock. Disk I/O, `stat`, source waiting and long `join` calls are **not** performed on the UI thread. The freshness check is done in the worker.

## Two separate concepts: request generation and cache epoch
- **Request generation (`RequestGeneration`)** is per viewport and increases uniformly (it wraps to 1 on overflow). If a ticket's generation is not the newest for its viewport, the result is marked `stale` and is not delivered. If decoding still succeeds, it **feeds the cache**, because the source is valid. If `cancel_superseded` is on, older queued requests are cancelled. One viewport's request does not affect another viewport's generation or request.
- **Cache epoch** is engine-wide. It increases on `clear_cache`, on source/series invalidation and on related state changes. A running job is marked `no_cache`/`invalid`. A job that finishes under an old epoch does **not** write to the cache. The epoch check and the insertion are under the same `Core` lock, so there is no check-then-insert race.

## Single-flight
The registry key is `FrameKey`. It supports multiple subscribers; priority promotion (Prefetch → Critical: re-sorted in the queue, `foreground_promotions`); subscriber cancellation (other subscribers are unaffected; if **all** subscribers leave, the queued job is dropped, and a running job is abandoned with a cancel flag); and result/error delivery. The record is cleared on success, error, cancellation, source rejection, invalidation and shutdown. Errors are not written to the cache, and retries are not blocked. If a new subscriber arrives after a cancellation, the job is re-queued.

## Queue and priority
`BTreeMap<(ResourcePriority, seq), Job>`; Critical always comes first. Limits: `max_queued`, `max_queued_optional_bytes` (estimated bytes for Prefetch/Background). If there is no room, optional jobs are dropped first, and then `QueueFull` is returned. Concurrency of optional jobs is limited by `max_optional_workers` (background work cannot take all the workers). The cache, the registry and the queue are under a **single `Mutex`** (`Core`). File reads, decoding and waiting for manager permission are done **outside** this lock, and manager calls are outside the lock. Lock order: only `Core` (a single lock), so there is no lock-order problem. Dropping large `Arc`s (`evicted`) happens outside the lock.

## Resource accounting
- Payload: the `ResourceClass::DecodedFrame` reservation is handed to `TrackedBuffer` and lives **until the last `Arc` owner drops** (cache, viewer, MPR/MIP).
- Temporary: `MetadataWorking` (min(file, limit)) and `DecodeWorking` (64 KiB read chunk; for an 8-bit signed frame, plus a conversion buffer the size of the payload) are released at the end of the job.
- Payload and temporary are acquired in **one operation** with `reserve_many_interruptible` (no hold-and-wait deadlock). The wait can be interrupted by cancellation or `reserve_timeout`.
- Copy: `lean-dicom::decode_frame` allocates its own `Vec`. `TrackedBuffer::adopt` takes it over without copying (`shrink_to_fit` only if there is excess capacity). Because the reservation is taken first, an allocation failure does not leak the budget. `lean-dicom` is not linked to `lean-resources`.
- Reporting is separate: `EngineSnapshot.cache` (cache ownership), `outside_cache_bytes` (viewer/MPR/in-flight), `decoded_class_reserved` (total physical).

## Memory pressure
`sync` (at most once per `sync_interval`, on the `request` path, and via `sync_with_manager`) reads `cache_target` / `soft target` from the manager. Cache capacity = min(configuration, `cache_target`). When shrinking, the oldest entries with no external owner are dropped first. An externally owned entry can be removed, but its **payload is not freed**. This appears as `outside_cache_bytes`, and the manager reports it as `unreclaimable_over_soft`. The cache reports its reclaimable bytes to the manager with `set_reclaimable` (05B accounting fix). At Critical, queued optional jobs are dropped and new prefetch is not accepted. Eviction is a single pass; there is no failed-reservation loop.

## Shutdown
`shutdown`: pending requests end with `Shutdown/Cancelled`; workers are joined; the registry is emptied; the cache is dropped. Payload with no external owner is zero. The shared `ResourceManager` is **not** shut down. Several engines may share the same manager, and each engine's cache is independent. `Drop` calls shutdown.

## Limits
The frame number is part of the request and of the cache key (clips: `MULTIFRAME_CINE_10E.md`, Enhanced CT/MR: `ENHANCED.md`). Compressed transfer syntax is limited to the scope of `lean-dicom`. For freshness limits, see `PIXEL_CACHE.md`. This development prototype must not be deployed for clinical use.
