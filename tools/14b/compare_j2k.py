"""Compares crates/lean-jpeg2000 (decoder: hayro-jpeg2000, pure Rust) with OpenJPEG. Encoders:
pylibjpeg-openjpeg and Pillow, both OpenJPEG; reference decoder: pylibjpeg-openjpeg.

Reversible: equal to the original. Irreversible: the same codestream decoded by both may differ by
1 level (rounding of 32-bit floats) plus 6.61e-5 of the full scale. The second part is OpenJPEG's:
its 9-7 filter scales with the rounded constant 1.625732422 where 2 / K is 1.625786132, which is
3.3e-5 too small in each of the two directions. It stays below 1 level up to 13 bits. The loss against
the original is printed on its own and not judged.

    python tools/14b/compare_j2k.py WORKDIR SAMPLES2000_EXE
"""
import io
import os
import subprocess
import sys

import numpy as np
from PIL import Image
from openjpeg.utils import decode, encode_array

from pictures import KINDS, color

work, exe = sys.argv[1:3]
os.makedirs(work, exist_ok=True)
cases = []


def raw(jp2):
    return jp2[jp2.index(b"\xff\x4f\xff\x51"):]


def pil(a, **k):
    b = io.BytesIO()
    Image.fromarray(a).save(b, "JPEG2000", no_jp2=True, **k)
    return raw(b.getvalue())


for kind in KINDS:
    for h, w in ((32, 35), (65, 63), (257, 256)):
        for bits, signed in ((8, 0), (8, 1), (10, 0), (12, 0), (12, 1), (14, 1), (16, 0), (16, 1)):
            top = (1 << bits) - 1
            a = KINDS[kind](h, w, top) - (signed << (bits - 1))
            a = a.astype(f"{'i' if signed else 'u'}{1 if bits == 8 else 2}")
            cases.append((f"{kind} {h}x{w} {bits}{'s' if signed else 'u'}", a, encode_array(a, bits_stored=bits), True))
            if h > 60:
                cases.append((f"{kind} {h}x{w} {bits}{'s' if signed else 'u'} ratio 12", a,
                              encode_array(a, bits_stored=bits, compression_ratios=[12]), False))
        c = color(kind, h, w).astype("u1")
        for mct in (False, True):
            cases.append((f"{kind} {h}x{w} rgb mct={mct}", c,
                          encode_array(c, photometric_interpretation=1, use_mct=mct), True))
            if h > 60:
                cases.append((f"{kind} {h}x{w} rgb mct={mct} ratio 12", c,
                              encode_array(c, photometric_interpretation=1, use_mct=mct, compression_ratios=[12]), False))
    a = KINDS[kind](300, 311, 65535).astype("u2")
    g = KINDS[kind](300, 311, 255).astype("u1")
    for order in ("LRCP", "RLCP", "RPCL", "PCRL", "CPRL"):
        cases.append((f"{kind} {order} tiles layers precincts", g,
                      pil(g, progression=order, tile_size=(128, 100), quality_mode="rates",
                          quality_layers=[40, 10, 0], precinct_size=(64, 64), codeblock_size=(32, 32)), True))
        cases.append((f"{kind} {order} 16 bit", a, pil(a, progression=order, num_resolutions=3), True))
    cases.append((f"{kind} no wavelet", g, pil(g, num_resolutions=1), True))
    cases.append((f"{kind} reversible cut short", g, pil(g, quality_mode="rates", quality_layers=[8]), None))
lines = []
paths = []
for i, (_, _, data, _) in enumerate(cases):
    paths.append(os.path.join(work, f"{i}.j2k"))
    with open(paths[-1], "wb") as f:
        f.write(bytes(data))
for at in range(0, len(paths), 100):
    args = [q for p in paths[at:at + 100] for q in (p, p + ".raw")]
    lines += subprocess.run([exe, *args], capture_output=True, text=True, check=True).stdout.splitlines()
bad = 0
count = {True: 0, False: 0, None: 0}
between = loss = 0
for (name, a, data, exact), path, line in zip(cases, paths, lines, strict=True):
    count[exact] += 1
    if not line.startswith("ok"):
        bad += 1
        print("FAIL", name, line)
        continue
    mine = np.fromfile(path + ".raw", "<i4").reshape(a.shape).astype(np.int64)
    ref = np.asarray(decode(bytes(data))).astype(np.int64).reshape(a.shape)
    d = int(np.abs(mine - ref).max())
    full = 1 << (int(name.split()[2][:-1]) if name.split()[2][:-1].isdigit() else 8)
    o = int(np.abs(mine - a).max())
    if exact:
        ok = o == 0 and d == 0
    else:
        between, loss, ok = max(between, d), max(loss, o), d <= 1 + 6.61e-5 * full
    if not ok:
        bad += 1
        print("FAIL", name, "from OpenJPEG", d, "from original", o)
print("JPEG 2000 reversible", count[True], "irreversible", count[False], "reversible cut short", count[None],
      "failed", bad)
print("largest difference from OpenJPEG", between, "largest loss against the original", loss)
sys.exit(bad != 0)
