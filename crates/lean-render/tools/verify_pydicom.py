"""Independent verifier (NOT a runtime dependency). With pydicom + numpy + PIL it recomputes
every PNG in artifacts/06A/manifest.txt: stored -> rescale -> VOI -> presentation -> quantization.
Usage: python -I verify_pydicom.py <artifacts/06A>"""
import sys, hashlib
from pathlib import Path
import numpy as np, pydicom
from PIL import Image

root = Path(sys.argv[1])
bad = 0
for line in (root / "manifest.txt").read_text().splitlines():
    if line.startswith("#") or not line.strip():
        continue
    f, dcm, curve, c, w, auto, inv, mono1, bits, fnv = line.split("|")
    c, w = float(c), float(w)
    ds = pydicom.dcmread(root / dcm)
    stored = ds.pixel_array.astype(np.int64)  # pydicom handles signedness and bit masking itself
    slope = float(getattr(ds, "RescaleSlope", 1)); icpt = float(getattr(ds, "RescaleIntercept", 0))
    x = stored * slope + icpt
    pad = int(ds.PixelPaddingValue) if "PixelPaddingValue" in ds else None
    padmask = (stored == pad) if pad is not None else np.zeros(stored.shape, bool)
    notes = ""
    info = ""
    if auto == "1":  # compute the auto window independently and compare it with the Rust result
        v = x[~padmask]
        lo, hi = v.min(), v.max()
        ec, ew = ((lo + hi + 1) / 2, hi - lo + 1) if curve == "LINEAR" else ((lo + hi) / 2, hi - lo)
        if (ec, ew) != (c, w):
            notes += f" AUTO_WINDOW_MISMATCH py=({ec},{ew}) rust=({c},{w})"; bad += 1
    if curve == "LINEAR":
        y = (x - (c - 0.5)) / (w - 1) + 0.5 if w != 1 else np.where(x <= c - 0.5, 0.0, 1.0)
    elif curve == "LINEAR_EXACT":
        y = (x - c) / w + 0.5
    else:
        y = 1 / (1 + np.exp(-4 * (x - c) / w))
    y = np.clip(y, 0, 1)
    inverted = (inv == "1") ^ (mono1 == "1")
    if inverted:
        y = 1 - y
    level = np.floor(y * 65535).astype(np.int64)
    # 16-bit full-range identity window: the expectation is the source code DIRECTLY (not the floating-point formula).
    smin = -32768 if int(ds.PixelRepresentation) == 1 else 0
    full = bits == "16" and slope == 1 and icpt == 0 and ((curve == "LINEAR_EXACT" and (c, w) == (smin + 32767.5, 65535.0)) or (curve == "LINEAR" and (c, w) == (smin + 32768.0, 65536.0)))
    if full and not padmask.any():
        level = (stored - smin) if not inverted else (65535 - (stored - smin))
        info = " [identity: equal to the source code directly]"
    if bits == "8":
        level = level >> 8
    level[padmask] = 0
    img = Image.open(root / f)
    mode_ok = img.mode == ("L" if bits == "8" else "I;16")
    got = np.array(img).astype(np.int64)
    d = np.abs(got - level)
    ys, xs = np.nonzero(d)
    loc = f" first_diff=({xs[0]},{ys[0]}) got={got[ys[0],xs[0]]} want={level[ys[0],xs[0]]}" if len(ys) else ""
    raw = got.astype(np.uint8).tobytes() if bits == "8" else got.astype(">u2").tobytes()
    h = 0xcbf29ce484222325
    for b in raw:
        h = ((h ^ b) * 0x100000001b3) & 0xFFFFFFFFFFFFFFFF
    sum_ok = f"{h:016x}" == fnv
    ok = mode_ok and d.max() == 0 and sum_ok and got.shape == (512, 512) and not notes
    bad += 0 if ok else 1
    print(f"{'OK  ' if ok else 'FAIL'} {f} mode={img.mode} max_abs={d.max()} mean_abs={d.mean():.6f} diff_px={len(ys)} checksum={'ok' if sum_ok else 'BAD'}{loc}{notes}{info}")
print("toplam hata:", bad)
sys.exit(1 if bad else 0)
