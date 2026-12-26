**For education, research, and software development. Not for clinical use.** Not clinically validated
and not a medical device; see DISCLAIMER.md in the package.

First Windows package of LeanDicom, a local DICOM viewer for Windows 10 and 11 (64 bit).

**To start:** download the `windows-x86_64.zip`, unpack all of it into a folder of your own and start
`LeanDicom.exe`. No installation, no administrator rights. A graphics adapter with Direct3D 12 or
Vulkan is needed.

- Compressed images: JPEG-LS and JPEG 2000 Part 1 (monochrome and color, pictures and clips), color
  JPEG Baseline and RLE Lossless. JPEG-LS `.81` and JPEG 2000 `.91` are shown in 2D only.
- *Settings › About › Check for Updates…* installs later versions after your confirmation. The program
  is otherwise offline.

The program has no Windows code signing certificate, so Windows may warn at the first start. Compare
the ZIP with `SHA256SUMS.txt`. The `.update.txt` files are for the updater.

All tests used synthetic data. Known limits: `docs/KNOWN_LIMITATIONS.md` in the source.
