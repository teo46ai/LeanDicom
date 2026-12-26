"""Writes the test streams of phase 14B: JPEG-LS by CharLS (pyjpegls), JPEG 2000 by OpenJPEG
(pylibjpeg-openjpeg, Pillow). The pictures come from an integer formula that
crates/lean-dicom/tests/support/streams.rs repeats, so tests compare with the original and never
with a decoder.

    python tools/14b/vectors.py OUT.txt [FOLDER_WITH_PYJPEGLS]

One line per stream: name, width, height, components, bits, signed, frame, largest error against
the original (measured with the reference decoder), then the stream in hex.
"""
import io
import sys

import numpy as np
from PIL import Image

sys.path[:0] = sys.argv[2:3]
import jpeg_ls  # noqa: E402
from openjpeg.utils import decode, encode_array  # noqa: E402


def gray(w, h, bits, signed, f):
    y, x = np.mgrid[:h, :w]
    full = 1 << bits
    v = (x * full // w // 2 + y * full // h // 4 + (x // 5 * (y // 7) * 3 + f * 5) % 17 + full // 8) % full
    v = np.where((x < 6) & (y < 5), full - 1, v)
    v = np.where((x >= w - 6) & (y >= h - 5), 0, v)
    v = np.where((y == h // 2) & (x // 2 % 2 == 0), full - 1, v)
    v = np.where((x >= f * 3 % w) & (x < f * 3 % w + 2), full // 2, v)
    return v - (full // 2 if signed else 0)


def color(w, h, f):
    r = gray(w, h, 8, 0, f)
    return np.stack([r, r[:, ::-1], 255 - r[::-1]], 2)


def raw(b):
    return b[b.index(b"\xff\x4f\xff\x51"):]


def jls(a, bits, near=0, mode=None):
    a = a & ((1 << bits) - 1)
    a = a.astype("u1" if bits == 8 else "u2")
    given = np.ascontiguousarray(a.transpose(2, 0, 1)) if mode == 0 else a
    return bytes(jpeg_ls.encode_array(given, near, mode))


def j2k(a, bits, **k):
    kind = "i" if a.min() < 0 else "u"
    return bytes(encode_array(a.astype(f"{kind}{1 if bits == 8 else 2}"), bits_stored=bits, **k))


def pil(a, **k):
    b = io.BytesIO()
    Image.fromarray(a.astype("u1")).save(b, "JPEG2000", no_jp2=True, **k)
    return raw(b.getvalue())


def loss(a, data):
    return int(np.abs(np.asarray(decode(data)).astype(np.int64).reshape(a.shape) - a).max())


out = []


def add(name, a, bits, signed, f, data, most=0):
    h, w = a.shape[:2]
    out.append(f"{name} {w} {h} {a.shape[2] if a.ndim == 3 else 1} {bits} {signed} {f} {most} {data.hex()}\n")


W, H = 61, 45
for bits, signed in ((8, 0), (10, 0), (12, 0), (12, 1), (14, 1), (16, 0), (16, 1)):
    a = gray(W, H, bits, signed, 0)
    tag = f"{bits}{'s' if signed else 'u'}"
    add(f"jls-{tag}", a, bits, signed, 0, jls(a, bits))
    add(f"j2k-{tag}", a, bits, signed, 0, j2k(a, bits))
a = gray(W, H, 12, 0, 0)
add("jls-near3", a, 12, 0, 0, jls(a, 12, 3), 3)
d = j2k(a, 12, compression_ratios=[6])
add("j2k-97", a, 12, 0, 0, d, loss(a, d))
a = gray(W, H, 12, 1, 0)
add("jls-near-signed", a, 12, 1, 0, jls(a, 12, 2), 2)
a = gray(W, H, 8, 0, 0)
d = pil(a, quality_mode="rates", quality_layers=[4])
add("j2k-cut", a, 8, 0, 0, d, loss(a, d))
add("j2k-tiles", a, 8, 0, 0, pil(a, tile_size=(32, 32), progression="RPCL", num_resolutions=3))
c = color(W, H, 0)
for mode in (0, 1, 2):
    add(f"jls-rgb{mode}", c, 8, 0, 0, jls(c, 8, 0, mode))
add("jls-rgb-near2", c, 8, 0, 0, jls(c, 8, 2, 2), 2)
add("j2k-rct", c, 8, 0, 0, j2k(c, 8, photometric_interpretation=1, use_mct=True))
add("j2k-rgb", c, 8, 0, 0, j2k(c, 8, photometric_interpretation=1, use_mct=False))
d = j2k(c, 8, photometric_interpretation=1, use_mct=True, compression_ratios=[5])
add("j2k-ict", c, 8, 0, 0, d, loss(c, d))
for f in range(6):
    c, g = color(64, 48, f), gray(64, 48, 8, 0, f)
    add("clip-jls", c, 8, 0, f, jls(c, 8, 0, 1))
    add("clip-j2k", c, 8, 0, f, j2k(c, 8, photometric_interpretation=1, use_mct=True))
    add("xa-jls", g, 8, 0, f, jls(g, 8))
    add("xa-j2k", g, 8, 0, f, j2k(g, 8))
    s = gray(40, 32, 12, 1, f)
    add("stack-jls", s, 12, 1, f, jls(s, 12))
    add("stack-j2k", s, 12, 1, f, j2k(s, 12))
with open(sys.argv[1], "w", newline="\n") as f:
    f.writelines(out)
print(len(out), "streams", sum(map(len, out)), "characters")
