"""Puts one deliberate mistake at a time into a temporary copy of the sources and shows that a test
of the Enhanced path fails.

    python tools/14c/mutate.py

The copy holds the files Git tracks, has its own target folder and is removed at the end. The
sources of the project are only read.
"""
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[2]
D, I, C, V = "crates/lean-dicom/src/", "crates/lean-index/src/", "crates/lean-decode/src/", "crates/lean-series-volume/src/"
MISTAKES = [
    ("spatial order reversed", "crates/lean-geometry/src/ordering.rs", "heights[b].total_cmp(&heights[a])", "heights[a].total_cmp(&heights[b])"),
    ("calibration of the first frame for all", D + "enhanced.rs", "(f.slope, f.intercept)\n", "(e.frame(0).slope, e.frame(0).intercept)\n"),
    ("position of the first frame for all", D + "enhanced.rs", "image_position_patient: f.position.", "image_position_patient: e.frame(0).position."),
    ("phases mixed", I + "enhanced.rs", "map(|(_, s)| s.of[i] as u16).collect();", "map(|(_, s)| (s.of[i] as u16) / 2).collect();"),
    ("cache key without the frame", C + "request.rs", "            frame,\n            revision,", "            frame: 0 * frame,\n            revision,"),
    ("volume takes the first frame", V + "build.rs", "Arc::clone(&s.path), s.frame,", "Arc::clone(&s.path), 0 * s.frame,"),
    ("incomplete object accepted as whole", I + "enhanced.rs", "fn whole(items: &[Collected], files: &[Vec<usize>]) -> Result<(), (&'static str, bool)> {",
     "fn whole(items: &[Collected], files: &[Vec<usize>]) -> Result<(), (&'static str, bool)> {\n    if files.len() < 99 { return Ok(()); }"),
    ("color of the first frame for all", D + "reader.rs", "decode_color(source, len, meta, frame, control)", "decode_color(source, len, meta, 0 * frame, control)"),
    ("color converted twice", D + "jpeg_color.rs", "        ybr_in_place(&mut out, control.cancelled)?;\n", "        ybr_in_place(&mut out, control.cancelled)?;\n" * 2),
    ("color not converted", D + "jpeg_color.rs", "        ybr_in_place(&mut out, control.cancelled)?;\n", "        let _ = ybr_in_place;\n"),
    ("chroma samples exchanged", D + "color.rs", "    let cb = i32::from(cb) - 128;\n    let cr = i32::from(cr) - 128;\n    [KR", "    let (cb, cr) = (i32::from(cr) - 128, i32::from(cb) - 128);\n    [KR"),
    ("color space not tied to the compression", D + "color.rs", "if !stated {", "if !stated && planar {"),
    ("left out elements taken for frame groups", D + "metadata.rs", "groups.found", "!groups.ranges.is_empty()"),
]
TESTS = ["-p", "lean-dicom", "-p", "lean-index", "-p", "lean-decode", "-p", "lean-series-volume", "--test", "enhanced", "--test", "enhanced_color",
         "--test", "left_out", "--features", "lean-dicom/jpeg-color,lean-dicom/jpeg-ls,lean-dicom/jpeg-2000"]


def run(copy):
    r = subprocess.run(["cargo", "test", "--locked", "--offline", "--no-fail-fast", *TESTS], cwd=copy,
                       capture_output=True, text=True, encoding="utf-8")
    failed = re.findall(r"^test (\S+) \.\.\. FAILED", r.stdout, re.M)
    return r, failed


def main():
    missed = 0
    copy = pathlib.Path(tempfile.mkdtemp(prefix="leandicom-mutate-"))
    try:
        for name in subprocess.run(["git", "ls-files", "-z"], cwd=ROOT, capture_output=True, check=True).stdout.decode().split("\0"):
            if name.startswith(("crates/", "src/", "tests/", "benches/", "examples/", "reference/", "Cargo", "rust-toolchain", ".cargo")):
                (copy / name).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(ROOT / name, copy / name)
        r, failed = run(copy)
        if r.returncode:
            print("the unchanged copy does not pass:", failed or r.stderr[-600:])
            return 1
        for name, file, old, new in MISTAKES:
            path = copy / file
            before = path.read_bytes()
            text = before.decode("utf-8").replace("\r\n", "\n")
            if text.count(old) != 1:
                print(f"NOT APPLIED  {name}")
                missed += 1
                continue
            path.write_bytes(text.replace(old, new).encode("utf-8"))
            r, failed = run(copy)
            path.write_bytes(before)
            missed += not failed
            print(f"{'caught' if failed else 'MISSED'}  {name}: {len(failed)} tests, {', '.join(failed[:3]) or r.stderr[-300:]}", flush=True)
    finally:
        shutil.rmtree(copy, ignore_errors=True)
    return missed


if __name__ == "__main__":
    sys.exit(main())
