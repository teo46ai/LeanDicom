"""Fetches a few cases of the Medical Segmentation Decathlon and writes them for the test
`open_data_with_a_reference` of `crates/lean-volumetry/tests/validation.rs`.

Development only. The data are CC-BY-SA 4.0 (https://medicaldecathlon.com); they are not part of
this repository or of any package. The archive is walked with range requests, so only the cases
asked for are transferred: the smallest ones first. Needs nibabel and numpy.

    python tools/14d/open_data.py Task09_Spleen 4 60 <folder>
    set LEAN_OPEN_DATA=<folder>
    cargo test --release -p lean-volumetry --test validation -- --ignored --nocapture
"""

import gzip
import re
import sys
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import nibabel as nib
import numpy as np

HOST = "https://msd-for-monai.s3-us-west-2.amazonaws.com"
AGENT = {"User-Agent": "generic-client/1.0"}
STEP = 8 << 20


def fetch(url, at, n):
    r = urllib.request.Request(url, headers={"Range": f"bytes={at}-{at + n - 1}", **AGENT})
    data = urllib.request.urlopen(r, timeout=60).read()
    assert len(data) == n
    return data


def listing(url):
    """Name -> (offset, size) of the images and labels in the archive."""
    r = urllib.request.Request(url, method="HEAD", headers=AGENT)
    end = int(urllib.request.urlopen(r, timeout=60).headers["Content-Length"])
    at, found = 0, {}
    while at < end:
        h = fetch(url, at, 512)
        if not h.strip(b"\0"):
            break
        name, s = h[:100].rstrip(b"\0").decode(), h[124:136]
        size = int.from_bytes(s[1:], "big") if s[0] & 0x80 else int(s.strip(b" \0") or b"0", 8)
        if name.endswith(".nii.gz") and "/._" not in name:
            found[name] = (at + 512, size)
        at += 512 + (size + 511) // 512 * 512
    return found


def volume(url, place):
    at, size = place
    with ThreadPoolExecutor(6) as pool:
        parts = pool.map(
            lambda o: fetch(url, at + o, min(STEP, size - o)), range(0, size, STEP)
        )
        data = b"".join(parts)
    return nib.Nifti1Image.from_bytes(gzip.decompress(data))


def main(task, count, most_mib, folder):
    assert re.fullmatch(r"Task\d\d_\w+", task)
    url, out = f"{HOST}/{task}.tar", Path(folder)
    out.mkdir(parents=True, exist_ok=True)
    found = listing(url)
    pairs = sorted(
        (v[1], k)
        for k, v in found.items()
        if "imagesTr" in k and k.replace("imagesTr", "labelsTr") in found
    )
    total = 0
    for size, k in pairs[: int(count)]:
        total += size
        if total > int(most_mib) << 20:
            break
        image = volume(url, found[k])
        label = volume(url, found[k.replace("imagesTr", "labelsTr")])
        v, m = np.asarray(image.dataobj), np.asarray(label.dataobj) > 0
        assert v.shape == m.shape and v.ndim == 3
        name = Path(k).name.split(".")[0]
        assert re.fullmatch(r"\w+", name)
        z = image.header.get_zooms()[:3]
        with open(out / f"{name}.case", "wb") as f:
            f.write(("%d %d %d %.6f %.6f %.6f\n" % (*v.shape, *z)).encode())
            f.write(np.clip(np.rint(v), -32768, 32767).astype("<i2").tobytes(order="F"))
            f.write(m.astype("u1").tobytes(order="F"))
        print(name, v.shape, "%.1f mL" % (m.sum() * np.prod(z) / 1000))


if __name__ == "__main__":
    main(*sys.argv[1:5])
