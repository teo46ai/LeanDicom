LeanDicom for Windows (x64)
===========================

For education, research, and software development. Not for clinical use.


INTENDED USE

This software is intended for educational, research and software development
purposes. It is not intended for clinical diagnosis, treatment planning,
patient monitoring or medical decision-making. It has not been clinically
validated. Visualization, reconstruction and measurement results may contain
errors.

The full text is in DISCLAIMER.md.


RUNNING

Unpack the whole ZIP into a folder of your own, for example in Documents, and
start LeanDicom.exe. It needs no installation and no administrator rights.
Keep vcruntime140.dll next to the program. Drop a DICOM folder on the window or choose
one with "Open Folder".

Requirements
  - Windows 10 or Windows 11, 64 bit
  - A graphics adapter with Direct3D 12 or Vulkan

The program is not signed with a Windows code signing certificate, so Windows
may show a warning at the first start. Compare the checksum of the ZIP with
SHA256SUMS.txt on the release page before you decide to run it.


UPDATES

The program works locally and offline. "Check for Updates" in Settings, About
asks GitHub for a newer version; GitHub then sees your IP address, nothing
about you or your studies is sent. A daily check can be switched on there; it
is off by default. A new version is installed only after you confirm it and
only if its signature is valid. If it does not start, the old one is put back.

Settings are kept in  %LOCALAPPDATA%\LeanDicom-RS
(the folder name of earlier versions; existing profiles are read as they are).


PRIVACY

The program shows patient and study text of the files you open. "Export
DICOM" writes copies of the source files and does not de-identify them.
"Save as PNG" writes what is on screen, which can include patient text and
text burned into the image. Check a file before you pass it on.


FILES IN THIS FOLDER

  LeanDicom.exe                the program
  vcruntime140.dll             Microsoft Visual C++ runtime, unmodified
  MICROSOFT-RUNTIME.txt        terms of that file
  LICENSE                      Apache License 2.0, the license of LeanDicom
  NOTICE                       attribution notice of LeanDicom
  DISCLAIMER.md                intended use
  THIRD_PARTY_NOTICES.md       licenses and notices of the packages linked
                               into the program
  COPYRIGHT-rust-library.html  notices of the Rust standard library
  sbom.cdx.json                list of components (CycloneDX)
  SHA256SUMS.txt               checksums of the files above

If you pass the program on, pass LICENSE, NOTICE, THIRD_PARTY_NOTICES.md and
COPYRIGHT-rust-library.html on with it.

Source code: https://github.com/teo46ai/LeanDicom

DICOM is the registered trademark of the National Electrical Manufacturers
Association for its Standards publications relating to digital communications
of medical information. LeanDicom is not affiliated with, or endorsed by,
NEMA.
