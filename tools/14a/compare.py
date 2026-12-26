"""Compares the color decoders with independent engines on synthetic pictures.

    python tools/14a/compare.py WORKDIR PLANES_EXE DUMP_EXE

JPEG, component level (no color conversion anywhere): Pillow (libjpeg-turbo) and pylibjpeg-libjpeg
(T. Richter's own libjpeg, a separate code base) against `planes`. The streams are written by Pillow.
RLE, object level: pydicom's encoder and decoder against `dump_frames`.
These packages are only used here, by hand; the product and its tests do not need them.

Limits, set before the first run. A decoder may round each sample to either side (T.81 leaves the
transform to the implementation; IEEE 1180 class decoders differ by at most 1):
  full-size components (all of 4:4:4, luma of the others): at most 2 between two engines, mean < 0.1;
  subsampled chroma: other engines filter, this one repeats, so chroma is compared at 4:4:4 only and
  the filter difference is reported, not judged;
  RLE: exact.
"""

import io
import pathlib
import subprocess
import sys

import numpy as np
from PIL import Image, ImageFile

ImageFile.MAXBLOCK = 1 << 22  # The encoder needs its whole output in one buffer.


def picture(w, h, seed):
    rng = np.random.default_rng(seed)
    y, x = np.mgrid[0:h, 0:w]
    a = np.stack([x * 255 // max(w - 1, 1), y * 255 // max(h - 1, 1), (x + y) * 3 % 256], -1)
    a[(x // 9 + y // 7) % 5 == 0] = (255, 0, 0)
    a[(x // 9 + y // 7) % 5 == 2] = (0, 0, 255)
    a[(x // 9 + y // 7) % 5 == 3] = (128, 128, 128)
    noisy = (x // 16) % 3 == 1
    a[noisy] = (a[noisy] + rng.integers(-20, 20, (int(noisy.sum()), 3))).clip(0, 255)
    return a.astype(np.uint8)


def turbo(data):
    im = Image.open(io.BytesIO(data))
    im.draft("YCbCr", None)
    assert im.mode == "YCbCr"
    return np.asarray(im)


def richter(data, shape):
    import libjpeg

    # Colour transform off: the components as stored.
    out = libjpeg.decode(data, colour_transform=0)
    return np.asarray(out).reshape(shape)


def jpeg(work, exe):
    folder = work / "jpeg"
    folder.mkdir(parents=True, exist_ok=True)
    names = {0: "444", 1: "422", 2: "420"}
    cases = {}
    for sub, name in names.items():
        for w, h in [(1, 1), (8, 8), (15, 17), (16, 16), (17, 15), (33, 31), (640, 481)]:
            for q in (60, 90, 100):
                for rst in (0, 1, 5):
                    buf = io.BytesIO()
                    Image.fromarray(picture(w, h, w * h + q)).save(
                        buf, "JPEG", quality=q, subsampling=sub, restart_marker_blocks=rst,
                        optimize=bool(q == 90))
                    key = f"{name}_{w}x{h}_q{q}_r{rst}"
                    cases[key] = (sub, w, h, buf.getvalue())
                    (folder / f"{key}.jpg").write_bytes(buf.getvalue())
    out = subprocess.run([exe, folder], capture_output=True, text=True, check=True).stdout
    assert not out, out
    ok, stats = True, {}
    for key, (sub, w, h, data) in cases.items():
        ours = np.fromfile(folder / f"{key}.lean", np.uint8).reshape(h, w, 3).astype(int)
        for engine, theirs in (("turbo", turbo(data)), ("richter", richter(data, (h, w, 3)))):
            d = np.abs(ours - theirs.astype(int))
            judged = d if sub == 0 else d[..., :1]
            s = stats.setdefault((names[sub], engine), [0, 0.0, 0, 0.0])
            s[0], s[1] = max(s[0], int(judged.max())), max(s[1], float(judged.mean()))
            if sub:
                s[2], s[3] = max(s[2], int(d[..., 1:].max())), max(s[3], float(d[..., 1:].mean()))
            if judged.max() > 2 or judged.mean() >= 0.1:
                ok = False
                print("LIMIT", key, engine, judged.max(), judged.mean())
    for (name, engine), s in stats.items():
        print(f"jpeg {name} {engine}: max {s[0]} mean {s[1]:.4f}; chroma filter max {s[2]} mean {s[3]:.2f}")
    print("jpeg streams", len(cases))
    return ok


def rle(work, exe):
    import pydicom
    from pydicom.dataset import Dataset, FileMetaDataset
    from pydicom.uid import ExplicitVRLittleEndian, RLELossless

    folder = work / "rle"
    folder.mkdir(parents=True, exist_ok=True)
    want = {}
    for w, h in [(1, 1), (7, 9), (61, 45), (128, 129), (512, 384)]:
        for n in (1, 5):
            for planar in (0, 1) if n == 1 else (0,):
                px = np.stack([picture(w, h, 100 * f + w) for f in range(n)])
                ds = Dataset()
                ds.file_meta = FileMetaDataset()
                ds.file_meta.TransferSyntaxUID = ExplicitVRLittleEndian
                ds.SOPClassUID = "1.2.840.10008.5.1.4.1.1.7" + (".4" if n > 1 else "")
                ds.SOPInstanceUID = f"2.25.{w}{h}{n}{planar}"
                ds.StudyInstanceUID, ds.SeriesInstanceUID = "2.25.1", "2.25.2"
                ds.Modality = "OT"
                ds.Rows, ds.Columns, ds.SamplesPerPixel = h, w, 3
                ds.PhotometricInterpretation, ds.PlanarConfiguration = "RGB", 0
                ds.BitsAllocated, ds.BitsStored, ds.HighBit, ds.PixelRepresentation = 8, 8, 7, 0
                if n > 1:
                    ds.NumberOfFrames, ds.FrameTime = n, "40"
                    ds.FrameIncrementPointer = 0x00181063
                raw = px.tobytes()
                ds.PixelData = raw + b"\0" * (len(raw) % 2)
                ds["PixelData"].VR = "OB"
                ds.compress(RLELossless, encoding_plugin="pydicom")
                # An RLE stream is always by plane; the tag must not change what is read.
                ds.PlanarConfiguration = planar
                name = f"{w}x{h}_{n}_{planar}"
                pydicom.dcmwrite(folder / f"{name}.dcm", ds, enforce_file_format=True)
                back = pydicom.dcmread(folder / f"{name}.dcm").pixel_array
                assert np.array_equal(np.asarray(back).reshape(px.shape), px)
                want[name] = px
    out = subprocess.run([exe, folder], capture_output=True, text=True, check=True).stdout
    assert not out, out
    ok = True
    for name, px in want.items():
        same = np.array_equal(np.fromfile(folder / f"{name}.lean", np.uint8), px.ravel())
        ok &= same
        if not same:
            print("RLE DIFFERS", name)
    print("rle objects", len(want), "exact" if ok else "DIFFERENT")
    return ok


if __name__ == "__main__":
    work = pathlib.Path(sys.argv[1])
    a, b = jpeg(work, sys.argv[2]), rle(work, sys.argv[3])
    sys.exit(0 if a and b else 1)
