#!/usr/bin/env python3
"""Checks where the icons of the program come from, as far as files can show it
(standard library only).

    python -I tools/icon_provenance.py check [--design DIR]      # writes docs/sbom/icon-provenance.json
    python -I tools/icon_provenance.py zip ZIP SCRATCH [--import] # the design package, then `check`

check   Every icon of `crates/lean-viewer/src/icons/data.rs` is drawn again from its SVG source with
        the generator `tools/10a/icons.py` and compared number by number. Sources are looked for in
        `tools/10a/own`, then `tools/10a/design`, then DIR. Every SVG found is searched for traces
        of an editor or of an icon library (comments, metadata, class names, foreign namespaces).
zip     Verifies the SHA-256 and the integrity of the design package, lists what it holds, takes
        out only SVG and Markdown files into the empty folder SCRATCH (never anything else, never
        outside SCRATCH), runs `check` with them and, with `--import`, copies the SVG sources the
        generator needs into `tools/10a/design` so that the icons can be made from the repository
        alone.

What this cannot show: that a drawing is original. A file without traces can still be a copy by
hand, and a statement in a design document is a statement. The result says "no trace found", never
"original".
"""
import hashlib
import importlib.util
import json
import os
import re
import struct
import sys
import zipfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
GENERATOR = "tools/10a/icons.py"
OWN = "tools/10a/own"
DESIGN = "tools/10a/design"
DATA = "crates/lean-viewer/src/icons/data.rs"
OUT = "docs/sbom/icon-provenance.json"
APP_ICON = "crates/lean-viewer/assets"
EXPECTED_ZIP = "f85824147315d2d95f6682f1269b49556c73822049891d11b9771719639b57b5"
ZIP_DOCS = ("documentation/EGUI_HANDOVER.md", "documentation/FINAL_REPORT.md", "DESIGN_STATE.md", "README.md")

LIBRARIES = ["font awesome", "fontawesome", "material design", "material-icons", "material symbols", "feather",
             "lucide", "heroicons", "tabler", "bootstrap", "ionicons", "phosphor", "remix", "remixicon", "octicon",
             "noun project", "nounproject", "flaticon", "iconify", "icons8", "iconfinder", "streamline", "carbon",
             "fluent", "ant design", "antd", "boxicons", "eva-icons", "typicons", "unicons", "iconoir", "radix",
             "simple-icons", "svgrepo", "freepik", "shutterstock", "the noun", "creative commons", "cc-by", "cc by"]
EDITORS = ["inkscape", "sodipodi", "adobe", "illustrator", "figma", "sketch", "affinity", "corel", "boxy", "svgo",
           "generator:", "created with", "made with", "exported"]
LEGAL = ["copyright", "(c)", "\u00a9", "license", "licence", "all rights reserved", "author"]


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def generator(root):
    spec = importlib.util.spec_from_file_location("lean_icons", os.path.join(root, GENERATOR))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def tokens_of_glyph(g):
    """The numbers of a drawing in the order the generator writes them."""
    out = []
    for pts, closed in g["lines"]:
        out += [f"{v:.2f}" for p in pts for v in p] + [str(bool(closed)).lower()]
    out.append("|")
    out += [f"{v:.2f}" for p in g["joints"] for v in p]
    out.append("|")
    out += [f"{v:.2f}" for p in g["fills"] for v in p]
    return out


def parse_data(text):
    """Icon list with the origin written in the file, and the numbers of every drawing."""
    names = re.findall(r"///\s*`([a-z0-9\-]+)`\s*\(([^)]*)\)\s*\n\s*([A-Za-z0-9]+),", text)
    blocks = {}
    for m in re.finditer(r"static ([A-Z0-9]+): Glyph = Glyph \{(.*?)\n\};", text, re.S):
        body = m.group(2)
        parts = re.split(r"\b(?:joints|fills):", body)
        if len(parts) != 3:
            continue
        num = r"-?\d+\.\d+|\btrue\b|\bfalse\b"
        blocks[m.group(1)] = (re.findall(num, parts[0]) + ["|"] + re.findall(num, parts[1]) + ["|"]
                              + re.findall(num, parts[2]))
    return names, blocks


def traces(data):
    """What in an SVG file points at a tool, a library or a rights holder. Words only, no values."""
    text = data.decode("utf-8", "replace")
    low = text.lower()
    found = set()
    if "<!--" in text:
        found.add("comment")
    for tag in ("metadata", "title", "desc", "style", "script", "image", "use", "text", "font"):
        if re.search(rf"<{tag}[\s/>]", low):
            found.add("element:" + tag)
    for ns in re.findall(r'xmlns:([a-z0-9]+)=', low):
        found.add("namespace:" + ns)
    for attr in ("class", "id", "data-", "aria-", "xlink:href", "href"):
        if re.search(rf'[\s]{re.escape(attr)}[a-z\-]*=', low):
            found.add("attribute:" + attr.rstrip("-"))
    for word in LIBRARIES:
        if word in low:
            found.add("library-word:" + word)
    for word in EDITORS:
        if word in low:
            found.add("editor-word:" + word.rstrip(":"))
    for word in LEGAL:
        if word in low:
            found.add("legal-word:" + word)
    if re.search(r"https?://(?!www\.w3\.org/)", low):
        found.add("url")
    return sorted(found)


def svg_shape(data):
    text = data.decode("utf-8", "replace")
    root = re.search(r"<svg\b([^>]*)>", text, re.S)
    attrs = dict(re.findall(r'([a-zA-Z\-:]+)="([^"]*)"', root.group(1))) if root else {}
    return {
        "viewBox": attrs.get("viewBox"), "stroke-width": attrs.get("stroke-width"),
        "stroke-linecap": attrs.get("stroke-linecap"), "stroke-linejoin": attrs.get("stroke-linejoin"),
        "elements": sorted(set(re.findall(r"<([a-z]+)[\s/>]", text)) - {"svg"}),
    }


def ico_entries(data):
    reserved, kind, count = struct.unpack_from("<HHH", data, 0)
    if reserved != 0 or kind != 1:
        return None
    out = []
    for i in range(count):
        w, h, _, _, _, bits, size, _ = struct.unpack_from("<BBBBHHII", data, 6 + 16 * i)
        out.append({"px": f"{w or 256}x{h or 256}", "bits": bits, "bytes": size})
    return out


def check(root, design_dir=None):
    gen = generator(root)
    with open(os.path.join(root, DATA), encoding="utf-8") as f:
        names, blocks = parse_data(f.read())
    folders = [("repository:own", os.path.join(root, OWN)), ("repository:design", os.path.join(root, DESIGN))]
    if design_dir:
        folders.append(("design-package", design_dir))
    mirrored = dict(gen.MIRRORED)
    icons, svgs = [], {}
    for name, origin, rust in names:
        base = mirrored.get(name, name)
        row = {"icon": name, "origin_in_data_file": origin, "mirrored_from": mirrored.get(name)}
        src = None
        # A mirrored icon is drawn from the design's base file; every other from `own` first.
        order = folders[1:] if name in mirrored else folders
        for label, folder in order:
            path = os.path.join(folder, base + ".svg")
            if os.path.isfile(path):
                src = (label, path)
                break
        if src is None:
            row.update(source="not in the tree", matches_data_file=None)
        else:
            with open(src[1], "rb") as f:
                data = f.read()
            glyph = gen.load(src[1], name in mirrored)
            want = blocks.get(gen.rust_name(name).upper())
            row.update(source=src[0], file=base + ".svg", sha256=sha256(data),
                       matches_data_file=want is not None and tokens_of_glyph(glyph) == want,
                       traces=traces(data), shape=svg_shape(data))
            svgs[base + ".svg"] = data
        icons.append(row)
    listed = {gen.rust_name(n).upper() for n, _, _ in names}
    doc = {
        "schema": "leandicom-icon-provenance/1",
        "note": "Regeneration and trace search. 'No trace' is not a statement that a drawing is original.",
        "generator": GENERATOR, "data_file": DATA,
        "icons": len(icons),
        "from_own_drawings": sum(1 for r in icons if r["source"] == "repository:own"),
        "from_design_sources": sum(1 for r in icons if r["source"] in ("repository:design", "design-package")),
        "source_not_in_tree": sorted(r["icon"] for r in icons if r["source"] == "not in the tree"),
        "regenerated_and_equal": sum(1 for r in icons if r["matches_data_file"]),
        "regenerated_and_different": sorted(r["icon"] for r in icons if r["matches_data_file"] is False),
        "drawings_in_data_file_without_a_listed_icon": sorted(set(blocks) - listed),
        "icons_with_traces": {r["icon"]: r["traces"] for r in icons if r.get("traces")},
        "repeatable_from_repository": all(r["source"].startswith("repository") for r in icons),
        "icon_rows": icons,
        "application_icon": app_icon(root),
    }
    return doc


def app_icon(root):
    out = {}
    folder = os.path.join(root, APP_ICON)
    for name in sorted(os.listdir(folder)):
        with open(os.path.join(folder, name), "rb") as f:
            data = f.read()
        row = {"bytes": len(data), "sha256": sha256(data)}
        if name.endswith(".svg"):
            row["traces"] = traces(data)
            row["shape"] = svg_shape(data)
        if name.endswith(".ico"):
            row["images"] = ico_entries(data)
        out[name] = row
    return out


def read_zip(path, scratch, root, do_import):
    with open(path, "rb") as f:
        digest = sha256(f.read())
    print("sha256", "matches the expected value" if digest == EXPECTED_ZIP else "DIFFERS from the expected value")
    if os.path.exists(scratch) and os.listdir(scratch):
        raise SystemExit("SCRATCH must be an empty folder")
    os.makedirs(scratch, exist_ok=True)
    base = os.path.abspath(scratch)
    kinds, taken = {}, 0
    with zipfile.ZipFile(path) as z:
        bad = z.testzip()
        print("integrity", "ok" if bad is None else "DAMAGED member")
        for info in z.infolist():
            if info.is_dir():
                continue
            ext = os.path.splitext(info.filename)[1].lower() or "(none)"
            kinds[ext] = kinds.get(ext, 0) + 1
            if ext not in (".svg", ".md") or info.file_size > 4 * 1024 * 1024:
                continue
            target = os.path.abspath(os.path.join(base, info.filename))
            if os.path.commonpath([base, target]) != base:
                raise SystemExit("a member points outside the folder")
            os.makedirs(os.path.dirname(target), exist_ok=True)
            with open(target, "wb") as f:
                f.write(z.read(info))
            taken += 1
    print("members by kind", dict(sorted(kinds.items())), "taken out", taken)
    svg_dirs = {}
    for folder, _, files in os.walk(base):
        n = sum(1 for x in files if x.lower().endswith(".svg"))
        if n:
            svg_dirs[folder] = n
    design = max(svg_dirs, key=svg_dirs.get) if svg_dirs else None
    print("svg folders", {os.path.relpath(k, base).replace("\\", "/"): v for k, v in svg_dirs.items()})
    package = {"sha256_matches": digest == EXPECTED_ZIP, "members_by_kind": dict(sorted(kinds.items())),
               "svg_files": sum(svg_dirs.values()), "documents_present": {}, "svg_traces": {}}
    for doc in ZIP_DOCS:
        hits = [os.path.join(f, os.path.basename(doc)) for f, _, files in os.walk(base)
                if os.path.basename(doc) in files and os.path.join(f, os.path.basename(doc)).replace("\\", "/").endswith(doc)]
        package["documents_present"][doc] = bool(hits)
    for folder, _, files in os.walk(base):
        for name in sorted(files):
            if name.lower().endswith(".svg"):
                with open(os.path.join(folder, name), "rb") as f:
                    t = traces(f.read())
                if t:
                    package["svg_traces"][os.path.relpath(os.path.join(folder, name), base).replace("\\", "/")] = t
    doc = check(root, design)
    doc["design_package"] = package
    if do_import and design:
        gen = generator(root)
        need = sorted({gen.MIRRORED.get(n, n) for n in list(gen.DESIGN) + list(gen.MIRRORED)
                       if n in gen.MIRRORED or not os.path.isfile(os.path.join(root, OWN, n + ".svg"))})
        dest = os.path.join(root, DESIGN)
        os.makedirs(dest, exist_ok=True)
        copied = 0
        for n in need:
            src = os.path.join(design, n + ".svg")
            if os.path.isfile(src):
                with open(src, "rb") as a, open(os.path.join(dest, n + ".svg"), "wb") as b:
                    b.write(a.read())
                copied += 1
        print(f"imported {copied} of {len(need)} SVG sources into {DESIGN}")
        doc = dict(check(root), design_package=package)
    return doc


def report(root, doc):
    with open(os.path.join(root, OUT), "w", encoding="utf-8", newline="\n") as f:
        f.write(json.dumps(doc, indent=1, ensure_ascii=False) + "\n")
    print(json.dumps({k: doc[k] for k in ("icons", "from_own_drawings", "from_design_sources", "regenerated_and_equal",
                                          "regenerated_and_different", "repeatable_from_repository")}))
    print("source not in the tree:", len(doc["source_not_in_tree"]))
    print("icons with traces:", doc["icons_with_traces"])


def main(argv, root=ROOT):
    if argv[:1] == ["check"] and len(argv) in (1, 3):
        design = argv[2] if len(argv) == 3 and argv[1] == "--design" else None
        report(root, check(root, design))
        return 0
    if argv[:1] == ["zip"] and len(argv) in (3, 4):
        report(root, read_zip(argv[1], argv[2], root, argv[3:] == ["--import"]))
        return 0
    print(__doc__)
    return 2


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.exit(main(sys.argv[1:]))
