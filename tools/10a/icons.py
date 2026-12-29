"""10A: converts the SVG icons in the design package into precomputed Rust drawing data.

Usage (on the development machine, once):
    python -I tools/10a/icons.py C:/LeanDicom-Design/icons/svg crates/lean-viewer/src/icons_data.rs

The product does not read SVG: the output is only fixed points, lines and fill triangles. The 24×24 grid,
1.7 stroke, round caps and joins match the design. Icons under `own/` were redrawn for this version in the same
style (for commands that have no counterpart in the design).
"""

import math
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

# Rust name -> (source, file, transform)
DESIGN = [
    "folder-open", "slice-scroll", "window-level", "pan", "zoom", "area-zoom",
    "measure-length", "measure-angle", "measure-cobb", "roi-rectangle", "roi-ellipse",
    "roi-polygon", "erase", "undo", "reset", "fit", "invert", "cine", "rotate",
    "layout-2x2", "reference-lines", "sync-scroll", "mpr", "mip", "minip", "volume-3d",
    "settings", "info", "selection-remove", "selection-keep", "reset-projection",
    "slab-thickness", "opacity", "brightness", "crosshair", "camera",
]
OWN = [
    "chevron-down", "close", "mirror-vertical", "mirror-horizontal", "rotate-fine",
    "mark-square", "mark-oval", "image-file", "save-disk", "mark-rect",
    "study-list", "plans",
    "sheet-grid", "cinematic", "vessel", "endo", "media-first", "media-prev", "media-play", "media-pause", "media-stop",
    "media-next", "media-last", "media-loop", "copy",
    # 14D
    "volumetry", "brush", "smart-brush", "eraser", "contour", "bucket", "threshold",
    "region-grow", "seeds", "scissors", "part", "eye", "eye-off", "lock",
    "lock-open", "plus", "trash", "redo", "panel-right", "panel-left",
]
# Mirrored derivative: rotate-left = horizontal mirror of the rotate icon.
MIRRORED = {"rotate-left": "rotate"}

STEP = 0.45  # curve flattening step, on the 24-unit grid


def mat_mul(a, b):
    return [
        a[0] * b[0] + a[2] * b[1], a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3], a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4], a[1] * b[4] + a[3] * b[5] + a[5],
    ]


IDENTITY = [1, 0, 0, 1, 0, 0]


def parse_transform(text):
    m = IDENTITY
    for name, args in re.findall(r"(\w+)\s*\(([^)]*)\)", text or ""):
        v = [float(x) for x in re.split(r"[\s,]+", args.strip()) if x]
        if name == "rotate":
            a = math.radians(v[0])
            cx, cy = (v[1], v[2]) if len(v) == 3 else (0, 0)
            c, s = math.cos(a), math.sin(a)
            t = mat_mul([1, 0, 0, 1, cx, cy], mat_mul([c, s, -s, c, 0, 0], [1, 0, 0, 1, -cx, -cy]))
        elif name == "translate":
            t = [1, 0, 0, 1, v[0], v[1] if len(v) > 1 else 0]
        elif name == "scale":
            t = [v[0], 0, 0, v[1] if len(v) > 1 else v[0], 0, 0]
        elif name == "matrix":
            t = v
        else:
            raise ValueError(name)
        m = mat_mul(m, t)
    return m


def apply(m, p):
    return (m[0] * p[0] + m[2] * p[1] + m[4], m[1] * p[0] + m[3] * p[1] + m[5])


def arc_points(cx, cy, rx, ry, a0, a1, rot=0.0):
    n = max(4, int(abs(a1 - a0) * max(rx, ry) / STEP) + 1)
    c, s = math.cos(rot), math.sin(rot)
    out = []
    for i in range(n + 1):
        a = a0 + (a1 - a0) * i / n
        x, y = rx * math.cos(a), ry * math.sin(a)
        out.append((cx + c * x - s * y, cy + s * x + c * y))
    return out


def svg_arc(p0, rx, ry, phi, large, sweep, p1):
    """Converts an SVG endpoint arc to center form (SVG 1.1 F.6.5)."""
    if rx == 0 or ry == 0:
        return [p1]
    phi = math.radians(phi)
    c, s = math.cos(phi), math.sin(phi)
    dx, dy = (p0[0] - p1[0]) / 2, (p0[1] - p1[1]) / 2
    x1, y1 = c * dx + s * dy, -s * dx + c * dy
    rx, ry = abs(rx), abs(ry)
    lam = x1 * x1 / (rx * rx) + y1 * y1 / (ry * ry)
    if lam > 1:
        rx, ry = rx * math.sqrt(lam), ry * math.sqrt(lam)
    num = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1
    den = rx * rx * y1 * y1 + ry * ry * x1 * x1
    k = math.sqrt(max(0.0, num / den)) * (-1 if large == sweep else 1)
    cxp, cyp = k * rx * y1 / ry, -k * ry * x1 / rx
    cx = c * cxp - s * cyp + (p0[0] + p1[0]) / 2
    cy = s * cxp + c * cyp + (p0[1] + p1[1]) / 2

    def ang(ux, uy, vx, vy):
        a = math.atan2(ux * vy - uy * vx, ux * vx + uy * vy)
        return a

    t1 = ang(1, 0, (x1 - cxp) / rx, (y1 - cyp) / ry)
    dt = ang((x1 - cxp) / rx, (y1 - cyp) / ry, (-x1 - cxp) / rx, (-y1 - cyp) / ry)
    if not sweep and dt > 0:
        dt -= 2 * math.pi
    elif sweep and dt < 0:
        dt += 2 * math.pi
    pts = arc_points(cx, cy, rx, ry, t1, t1 + dt, phi)
    pts[-1] = p1
    return pts[1:]


def bezier(pts, n):
    out = []
    for i in range(1, n + 1):
        t = i / n
        q = list(pts)
        while len(q) > 1:
            q = [((1 - t) * a[0] + t * b[0], (1 - t) * a[1] + t * b[1]) for a, b in zip(q, q[1:])]
        out.append(q[0])
    return out


def path_subpaths(d):
    tokens = re.findall(r"[A-Za-z]|-?(?:\d+\.?\d*|\.\d+)(?:e-?\d+)?", d)
    i, cmd = 0, None
    cur, start = (0.0, 0.0), (0.0, 0.0)
    subs, pts, closed = [], [], False

    def num():
        nonlocal i
        v = float(tokens[i])
        i += 1
        return v

    def flush():
        nonlocal pts, closed
        if len(pts) > 1:
            subs.append((pts, closed))
        pts, closed = [], False

    while i < len(tokens):
        if re.match(r"[A-Za-z]", tokens[i]):
            cmd = tokens[i]
            i += 1
            if cmd in "Zz":
                closed = True
                cur = start
                flush()
                continue
        rel = cmd.islower()
        c = cmd.upper()
        base = cur if rel else (0.0, 0.0)
        if c == "M":
            flush()
            cur = (base[0] + num(), base[1] + num())
            start = cur
            pts = [cur]
            cmd = "l" if rel else "L"
        elif c == "L":
            cur = (base[0] + num(), base[1] + num())
            pts.append(cur)
        elif c == "H":
            cur = ((cur[0] if rel else 0) + num(), cur[1])
            pts.append(cur)
        elif c == "V":
            cur = (cur[0], (cur[1] if rel else 0) + num())
            pts.append(cur)
        elif c == "C":
            p1 = (base[0] + num(), base[1] + num())
            p2 = (base[0] + num(), base[1] + num())
            p3 = (base[0] + num(), base[1] + num())
            n = max(6, int(math.dist(cur, p3) / STEP))
            pts += bezier([cur, p1, p2, p3], n)
            cur = p3
        elif c == "Q":
            p1 = (base[0] + num(), base[1] + num())
            p2 = (base[0] + num(), base[1] + num())
            n = max(5, int(math.dist(cur, p2) / STEP))
            pts += bezier([cur, p1, p2], n)
            cur = p2
        elif c == "A":
            rx, ry, phi, large, sweep = num(), num(), num(), num(), num()
            p1 = (base[0] + num(), base[1] + num())
            pts += svg_arc(cur, rx, ry, phi, int(large), int(sweep), p1)
            cur = p1
        else:
            raise ValueError(f"unsupported path command {cmd}")
        if not pts:
            pts = [cur]
    flush()
    return subs


def rect_outline(x, y, w, h, rx, ry):
    rx = min(rx, w / 2)
    ry = min(ry or rx, h / 2)
    if rx <= 0:
        return [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
    pi = math.pi
    out = []
    for cx, cy, a0 in [
        (x + w - rx, y + ry, -pi / 2), (x + w - rx, y + h - ry, 0),
        (x + rx, y + h - ry, pi / 2), (x + rx, y + ry, pi),
    ]:
        out += arc_points(cx, cy, rx, ry, a0, a0 + pi / 2)
    return out


def shapes(el):
    tag = el.tag.split("}")[-1]
    f = lambda k, d=0.0: float(el.get(k, d))
    if tag == "path":
        return path_subpaths(el.get("d"))
    if tag == "line":
        return [([(f("x1"), f("y1")), (f("x2"), f("y2"))], False)]
    if tag in ("polyline", "polygon"):
        v = [float(x) for x in re.split(r"[\s,]+", el.get("points").strip())]
        return [(list(zip(v[::2], v[1::2])), tag == "polygon")]
    if tag == "circle":
        return [(arc_points(f("cx"), f("cy"), f("r"), f("r"), 0, 2 * math.pi)[:-1], True)]
    if tag == "ellipse":
        return [(arc_points(f("cx"), f("cy"), f("rx"), f("ry"), 0, 2 * math.pi)[:-1], True)]
    if tag == "rect":
        return [(rect_outline(f("x"), f("y"), f("width"), f("height"), f("rx"), f("ry")), True)]
    return []


def dashed(pts, closed, pattern):
    if closed:
        pts = pts + [pts[0]]
    out, on, left, i = [], True, pattern[0], 0
    cur = [pts[0]]
    for a, b in zip(pts, pts[1:]):
        seg = math.dist(a, b)
        t = 0.0
        while seg - t > left:
            t += left
            p = (a[0] + (b[0] - a[0]) * t / seg, a[1] + (b[1] - a[1]) * t / seg)
            if on:
                cur.append(p)
                out.append(cur)
            else:
                cur = [p]
            on = not on
            i += 1
            left = pattern[i % len(pattern)]
        left -= seg - t
        if on:
            cur.append(b)
    if on and len(cur) > 1:
        out.append(cur)
    return [(p, False) for p in out]


def area(p):
    return sum(a[0] * b[1] - b[0] * a[1] for a, b in zip(p, p[1:] + p[:1])) / 2


def triangulate(poly):
    """Ear clipping; no holes, simple polygon."""
    p = [q for i, q in enumerate(poly) if math.dist(q, poly[i - 1]) > 1e-6]
    if area(p) < 0:
        p.reverse()
    tris = []
    idx = list(range(len(p)))

    def inside(a, b, c, q):
        def cross(o, u, v):
            return (u[0] - o[0]) * (v[1] - o[1]) - (u[1] - o[1]) * (v[0] - o[0])
        return cross(a, b, q) >= 0 and cross(b, c, q) >= 0 and cross(c, a, q) >= 0

    guard = 0
    while len(idx) > 3 and guard < 10000:
        guard += 1
        for k in range(len(idx)):
            i0, i1, i2 = idx[k - 1], idx[k], idx[(k + 1) % len(idx)]
            a, b, c = p[i0], p[i1], p[i2]
            if (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]) <= 1e-9:
                continue
            if any(inside(a, b, c, p[j]) for j in idx if j not in (i0, i1, i2)):
                continue
            tris += [a, b, c]
            idx.pop(k)
            break
        else:
            break
    if len(idx) == 3:
        tris += [p[i] for i in idx]
    return tris


def joints(pts, closed):
    """Round caps and sharp joint points (the egui line does not round these itself)."""
    out = [] if closed else [pts[0], pts[-1]]
    n = len(pts)
    for i in range(n):
        if not closed and i in (0, n - 1):
            continue
        a, b, c = pts[i - 1], pts[i], pts[(i + 1) % n]
        u = (b[0] - a[0], b[1] - a[1])
        v = (c[0] - b[0], c[1] - b[1])
        lu, lv = math.hypot(*u), math.hypot(*v)
        if lu < 1e-6 or lv < 1e-6:
            continue
        cos = (u[0] * v[0] + u[1] * v[1]) / (lu * lv)
        if cos < math.cos(math.radians(35)):
            out.append(b)
    return out


def walk(el, m, fill, stroke, dash, out):
    m = mat_mul(m, parse_transform(el.get("transform")))
    fill = el.get("fill", fill)
    stroke = el.get("stroke", stroke)
    dash = el.get("stroke-dasharray", dash)
    for sub, closed in shapes(el):
        sub = [apply(m, q) for q in sub]
        if fill not in (None, "none"):
            if len(sub) >= 3:
                out["fills"] += triangulate(sub)
        if stroke not in (None, "none"):
            parts = (
                dashed(sub, closed, [float(x) for x in re.split(r"[\s,]+", dash.strip())])
                if dash and dash != "none"
                else [(sub, closed)]
            )
            for pts, c in parts:
                out["lines"].append((pts, c))
                out["joints"] += joints(pts, c)
    for child in el:
        walk(child, m, fill, stroke, dash, out)


def load(path, mirror=False):
    root = ET.parse(path).getroot()
    assert root.get("viewBox") == "0 0 24 24", path
    out = {"lines": [], "joints": [], "fills": []}
    m = [-1, 0, 0, 1, 24, 0] if mirror else IDENTITY
    for child in root:
        walk(child, m, root.get("fill"), root.get("stroke"), None, out)
    return out


def fmt(p):
    return f"[{p[0]:.2f}, {p[1]:.2f}]"


def rust_name(name):
    return "".join(part.capitalize() for part in name.split("-"))


def main():
    src, dst = Path(sys.argv[1]), Path(sys.argv[2])
    own = Path(__file__).with_name("own")
    # 12B: if `own/` has a file with the same name, it is drawn instead of the design's (order unchanged).
    icons = [
        (n, own / f"{n}.svg", False, "12B redrawn")
        if (own / f"{n}.svg").exists()
        else (n, src / f"{n}.svg", False, "design")
        for n in DESIGN
    ]
    icons += [(n, own / f"{n}.svg", False, "10A redrawn") for n in OWN]
    icons += [(n, src / f"{b}.svg", True, f"design `{b}` mirror") for n, b in MIRRORED.items()]
    # 14D: an icon of the design whose folder is not on this computer keeps the drawing it has.
    old = dst.read_text(encoding="utf-8") if dst.exists() else ""
    blocks = dict(re.findall(r"^static (\w+): (Glyph = Glyph \{.*?^\};)", old, re.S | re.M))
    said = dict(re.findall(r"^    /// `([\w-]+)` \((.*)\)$", old, re.M))
    icons = [(n, p, m, said.get(n, "14D drawn" if p.parent == own else o)) for n, p, m, o in icons]
    lines = [
        "// @generated by tools/10a/icons.py — do not edit by hand.",
        "// Source: LeanDicom-Design D12 icons/svg (24×24, 1.7 stroke, round caps/joins) and",
        "// tools/10a/own (drawings in the same style for commands with no counterpart in the design).",
        "",
        "// Coordinates are grid points, not math constants.",
        "#![allow(clippy::approx_constant)]",
        "",
        "use super::Glyph;",
        "",
        "#[derive(Clone, Copy, PartialEq, Eq, Debug)]",
        "pub enum Icon {",
    ]
    for n, _, _, origin in icons:
        lines.append(f"    /// `{n}` ({origin})")
        lines.append(f"    {rust_name(n)},")
    lines += ["}", "", "impl Icon {", "    #[cfg_attr(not(test), allow(dead_code))]", "    pub const ALL: &[Icon] = &["]
    lines += [f"        Icon::{rust_name(n)}," for n, *_ in icons]
    lines += ["    ];", "", "    pub fn glyph(self) -> &'static Glyph {", "        match self {"]
    lines += [f"            Icon::{rust_name(n)} => &{rust_name(n).upper()}," for n, *_ in icons]
    lines += ["        }", "    }", "}", ""]
    for n, path, mirror, _ in icons:
        if not path.exists():
            lines += [f"static {rust_name(n).upper()}: {blocks[rust_name(n).upper()]}", ""]
            continue
        g = load(path, mirror)
        body = ",\n".join(
            "        (&[" + ", ".join(fmt(p) for p in pts) + f"], {str(c).lower()})"
            for pts, c in g["lines"]
        )
        lines.append(f"static {rust_name(n).upper()}: Glyph = Glyph {{")
        lines.append("    lines: &[\n" + body + ("\n" if body else "") + "    ],")
        lines.append("    joints: &[" + ", ".join(fmt(p) for p in g["joints"]) + "],")
        lines.append("    fills: &[" + ", ".join(fmt(p) for p in g["fills"]) + "],")
        lines.append("};")
        lines.append("")
    dst.write_text("\n".join(lines), encoding="utf-8", newline="\n")
    print(f"{len(icons)} icons -> {dst}")


if __name__ == "__main__":
    main()


def preview(src, out):
    """Catalog image for review (development only; requires PIL)."""
    from PIL import Image, ImageDraw
    own = Path(__file__).with_name("own")
    items = [(n, src / f"{n}.svg", False) for n in DESIGN] + [(n, own / f"{n}.svg", False) for n in OWN]
    items += [(n, src / f"{b}.svg", True) for n, b in MIRRORED.items()]
    k, cell = 4, 120
    cols = 9
    img = Image.new("RGB", (cols * cell, ((len(items) + cols - 1) // cols) * cell), (19, 44, 57))
    d = ImageDraw.Draw(img)
    for i, (n, path, mirror) in enumerate(items):
        g = load(path, mirror)
        ox, oy = (i % cols) * cell + 12, (i // cols) * cell + 4
        P = lambda p: (ox + p[0] * k, oy + p[1] * k)
        for a, b, c in zip(g["fills"][::3], g["fills"][1::3], g["fills"][2::3]):
            d.polygon([P(a), P(b), P(c)], fill=(231, 237, 245))
        for pts, closed in g["lines"]:
            q = [P(p) for p in pts] + ([P(pts[0])] if closed else [])
            d.line(q, fill=(231, 237, 245), width=int(1.7 * k))
        for j in g["joints"]:
            x, y = P(j)
            r = 1.7 * k / 2
            d.ellipse([x - r, y - r, x + r, y + r], fill=(231, 237, 245))
        d.text((ox - 8, oy + 98), n[:17], fill=(153, 168, 187))
    img.save(out)
