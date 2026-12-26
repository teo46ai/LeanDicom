# Security

For education, research, and software development. Not for clinical use.

## Scope

LeanDicom is a desktop program that reads files from the local disk. It has no server
and no accounts. Its only network function is the update described below. The parts that handle
untrusted input are the update and the reading of files:

- parsing of DICOM files (`lean-dicom`, built on the `dicom-rs` packages);
- the decoders for JPEG-LS (`lean-jpeg-ls`) and JPEG 2000 (`lean-jpeg2000`, around the package
  `hayro-jpeg2000`);
- the decoders for RLE Lossless and, in builds with the optional features, JPEG Lossless and JPEG
  Baseline (`lean-dicom`, `lean-jpeg-ll`, `lean-jpeg-baseline`);
- the update (`lean-update`, and `update.rs` in `lean-platform-windows`): the answer of the GitHub
  API, the signed file list and the archive. HTTPS and SHA-256 and ECDSA P-256 come from Windows.
  Without a valid signature of a key that is built into the program nothing is installed, and
  nothing that was downloaded is started before every file has been checked;
- scanning of folders (`lean-index`) and the settings files the program reads.

A file that makes the program crash, hang, use memory without bound, or read or write outside the
places it should, is a security problem and a report is welcome. The readers have limits for
lengths, counts and nesting and are tested with truncated and corrupted input, but they have not
been audited or fuzzed by an independent party.

Not in scope: the security of the computer the program runs on, and what happens to files after
you export them. LeanDicom does not encrypt, de-identify or protect patient data; see
[docs/PRIVACY.md](docs/PRIVACY.md).

## Supported versions

There is no released version yet. Fixes are made on the current development branch only.

## Reporting a problem

Please do not describe a vulnerability in a public issue before it is fixed. Use the private
vulnerability reporting of the GitHub repository (the "Security" tab, "Report a vulnerability"),
if it is enabled there. If it is not, open an issue that says only that you have a security
report, without details, and the maintainer will arrange a private channel.

**Never attach a real patient file.** Reduce the problem to a generated file, or describe the
bytes that trigger it.

This is a project of one maintainer. There is no guaranteed response time and no bug bounty.

## Building

Dependencies are pinned in `Cargo.lock` and listed with their licenses in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and in the CycloneDX file
`docs/sbom/leandicom-rs.cdx.json`. Build with `--locked`. Programs built by the project are not
code-signed; verify a download with the published checksums when there are any.
