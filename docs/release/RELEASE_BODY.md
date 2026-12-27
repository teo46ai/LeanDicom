**For education, research, and software development. Not for clinical use.** Not clinically validated
and not a medical device; see DISCLAIMER.md in the package.

LeanDicom is a local DICOM viewer for Windows 10 and 11 (64 bit).

## Download

**[LeanDicom for Windows, portable (ZIP, 64 bit)](https://github.com/teo46ai/LeanDicom/releases/download/v0.2.0/LeanDicom-v0.2.0-windows-x86_64.zip)**

Unpack the whole ZIP into a folder of your own and start `LeanDicom.exe`. No installation and no
administrator rights are needed. From 0.1.0: *Settings › About › Check for Updates…*. Your settings
are kept.

## New

- Enhanced CT and Enhanced MR: one file opens as one card, with its phases, echoes, b-values,
  directions, frame types and stacks as separate stacks. Monochrome; uncompressed, RLE Lossless,
  JPEG-LS and JPEG 2000.
- MPR, projections, 3D and the analysis windows use the group they were opened from.

## Fixed

- Opening an MPR or other second window could, rarely, end the program.
- RLE Lossless files with segments of odd length, as GDCM writes them, are read.
- Color JPEG Baseline pictures are labelled "Lossy JPEG".

## Please know

The program has no Windows code signing certificate, so Windows may warn at the first start. Compare
the ZIP with `SHA256SUMS.txt`. The `.update.txt` files are for the updater.

Enhanced MR was compared with pydicom on public test files of Canon, Philips and Siemens scanners. **No
Enhanced CT file of a real scanner has been tried.** The package was tested on the development computer;
a test on a freshly installed Windows has not been done. More in
[Known Limitations](https://github.com/teo46ai/LeanDicom/blob/main/docs/KNOWN_LIMITATIONS.md).
