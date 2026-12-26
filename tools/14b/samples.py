"""Synthetic DICOM samples of phase 14B, every compressed series next to its Native twin.

    python tools/14b/samples.py samples OUT_FOLDER [FOLDER_WITH_PYJPEGLS]
    python tools/14b/samples.py bench   OUT_FOLDER [FOLDER_WITH_PYJPEGLS]

Encoders: CharLS (pyjpegls) and OpenJPEG (pylibjpeg-openjpeg). Files are written with pydicom. The
pictures are formulas; the names, dates and UIDs are invented. OUT_FOLDER must not exist.

`samples`: study 1 with single gray images, a 40-slice volume, color images and clips; series 2k+1
is the Native twin, 2k+2 to 2k+4 are compressed (see SERIES.txt). `bench`: 512² and 1024² clips of
120 frames and a 512² × 300 volume.
"""
import pathlib
import sys
from concurrent.futures import ProcessPoolExecutor

import numpy as np
from pydicom.dataset import Dataset, FileMetaDataset
from pydicom.encaps import encapsulate

sys.path[:0] = sys.argv[3:4]
import jpeg_ls  # noqa: E402
from openjpeg.utils import decode, encode_array  # noqa: E402

ROOT = "1.2.826.0.1.3680043.10.999.14"
NATIVE, JLS, NEAR, J2K, J2KL = ("1.2.840.10008.1.2.1", "1.2.840.10008.1.2.4.80", "1.2.840.10008.1.2.4.81",
                                "1.2.840.10008.1.2.4.90", "1.2.840.10008.1.2.4.91")
NAMES = {NATIVE: "Native", JLS: "JPEG-LS .80", NEAR: "JPEG-LS .81", J2K: "JPEG 2000 .90", J2KL: "JPEG 2000 .91"}
CT, MR, SC, XA = "1.2.840.10008.5.1.4.1.1.2", "1.2.840.10008.5.1.4.1.1.4", "1.2.840.10008.5.1.4.1.1.7", "1.2.840.10008.5.1.4.1.1.12.1"
US_MF = "1.2.840.10008.5.1.4.1.1.3.1"
MODALITY = {CT: "CT", MR: "MR", SC: "OT", XA: "XA", US_MF: "US"}


def body(n, k, slices, size=None):
    """A CT-like phantom in HU: skin, soft tissue with fine texture, bones, a vessel that wanders."""
    size = size or n
    y, x = np.mgrid[:n, :size].astype(np.float32)
    u, v = (x - size / 2) / size, (y - n / 2) / n
    t = k / max(slices - 1, 1)
    out = np.full((n, size), -1000, np.float32)
    r = (u / 0.42) ** 2 + (v / 0.32) ** 2
    out[r < 1] = 40
    out[(r < 1) & (r > 0.9)] = -90
    rng = np.random.default_rng(1000 + k)
    out += np.where(r < 1, rng.normal(0, 12, out.shape), rng.normal(0, 4, out.shape)).astype(np.float32)
    for cx, cy, rad, hu in ((0, 0.2, 0.06, 900), (-0.3, 0, 0.03, 700), (0.3, 0, 0.03, 700),
                            (0.12 * np.sin(6 * t), -0.1 + 0.1 * t, 0.035, 320), (0.1, 0.05, 0.05 * np.sin(3.1 * t) + 0.005, 110)):
        out[(u - cx) ** 2 + (v - cy) ** 2 < rad ** 2] = hu
    return np.clip(np.rint(out), -1024, 3071).astype(np.int32)


def color(w, h, f):
    y, x = np.mgrid[:h, :w]
    g = (x * 7 + y * 13 + (x // 6) * (y // 5) + f * 2) % 97 + 20
    v = np.stack([g] * 3, 2)
    v[: h // 10] = np.stack([x * 255 // (w - 1), 255 - x * 255 // (w - 1), x * 8 // w * 36], 2)[: h // 10]
    flow = (x > w * 2 // 5) & (x < w * 3 // 5) & (y > h * 3 // 10) & (y < h * 6 // 10)
    speed = 40 + (x + 2 * y + 5 * f) * 3 % 200
    red = x < w * 2 // 5 + (f * 3 + y // 3) % (w // 5)
    v[flow & red] = np.stack([speed * 0 + 255, speed, speed * 0], 2)[flow & red]
    v[flow & ~red] = np.stack([speed * 0, speed // 2, speed * 0 + 255], 2)[flow & ~red]
    v[-h // 6:][(np.abs(x - (f * w // 40 + w // 3) % w) < 3)[-h // 6:]] = (0, 255, 0)
    return v.astype(np.uint8)


def pack(a, bits, uid):
    """One frame as the bytes of `uid`."""
    kind = "i" if a.dtype.kind == "i" and a.min() < 0 else "u"
    wide = a.astype(f"{kind}{1 if bits == 8 else 2}")
    if uid in (JLS, NEAR):
        codes = (a & ((1 << bits) - 1)).astype(f"u{1 if bits == 8 else 2}")
        return bytes(jpeg_ls.encode_array(codes, 2 if uid == NEAR else 0, 2 if a.ndim == 3 else None))
    if uid in (J2K, J2KL):
        more = {"photometric_interpretation": 1, "use_mct": True} if a.ndim == 3 else {}
        if uid == J2KL:
            more["compression_ratios"] = [8]
        return bytes(encode_array(wide, bits_stored=bits, **more))
    return wide.tobytes()


def write(path, uid, sop, series, frames, bits, *, signed=False, number=1, slices=1, mono="MONOCHROME2", ms=40):
    """`frames`: finished bytes of `uid` and the shape of a frame."""
    data, shape = frames
    d = Dataset()
    d.file_meta = FileMetaDataset()
    d.file_meta.TransferSyntaxUID = uid
    d.file_meta.MediaStorageSOPClassUID = d.SOPClassUID = sop
    d.file_meta.MediaStorageSOPInstanceUID = d.SOPInstanceUID = f"{ROOT}.{series}.{number}"
    d.StudyInstanceUID, d.SeriesInstanceUID = f"{ROOT}", f"{ROOT}.{series}"
    d.PatientName, d.PatientID, d.StudyDate, d.StudyDescription = "Synthetic^Phantom", "SYN-14B", "20260101", "Codec samples"
    d.Modality, d.SeriesNumber, d.InstanceNumber = MODALITY[sop], series, number
    d.SeriesDescription = NAMES[uid]
    d.Rows, d.Columns = shape[:2]
    d.SamplesPerPixel = 3 if len(shape) == 3 else 1
    alloc = 8 if bits == 8 else 16
    d.BitsAllocated, d.BitsStored, d.HighBit, d.PixelRepresentation = alloc, bits, bits - 1, int(signed)
    d.PhotometricInterpretation = {J2K: "YBR_RCT", J2KL: "YBR_ICT"}.get(uid, "RGB") if len(shape) == 3 else mono
    if len(shape) == 3:
        d.PlanarConfiguration = 0
    if sop in (CT, MR):
        d.FrameOfReferenceUID, d.PixelSpacing, d.SliceThickness = f"{ROOT}.9", [360 / shape[1]] * 2, 1.5
        d.ImageOrientationPatient = [1, 0, 0, 0, 1, 0]
        d.ImagePositionPatient = [-180, -180, 1.5 * number]
        d.WindowCenter, d.WindowWidth = 50, 400
        if sop == CT:
            d.RescaleIntercept, d.RescaleSlope = (0 if signed else -1024), 1
    if len(data) > 1:
        d.NumberOfFrames, d.FrameTime, d.FrameIncrementPointer = len(data), ms, 0x00181063
    if uid == NATIVE:
        d.PixelData = b"".join(data)
        d.PixelData += b"\0" * (len(d.PixelData) % 2)
    else:
        d.PixelData = encapsulate(data, has_bot=series % 2 == 0)
        d["PixelData"].is_undefined_length = True
        if uid in (NEAR, J2KL):
            d.LossyImageCompression = "01"
    d["PixelData"].VR = "OW" if uid == NATIVE and alloc == 16 else "OB"
    d.save_as(path, enforce_file_format=True)


# Processes, not threads: the encoder library is not safe to call from several threads.
def main():
    kind, out = sys.argv[1], pathlib.Path(sys.argv[2])
    out.mkdir(parents=True)
    pool, lines, series = ProcessPoolExecutor(6), [], 0

    def group(name, sop, pictures, bits, uids, *, clip=False, **more):
        nonlocal series
        while series % 4:
            series += 1
        for uid in uids:
            series += 1
            data = list(pool.map(pack, pictures, [bits] * len(pictures), [uid] * len(pictures), chunksize=4))
            shape, folder = pictures[0].shape, out / f"S{series:02}"
            folder.mkdir()
            sets = [data] if clip else [[d] for d in data]
            for i, d in enumerate(sets):
                write(folder / f"{i + 1:04}.dcm", uid, sop, series, (d, shape), bits, number=i + 1, slices=len(sets), **more)
            raw = sum(p.size * (1 if bits == 8 else 2) for p in pictures)
            size = sum(map(len, data))
            line = f"series {series:2}  {NAMES[uid]:14}  {name}  {size / 1e6:.2f} MB ({raw / size:.2f}:1)"
            if uid == J2KL:
                line += f"  largest error {max(int(np.abs(np.asarray(decode(d)).astype(int) - p).max()) for d, p in zip(data[:3], pictures))}"
            lines.append(line)
            print(line, flush=True)

    if kind == "samples":
        hu = [body(256, k, 40) for k in range(40)]
        group("CT 256², 40 slices, 12 bit signed", CT, hu, 12, (NATIVE, JLS, J2K), signed=True)
        group("CT 256², 12 bit unsigned", CT, [h + 1024 for h in hu[18:21]], 12, (NATIVE, JLS, NEAR, J2KL))
        group("MR 16 bit, MONOCHROME1", MR, [(h + 1024) * 15 for h in hu[20:21]], 16, (NATIVE, JLS, J2K), mono="MONOCHROME1")
        group("SC RGB 321 × 201", SC, [color(321, 201, 3)], 8, (NATIVE, JLS, J2K, J2KL))
        group("US RGB clip, 24 frames", US_MF, [color(320, 240, f) for f in range(24)], 8, (NATIVE, JLS, J2K, J2KL), clip=True)
        group("XA clip, 24 frames, 8 bit", XA, [((body(256, k, 24) + 1024) // 16).clip(0, 255) for k in range(24)], 8, (NATIVE, JLS, J2K), clip=True)
    else:
        hu = [body(512, k, 300) for k in range(300)]
        group("CT 512² × 300, 12 bit signed", CT, hu, 12, (NATIVE, JLS, J2K), signed=True)
        for n in (512, 1024):
            group(f"US RGB clip {n}², 120 frames", US_MF, [color(n, n, f) for f in range(120)], 8, (NATIVE, JLS, J2K), clip=True, ms=33)
        group("XA clip 1024², 120 frames, 8 bit", XA, [((body(1024, k, 120) + 1024) // 16).clip(0, 255) for k in range(120)], 8, (NATIVE, JLS, J2K), clip=True, ms=33)
    (out / "SERIES.txt").write_text("\n".join(lines) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
