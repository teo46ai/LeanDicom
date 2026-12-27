"""Compares what LeanDicom reads from Enhanced and classic objects with pydicom, frame by frame.

    cargo run --release -p lean-index --example frames_report -- FOLDER > FOLDER.txt
    python -I tools/14c1/compare.py FOLDER FOLDER.txt

Stored values are compared as two sums over the frame, the position and the rescale of every frame
with the functional groups as pydicom reads them. Public or synthetic files only."""
import collections
import pathlib
import re
import sys

import numpy as np
import pydicom


def group(d, k, name):
    """The functional group of frame k: its own, else the shared one."""
    for items in (d.get("PerFrameFunctionalGroupsSequence"), d.get("SharedFunctionalGroupsSequence")):
        if items and (g := (items[k] if len(items) > 1 or items is d.get("PerFrameFunctionalGroupsSequence") else items[0]).get(name)):
            return g[0]
    return None


def main():
    folder, lines = pathlib.Path(sys.argv[1]), open(sys.argv[2], encoding="utf-8").read().splitlines()
    px, where, errors, stacks = {}, {}, [], []
    for line in lines:
        kind, *f = line.split("|")
        if kind == "px":
            px.setdefault(f[0], {})[int(f[1])] = (int(f[2]), int(f[3]))
        elif kind == "in":
            at = [float(x) for x in re.findall(r"[xyz]: (-?\d+(?:\.\d+)?(?:e-?\d+)?)", f[3])]
            slope, icept = (re.search(n + r": Some\((-?[\d.e-]+)\)", f[4]) for n in ("slope", "intercept"))
            where[f[1], int(f[2])] = (at, slope and float(slope[1]), icept and float(icept[1]))
        elif kind == "stack":
            stacks.append(f[1:])
        else:
            errors.append("|".join(f))
    n = collections.Counter()
    for path in sorted(p for p in folder.rglob("*") if p.is_file()):
        try:
            d = pydicom.dcmread(path)
        except pydicom.errors.InvalidDicomError:
            continue
        name = str(path.relative_to(folder))
        if "Rows" not in d:
            n["no picture"] += 1
            continue
        frames = int(d.get("NumberOfFrames", 1))
        ours = px.get(name, {})
        if ours:
            v = d.pixel_array.reshape(frames, -1).astype(np.int64)
            i = np.arange(1, v.shape[1] + 1, dtype=np.int64)
            for k in range(frames):
                n["pixels equal" if ours.get(k) == (int(v[k].sum()), int((v[k] * i).sum())) else "PIXELS DIFFER"] += 1
        for k in range(frames):
            if (name, k) not in where:
                n["frame not in a stack"] += 1
                continue
            at, slope, icept = where[name, k]
            p = group(d, k, "PlanePositionSequence") if frames > 1 or "PerFrameFunctionalGroupsSequence" in d else d
            want = p and p.get("ImagePositionPatient")
            if want is not None:
                n["position equal" if len(at) == 3 and np.allclose(at, [float(x) for x in want], atol=1e-6) else "POSITION DIFFERS"] += 1
            t = group(d, k, "PixelValueTransformationSequence") if "PerFrameFunctionalGroupsSequence" in d else d
            if t is not None and "RescaleSlope" in t:
                n["rescale equal" if (slope, icept) == (float(t.RescaleSlope), float(t.RescaleIntercept)) else "RESCALE DIFFERS"] += 1
    print("/".join(folder.parts[-2:]), dict(n))
    shape = collections.Counter(f"{c} x{m}{' volume' if v == 'true' else ''} [{a}]" for c, m, v, a, _ in stacks)
    for s, k in shape.most_common(12):
        print(f"   {k} x {s}")
    for e in errors[:6]:
        print("   refused:", e)
    return any(k.isupper() for k in n)


if __name__ == "__main__":
    sys.exit(main())
