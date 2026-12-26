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

LeanDicom.exe is a single file. It needs no installation and runs without
the other files of this folder. Drop a DICOM folder on the window or choose
one with "Open Folder".

Requirements
  - Windows 10 or Windows 11, 64 bit
  - A graphics adapter with Direct3D 12 or Vulkan

The program works locally and offline. It opens no network connection and
does not look for updates.

Settings are kept in  %LOCALAPPDATA%\LeanDicom-RS
(the folder name of earlier versions; existing profiles are read as they are).


PRIVACY

The program shows patient and study text of the files you open. "Export
DICOM" writes copies of the source files and does not de-identify them.
"Save as PNG" writes what is on screen, which can include patient text and
text burned into the image. Check a file before you pass it on.


FILES IN THIS FOLDER

  LeanDicom.exe                the program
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
