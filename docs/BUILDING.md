# Building

LeanDicom is built for Windows 10 and 11, 64 bit, with the MSVC toolchain.

## What you need

- **Rust** with the `x86_64-pc-windows-msvc` toolchain. The project is developed with Rust
  1.100.1 (edition 2024); older compilers are not tested.
- **The Microsoft C++ build tools and a Windows SDK**, for the linker. They come with Visual
  Studio (the "Desktop development with C++" workload) or with the Build Tools for Visual Studio.
  Their use is subject to Microsoft's license terms.
- **Python 3.12 or newer**, only for the scripts in `tools/` (release, license and privacy
  checks). The scripts use the standard library only.

All Rust dependencies are in `Cargo.lock`. Build with `--locked` so that exactly those versions
are used.

## Build

```
cargo build --release --locked -p lean-viewer
```

The program is `target\release\lean-viewer.exe`. It is a single file and needs no installation.

### Decoder features

`jpeg-color` is on by default: three-component JPEG Baseline for ultrasound and secondary capture. A
build without it: `--no-default-features --features projection`. `jpeg-ls` and `jpeg-2000` are on by
default too, and each can be left out. The program of a Windows release is built with the same
default features; it differs from your own build only in neutral folder names and in carrying the
Visual C++ runtime file. Two more decoders are experimental
and off by default; they add monochrome files and change nothing for color:

```
cargo build --release --locked -p lean-viewer --features jpeg-lossless
cargo build --release --locked -p lean-viewer --features jpeg-lossless,jpeg-baseline
```

| Feature | Adds |
|---|---|
| `jpeg-color` (default) | JPEG Baseline (`1.2.840.10008.1.2.4.50`), lossy, 8-bit color, single pictures and clips, 2D only |
| `jpeg-ls` (default) | JPEG-LS Lossless (`1.2.840.10008.1.2.4.80`) and Near-Lossless (`1.2.840.10008.1.2.4.81`, 2D only) |
| `jpeg-2000` (default) | JPEG 2000 Part 1, lossless only (`1.2.840.10008.1.2.4.90`) and general (`1.2.840.10008.1.2.4.91`, 2D only) |
| `jpeg-lossless` | JPEG Lossless, Process 14 (`1.2.840.10008.1.2.4.57`) and SV1 (`1.2.840.10008.1.2.4.70`) |
| `jpeg-baseline` | JPEG Baseline (`1.2.840.10008.1.2.4.50`), lossy, 8-bit monochrome, 2D only |

The first lines of a `--scan-report` say which of them a build contains. When a series could be read
by a feature that is off, its entry in the program says `needs a build with …`.

## Try it

```
target\release\lean-viewer.exe --demo
target\release\lean-viewer.exe --help
```

`--demo` opens a generated study. `--prefs-dir <folder>` keeps the settings of a trial apart from
your own (`%LOCALAPPDATA%\LeanDicom-RS`).

## Tests

```
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo fmt --all -- --check
python -m unittest discover -s tools -p "test_*.py"
```

The tests generate their data. Some tests compare with pydicom and print `SKIPPED` when it is not
installed; they are not counted as passed then. The GPU tests and the self-checks of the program
need a graphics adapter with Direct3D 12 or Vulkan.

Tests that need a graphics adapter are marked `#[ignore]`, so the commands above and the checks on
GitHub leave them out. Run them on a computer with a real adapter before you rely on a change to
the drawing code:

```
cargo test --release --locked -p lean-gpu --features projection -- --ignored --test-threads=1
```

A few other ignored tests are measurements or need folders named in their message.

### Checks on GitHub

`.github/workflows/ci.yml` runs on Windows x64 with Rust 1.100.1 and the lock file: format, clippy,
the tests without a graphics adapter, the tests of the tools and a release build. The builds with
the experimental JPEG features are started by hand (*Actions*, *CI*, *Run workflow*). The workflow
can only read the repository; it uses no secrets and uploads nothing.

The program checks itself in a window as well:

```
target\release\lean-viewer.exe --demo --smoke report.json
```

Keep the screen on and unlocked while it runs. With the screen off Windows hands out about two frames
per second, and the checks that measure time fail; the program then says so in its last line.

## A build to pass on

The script builds offline. On a new computer, download the packages first with
`cargo fetch --locked` (an earlier `cargo build --locked` does it as well).

A plain release build contains the paths of your Cargo registry and Rust installation in its
panic messages, and those paths usually contain your user name. The release script builds without
them:

```
python tools/release.py all
```

Its steps, each of which can be run alone (`python tools/release.py --help`):

| Step | What it does |
|---|---|
| `source` | copies the files named by `tools/release_manifest.json` into `artifacts/release/source` |
| `build` | builds in the copied tree with `--locked --offline` and the folders of the machine written as neutral names |
| `verify` | searches the tree and the program for personal paths, identity words, secrets, patient files and network libraries |
| `package` | collects `LeanDicom.exe` with the license and notice files in `artifacts/release/windows-x64` |
| `check` | lists what is still open before a release; `--scope source` or `--scope windows` shows one delivery only |

`check` does not publish anything and does not replace a review by a person. In a copy
of the published source it always names one open point: the owner's list of open questions is not
part of the source.

## What the source archive leaves out

The published tree is made from an allow list (`tools/release_manifest.json`). The release and audit
tools also work in an unpacked archive without Git. Some documents name files that stay in the
private development tree, such as measurement scripts, phase notes and the earlier C++ sources; no
build step or test needs them. One evidence file is left out as well: `docs/licenses/dcmtk/dicom.dic`,
a full copy of the DCMTK data dictionary. `python tools/license_audit.py check` therefore reports it
as missing in the published tree; its address and SHA-256 are in `docs/licenses/evidence.json`.

## Project settings

The copyright holder and the address of the repository are set once, under
`[workspace.package]` in the root `Cargo.toml` (`authors`, `repository`). The About page and the
version resource of the Windows file read them from there; `python tools/release.py check`
compares `NOTICE`, `CITATION.cff` and `README.md` with them.

## Adding a dependency

Every package in `Cargo.lock` has been reviewed for its license. After a change of dependencies:

```
python tools/license_audit.py report
python tools/license_audit.py check
```

`check` fails until a person has looked at the new package and recorded the review in
`tools/license_approvals.json`.
