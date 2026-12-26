**For education, research, and software development. Not for clinical use.** Not clinically validated
and not a medical device; see DISCLAIMER.md in the package.

First Windows package of LeanDicom, a local DICOM viewer for Windows 10 and 11 (64 bit).

## Download

**[LeanDicom for Windows, portable (ZIP, 64 bit)](https://github.com/teo46ai/LeanDicom/releases/download/v0.1.0/LeanDicom-v0.1.0-windows-x86_64.zip)**

Unpack the whole ZIP into a folder of your own and start `LeanDicom.exe`. No installation and no
administrator rights are needed. A graphics adapter with Direct3D 12 or Vulkan is recommended.

## What it does

- 2D viewing, linked MPR, MIP / MinIP and 3D surfaces; experimental windows for path-traced volume
  rendering, vessel analysis and virtual endoscopy.

- Compressed images: JPEG-LS and JPEG 2000 Part 1 (monochrome and color, pictures and clips), color
  JPEG Baseline and RLE Lossless. JPEG-LS `.81` and JPEG 2000 `.91` are shown in 2D only.
- Clips in JPEG-LS and JPEG 2000 decode the next frames ahead of time.
- *Settings › About › Check for Updates…* installs later versions after your confirmation. The program
  is otherwise offline.

## Please know

The program has no Windows code signing certificate, so Windows may warn at the first start. Compare
the ZIP with `SHA256SUMS.txt`. The `.update.txt` files are for the updater.

All tests used synthetic data. The package was tested on the development computer and on a GitHub
Windows runner whose Visual C++ runtime had been taken out; a test on a freshly installed Windows has
not been done yet. More in
[Known Limitations](https://github.com/teo46ai/LeanDicom/blob/main/docs/KNOWN_LIMITATIONS.md).
