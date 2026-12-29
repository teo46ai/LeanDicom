"""Opens the exported files of `crates/lean-volumetry/tests/files.rs` in 3D Slicer and writes what
Slicer measures. Development only; Slicer keeps its own settings (`--disable-settings`).

    set LEAN_SEG_OUT=<folder>
    cargo test --release -p lean-volumetry --test files
    set LEAN_SLICER_WORK=<new empty folder>
    Slicer.exe --no-splash --no-main-window --disable-settings --ignore-slicerrc \\
        --python-script tools/14d/check_slicer.py

The answer is `<LEAN_SLICER_WORK>/slicer.json`: voxels, volume and bounds of every segment.
"""

import json
import os
import shutil
import traceback
from pathlib import Path

import SegmentStatistics
import slicer
import vtk
from DICOMLib import DICOMUtils

KIND = "vtkMRMLSegmentationNode"
FILES, WORK = Path(os.environ["LEAN_SEG_OUT"]), Path(os.environ["LEAN_SLICER_WORK"])


def bounds(node):
    b = [0.0] * 6
    node.GetRASBounds(b)
    return [round(x, 2) for x in b]


def segments(node):
    logic = SegmentStatistics.SegmentStatisticsLogic()
    logic.getParameterNode().SetParameter("Segmentation", node.GetID())
    logic.computeStatistics()
    s, of = logic.getStatistics(), "LabelmapSegmentStatisticsPlugin."
    return [
        {
            "name": node.GetSegmentation().GetSegment(i).GetName(),
            "voxels": s.get((i, of + "voxel_count")),
            "mm3": s.get((i, of + "volume_mm3")),
        }
        for i in s["SegmentIDs"]
    ]


def seg(path):
    """Every file in a database of its own: the test files share their identifiers."""
    one, db = WORK / (path.name + ".in"), WORK / (path.name + ".db")
    one.mkdir()
    shutil.copy(path, one)
    before = {n.GetID() for n in slicer.util.getNodesByClass(KIND)}
    plugin = slicer.modules.dicomPlugins["DICOMSegmentationPlugin"]()
    with DICOMUtils.TemporaryDICOMDatabase(str(db)) as base:
        DICOMUtils.importDicom(str(one), base)
        for x in plugin.examineFiles([str(one / path.name).replace("\\", "/")]):
            assert plugin.load(x)
    new = [n for n in slicer.util.getNodesByClass(KIND) if n.GetID() not in before]
    return [{"segments": segments(n), "bounds": bounds(n)} for n in new]


def nifti(path):
    n = slicer.util.loadSegmentation(str(path))
    return {"segments": segments(n), "bounds": bounds(n)}


def model(path):
    n = slicer.util.loadModel(str(path))
    t, m = vtk.vtkTriangleFilter(), vtk.vtkMassProperties()
    t.SetInputData(n.GetPolyData())
    m.SetInputConnection(t.GetOutputPort())
    m.Update()
    return {"mm3": m.GetVolume(), "bounds": bounds(n)}


out = {"slicer": slicer.app.applicationVersion}
for pattern, read in [("*.dcm", seg), ("*.nii.gz", nifti), ("*.stl", model), ("*.ply", model), ("*.obj", model)]:
    for path in sorted(FILES.glob(pattern)):
        try:
            out[path.name] = read(path)
        except Exception:
            out[path.name] = traceback.format_exc()[-400:]
(WORK / "slicer.json").write_text(json.dumps(out, indent=1), encoding="utf-8")
slicer.util.exit(0)
