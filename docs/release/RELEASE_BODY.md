**For education, research, and software development. Not for clinical use.** Not clinically validated
and not a medical device; see DISCLAIMER.md in the package.

LeanDicom is a local DICOM viewer for Windows 10 and 11 (64 bit).

## Download

**[LeanDicom for Windows, portable (ZIP, 64 bit)](https://github.com/teo46ai/LeanDicom/releases/download/v0.3.0/LeanDicom-v0.3.0-windows-x86_64.zip)**

Unpack the whole ZIP into a folder of your own and start `LeanDicom.exe`. No installation and no
administrator rights are needed. From an earlier version: *Settings › About › Check for Updates…*. Your settings
are kept.

## New

- **Volumetry** (experimental): mark structures in CT and MR series and measure them. Brushes, a Smart Brush that
  stops at the border of the tissue, contours with interpolation, threshold, region growing, growing from a few
  seed strokes, cutting and morphology, with preview and undo; three linked directions and 3D.
- Volume, surface, diameters, statistics and the change between examinations.
- Project files; DICOM Segmentation and NIfTI open and save; STL, OBJ, PLY, CSV and JSON.
  [How to use it](https://github.com/teo46ai/LeanDicom/blob/main/docs/VOLUMETRY.md)
- Enhanced MR Color objects open in 2D. When a file cannot be shown, the message says why.

## Fixed and faster

- MPR opens again after its first upload to the graphics adapter has failed under Vulkan.
- Color JPEG Baseline pictures and folders with long DICOM headers are read faster.

## Please know

The program has no Windows code signing certificate, so Windows may warn at the first start. Compare
the ZIP with `SHA256SUMS.txt`. The `.update.txt` files are for the updater.

**A volume is only as good as the segmentation: check every slice.** Volumetry was judged on synthetic scenes and
seven cases of a public dataset. One click with Region Growing often fails, and small lung tumors need corrections by
hand. [Results, failures included](https://github.com/teo46ai/LeanDicom/blob/main/docs/VOLUMETRY_VALIDATION.md)

Enhanced MR was compared with pydicom on public test files of Canon, Philips and Siemens scanners. **No
Enhanced CT file of a real scanner has been tried.** The package was tested on the development computer;
a test on a freshly installed Windows has not been done. More in
[Known Limitations](https://github.com/teo46ai/LeanDicom/blob/main/docs/KNOWN_LIMITATIONS.md).
