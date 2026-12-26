"""Shows that the color tests notice deliberate faults.

    python tools/14a/mutate.py EMPTY_WORKDIR

Copies the crates into WORKDIR, puts one fault at a time into the copy and runs the color tests there.
The working tree is only read. Exit 0: the clean copy passes and every fault is caught.
"""

import pathlib
import shutil
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
JPEG = "crates/lean-jpeg-baseline/src/color.rs"
DICOM = "crates/lean-dicom/src/"
FAULTS = {
    "JPEG red and blue difference swapped": (JPEG, "t[c.index] = from[x / fx];", "t[[0, 2, 1][c.index]] = from[x / fx];"),
    "RLE segments in reverse order": (DICOM + "rle.rs", "for_each(|(p, &v)| p[index] = v)", "for_each(|(p, &v)| p[2 - index] = v)"),
    "JPEG converted twice": (DICOM + "jpeg_color.rs", "    if ybr {\n", "    if ybr {\n        ybr_in_place(&mut out, control.cancelled)?;\n"),
    "JPEG not converted": (DICOM + "jpeg_color.rs", "    if ybr {\n", "    if false && ybr {\n"),
    "RLE converted twice": (DICOM + "reader.rs", "if layout.source == ColorSource::YbrFull {\n", "if layout.source == ColorSource::YbrFull {\n                crate::color::ybr_in_place(&mut rgb, control.cancelled)?;\n"),
    "the next frame instead of the asked one": (DICOM + "frames.rs", "let i = frame as usize;", "let i = (frame as usize + 1) % self.frames();"),
    "offset table order not checked": (DICOM + "frames.rs", "|| starts.windows(2).any(|w| w[0] >= w[1])", ""),
    "restart does not reset the prediction": (JPEG, "parts.iter_mut().for_each(|c| c.pred = 0);", ""),
    "chroma one block to the right": (JPEG, "let (x0, y0) = (bx * 8 * fx, by * 8 * fy);", "let (x0, y0) = ((bx + c.index.min(1)) * 8 * fx, by * 8 * fy);"),
}


def main(work):
    work.mkdir(parents=True, exist_ok=True)
    if any(work.iterdir()):
        sys.exit("the work folder must be empty")
    for name in ("Cargo.toml", "Cargo.lock"):
        shutil.copy2(ROOT / name, work / name)
    for name in ("crates", "src"):
        if (ROOT / name).is_dir():
            shutil.copytree(ROOT / name, work / name)

    def passes():
        cmd = ["cargo", "test", "-q", "--release", "--locked", "--offline", "-p", "lean-dicom",
               "--features", "jpeg-color", "--test", "color_compressed",
               "--target-dir", str(work / "target")]
        r = subprocess.run(cmd, cwd=work, capture_output=True, text=True)
        text = r.stdout + r.stderr
        if "test result:" not in text:
            sys.exit(text[-2000:])
        return r.returncode == 0

    if not passes():
        sys.exit("the clean copy fails")
    print("clean copy passes")
    missed = 0
    for name, (file, old, new) in FAULTS.items():
        path = work / file
        raw = path.read_bytes()
        text = raw.decode().replace("\r\n", "\n")
        if text.count(old) != 1:
            sys.exit(f"{name}: the text to change occurs {text.count(old)} times")
        path.write_bytes(text.replace(old, new).encode())
        caught = not passes()
        path.write_bytes(raw)
        missed += not caught
        print("caught" if caught else "MISSED", "-", name, flush=True)
    sys.exit(1 if missed else 0)


if __name__ == "__main__":
    main(pathlib.Path(sys.argv[1]).resolve())
