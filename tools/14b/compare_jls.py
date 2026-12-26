"""Compares crates/lean-jpeg-ls with CharLS (pyjpegls). Encoder and reference are CharLS; the
decoder under test shares no code with it. Lossless: equal to the original. Near-lossless: equal to
the CharLS decoding of the same stream, and at most NEAR from the original.

    python tools/14b/compare_jls.py WORKDIR SAMPLES_EXE [FOLDER_WITH_PYJPEGLS]
"""
import os
import subprocess
import sys

import numpy as np

sys.path[:0] = sys.argv[3:4]
import jpeg_ls  # noqa: E402

from pictures import KINDS, color  # noqa: E402

work, exe = sys.argv[1:3]
os.makedirs(work, exist_ok=True)
cases = []
for kind in KINDS:
    for h, w in ((1, 1), (1, 17), (33, 1), (65, 63), (256, 257)):
        for bits in (8, 10, 12, 14, 16):
            for near in (0, 1, 3, 10):
                cases.append((kind, h, w, bits, near, None))
        for near in (0, 2):
            for mode in (0, 1, 2):
                cases.append((kind, h, w, 8, near, mode))
jobs = []
for i, (kind, h, w, bits, near, mode) in enumerate(cases):
    top = (1 << bits) - 1
    a = KINDS[kind](h, w, top) if mode is None else color(kind, h, w, top)
    a = a.astype(np.uint8 if bits == 8 else np.uint16)
    # CharLS takes the precision from the largest value.
    a.flat[0] = top
    # For line interleave CharLS takes and gives pixels as well; only the stream is by line.
    given = a.transpose(2, 0, 1) if mode == 0 else a
    try:
        data = bytes(jpeg_ls.encode_array(np.ascontiguousarray(given), near, mode))
    except RuntimeError:
        # The encoder's own buffer estimate is too small for a few tiny pictures.
        jobs.append(None)
        continue
    path = os.path.join(work, f"{i}.jls")
    with open(path, "wb") as f:
        f.write(data)
    jobs.append((a, data, path))
skipped = jobs.count(None)
print('sizes not encoded', sorted({c[1:3] for c, j in zip(cases, jobs) if not j}))
cases = [c for c, j in zip(cases, jobs) if j]
jobs = [j for j in jobs if j]
lines = []
for at in range(0, len(jobs), 100):
    args = [p for _, _, path in jobs[at:at + 100] for p in (path, path + ".raw")]
    lines += subprocess.run([exe, *args], capture_output=True, text=True, check=True).stdout.splitlines()
bad = 0
worst = 0
for case, (a, data, path), line in zip(cases, jobs, lines, strict=True):
    near = case[4]
    if not line.startswith("ok"):
        print("FAIL", case, line)
        bad += 1
        continue
    mine = np.fromfile(path + ".raw", "<u2").reshape(a.shape).astype(np.int64)
    reference = np.asarray(jpeg_ls.decode_buffer(data)[0])
    reference = np.frombuffer(reference.tobytes(), np.uint8 if case[3] == 8 else "<u2")
    if case[5] == 0:
        reference = reference.reshape(3, *a.shape[:2]).transpose(1, 2, 0)
    reference = reference.reshape(a.shape)
    off = int(np.abs(mine - a).max())
    worst = max(worst, off - near)
    if off > near or not np.array_equal(mine, reference):
        bad += 1
        print("FAIL", case, "from original", off, "from CharLS", int(np.abs(mine - reference).max()))
print("JPEG-LS streams", len(cases), "not encoded", skipped, "failed", bad, "largest excess over NEAR", worst)
sys.exit(bad != 0)
