# Raw pixel cache

## Raw and render cache
This cache holds **raw stored pixels**: `U8/I8/U16/I16` (`TrackedBuffer`), `PixelFormat` (rows, columns, BitsAllocated/Stored, signedness, inversion requirement), `Calibration` (rescale, padding value; **not applied**), `GeometryTags`, `FrameKey`. The key has **no** window center/width, zoom, pan, rotation, inversion, view size, thumbnail size or color map. 100 different windows of the same image = 1 physical decode (`hundred_window_settings_need_one_decode`). The C++ `CacheKey` includes these parameters (render cache). In Rust, a windowed render cache is out of scope for 05B; it will be built on top of the raw cache as a separate layer. Calibration is not applied early, and values are not converted to `f32/f64`.

## Key
`FrameKey { path: Arc<Path>, frame: u32, revision: SourceRevision { size, modified_ns } }`. The key is not just the SOP UID or the path: if size or time changes at the same path, the key is different. Path normalization is the caller's responsibility (index path). Paths containing Unicode and `%` are handled as `OsStr` (tested).

## Algorithm: byte-weighted segmented LRU
Two segments: **probation** and **protected**. Protected holds at most 95%; the default ratio is configurable. Foreground insertions go to the MRU end of probation, and **the first hit** promotes the entry to protected. Prefetch insertions go to the **cold end** of probation and can only evict probation entries. Rationale: fast scrolling that sweeps 1000 frames in one pass cannot evict reused (protected) entries (`scan_does_not_evict_reused_entries`), and unused prefetch stays low-priority. Plain LRU does not provide these two properties. The extra complexity is a small segment flag (slab + linked list, O(1) lookup, promotion and eviction).

Cost = payload bytes + `ENTRY_OVERHEAD (256)` (the capacity is the `Vec` capacity, which equals the payload byte count tracked in `TrackedBuffer`; `adopt` trims excess capacity). Capacity is measured in bytes. Evicted `Arc`s are returned as `Evicted` and are dropped **outside the lock**.

## Admission control
- If a single frame is larger than the capacity, it is **not** cached. It is delivered to the caller, and the cache is not emptied (`uncached_deliveries`). If it does not fit within the hard limit, a controlled `Resource` error is returned.
- Capacity 0 = cache disabled.
- `evict_reclaimable(target)`: only drops entries with `Arc::strong_count == 1`. It does not try to override external ownership.

## Freshness
Guarantees:
1. Before decoding, the file's `stat` is compared with the index revision. On mismatch: `Source(Changed)` / `Source(NotFound)`. Stale metadata is not combined with new pixels.
2. The `file_size` in the metadata must match the revision, and the length check in `lean-dicom` must match the file. A truncation becomes `Changed`.
3. `stat` is repeated after decoding. If it changed during decoding, the result is **not written to the cache under the old identity**, and an error is returned to the caller.
4. A cache hit does not touch the file on the UI thread. If the entry is older than `revalidate_after`, the hit still returns immediately, and a background `stat` (`Job::Revalidate`) is triggered in the worker. On mismatch the entry is removed. ("Last verified" and "fresh now" are different.) A stale hit is possible during the unverified window.
5. `invalidate_source/series` and `clear_cache` are explicit invalidation. In-flight work ends with `Invalidated`.

**Known limits:** a file whose content is changed while its size and modification time are kept cannot be detected. The whole file is not hashed, and Windows file identity (`FILE_ID`) is not used. In this case the caller must call `invalidate_source` (`documented_limitation_*` test). A file deleted within the `revalidate_after` interval can still be served from the cache. File-system mtime resolution (NTFS 100 ns, FAT 2 s) is the lower bound.

## Metrics
Logical (`requests`, `cache_hits/misses`) and physical (`physical_decodes`, `bytes_read`) counters are separate. **Useful prefetch**: a frame decoded by prefetch and used by a foreground request for the **first time**. A second use is not counted. A single-flight subscriber that catches the frame is also counted. **Wasted**: prefetch that is evicted unused, cancelled or dropped. There are no per-pixel metric calls. The path, the full path and the UID are not written to the log.

## 05C.1: reclamation before a foreground reservation
When a foreground decode reservation (metadata, or payload + working buffer) does not fit, the worker first computes the missing bytes from the manager's counters (`ResourceManager::shortfall`). It then removes from the cache ONLY as many entries as needed: the coldest entries with no external owner (`PixelCache::evict_reclaimable`). `Arc::strong_count` selects only the candidates for removal. The actual reclamation is verified in the manager's counters and on a successful re-reservation. Removed `Arc`s are dropped outside the cache lock. Externally owned frames are skipped (they free no memory). If the cache is empty or holds only externally owned entries, no attempt is made (no busy loop). Optional (prefetch/background) jobs, impossible requests, and requests that do not fit because of another class's limit do not empty the cache. The cache of another engine is NEVER cleared; each engine can only remove its own entries. Metrics: `reclaim_attempts`, `reclaimed_bytes`, `foreground_readmissions`.

## Source identity (06A.1)
`DecodedFrame::identity` (`FrameIdentity`) is an immutable digest read from the file during decoding (study/series/SOP UID, rows, columns, position). Its `Debug` output does not write these values. Each subscriber's own `ExpectedIdentity` is compared separately:
cache hits (the fast and the verified path), pending verifications, and single-flight subscribers. A conflicting subscriber receives `MetadataMismatch(field)`. The valid cache record and the other subscribers are not affected. The expectation is user data and is not copied into the frame.
`request_unverified` only skips the file freshness check and keeps the expectation. `lookup_unverified` is raw preview access and takes no expectation. `DecodedFrame::instance` is unique for each decode (derived caches are tied to it).
