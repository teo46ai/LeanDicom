"""Synthetic Enhanced CT and MR objects of phase 14C, written with pydicom (no code of the reader).

    python tools/14c/enhanced.py samples OUT_FOLDER
    python tools/14c/enhanced.py bench   OUT_FOLDER SIDE SLICES PHASES enhanced|classic [native|j2k]
    python tools/14c/enhanced.py verify  FOLDER

The pictures are formulas; names, dates and UIDs are invented. OUT_FOLDER must not exist. Every
frame of `samples` carries its slice and its group in three gray blocks at the top (base 20: slice,
slice / 20, group; 20 HU a step from -160 HU), so that a picture on screen says itself which frame it
is. The two color objects carry the same digits as colors (`digit_color`). `verify` reads the files back with pydicom only, applies the calibration of every frame and
compares block, position and group.
"""
import json
import pathlib
import random
import sys

import numpy as np
import pydicom
from pydicom.dataset import Dataset, FileMetaDataset
from pydicom.encaps import encapsulate, encapsulate_extended
from pydicom.sequence import Sequence
from pydicom.tag import Tag

ROOT = "1.2.826.0.1.3680043.10.999.143"
NATIVE, RLE, J2K = "1.2.840.10008.1.2.1", "1.2.840.10008.1.2.5", "1.2.840.10008.1.2.4.90"
JPEG = "1.2.840.10008.1.2.4.50"
ECT, EMR = "1.2.840.10008.5.1.4.1.1.2.1", "1.2.840.10008.5.1.4.1.1.4.1"
CT = "1.2.840.10008.5.1.4.1.1.2"
EMR_COLOR = "1.2.840.10008.5.1.4.1.1.4.3"
TEMPORAL, IN_STACK, STACK = 0x00209128, 0x00209057, 0x00209056
ECHO, B_VALUE, DIRECTION = 0x00189082, 0x00189087, 0x00189089
FRAME_CONTENT, DIFFUSION, MR_ECHO = 0x00209111, 0x00189117, 0x00189114
AXIAL = [1, 0, 0, 0, 1, 0]


def item(**values):
    d = Dataset()
    for k, v in values.items():
        setattr(d, k, v)
    return d


def picture(side, k, group, slices, enhance=0.0):
    """HU, even numbers: a body with bones and a vessel whose density depends on the group."""
    y, x = np.mgrid[:side, :side].astype(np.float32)
    u, v = (x - side / 2) / side, (y - side * 0.55) / side
    t = k / max(slices - 1, 1)
    out = np.full((side, side), -1000, np.float32)
    r = (u / 0.42) ** 2 + (v / 0.36) ** 2
    out[r < 1] = 40
    out[(r < 1) & (r > 0.9)] = -90
    out += np.where(r < 1, np.random.default_rng(1000 + k).normal(0, 9, out.shape), 0)
    for cx, cy, rad, hu in ((0, 0.24, 0.07, 700), (-0.3, 0, 0.03, 600), (0.3, 0, 0.03, 600),
                            (0.12 * np.sin(6 * t), -0.1 + 0.1 * t, 0.045, 60 + enhance),
                            (0.15, 0.08, 0.06 * np.sin(3.1 * t) + 0.01, 70 + enhance / 3)):
        out[(u - cx) ** 2 + (v - cy) ** 2 < rad ** 2] = hu
    block = side // 8
    out[:block] = -1000
    for d, digit in enumerate((k % 20, k // 20, group)):
        out[:block, 2 * d * block:(2 * d + 1) * block] = -160 + 20 * digit
    return (2 * np.rint(np.clip(out, -1000, 2000) / 2)).astype(np.int32)


def header(sop, number, name, side, modality):
    d = Dataset()
    d.SOPClassUID = sop
    d.PatientName, d.PatientID = "SYNTHETIC^ENHANCED", "SYN-14C"
    d.StudyInstanceUID = f"{ROOT}.1"
    d.SeriesInstanceUID = f"{ROOT}.1.{number}"
    d.StudyDate, d.StudyTime, d.Modality = "20260102", "100000", modality
    d.SeriesNumber, d.SeriesDescription, d.InstanceNumber = number, name, 1
    d.Manufacturer = "Synthetic"
    d.Rows = d.Columns = side
    d.SamplesPerPixel, d.PhotometricInterpretation = 1, "MONOCHROME2"
    d.BitsAllocated, d.BitsStored, d.HighBit, d.PixelRepresentation = 16, 16, 15, 0
    return d


def save(path, d, arrays, ts, offsets="basic"):
    meta = FileMetaDataset()
    meta.MediaStorageSOPClassUID, meta.MediaStorageSOPInstanceUID = d.SOPClassUID, d.SOPInstanceUID
    meta.TransferSyntaxUID = ts
    d.file_meta = meta
    if ts == NATIVE:
        d.PixelData = b"".join(a.astype("<u2").tobytes() for a in arrays)
    else:
        if isinstance(arrays[0], bytes):
            frames = arrays
        elif ts == RLE:
            from pydicom.pixels.encoders import RLELosslessEncoder
            frames = [RLELosslessEncoder.encode(a.astype("<u2"), rows=a.shape[0], columns=a.shape[1], samples_per_pixel=1,
                                                bits_allocated=16, bits_stored=16, pixel_representation=0,
                                                photometric_interpretation="MONOCHROME2", number_of_frames=1) for a in arrays]
        else:
            from openjpeg.utils import encode_array
            frames = [encode_array(a.astype("<u2"), bits_stored=16, codec_format=0) for a in arrays]
        frames = [f + b"\0" * (len(f) % 2) for f in frames]
        if offsets == "extended":
            d.PixelData, d.ExtendedOffsetTable, d.ExtendedOffsetTableLengths = encapsulate_extended(frames)
        else:
            d.PixelData = encapsulate(frames, has_bot=offsets == "basic",
                                      fragments_per_frame=3 if offsets == "fragments" else 1)
        d["PixelData"].is_undefined_length = True
        d["PixelData"].VR = "OB"
    path.parent.mkdir(parents=True, exist_ok=True)
    d.save_as(path, enforce_file_format=True, implicit_vr=False, little_endian=True)


def dimensions(d, pointers):
    uid = f"{ROOT}.9.{d.SeriesNumber}"
    d.DimensionOrganizationSequence = Sequence([item(DimensionOrganizationUID=uid)])
    out = []
    for pointer, group in pointers:
        i = item(DimensionOrganizationUID=uid, DimensionIndexPointer=Tag(pointer))
        if group:
            i.FunctionalGroupPointer = Tag(group)
        if pointer >> 16 & 1:
            i.DimensionIndexPrivateCreator = "SYNTHETIC"
        out.append(i)
    d.DimensionIndexSequence = Sequence(out)


def functional(f, kind):
    """The per-frame item of one frame description."""
    g = Dataset()
    content = item(StackID=str(f.get("stack", 1)), InStackPositionNumber=f["k"] + 1, DimensionIndexValues=f["index"],
                   FrameAcquisitionNumber=1)
    if "phase" in f:
        content.TemporalPositionIndex = f["phase"] + 1
    if "ms" in f:
        s = 36000 + f["ms"] / 1000
        content.FrameAcquisitionDateTime = f"20260102{int(s // 3600):02}{int(s // 60 % 60):02}{s % 60:06.3f}"
    g.FrameContentSequence = Sequence([content])
    g.PlanePositionSequence = Sequence([item(ImagePositionPatient=list(f["at"]))])
    if "orientation" in f:
        g.PlaneOrientationSequence = Sequence([item(ImageOrientationPatient=f["orientation"])])
    g.PixelValueTransformationSequence = Sequence([
        item(RescaleIntercept=f["intercept"], RescaleSlope=f["slope"], RescaleType="HU" if kind == ECT else "US")])
    g.FrameVOILUTSequence = Sequence([item(WindowCenter=40, WindowWidth=400)])
    if "te" in f:
        g.MREchoSequence = Sequence([item(EffectiveEchoTime=f["te"])])
    if "b" in f:
        diffusion = item(DiffusionBValue=f["b"], DiffusionDirectionality="DIRECTIONAL" if "dir" in f else "NONE")
        if "dir" in f:
            diffusion.DiffusionGradientDirectionSequence = Sequence([item(DiffusionGradientOrientation=f["dir"])])
        g.MRDiffusionSequence = Sequence([diffusion])
    if "type" in f:
        t = item(FrameType=f["type"], PixelPresentation="MONOCHROME", VolumetricProperties="VOLUME", VolumeBasedCalculationTechnique="NONE")
        setattr(g, "MRImageFrameTypeSequence" if kind == EMR else "CTImageFrameTypeSequence", Sequence([t]))
    if "private" in f:
        block = g.private_block(0x0099, "SYNTHETIC", create=True)
        block.add_new(1, "US", f["private"])
    if "kv" in f:
        g.CTXRayDetailsSequence = Sequence([item(KVP=f["kv"])])
        g.CTExposureSequence = Sequence([item(XRayTubeCurrentInmA=f["ma"], ExposureTimeInms=500.0)])
    return g


def enhanced(path, kind, number, name, side, frames, pointers, ts=NATIVE, offsets="basic", shared_position=False, uid=0, part=None,
             per_frame_measures=None):
    d = header(kind, number, name, side, "CT" if kind == ECT else "MR")
    d.SOPInstanceUID = f"{ROOT}.1.{number}.{uid + 1}"
    d.ImageType = ["ORIGINAL", "PRIMARY", "VOLUME", "NONE"]
    d.FrameOfReferenceUID = f"{ROOT}.7"
    d.NumberOfFrames = len(frames)
    dimensions(d, pointers)
    shared = Dataset()
    shared.PixelMeasuresSequence = Sequence([item(PixelSpacing=[320 / side] * 2, SliceThickness=2.5, SpacingBetweenSlices=2.5)])
    if not any("orientation" in f for f in frames):
        shared.PlaneOrientationSequence = Sequence([item(ImageOrientationPatient=AXIAL)])
    if shared_position:
        shared.PlanePositionSequence = Sequence([item(ImagePositionPatient=[-160, -160, 999])])
    d.SharedFunctionalGroupsSequence = Sequence([shared])
    d.PerFrameFunctionalGroupsSequence = Sequence([functional(f, kind) for f in frames])
    if part:
        d.ConcatenationUID, d.SOPInstanceUIDOfConcatenationSource = f"{ROOT}.8.{number}", f"{ROOT}.8.{number}.0"
        d.InConcatenationNumber, d.ConcatenationFrameOffsetNumber, d.InConcatenationTotalNumber = part
    stored = [((f["hu"] - f["intercept"]) / f["slope"]).round().astype(np.int64) for f in frames]
    assert all(((s >= 0) & (s < 65536)).all() for s in stored)
    save(path, d, stored, ts, offsets)


def cell(side, k, slices, group, enhance=0.0, **more):
    """One frame. The calibration depends on the frame: slope 1 or 2 and another intercept."""
    slope = 1 + (k + group) % 2
    return dict(k=k, group=group, at=(-160.0, -160.0, 100 - 2.5 * k), hu=picture(side, k, group, slices, enhance),
                slope=slope, intercept=-1024 - 2 * ((3 * k + group) % 5), **more)


def classic(folder, number, name, side, slices, group, enhance):
    for k in range(slices):
        f = cell(side, k, slices, group, enhance)
        d = header(CT, number, name, side, "CT")
        d.SOPInstanceUID = f"{ROOT}.1.{number}.{k + 1}"
        d.ImageType, d.FrameOfReferenceUID = ["ORIGINAL", "PRIMARY", "AXIAL"], f"{ROOT}.7"
        d.InstanceNumber = slices - k
        d.ImagePositionPatient, d.ImageOrientationPatient = list(f["at"]), AXIAL
        d.PixelSpacing, d.SliceThickness = [320 / side] * 2, 2.5
        d.RescaleIntercept, d.RescaleSlope, d.RescaleType = f["intercept"], f["slope"], "HU"
        d.WindowCenter, d.WindowWidth, d.KVP = 40, 400, 120
        save(folder / f"{slices - k:04}.dcm", d, [(f["hu"] - f["intercept"]) // f["slope"]], NATIVE)


def digit_color(digit):
    """Three channels that cannot be exchanged or converted once more without notice."""
    return 60 + 8 * digit, 200 - 8 * digit, 30


def color_picture(side, k, group, slices):
    """A color map over the gray picture; not symmetric, with the digits as flat color blocks."""
    hu = picture(side, k, group, slices, 200).astype(np.float32)
    g = np.clip((hu + 160) / 900, 0, 1)
    y, x = np.mgrid[:side, :side] / side
    out = np.stack([255 * g, 255 * g * (1 - x), 255 * g * y], -1)
    block = side // 8
    out[:block] = 0
    for d, digit in enumerate((k % 20, k // 20, group)):
        out[:block, 2 * d * block:(2 * d + 1) * block] = digit_color(digit)
    return np.rint(out).astype(np.uint8)


def color_map(path, number, name, side, frames, pointers, ts, marked):
    """Enhanced MR Color. `marked` is the Pixel Presentation of the frame groups."""
    d = header(EMR_COLOR, number, name, side, "MR")
    d.SOPInstanceUID = f"{ROOT}.1.{number}.1"
    d.ImageType, d.PixelPresentation = ["DERIVED", "PRIMARY", "VOLUME", "NONE"], "TRUE_COLOR"
    d.FrameOfReferenceUID, d.NumberOfFrames = f"{ROOT}.7", len(frames)
    d.SamplesPerPixel, d.PlanarConfiguration = 3, 0
    d.BitsAllocated, d.BitsStored, d.HighBit = 8, 8, 7
    dimensions(d, pointers)
    d.SharedFunctionalGroupsSequence = Sequence([item(
        PixelMeasuresSequence=Sequence([item(PixelSpacing=[320 / side] * 2, SliceThickness=2.5, SpacingBetweenSlices=2.5)]),
        PlaneOrientationSequence=Sequence([item(ImageOrientationPatient=AXIAL)]),
        MRImageFrameTypeSequence=Sequence([item(FrameType=list(d.ImageType), PixelPresentation=marked,
                                                VolumetricProperties="VOLUME", VolumeBasedCalculationTechnique="NONE")]))])
    groups = []
    for f in frames:
        content = item(StackID="1", InStackPositionNumber=f["k"] + 1, DimensionIndexValues=f["index"], FrameAcquisitionNumber=1)
        if "phase" in f:
            content.TemporalPositionIndex = f["phase"] + 1
        groups.append(item(FrameContentSequence=Sequence([content]),
                           PlanePositionSequence=Sequence([item(ImagePositionPatient=list(f["at"]))])))
    d.PerFrameFunctionalGroupsSequence = Sequence(groups)
    if ts == JPEG:
        import io

        from PIL import Image
        d.PhotometricInterpretation = "YBR_FULL_422"
        d.LossyImageCompression, d.LossyImageCompressionRatio, d.LossyImageCompressionMethod = "01", "10", "ISO_10918_1"
        parts = []
        for f in frames:
            out = io.BytesIO()
            Image.fromarray(f["rgb"]).save(out, "JPEG", quality=90, subsampling=2)
            parts.append(out.getvalue())
    else:
        from pydicom.pixels.encoders import RLELosslessEncoder
        d.PhotometricInterpretation = "RGB"
        parts = [RLELosslessEncoder.encode(f["rgb"], rows=side, columns=side, samples_per_pixel=3, bits_allocated=8,
                                           bits_stored=8, pixel_representation=0, photometric_interpretation="RGB",
                                           planar_configuration=0, number_of_frames=1) for f in frames]
    save(path, d, parts, ts, "empty" if ts == JPEG else "basic")


ENHANCE = [0, 260, 160, 80, 40, 20, 10, 4]


def phases(side, slices, count, seed=1, **more):
    frames = [cell(side, k, slices, p, ENHANCE[p % 8], phase=p, ms=p * 20000 + k * 100, index=[p + 1, k + 1], kv=120.0,
                   ma=200.0 + 10 * p, **more) for p in range(count) for k in range(slices)]
    random.Random(seed).shuffle(frames)
    return frames


TIME = [(TEMPORAL, FRAME_CONTENT), (IN_STACK, FRAME_CONTENT)]


def samples(out):
    side = 256
    ct = phases(side, 30, 4)
    enhanced(out / "01-ct-phases" / "a.dcm", ECT, 1, "CT four phases", side, ct, TIME)
    classic(out / "02-classic-twin", 2, "Classic twin of phase 2", side, 30, 1, ENHANCE[1])
    echo = [cell(side, k, 20, e, 200 - 120 * e, te=[12.0, 90.0][e], index=[e + 1, k + 1]) for k in range(20) for e in range(2)]
    enhanced(out / "03-mr-echoes" / "a.dcm", EMR, 3, "MR two echoes", side, echo, [(ECHO, MR_ECHO), (IN_STACK, FRAME_CONTENT)])
    dwi = []
    kinds = [dict(b=0.0)] + [dict(b=1000.0, dir=v) for v in ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0])]
    for g, more in enumerate(kinds):
        for k in range(16):
            if (g, k) != (2, 7):  # the second direction has no slice 8
                dwi.append(cell(side, k, 16, g, 200 - 40 * g, index=[1 + (g > 0), max(g, 1), k + 1],
                                type=["ORIGINAL", "PRIMARY", "DIFFUSION", "NONE"], **more))
    dwi += [cell(side, k, 16, 4, 300, index=[3, 1, k + 1], type=["DERIVED", "PRIMARY", "DIFFUSION", "ADC"]) for k in range(16)]
    random.Random(3).shuffle(dwi)
    enhanced(out / "04-mr-diffusion" / "a.dcm", EMR, 4, "MR diffusion", side, dwi,
             [(B_VALUE, DIFFUSION), (DIRECTION, 0x00189076), (IN_STACK, FRAME_CONTENT)])
    for k in range(20):
        f = cell(side, k, 20, 0, index=[k + 1])
        enhanced(out / "05-single-frames" / f"{20 - k:03}.dcm", ECT, 5, "CT one frame per file", side, [f], [(IN_STACK, FRAME_CONTENT)], uid=k)
    enhanced(out / "06-j2k" / "a.dcm", ECT, 6, "CT phases JPEG 2000", side, phases(side, 20, 3, 6), TIME, J2K, "extended")
    enhanced(out / "07-rle" / "a.dcm", ECT, 7, "CT phases RLE", side, phases(side, 20, 3, 7), TIME, RLE, "empty")
    odd = [cell(side, k, 12, g, private=5 * g + 1, index=[g + 1, k + 1]) for g in range(2) for k in range(12)]
    enhanced(out / "08-unknown-dimension" / "a.dcm", ECT, 8, "CT unknown dimension", side, odd, [(0x00991001, None), (IN_STACK, FRAME_CONTENT)])
    enhanced(out / "09-conflict" / "a.dcm", ECT, 9, "CT conflicting position", side,
             [cell(side, k, 6, 0, index=[k + 1]) for k in range(6)], [(IN_STACK, FRAME_CONTENT)], shared_position=True)
    for number, name, skip in ((10, "CT three parts", None), (11, "CT part missing", 1)):
        whole = [cell(side, k, 18, 0, index=[k + 1]) for k in range(18)]
        for p in range(3):
            if p != skip:
                enhanced(out / f"{number}-parts" / f"{3 - p}.dcm", ECT, number, name, side, whole[6 * p:6 * p + 6],
                         [(IN_STACK, FRAME_CONTENT)], uid=p, part=(p + 1, 6 * p, 3))
    enhanced(out / "12-out-of-scope" / "a.dcm", EMR_COLOR, 12, "Enhanced MR Color", side,
             [cell(side, k, 4, 0, index=[k + 1]) for k in range(4)], [(IN_STACK, FRAME_CONTENT)])
    planes = []
    for s, (o, at) in enumerate(((AXIAL, lambda k: (-160.0, -160.0, 100 - 10 * k)),
                                 ([0, 1, 0, 0, 0, -1], lambda k: (-60.0 + 10 * k, -160.0, 160.0)))):
        for k in range(12):
            f = cell(side, k, 12, s, stack=s + 1, orientation=o, index=[s + 1, k + 1])
            planes.append({**f, "at": at(k)})
    enhanced(out / "13-two-stacks" / "a.dcm", EMR, 13, "MR two stacks", side, planes, [(STACK, FRAME_CONTENT), (IN_STACK, FRAME_CONTENT)])
    maps = [dict(k=k, phase=p, at=(-160.0, -160.0, 100 - 2.5 * k), index=[p + 1, k + 1], rgb=color_picture(side, k, p, 24))
            for p in range(2) for k in range(24)]
    random.Random(14).shuffle(maps)
    color_map(out / "14-color-jpeg" / "a.dcm", 14, "MR color JPEG", side, maps, TIME, JPEG, "MONOCHROME")
    plain = [dict(k=k, at=(-160.0, -160.0, 100 - 2.5 * k), index=[k + 1], rgb=color_picture(side, k, 0, 12)) for k in range(12)]
    color_map(out / "15-color-rle" / "a.dcm", 15, "MR color RLE", side, plain, [(IN_STACK, FRAME_CONTENT)], RLE, "TRUE_COLOR")


def bench(out, side, slices, count, form, coding="native"):
    if form == "classic":
        for p in range(count):
            classic(out, p + 1, f"Classic {p + 1}", side, slices, p, ENHANCE[p % 8])
        return
    enhanced(out / "a.dcm", ECT, 1, f"Enhanced {slices} x {count}", side, phases(side, slices, count), TIME,
             {"native": NATIVE, "j2k": J2K}[coding])


def verify(folder):
    """Every frame of every readable object: the blocks say what the header says."""
    seen, wrong = 0, []
    for path in sorted(folder.rglob("*.dcm")):
        d = pydicom.dcmread(path)
        if "PerFrameFunctionalGroupsSequence" not in d:
            continue
        side = d.Rows
        block = side // 8
        if d.file_meta.TransferSyntaxUID == J2K:
            from openjpeg.utils import decode
            from pydicom.encaps import generate_frames
            pixels = np.stack([decode(b) for b in generate_frames(d.PixelData, number_of_frames=int(d.NumberOfFrames),
                               extended_offsets=(d.ExtendedOffsetTable, d.ExtendedOffsetTableLengths))])
        else:
            pixels = d.pixel_array.reshape(-1, side, side, d.SamplesPerPixel)
            if d.SamplesPerPixel == 3 and "YBR" in d.PhotometricInterpretation:
                from pydicom.pixels import pixel_array
                pixels = pixel_array(path)
            if d.SamplesPerPixel == 1:
                pixels = pixels[..., 0]
        for i, g in enumerate(d.PerFrameFunctionalGroupsSequence):
            at = [(block // 2, 2 * n * block + block // 2) for n in range(3)]
            if d.SamplesPerPixel == 3:
                digits = [round((int(pixels[i][a][0]) - 60) / 8) for a in at]
                if any(abs(int(v) - w) > 3 for a, n in zip(at, digits) for v, w in zip(pixels[i][a], digit_color(n))):
                    wrong.append((path.parent.name, i, "color"))
            else:
                t = g.PixelValueTransformationSequence[0]
                hu = pixels[i].astype(float) * float(t.RescaleSlope) + float(t.RescaleIntercept)
                digits = [round((hu[a] + 160) / 20) for a in at]
            content = g.FrameContentSequence[0]
            seen += 1
            ok = digits[0] + 20 * digits[1] == content.InStackPositionNumber - 1
            if "TemporalPositionIndex" in content:
                ok &= digits[2] == content.TemporalPositionIndex - 1
            if not ok:
                wrong.append((path.parent.name, i))
    print(json.dumps({"frames": seen, "wrong": wrong}))
    return not wrong


def main():
    command, folder = sys.argv[1], pathlib.Path(sys.argv[2])
    if command == "verify":
        sys.exit(not verify(folder))
    folder.mkdir(parents=True)
    if command == "samples":
        samples(folder)
    else:
        side, slices, count = map(int, sys.argv[3:6])
        bench(folder, side, slices, count, *sys.argv[6:8])


if __name__ == "__main__":
    main()
