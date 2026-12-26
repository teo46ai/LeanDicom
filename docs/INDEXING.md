# Indexing engine (`lean-index`)

Builds a deterministic DICOM metadata index without decoding images. It uses bounded resources and supports cancellation. It depends only on `lean-dicom` and `lean-geometry`; there are NO new external dependencies (`std` only). Discovery, metadata reading, merging and grouping are separate stages; pixel decoding does not exist in this crate.

## Pipeline
```
inputs ─► normalize_roots ─► discovery thread ─► [job queue, bounded] ─► N workers ─► [result queue, bounded] ─► merger ─► finalize
                                                      │ admission (byte estimate + open-file permit)
```
- **Discovery** (`discovery.rs`): folder by folder, streamed. Not all paths are collected first; memory = folder stack + the entries of the widest single folder. Order within a folder: extension priority (`.dcm/.dicom/.dic`, then no extension, then numeric names), then name. The extension is ONLY a priority; files are processed regardless of their extension. If `skip_extensions` (default empty) is given explicitly, those extensions are skipped and reported.
- **Input normalization:** canonical paths; duplicate inputs and inputs already covered by another folder input are removed. The result is independent of input order (including the same file written with `..`).
- **Workers:** `DicomReader::read_metadata_with_stats`. The resulting `DicomMetadata` is converted at once into `Parsed` (a compact, owned record) and the metadata is dropped. No copies; the conversion runs in parallel in the workers.
- **Merger:** the coordinator thread is the only writer. String fields (Study/Series UID, SOP class, FoR, Modality, ImageType) are kept in a central `Interner`; records carry symbols. There is no index per worker.
- **Finalization** (`grouping.rs`, `ordering.rs`): one pass at the end of the run, independent of order.

## Thread model
`workers + 2` threads: coordinator (merger), discovery, and N workers (created with `std::thread::scope`; all of them join when the scope exits, so no orphan thread can remain). No Tokio or rayon. The default worker count is `min(available_parallelism, 4, limits.max_workers)` (`DEFAULT_WORKERS`). Why 4: see `INDEX_BENCHMARK.md`. It is NOT a universal best value; it has not been measured for cold cache, HDD or network disks.

## Queues and backpressure
`worker.rs`: a hand-written bounded queue made of `Mutex<VecDeque>` and two `Condvar`s. crossbeam was not needed: there is one producer and many consumers, and the lock is held only while the queue is updated; file reads take no lock.
- Job queue `max_pending_files` (256): when full, discovery waits.
- Result queue `max_pending_results` (256): when full, workers wait. The merger always consumes, so there is no deadlock.
- All waits recheck the `stop` condition in 25 ms slices. Even if the cancellation token is called directly, a waiting thread exits within one slice at the latest (`ScanHandle::cancel` also wakes waiting threads at once).

## Resource limits (`ScanLimits`)
| Limit | Default | Effect |
|---|---|---|
| max_workers | 16 | upper bound |
| max_pending_files / results | 256 / 256 | queue capacity |
| max_open_files | 16 | files open at the same time |
| max_discovered_files | 5,000,000 | when exceeded, discovery stops with `LimitReached(DiscoveredFiles)`; files already discovered are still indexed |
| max_indexed_instances | 2,000,000 | when exceeded, the scan stops and the partial index is kept, with `LimitReached(IndexedInstances)`; later instances are reported as `InstanceLimitSkipped` |
| max_inflight_metadata_bytes | 4 × `read.max_metadata_bytes` | estimated total bytes of accepted jobs |
| max_reported_issues | 1000 | number of stored issues; counters stay exact (`truncated`) |
| max_directory_depth | 128 | folders deeper than this are skipped and reported |
| read | `ReadLimits::default()` | per file (file 512 MiB, metadata 8 MiB, ...) |

**Admission budget:** when a worker takes a job, `min(file size, max_metadata_bytes)` bytes and one "open file" permit are reserved (`Admission` + RAII `Permit`). The permit is returned on every exit path (error, cancellation, panic) and a test verifies it (`permits_outstanding == 0`). **This is an ESTIMATE, not a measurement of process memory:** the per-element object overhead of `lean-dicom` (see `DICOM_READER.md`) and the memory of the persistent index are NOT in the budget. Persistent index memory is limited only by `max_indexed_instances` (roughly constant size per record: path + SOP UID + `ImagePlane` + `Calibration`); no measured byte limit is given.

## Cancellation
`CancellationToken`: an atomic flag. `cancel()` is thread-safe, idempotent and does not block. `ScanHandle::cancel` also wakes the queues and admission waits.
- Discovery stops at the first opportunity. No new job is accepted, and queued jobs are not run (`abandoned_jobs`).
- A read that has already started ends at the first safe point (when the file read finishes). Its result is not lost; it enters the partial index. A read blocked at the operating-system level cannot be interrupted immediately.
- Result: `ScanOutcome::Cancelled`, with a partial but consistent index (`instance_count == progress.indexed`).
- **Drop:** if a `ScanHandle` is dropped without being joined, it is cancelled and its threads are WAITED for. This takes at most as long as the running reads. If an `EventReceiver` is dropped, only event production stops; the scan continues (use `cancel` to stop it).
- Every scan has a `ScanId`. `ScanReport`, `StudyIndex` and every event carry it, so the caller can compare them and an old scan does not overwrite a newer one.

## Progress and events
`ScanEvent`: `Started`, `FirstDisplayCandidate`, `StudyDiscovered`, `SeriesDiscovered`, `Progress`, `LimitReached`, `Completed`, `Cancelled`, `Failed`. `BatchReady` is not implemented (Progress and counters are considered sufficient; the index is delivered through `join`).
- Events are small (identity/counters); they carry no index or record copies. `RuntimeId`/job numbers are temporary and do not appear in the final index.
- The event queue is bounded, and the scan NEVER waits because of it. When it is full, the oldest `Progress` is dropped first, otherwise the oldest event is dropped (and counted). Terminal events always get in.
- **`FirstDisplayCandidate`:** the first instance for which local decoding is possible according to its metadata (`native_pixels`). PIXELS ARE NOT DECODED; it is NOT guaranteed that the instance can be displayed.
- If the total is unknown (`discovery_complete == false`), no percentage is derived.

### Counters
- `discovered`: regular files found. `queued`: files that entered the queue. `processed`: files a worker has finished.
- `indexed`, `unsupported`, `invalid`, `failed`, `skipped`: result classes. `processed = indexed + unsupported + invalid + failed + (skipped − extension-skipped)`; `queued = processed + abandoned_jobs`.
- `duplicate`: records that were indexed and whose SOP UID repeats (a subset of `indexed`). During the run this is a hash-based ESTIMATE; the final value is recalculated from classification during finalization.
- Folders that cannot be read, symlink/junction skips and missing root inputs do NOT count in the file counters; they are only in `ScanReport::issues`/`IssueSummary`.
- Classification: no DICM signature → `skipped (NotPart10)` (a non-DICOM file cannot be told apart from an unsupported raw dataset); no image module (SR, DICOMDIR) and Deflated or Big Endian → `unsupported`; corrupt, truncated or read-limit exceeded → `invalid`; I/O error, vanished file, lock → `failed`.

## Windows behavior
`Path/PathBuf` is used; no UTF-8 conversion is done (Unicode and paths with spaces are tested). Symlinks and junctions (reparse points) are NOT followed by default and are reported as `LinkSkipped`. If `follow_links` is on, the canonical folder set prevents loops (tested). A folder with denied access is reported as `DirectoryUnreadable` and the scan continues. A vanished file counts as `failed` with `Io(NotFound)`. A file lock (open in another process) is reported as an `Io` error on the same path; the locked-file scenario has NOT been tested separately. Long paths: canonical roots stay in the `\\?\` form (the prefix is dropped for paths shorter than 240 characters); paths longer than 260 characters have not been tested.

## Ownership and error handling
Worker output is owned and moved to the merger (no clones). The index is written ONLY on the merger/finalization thread. No panic or unwrap exists for any content of a file; still, each worker job is wrapped in `catch_unwind`, and a panic becomes `WorkerPanic` (failed). `IndexError` carries no path or UID.

## Partial result and deterministic finalization
After cancellation, a limit or an error, `ScanReport::index` still contains ALL instances read up to that point; no record is lost (the result queue is drained even on cancellation). The final index:
1. Records are sorted by path; `SourceId` is the position in this order (independent of arrival order).
2. Grouping and ordering use only the sorted input and string keys; symbol numbers (which depend on arrival order) do not take part in sorting. HashMap iteration does not determine the result.
3. `summary::canonical_report` produces a logical summary (excluding duration, events and runtime IDs). Tests verify the same output with 1, 2, 4 and 8 workers and different write orders.

## Review of 04B: byte counting, drop, path independence
**Byte counting.** `ReadStats` now reports returned bytes (`scan_bytes`, `parse_bytes`), requested bytes (`requested_bytes`), the number of source `read` calls, `high_water` (the highest offset reached in the source) and `read_ahead_past_metadata`. The reason for the 16,384 B per file in 04A: the pre-scan `BufReader` filled its first 8 KiB; then `seek(Start(0))` discarded that buffer, and the same header was read again as another 8 KiB (the header was read TWICE). Fix: `stream_position` + `seek_relative`; if the target is inside the buffer, the source is not touched. Now, for a file with a 666 B header, `parse_bytes = 0`, `source_reads = 1`, and 8,192 B are read (or the whole file if it is smaller). Most of the 8 KiB read is `BufReader` read-ahead that reaches into the PixelData region (not parsed, not stored, not passed to the backend); PixelData is never created in memory at all. These two concepts are measured separately. A smaller buffer could be tried to reduce read-ahead (if the header is larger than 8 KiB, the call count increases); it was not changed.

**Drop and UI.** `ScanHandle::drop` cancels and WAITS for the threads; the wait is at most the running read plus one 25 ms slice. On a local disk this is short; on a network share or an unresponsive drive it can take seconds. `drop`/`join` must NOT be called on the GUI thread. Safe use on the GUI thread: only `cancel()` (does not block), `progress()` and `events().try_recv()`. To release a handle, use `cancel_detached()` (cancels it and hands the wait to a helper thread; it returns a `JoinHandle` that must be waited for when the application closes), or call `join()` once `is_finished()` is true. `join()` blocks while the scan is not finished.

**Path independence.** Cluster membership was independent of the path (the anchor is chosen by value). Things that still depend on the path: which copy is treated as the "primary" in a duplicate group, the first record chosen for the series description/number, and the tie-break for slices at the same position in presentation. The last two now use DICOM keys (InstanceNumber, SOP UID); for the primary copy in a duplicate group, the path is the final tie-breaker (copies cannot be told apart by metadata). `Unresolved` keys are by definition specific to the record (its path). `summary::canonical_logical` contains no path; rename and mixed-layout tests use it.

## Central resource management (05A)
`ScanOptions.resources: Option<Arc<ResourceManager>>` (default `None`; 04A behavior does not change). When `Some`, concurrent scans share the `MetadataWorking` budget: in total, they never exceed the central ceiling (tested with 3 scans × 30 files). The local `max_inflight_metadata_bytes` and open-file limits still apply unchanged; the local permit is taken first and the central reservation second, so there is no double counting and no circular wait. Cancelling one scan ends only its own pending and running workers; the other scans finish and all reservations are returned. If the manager is `shutdown()`, scans end as `Cancelled`. If the central ceiling is smaller than a file, the request is clipped to the ceiling. Details: `docs/RESOURCE_MANAGER.md`.
