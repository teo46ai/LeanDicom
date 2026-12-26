# Dependencies

Only `lean-dicom` takes external dependencies. `lean-pixel` and `lean-geometry` have no dependencies. Versions are pinned by `Cargo.lock`; they are verified with `cargo build --workspace --release --locked`.

## Direct dependencies (`crates/lean-dicom`)
| Crate | Version | License (crates.io `license` field) | MSRV | Features | Rationale |
|---|---|---|---|---|---|
| dicom-object | =0.10.1 | MIT OR Apache-2.0 | 1.85 | `default-features = false` (defaults are empty; `deflate`, `inventory-registry` OFF) | Metadata dataset parsing, character set conversion |
| dicom-core | =0.10.1 | MIT OR Apache-2.0 | 1.85 | `default-features = false` | `Tag`, `VR`, dictionary trait (only `scan.rs` and `backend.rs`) |
| dicom-dictionary-std | =0.10.1 | MIT OR Apache-2.0 | 1.85 | `default-features = false` | Finding whether the tag is SQ in Implicit VR (pre-scan) |
| lean-geometry | path | — | — | — | Geometry math (not written a second time) |

Versions are pinned with `=` because minor versions of dicom-rs 0.x may change the API.

## Evaluated but NOT added
- **dicom-pixeldata 0.10.1**: default features are `rayon` + `native` (JPEG, RLE, deflate codecs), with `image`/`ndarray` optional. Not needed for local uncompressed decoding, and it enlarges the dependency surface. Compressed formats are left to a separate decision in a later phase.
- **dicom-transfer-syntax-registry**: already comes transitively through dicom-object with `default-features = false` (no rayon/simd/codec).
- **dicom-parser**: not needed directly (transitive).
- DCMTK / GDCM: not runtime dependencies.

## Verified effects (`cargo tree -p lean-dicom -e features`)
- Pure Rust only. `rayon`, `image`, `ndarray`, `flate2`, `tokio`/async and network crates are NOT in the resolution tree (queried with `cargo tree -i`).
- Total in the lock: 63 external records, 62 names. This includes build-time proc-macro and platform layers: `syn` 2 and 3, `quote`, `proc-macro2`, `snafu-derive`, `tracing-attributes`, `windows-*`, `wasm-bindgen`/`js-sys` (chrono's platform dependencies), `iana-time-zone`. Packages with `build.rs`: `libc`, `num-traits`, `proc-macro2`, `quote`, `wasm-bindgen`, `wasm-bindgen-shared`, `iana-time-zone-haiku`. No C/C++ compiler or vcpkg was required.
- `chrono` (dicom-core, `clock`/`now` features): brings `iana-time-zone` and `windows-*`; used for date and time parsing. Whether these features can be turned off was NOT VERIFIED (dicom-core feature selection could not be set from outside).
- `tracing` 0.1: dicom-rs internal logs; no output without a subscriber.

## License distribution (63 external records, 62 names; `cargo metadata` `license` field)
MIT OR Apache-2.0: 47; MIT: 6; CC0-1.0: 6; Apache-2.0 OR MIT: 2; Unlicense OR MIT: 1; (MIT OR Apache-2.0) AND Unicode-3.0: 1 (total 63).
This is NOT a verification of metadata text. For package-internal texts, in-source notices and current open findings (2: `dicom-dictionary-std` NEMA origin, `libc` GPL-origin part), see `LICENSE_AUDIT_06C1.md`. For external license evidence, see `licenses/`. For the machine inventory, see `sbom/lean-workspace.json`.

### Old "59" record (06C correction)
The external set has not changed from the first DICOM commit `49d5721` to `cbc666c` and up to today: always 63 records, 62 names (`syn` in two versions). No package was added, removed or changed version (comparison of `git show <rev>:Cargo.lock`). So 59 was wrong when first written too. The old category line added up to 58: "MIT OR Apache-2.0" was written as 43 instead of 47, and "Apache-2.0 OR MIT" as 1 instead of 2. The count that produced 59 could not be reproduced (cause unclear).

Windows (x86_64-pc-windows-msvc) view: distribution candidate (normal) 28, build machine only (build/proc-macro) 9, reached by tests 37, specific to other targets 26; 28 + 9 + 26 = 63. The sets are cross-checked with `cargo tree`.

## Items to review before a release
1. Collect the license texts and notice (NOTICE) requirements with a tool such as `cargo about` or `cargo deny` (no tool installed).
2. Assess CC0-1.0 and Unlicense packages again (the legal consequence is not given in this document).
3. Maintenance status of the `encoding` package (character set conversion); the `encoding-index-*` versions date from 2014.
4. dicom-rs 0.x API stability; decide when to relax the `=` pinning.
5. Security advisory scan (`cargo audit` not installed).
6. SBOM generation.
7. This prototype must not be deployed for clinical use.

## `lean-index` (Iteration 04A)
No new external dependency was ADDED. `lean-index` depends only on `lean-dicom` and `lean-geometry` (inside the workspace). Concurrency is handled with `std::thread::scope`, `Mutex`/`Condvar` and atomics. `crossbeam-channel` and `rayon` were deliberately not added: a hand-written queue is enough for a single-producer, multi-consumer bounded queue, and it gives direct control over cancellation and backpressure semantics. The transitive tree is the same as `lean-dicom`'s (`cargo tree -p lean-index -e features`).

## `lean-resources` (Iteration 05A)
New crate, **NO external dependency** (`cargo tree -p lean-resources -e features`: only itself). `#![forbid(unsafe_code)]`, `publish = false`. `lean-index` depends on this crate (inside the workspace); `lean-resources` depends on no `lean-*` crate. For Windows memory information, a safe crate (`sysinfo`, MIT) or `windows-sys` (requires unsafe) was evaluated but NOT ADDED because of the new dependency ban and `forbid(unsafe_code)`. The provider interface and a fake provider are ready; a real provider is a separate approved step.

## `lean-platform-windows` and `lean-decode` (Iteration 05B)
- `lean-platform-windows`: **NO external dependency**; depends only on `lean-resources`. Isolated `unsafe` adapter (kernel32: `GlobalMemoryStatusEx`, `GetCurrentProcess`, `K32GetProcessMemoryInfo`; two `unsafe` blocks, each with a SAFETY explanation). Memory information only. `sysinfo` was evaluated and not added (the current Windows dependency tree could not be verified from the official source; see `WINDOWS_MEMORY_PROVIDER.md`). In all other crates `forbid(unsafe_code)` remains in force.
- `lean-decode`: **NO external dependency** (`lean-dicom`, `lean-resources`; dev: `lean-index`, `lean-platform-windows`). `#![forbid(unsafe_code)]`, `publish = false`. No async runtime, GPU framework or new license was added.

## `lean-render` (Iteration 06A)
No new external dependency. Path dependencies: `lean-pixel`, `lean-dicom`, `lean-decode`, `lean-resources`; dev: `lean-index`.
The PNG writer (uncompressed deflate, CRC32, Adler32) was written by hand in test and example code. Python (pydicom 3.0.2, numpy 2.5.5, PIL 13.0.0) is only an independent verifier; it is not in the product or in `Cargo.toml`.
`cargo tree -p lean-render -e features` adds no new third-party package (same `lean-dicom`/`dicom-*` tree).

## `lean-gpu` (07A, optional `gpu` feature)
`wgpu 30.0.2` (`std`, `dx12`, `vulkan`). Rationale and what was left out: `GPU_BACKEND.md`. 67 external records were added to the lock (total 130; the 63-record distribution above belongs to the graph without this feature). Approval of the new packages was **not done**; the strict audit fails: `LICENSE_AUDIT_07A.md`.

## 07B (GPU windowing)

No new external package and no `Cargo.lock` change. `wgpu` 30.0.2 is the same; only the `wgsl` input was enabled in the `gpu` feature (naga `wgsl-in`, resolved with existing packages). `lean-gpu` is now a one-way normal dependency of `lean-render`; CPU crates do not see the GPU stack. The SBOM diff is only these two changes.

## `lean-viewer` (08C prototype)

New direct dependencies: `winit` 0.30.13 (`rwh_06`), `egui` / `egui-winit` / `egui-wgpu` 0.38.1 (all with `default-features = false`). `wgpu` 30.0.2 is the same single version (`egui-wgpu` with the `web` feature is also unified; no effect outside wasm). Rationale: window and event loop, and UI. The dependency-free option would be hand-written Win32 + unsafe + own UI kit. Clipboard, browser link and embedded font packages are not in the graph. The permission is **for prototype development only**; it is not a license approval.

- Lock: 139 new records (including other platform and optional entries), no removed or changed versions.
- `lean-viewer` Windows normal+build graph: 48 new packages. Declarations are in the permissive license family; `self_cell` is `Apache-2.0 OR GPL-2.0-only` (Apache should be chosen), `foldhash` is `Zlib`, `dpi` is `Apache-2.0 AND MIT`, and `unicode-*` also carries `Unicode-3.0`.
- Packages without a license text in the package archive: `accesskit` 0.25.2, `ecolor`, `egui`, `egui-wgpu`, `egui-winit`, `emath`, `epaint` 0.38.1. Upstream, the packaged commits contain MIT and Apache texts (egui `4c9460b644b27168d16fdadf646f4390aab2250f`, AccessKit `f3026222559c7f5f46d8f25cb7404de68eb149f0`). They must be added to the notice file by hand at distribution. They were not added to the evidence folder.
- The new packages contain no font file and no separate NOTICE file. Third-party notices in source were not reviewed line by line, and maintenance status was not assessed separately.
- Strict audit: 80 → 220 open findings in total; default features 2 → 220 (the viewer is now a workspace member). No finding was closed. The only old finding that changed is the `log` approval (`features` became outdated alongside `scopes`). New finding type: for `glifo`, `serde` and `serde_core`, the audit graph does not match `cargo tree`. The approval list and the policy were not changed.
