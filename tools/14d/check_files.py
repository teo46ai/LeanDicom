"""Independent check of the exported files of `crates/lean-volumetry/tests/files.rs`.

Development only. Needs pydicom, highdicom, nibabel, SimpleITK and trimesh; nothing of LeanDicom is
used: grids and bodies are written down here once more.

    set LEAN_SEG_OUT=<folder>
    cargo test --release -p lean-volumetry --test files
    python tools/14d/check_files.py <folder>
"""

import csv
import json
import math
import sys
from pathlib import Path

import highdicom as hd
import nibabel as nib
import numpy as np
import pydicom
import SimpleITK as sitk
import trimesh

N = (70, 61, 23)
O = np.array([-81.25, -120.5, 712.75])


def grids():
    s, c = math.sin(0.35), math.cos(0.35)
    x = np.array([c, s, 0.0])
    y = np.array([-s * 0.9, c * 0.9, math.sqrt(19) / 10])
    z = np.cross(x, y)
    e = np.eye(3)
    k = np.arange(N[2])
    heights = np.concatenate([[0], np.cumsum([[1.0, 2.5, 1.5][i % 3] for i in range(N[2] - 1)])])
    return {
        "axial": (e[0], e[1], k[:, None] * 2.5 * e[2]),
        "turned": (x, y, k[:, None] * 2.5 * z),
        "mirrored": (x, y, k[:, None] * -2.5 * z),
        "tilted": (e[0], e[1], k[:, None] * 2.5 * (e[2] + 0.3 * e[1])),
        "uneven": (e[0], e[1], heights[:, None] * e[2]),
    }


def bodies():
    x, y, z = np.meshgrid(*[np.arange(n) for n in N], indexing="ij")
    a = (x + 2 * y + 3 * z < 90) & (x > 4) & (y > 7) & (z > 1)
    b = (x > 40) & (y > 30 + z) & (z > 3) & (z != 9)
    return a, b


def world(grid, index):
    x, y, up = grid
    i = np.asarray(index)
    return O + i[:, :1] * 0.8 * x + i[:, 1:2] * 0.7 * y + up[i[:, 2]]


def close(a, b, what, mm=2e-3):
    off = np.abs(np.asarray(a) - np.asarray(b)).max()
    assert off <= mm, f"{what}: {off}"


def dicom(folder, name, grid, frames):
    path = folder / f"{name}{'_frames' if frames else ''}.dcm"
    d = pydicom.dcmread(path)
    a, b = bodies()
    assert d.SOPClassUID == "1.2.840.10008.5.1.4.1.1.66.4" and str(d.PatientName) == "SYNTHETIC^ŞEKİL"
    pixels = d.pixel_array
    assert pixels.shape == (int(d.NumberOfFrames), N[1], N[0])
    seen = {1: np.zeros(N, bool), 2: np.zeros(N, bool)}
    corner = world(grid, [[0, 0, k] for k in range(N[2])])
    for p, f in zip(pixels, d.PerFrameFunctionalGroupsSequence):
        at = [float(v) for v in f.PlanePositionSequence[0].ImagePositionPatient]
        k = int(np.abs(corner - at).sum(axis=1).argmin())
        close(corner[k], at, f"{path.name} position")
        seen[f.SegmentIdentificationSequence[0].ReferencedSegmentNumber][:, :, k] = p.T.astype(bool)
        src = f.DerivationImageSequence[0].SourceImageSequence[0]
        if frames:
            assert src.ReferencedFrameNumber == k + 1
        else:
            assert src.ReferencedSOPInstanceUID == f"2.25.{3000 + k}" and "ReferencedFrameNumber" not in src
        assert f.FrameContentSequence[0].DimensionIndexValues[0] == f.SegmentIdentificationSequence[0].ReferencedSegmentNumber
    assert (seen[1] == a).all() and (seen[2] == b).all(), path.name
    g = d.SharedFunctionalGroupsSequence[0]
    close(g.PlaneOrientationSequence[0].ImageOrientationPatient, np.concatenate(grid[:2]), "directions", 1e-6)
    close(g.PixelMeasuresSequence[0].PixelSpacing, [0.7, 0.8], "spacing", 1e-9)
    # highdicom builds a Segmentation only from a complete object.
    s = hd.seg.segread(path)
    assert s.number_of_segments == 2 and s.segmentation_type == hd.seg.SegmentationTypeValues.BINARY
    assert s.get_segment_numbers(segment_label="Organ") == [2]
    if name not in ("uneven", "tilted"):
        v = s.get_volume(segment_numbers=[1])
        aff = v.affine
        inside = np.argwhere(np.asarray(v.array).reshape(v.spatial_shape) > 0)
        got = inside @ aff[:3, :3].T + aff[:3, 3]
        want = world(grid, np.argwhere(a))
        key = lambda p: p[np.lexsort(np.round(p, 2).T)]
        close(key(got), key(want), f"{path.name} highdicom volume")
    return f"{path.name}: pydicom and highdicom, {d.NumberOfFrames} frames, every voxel"


def nifti(folder, name, grid, packed):
    path = folder / f"{name}.nii{'.gz' if packed else ''}"
    a, b = bodies()
    label = np.where(a, 1, np.where(b, 2, 0))
    i = nib.load(path)
    assert (np.asarray(i.dataobj) == label).all()
    lps = np.diag([-1, -1, 1])
    index = np.array([[0, 0, 0], [69, 0, 0], [0, 60, 0], [0, 0, 22], [69, 60, 22]])
    want = world(grid, index)
    for which in ("sform", "qform"):
        aff, code = getattr(i, f"get_{which}")(coded=True)
        if which == "qform" and name == "tilted":
            assert code == 0
            continue
        assert code == 1
        close((index @ aff[:3, :3].T + aff[:3, 3]) @ lps, want, f"{path.name} {which}")
    assert i.header.get_xyzt_units()[0] == "mm"
    done = "nibabel"
    try:
        s = sitk.ReadImage(str(path))
    except RuntimeError as e:
        assert name == "tilted", e
        return f"{path.name}: nibabel; ITK refuses sheared volumes"
    if name == "tilted":
        return f"{path.name}: nibabel; ITK reads it without the shear"
    assert (sitk.GetArrayFromImage(s).transpose(2, 1, 0) == label).all()
    close([s.TransformIndexToPhysicalPoint([int(v) for v in p]) for p in index], want, f"{path.name} ITK")
    volume = label.astype(bool).sum() * np.prod(s.GetSpacing())
    close(volume, label.astype(bool).sum() * 0.8 * 0.7 * 2.5, "ITK volume", 0.5)
    return f"{path.name}: {done} and ITK, every voxel"


def surfaces(folder, grid):
    a, b = bodies()
    out = []
    want = a.sum() * 0.8 * 0.7 * 2.5
    pts = world(grid, np.argwhere(a))
    m = trimesh.load(folder / "a.stl")
    assert m.is_watertight and m.is_winding_consistent
    # A wedge with sharp edges, which the smooth surface rounds off. Volumes come from voxels.
    assert abs(m.volume / want - 1) < 0.05, m.volume / want
    close(m.bounds, [pts.min(0), pts.max(0)], "place of the surface", 1.6)
    out.append(f"a.stl: closed, volume {m.volume / want * 100 - 100:+.2f} % of the voxels")
    for f in ("both.ply", "both.obj"):
        m = trimesh.load(folder / f, force="mesh", process=True)
        both = want + b.sum() * 0.8 * 0.7 * 2.5
        assert m.is_watertight and abs(m.volume / both - 1) < 0.05
        out.append(f"{f}: closed, {len(m.faces)} triangles")
    rows = list(csv.reader((folder / "table.csv").open(encoding="utf-8")))
    assert len({len(r) for r in rows}) == 1 and rows[1][1] == "'=1+1, \"x\""
    assert abs(float(rows[1][4]) - want) < 0.01
    j = json.loads((folder / "table.json").read_text(encoding="utf-8"))
    assert j["segments"][0]["voxels"] == a.sum() and j["segments"][1]["name"] == "b\n"
    out.append("table.csv, table.json: read back, volume agrees")
    return out


def main():
    folder = Path(sys.argv[1])
    for name, grid in grids().items():
        for flag in (False, True):
            print(dicom(folder, name, grid, flag))
            if name != "uneven":
                print(nifti(folder, name, grid, flag))
    print(*surfaces(folder, grids()["turned"]), sep="\n")


main()
