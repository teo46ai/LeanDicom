# Windows memory provider (`lean-platform-windows`)

## Decision
Priority order: (1) a lightweight, safe, verified Rust API; (2) an isolated small adapter.
- **`sysinfo`** (MIT, `default-features = false`): gives memory information, but the Windows dependency tree of the current version was not verified. A web search showed 0.39.0 as the newest page ([docs.rs/sysinfo](https://docs.rs/sysinfo/)); older versions pulled in `winapi`/`ntapi`/`rayon`. The current Cargo.toml was not read, so the feature and dependency cost was **not verified**. It is also a broad surface for process and disk/network inventory, which is disproportionate for memory alone.
- **Chosen:** an isolated `lean-platform-windows` crate with **zero external dependencies**. It uses two kernel32 functions: `GlobalMemoryStatusEx` and `K32GetProcessMemoryInfo` (the same APIs as the C++ reference `performance_stats.cpp`). There is no new license or version cost.

## Safety
- `unsafe` is used only in this crate; all other crates have `forbid(unsafe_code)`.
- Two `unsafe` blocks, each with a SAFETY note: the structures are set up with explicit field initialization (no zeroed memory), and the `length`/`cb` sizes are set. Pointers point to the local structure only during the call. `GetCurrentProcess` is a pseudo-handle (it is not closed).
- Return values are checked; errors are `Result<_, ProviderError>`. If the system query fails → `Err` (the manager falls back to conservative limits). If the process query fails → only `process_working_set` / `process_private` become `None` (nothing is invented).
- Structure sizes are verified by tests (x64: 64 and 80 bytes).
- No information other than memory is collected (no network, user, disk, temperature or process list).

## Usage
`WindowsMemoryProvider` → `lean_resources::MemoryProvider`. The call frequency is set with `PressureSampler::spawn(manager, interval)` (starting candidate 500–1000 ms; not a measured optimum). No system call is made per frame or per pixel. The platform crate does not depend on the `lean-resources` core, and the core does not know the platform.

## Real machine measurement (separate from mock tests)
Windows 11 x64, this development machine, `cargo test -p lean-platform-windows --release -- --nocapture`:

| Field | Value |
|---|---|
| Total physical | 31.1 GiB |
| Available physical | 16.3 GiB |
| Memory load | 47% |
| Process working set (test process) | 4.9 MiB |
| Process private bytes | 920 KiB |
| System commit share | 20.3 GiB |
| Sampling cost | ≈ 0.75 µs/call (average of 2000 calls) |
| `from_provider`-derived hard / soft | 7.7 GiB / 7.7 GiB (Normal), cache suggestion 256 MiB, decode 512 MiB |

The values are snapshots; they change on every run.
