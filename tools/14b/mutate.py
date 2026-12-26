"""Puts one deliberate mistake at a time into the reader and shows that a test fails.

    python tools/14b/mutate.py

The source file is restored after every step, also after an error.
"""
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
SRC = ROOT / "crates/lean-dicom/src"
MISTAKES = [
    ("wrong sign", "codestream.rs", "stored_value(v as u16, bits, true)", "stored_value(v as u16, bits, false)"),
    ("color transformed twice", "codestream.rs", "| (ColorSource::YbrRct | ColorSource::YbrIct, true) => false,",
     "=> false, (ColorSource::YbrRct | ColorSource::YbrIct, true) => true,"),
    ("YBR_FULL not converted", "codestream.rs", "(ColorSource::YbrFull, false) => true,", "(ColorSource::YbrFull, false) => false,"),
    ("wrong frame", "frames.rs", "let i = frame as usize;", "let i = (frame as usize + 1) % self.frames();"),
    ("lossy stream under a lossless UID", "codestream.rs", "PixelCodec::Jpeg2000Lossless && !i.reversible", "PixelCodec::Jpeg2000Lossless && false"),
    ("value range not checked", "codestream.rs", "if v < low || v > high {", "if false && (v < low || v > high) {"),
    ("memory not admitted", "codestream.rs", "(control.scratch)(f.stated.scratch + f.samples as u64 * 4)?", "(control.scratch)(0)?"),
]


def main():
    missed = 0
    for name, file, old, new in MISTAKES:
        path = SRC / file
        before = path.read_bytes()
        text = before.decode("utf-8")
        if old not in text:
            print(f"NOT APPLIED  {name}")
            missed += 1
            continue
        try:
            path.write_bytes(text.replace(old, new).encode("utf-8"))
            run = subprocess.run(
                ["cargo", "test", "--release", "-p", "lean-dicom", "--features", "jpeg-ls,jpeg-2000", "--test", "codestream"],
                cwd=ROOT, capture_output=True, text=True, encoding="utf-8")
        finally:
            path.write_bytes(before)
        failed = re.findall(r"^test (\S+) \.\.\. FAILED", run.stdout, re.M)
        if not failed:
            missed += 1
        print(f"{'caught' if failed else 'MISSED'}  {name}: {', '.join(failed) or run.stderr[-300:]}")
    return missed


if __name__ == "__main__":
    sys.exit(main())
