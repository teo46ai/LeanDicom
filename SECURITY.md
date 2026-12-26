# Security

For education, research, and software development. Not for clinical use.

## Scope

LeanDicom is a desktop program that reads files from the local disk. It has no network code, no
server, no accounts and no update mechanism. The part that handles untrusted input is the reading
of files:

- parsing of DICOM files (`lean-dicom`, built on the `dicom-rs` packages);
- the decoders for RLE Lossless and, in builds with the optional features, JPEG Lossless and JPEG
  Baseline (`lean-dicom`, `lean-jpeg-ll`, `lean-jpeg-baseline`);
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
