"""Clippy and tests of every feature combination of the CI, one after another, in one build folder.

    python tools/feature_matrix.py             all of them
    python tools/feature_matrix.py --only 2    one of them (as numbered by --list)
    python tools/feature_matrix.py --keep      leaves the build folder

The combinations are read from .github/workflows/ci.yml, so the two cannot drift apart. Outside
crates are compiled once and shared; our own test programs of a combination are deleted before the
next one, and the folder `target/matrix` at the end, also after a failure or Ctrl+C. The failing
output is in `target/work/matrix-<n>.txt`."""
import argparse
import os
import re
import shutil
import subprocess
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TARGET = os.path.join(ROOT, "target", "matrix")
LOGS = os.path.join(ROOT, "target", "work")


def combinations(text):
    """[(features, more arguments)] of the experimental job, in its order."""
    job = text[text.index("matrix:"):]
    plain = re.search(r"features: \[(.*?)\]", job, re.S)
    found = [(f, []) for f in re.findall(r'"([^"]+)"', plain.group(1))]
    for features, rest in re.findall(r'- features: "([^"]+)"((?:\n\s+[a-z]+: .*)*)', job):
        defaults = re.search(r'defaults: "([^"]*)"', rest)
        found.append((features, defaults.group(1).split() if defaults else []))
    return found


def own_builds(target):
    """What Cargo built of our own crates; the outside crates stay. Cargo 1.100 keeps one folder per
    crate in `build`; before that everything lay in `deps`."""
    ours = set(os.listdir(os.path.join(ROOT, "crates"))) | {"lean-pixel"}
    names = {n.replace("-", "_") for n in ours}
    out = []
    for sub in ("build", "deps"):
        folder = os.path.join(target, "debug", sub)
        for e in os.scandir(folder) if os.path.isdir(folder) else ():
            stem = re.sub(r"-[0-9a-f]{16}.*$", "", e.name).removeprefix("lib")
            if e.name in ours or stem in names or (sub == "deps" and e.name.endswith((".exe", ".pdb"))):
                out.append(e.path)
    return out


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--only", type=int, action="append")
    ap.add_argument("--list", action="store_true")
    ap.add_argument("--keep", action="store_true")
    ap.add_argument("--jobs", default="6", help="compiler processes at once (memory)")
    a = ap.parse_args(argv)
    with open(os.path.join(ROOT, ".github", "workflows", "ci.yml"), encoding="utf-8") as f:
        todo = list(enumerate(combinations(f.read()), 1))
    if a.list:
        for n, (features, more) in todo:
            print(n, features, *more)
        return 0
    env = dict(os.environ, CARGO_TARGET_DIR=TARGET, CARGO_INCREMENTAL="0")
    os.makedirs(LOGS, exist_ok=True)
    bad, peak = 0, 0
    try:
        for n, (features, more) in todo:
            if a.only and n not in a.only:
                continue
            began, log = time.time(), os.path.join(LOGS, f"matrix-{n}.txt")
            args = ["--jobs", a.jobs, "--workspace", "--locked", "--offline", *more, "--features", features]
            with open(log, "w", encoding="utf-8") as f:
                code = subprocess.call(["cargo", "clippy", "--all-targets", *args, "--", "-D", "warnings"], cwd=ROOT, env=env, stdout=f, stderr=f)
                code = code or subprocess.call(["cargo", "test", "--no-fail-fast", *args], cwd=ROOT, env=env, stdout=f, stderr=f)
            with open(log, encoding="utf-8", errors="replace") as f:
                sums = re.findall(r"^test result: .*? (\d+) passed; (\d+) failed", f.read(), re.M)
            size = sum(os.path.getsize(os.path.join(d, x)) for d, _, fs in os.walk(TARGET) for x in fs)
            peak = max(peak, size)
            print(f"{'ok  ' if not code else 'FAIL'} {n} {features} {' '.join(more)}: {sum(int(p) for p, _ in sums)} passed, "
                  f"{sum(int(q) for _, q in sums)} failed, {time.time() - began:.0f} s, {size / 1e9:.1f} GB", flush=True)
            if code:
                bad += 1
                continue
            os.remove(log)
            for path in own_builds(TARGET):
                shutil.rmtree(path) if os.path.isdir(path) else os.remove(path)
    finally:
        if not a.keep:
            shutil.rmtree(TARGET, ignore_errors=True)
    print(f"largest size of the build folder: {peak / 1e9:.1f} GB")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
