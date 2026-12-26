"""Independent cross-check: reads a synthetic fixture with pydicom and writes key=value lines.
NOT a dependency of the product; called only during a test, with `py -3.12 -I`. Installs no package.
Usage: python -I pydicom_dump.py file.dcm
"""
import sys

import pydicom


def num(v):
    return ",".join(repr(float(x)) for x in v) if v is not None else ""


def main(path):
    ds = pydicom.dcmread(path)
    out = {
        "rows": int(ds.Rows),
        "columns": int(ds.Columns),
        "bits_allocated": int(ds.BitsAllocated),
        "bits_stored": int(ds.BitsStored),
        "pixel_representation": int(ds.PixelRepresentation),
        "photometric": str(ds.PhotometricInterpretation),
        "transfer_syntax": str(ds.file_meta.TransferSyntaxUID),
        "slope": repr(float(ds.RescaleSlope)) if "RescaleSlope" in ds else "",
        "intercept": repr(float(ds.RescaleIntercept)) if "RescaleIntercept" in ds else "",
        "pixel_spacing": num(ds.PixelSpacing) if "PixelSpacing" in ds else "",
        "iop": num(ds.ImageOrientationPatient) if "ImageOrientationPatient" in ds else "",
        "ipp": num(ds.ImagePositionPatient) if "ImagePositionPatient" in ds else "",
    }
    arr = ds.pixel_array
    out["pixels"] = ",".join(str(int(x)) for x in arr.reshape(-1))
    for k, v in out.items():
        print(f"{k}={v}")


if __name__ == "__main__":
    main(sys.argv[1])
