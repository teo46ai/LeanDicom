#!/usr/bin/env python3
"""Where the tracked files come from, as far as the files themselves say (standard library only).

    python tools/provenance_scan.py report            # write docs/sbom/provenance-scan.json
    python tools/provenance_scan.py check             # exit 1 if that file is out of date
    python tools/provenance_scan.py exe FILE [OUT]    # what a built binary contains; prints JSON or writes OUT

`report` reads every file Git tracks: notices and origin words, links to other projects, resources
compiled into a binary (`include_bytes!`, `include_str!`, build scripts) and files that are not text.
It finds what a file states. It cannot find code that was copied without a word, and it does not
judge originality.

`exe` reads a Windows binary: the system libraries it imports, the registry packages whose source
paths are in it, and whether paths of the build machine are in it. The user name in such a path is
counted and never printed.
"""
import hashlib
import json
import os
import re
import struct
import subprocess
import sys

import source_files

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = "docs/sbom/provenance-scan.json"
# Generated outputs and stored third-party texts: full of notices by design, listed but not searched.
STORED = ("docs/licenses/", "docs/sbom/", "THIRD_PARTY_NOTICES.md", "Cargo.lock", "tools/license_approvals.json",
          "tools/license_notice_review.json", "tools/license_extra_notices.json", "tools/project_findings.json")
# The audit's own tools and reports talk about notices all the time.
SELF = ("tools/license_audit.py", "tools/fetch_license_evidence.py", "tools/fetch_license_texts.py",
        "tools/test_license_audit.py", "tools/test_license_review.py", "tools/provenance_scan.py",
        "tools/spdx_expr.py", "tools/license_policy.json")
REPORTS = re.compile(r"^docs/(LICENSE_|CODE_PROVENANCE_|COMMERCIAL_READINESS_|OPEN_SOURCE_READINESS_)")
MARKERS = [
    ("copyright", r"copyright|\(c\)\s*(19|20)\d\d|©"),
    ("spdx", r"SPDX-License-Identifier"),
    ("licensed-under", r"licensed under|license:"),
    ("origin", r"derived from|adapted from|ported from|based on|copied from|taken from|borrowed from|"
               r"courtesy of|inspired by|reference implementation"),
    ("attribution", r"attribution|all rights reserved|(?-i:\bNOTICE\b)"),
]
# Names of published methods, standards, libraries and products. A hit says the file names it, not
# that anything was copied; each hit in the product is explained in docs/CODE_PROVENANCE_13A.md.
NAMED = re.compile(
    r"\b(pcg|xorshift|murmur|wang hash|halton|sobol|blue noise|aces|narkowicz|reinhard|hable|uncharted|"
    r"henyey|greenstein|woodcock|delta tracking|ratio tracking|ggx|schlick|blinn|phong|a-trous|atrous|svgf|"
    r"bilateral filter|frangi|dijkstra|fast marching|otsu|marching cubes|marching tetrahedra|marching-tetrahedra|"
    r"kuhn|lorensen|aan|loeffler|chen-wang|zigzag|t\.81|itu-t|ijg|libjpeg|jpeg-decoder|catmull|lanczos|mitchell|"
    r"bresenham|kahan|morton|taubin|quickhull|amanatides|tricubic|b-spline|vmtk|vtk|itk|dcmtk|gdcm|pydicom|"
    r"cornerstone|osirix|horos|3d slicer|mitk|weasis|radiant|siemens|syngo|philips|ge healthcare|nanojpeg|stb_|"
    r"shadertoy|stack ?overflow|wikipedia|qt)\b", re.I)
LINK = re.compile(r"https?://[^\s\"'<>)\]]+")
EMBED = re.compile(r"\b(include_bytes|include_str|include)!\s*\(\s*(?:concat!\s*\(\s*env!\s*\(\s*\"[A-Z_]+\"\s*\)\s*,\s*)?\"([^\"]+)\"")
TEXT = (".rs", ".wgsl", ".h", ".cpp", ".py", ".ps1", ".bat", ".cmd", ".sh", ".svg", ".json", ".toml", ".md",
        ".txt", ".html", ".jsonl", ".lock", ".gitignore", ".gitattributes", ".dic")
AREAS = [("crates/", "product"), ("src/", "product"), ("tests/", "product-tests"), ("reference/", "reference"),
         ("tools/", "tools"), ("docs/", "docs")]


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def tracked():
    return sorted(p for p in source_files.tracked(ROOT) if p != OUT)


def area(rel):
    for prefix, name in AREAS:
        if rel.startswith(prefix):
            if name == "product" and ("/tests/" in rel or "/examples/" in rel or "/benches/" in rel):
                return "product-tests"
            return name
    return "root"


def scan():
    files = tracked()
    by_ext, areas, markers, links, embedded, binaries, scripts, named = {}, {}, [], {}, [], [], [], {}
    for rel in files:
        ext = os.path.splitext(rel)[1].lower() or os.path.basename(rel)
        by_ext[ext] = by_ext.get(ext, 0) + 1
        areas[area(rel)] = areas.get(area(rel), 0) + 1
        with open(os.path.join(ROOT, rel), "rb") as f:
            data = f.read()
        if os.path.basename(rel) == "build.rs":
            scripts.append(rel)
        is_text = rel.endswith(TEXT) and b"\0" not in data
        if not is_text:
            binaries.append({"file": rel, "bytes": len(data), "sha256": sha256(data), "area": area(rel)})
            continue
        if rel.startswith(STORED):
            continue
        text = data.decode("utf-8", "replace")
        for n, line in enumerate(text.split("\n"), 1):
            if rel not in SELF and not REPORTS.search(rel):
                for name, rx in MARKERS:
                    if re.search(rx, line, re.I):
                        markers.append({"file": rel, "line": n, "marker": name, "area": area(rel),
                                        "text": " ".join(line.split())[:200]})
                        break
                if area(rel) == "product":
                    for m in NAMED.finditer(line):
                        named.setdefault(m[1].lower(), {}).setdefault(rel, []).append(n)
                if area(rel) in ("product", "product-tests", "reference"):
                    for url in LINK.findall(line):
                        host = url.split("/")[2]
                        links.setdefault(host, []).append(f"{rel}:{n}")
            if rel.endswith(".rs"):
                for m in EMBED.finditer(line):
                    target = os.path.normpath(os.path.join(os.path.dirname(rel), m[2])).replace("\\", "/")
                    row = {"file": rel, "line": n, "macro": m[1] + "!", "target": target, "area": area(rel)}
                    full = os.path.join(ROOT, target)
                    if os.path.isfile(full):
                        with open(full, "rb") as f:
                            blob = f.read()
                        row.update(bytes=len(blob), sha256=sha256(blob), tracked=target in files)
                    else:
                        row["missing"] = True
                    embedded.append(row)
    locks = [f for f in files if os.path.basename(f) == "Cargo.lock"]
    return {
        "schema": "leandicom-provenance-scan/1",
        "note": "What the tracked files state about their origin. Silence of a file proves nothing.",
        "tracked_files": len(files),
        "by_extension": dict(sorted(by_ext.items(), key=lambda kv: (-kv[1], kv[0]))),
        "by_area": dict(sorted(areas.items())),
        "build_scripts": scripts,
        "lock_files": locks,
        "embedded_resources": embedded,
        "non_text_files": binaries,
        "links_in_product_and_reference": {h: v for h, v in sorted(links.items())},
        "named_methods_in_product": {
            term: {rel: len(lines) for rel, lines in sorted(hits.items())} for term, hits in sorted(named.items())},
        "markers": markers,
    }


def render():
    return json.dumps(scan(), indent=1, ensure_ascii=False) + "\n"


# ---------------------------------------------------------------- binary

def imports(data):
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe : pe + 4] != b"PE\0\0":
        raise ValueError("not a PE file")
    count, opt_size = struct.unpack_from("<H", data, pe + 6)[0], struct.unpack_from("<H", data, pe + 20)[0]
    opt = pe + 24
    magic = struct.unpack_from("<H", data, opt)[0]
    subsystem = struct.unpack_from("<H", data, opt + 68)[0]
    dirs = opt + (112 if magic == 0x20B else 96)
    sections = []
    for i in range(count):
        o = opt + opt_size + 40 * i
        vsize, va, rsize, raw = struct.unpack_from("<IIII", data, o + 8)
        sections.append((va, max(vsize, rsize), raw))

    def offset(rva):
        for va, size, raw in sections:
            if va <= rva < va + size:
                return rva - va + raw
        raise ValueError("address outside the sections")

    def name(rva):
        o = offset(rva)
        return data[o : data.index(b"\0", o)].decode("ascii", "replace")

    out = []
    table = struct.unpack_from("<I", data, dirs + 8)[0]
    if table:
        o = offset(table)
        while True:
            entry = struct.unpack_from("<IIIII", data, o)
            if not entry[3]:
                break
            out.append(name(entry[3]))
            o += 20
    delay = struct.unpack_from("<I", data, dirs + 8 * 13)[0]
    return sorted(set(out), key=str.lower), bool(delay), subsystem, magic


def exe(path):
    with open(path, "rb") as f:
        data = f.read()
    dlls, delay, subsystem, magic = imports(data)
    crates = set()
    for m in re.finditer(rb"index\.crates\.io-[0-9a-f]+[\\/]([A-Za-z0-9_\-]+?)-(\d+\.\d+\.\d+[A-Za-z0-9.+\-]*)[\\/]", data):
        crates.add(f"{m[1].decode()}@{m[2].decode()}")
    home = re.findall(rb"[A-Za-z]:[\\/]Users[\\/][^\\/\x00]{1,64}[\\/]", data)
    inventory = os.path.join(ROOT, "docs/sbom/lean-workspace.json")
    linked, unexpected = None, None
    if os.path.isfile(inventory):
        with open(inventory, encoding="utf-8") as f:
            packages = json.load(f)["packages"]
        linked = {f'{p["name"]}@{p["version"]}' for p in packages if p.get("distribution") == "windows-exe" and not p["workspace_member"]}
        unexpected = sorted(crates - linked)
    return {
        "file": os.path.basename(path),
        "bytes": len(data),
        "sha256": sha256(data),
        "pe": "PE32+" if magic == 0x20B else "PE32",
        "subsystem": {2: "windows-gui", 3: "console"}.get(subsystem, str(subsystem)),
        "imported_libraries": dlls,
        "delay_imports": delay,
        "c_runtime": "dynamic (VCRUNTIME140.dll)" if any(d.lower().startswith("vcruntime") for d in dlls)
                     else "static or none",
        "rustc_commits": sorted({m.decode() for m in re.findall(rb"/rustc/([0-9a-f]{40})", data)}),
        "registry_packages_named_in_binary": sorted(crates),
        "named_in_binary": len(crates),
        "linked_by_the_resolved_graph": None if linked is None else len(linked),
        "named_but_not_in_the_graph": unexpected,
        "in_graph_without_a_path_string": None if linked is None else len(linked - crates),
        "build_machine_user_paths": len(home),
        "build_machine_user_names": len({h.lower() for h in home}),
        "image_codec_libraries_named": sorted(
            n for n in ("jpeg-decoder", "jpeg_decoder", "zune-jpeg", "mozjpeg", "libjpeg", "turbojpeg", "openjpeg",
                        "charls", "lean-jpeg", "lean_jpeg") if n.encode() in data.lower()),
    }


def main(argv):
    if argv[:1] == ["exe"] and len(argv) in (2, 3):
        text = json.dumps(exe(argv[1]), indent=1) + "\n"
        if len(argv) == 3:
            with open(argv[2], "w", encoding="utf-8", newline="\n") as f:
                f.write(text)
        else:
            sys.stdout.write(text)
        return 0
    if argv == ["report"]:
        path = os.path.join(ROOT, OUT)
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write(render())
        print(f"wrote {OUT}")
        return 0
    if argv == ["check"]:
        try:
            with open(os.path.join(ROOT, OUT), encoding="utf-8", newline="") as f:
                have = f.read().replace("\r\n", "\n")
        except OSError:
            have = None
        if have != render():
            print(f"STALE: {OUT} (run `report`)")
            return 1
        print("provenance scan is current")
        return 0
    print(__doc__)
    return 2


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.exit(main(sys.argv[1:]))
