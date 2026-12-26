#!/usr/bin/env python3
"""Offline third-party license audit for the Cargo workspace (standard library only).

    python tools/license_audit.py report    # write inventory, findings, table, SBOM and notices
    python tools/license_audit.py check     # strict gate; exit 0 clean, 1 findings, 2 tool error
    python tools/license_audit.py check --technical          # evidence only: texts, expressions, notices
    python tools/license_audit.py check --default-features   # strict gate, graph without optional features
    python tools/license_audit.py propose   # write review candidates to artifacts/ for human review

`check` needs three things: complete evidence for every package, a current review record for
every package in tools/license_approvals.json, and a recorded human approval. `check --technical`
looks at the evidence alone. Neither writes a file; `report` never touches the review records.

This is a project policy check, not legal advice and not a release approval.
"""
import csv
import hashlib
import html.parser
import io
import json
import os
import posixpath
import re
import subprocess
import sys
import tarfile
import tomllib
import urllib.parse

import source_files
import spdx_expr

TARGET = "x86_64-pc-windows-msvc"
SCHEMA = "leandicom-sbom/1"
INVENTORY = "docs/sbom/lean-workspace.json"
NOTICES = "THIRD_PARTY_NOTICES.md"
POLICY = "tools/license_policy.json"
APPROVALS = "tools/license_approvals.json"
PROPOSAL = "artifacts/license_approvals.proposed.json"
EVIDENCE = "docs/licenses/evidence.json"
EVIDENCE_DIR = "docs/licenses/"
TEMPLATES = "docs/licenses/spdx/"
NOTICE_REVIEW = "tools/license_notice_review.json"
PROJECT_FINDINGS = "tools/project_findings.json"
FINDINGS = "docs/sbom/findings.json"
LABS = "docs/sbom/lab-workspaces.json"
MANIFEST = "tools/release_manifest.json"
TABLE = "docs/sbom/dependencies.csv"
CYCLONEDX = "docs/sbom/leandicom-rs.cdx.json"
EXE_NOTICES = "docs/licenses/THIRD_PARTY_NOTICES-windows-exe.md"
PRODUCT = "lean-viewer"
HOSTS = {
    "crates.io", "static.crates.io", "docs.rs", "github.com", "api.github.com", "raw.githubusercontent.com",
    "creativecommons.org", "spdx.org", "dicomstandard.org", "www.dicomstandard.org", "dicom.nema.org",
}
# Official license texts that live at a stable versioned URL instead of a commit.
STABLE_URLS = {"https://creativecommons.org/publicdomain/zero/1.0/legalcode.en"}

EVIDENCE_NAME = re.compile(r"(?i)^(licen[sc]e|copying|notice|copyright|unlicense)")
# Header lines that declare material from another origin inside a source file.
SOURCE_NOTICE = re.compile(
    r"(?i)^\s*(//[/!]?|#|\*)\W{0,6}("
    r"(portions )?copyright\b(?!.{0,30}(rust|servo) project)|adapted from|ported from|"
    r"(implementation )?taken from (?!the\b|a\b|`)\w+:?|.{0,40}\bDCMTK project|any copyright is dedicated)"
)
SOURCE_SUFFIX = (".rs", ".c", ".h")
CODE_SUFFIX = SOURCE_SUFFIX + (".cpp", ".hpp", ".cc", ".m", ".py", ".js", ".ts", ".go", ".java", ".kt", ".swift")


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def text_of(data):
    return data.decode("utf-8", "replace").replace("\r\n", "\n")


# ---------------------------------------------------------------- package graph

def reachability(meta, target_meta):
    """Return {package id: set of scopes}. Scopes: normal, build, dev, other-target.

    `normal` = linked into a shipped artifact of the target platform; `build` = runs on the host
    (build scripts, proc-macros and everything below them); `dev` = tests/examples only.
    """
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in target_meta["resolve"]["nodes"]}
    proc_macro = {
        i for i, p in packages.items()
        if any("proc-macro" in t["kind"] for t in p.get("targets", []))
    }
    scopes = {i: set() for i in packages}
    seen = set()
    stack = [(m, "normal") for m in meta["workspace_members"]]
    while stack:
        pid, ctx = stack.pop()
        if (pid, ctx) in seen:
            continue
        seen.add((pid, ctx))
        scopes[pid].add(ctx)
        for dep in nodes.get(pid, {}).get("deps", []):
            for kind in dep["dep_kinds"]:
                k = kind["kind"] or "normal"
                if k == "dev":
                    child = "dev"
                elif ctx == "dev":
                    child = "dev"
                elif k == "build" or dep["pkg"] in proc_macro:
                    child = "build"
                else:
                    child = ctx
                stack.append((dep["pkg"], child))
    for s in scopes.values():
        if not s:
            s.add("other-target")
    return scopes


TREE_LINE = re.compile(r"^(\d+)(\S+) v(\S+)((?: \([^)]*\))*)\|(.*)$")


def parse_tree(text):
    """`cargo tree --prefix depth --format "{p}|{f}"` -> (roots, edges, proc macros, features).

    A repeated package is printed once with its children and then as a leaf marked `(*)`, so the
    parent/child pairs of the whole output are the complete edge set of the resolved graph.
    """
    roots, edges, macros, features, stack = [], set(), set(), {}, []
    for line in text.splitlines():
        m = TREE_LINE.match(line)
        if not m:
            continue
        depth, key = int(m[1]), (m[2], m[3])
        if "(proc-macro)" in m[4]:
            macros.add(key)
        if "(*)" not in m[5]:
            features.setdefault(key, sorted(f for f in m[5].strip().split(",") if f))
        del stack[depth:]
        if stack:
            edges.add((stack[-1], key))
        else:
            roots.append(key)
        stack.append(key)
    return roots, edges, macros, features


def walk_tree(roots, normal, build, dev, macros):
    """{package: set of scopes} with the meaning of `reachability`, over cargo's own resolved edges.

    normal = linked into an artifact, build = runs on the host (build scripts, proc macros and all
    below them), dev = reached only through tests, examples or benches.
    """
    kinds = {}
    for kind, edges in (("normal", normal), ("build", build - normal), ("dev", dev - build - normal)):
        for parent, child in edges:
            kinds.setdefault(parent, []).append((child, kind))
    scopes, seen = {}, set()
    stack = [(r, "normal") for r in roots]
    while stack:
        key, ctx = stack.pop()
        if (key, ctx) in seen:
            continue
        seen.add((key, ctx))
        scopes.setdefault(key, set()).add(ctx)
        for child, kind in kinds.get(key, []):
            if kind == "dev" or ctx == "dev":
                nxt = "dev"
            elif kind == "build" or child in macros:
                nxt = "build"
            else:
                nxt = ctx
            stack.append((child, nxt))
    return scopes


def tree_graph(root, select, features):
    """Scopes and features of the graph cargo resolves for Windows, for `select` (-p X or --workspace)."""
    parsed = {}
    for edges in ("normal", "normal,build", "normal,build,dev"):
        out = cargo(root, "tree", *select, "--locked", "--offline", "--target", TARGET, *features,
                    "-e", edges, "--prefix", "depth", "--format", "{p}|{f}")
        parsed[edges] = parse_tree(out)
    roots, normal, macros, feats = parsed["normal"]
    for other in ("normal,build", "normal,build,dev"):
        macros |= parsed[other][2]
        for key, value in parsed[other][3].items():
            feats.setdefault(key, value)
    roots = parsed["normal,build,dev"][0]
    scopes = walk_tree(roots, normal, parsed["normal,build"][1], parsed["normal,build,dev"][1], macros)
    return scopes, feats


DISTRIBUTION = ("windows-exe", "windows-exe-optional", "build-host", "workspace-dev", "other-target")


def distribution(root):
    """Where each package ends up, the most significant place first:

    windows-exe           linked into the product binary built with default features
    windows-exe-optional  linked only when an optional product feature is on (all features)
    build-host            proc macro or build script of the product; runs while building, is not linked
    workspace-dev         built for Windows only by tests, examples or other workspace members
    other-target          never built for Windows
    """
    place = {}
    product = ["-p", PRODUCT]
    for label, features in (("windows-exe", []), ("windows-exe-optional", ["--all-features"])):
        scopes, _ = tree_graph(root, product, features)
        for key, s in scopes.items():
            if "normal" in s:
                place.setdefault(key, label)
        for key, s in scopes.items():
            if "build" in s:
                place.setdefault(key, "build-host")
    return place


# ---------------------------------------------------------------- license texts

WORD = re.compile(r"[a-z0-9]+")
HOLDER = re.compile(r"(?i)^\s*(copyright\b|\(c\)|©|all rights reserved)")
SHINGLE = 5
MATCH = 0.85


def shingles(text):
    words = WORD.findall("\n".join(ln for ln in text.split("\n") if not HOLDER.match(ln)).lower())
    return {" ".join(words[i : i + SHINGLE]) for i in range(max(0, len(words) - SHINGLE + 1))}


def load_templates(root):
    """({SPDX id: shingles of the official text}, [problems]). The texts are pinned by SOURCE.json."""
    index = os.path.join(root, TEMPLATES, "SOURCE.json")
    if not os.path.isfile(index):
        return {}, []
    with open(index, encoding="utf-8") as f:
        source = json.load(f)
    out, problems = {}, []
    for name, digest in sorted(source["files"].items()):
        try:
            with open(os.path.join(root, TEMPLATES, name + ".txt"), "rb") as f:
                data = f.read()
        except OSError:
            problems.append(f"template {name}: file missing")
            continue
        if sha256(data) != digest:
            problems.append(f"template {name}: hash differs from SOURCE.json")
            continue
        out[name] = shingles(text_of(data))
    return out, problems


def identify(text, templates):
    """SPDX ids whose official text is contained in `text` (copyright lines and layout ignored)."""
    have = shingles(text)
    return sorted(i for i, want in templates.items() if want and len(want & have) / len(want) >= MATCH)


# ---------------------------------------------------------------- evidence

COMMENT =re.compile(r"^\s*(//|/?\*|#)")


def notice_blocks(text):
    """Whole comment blocks around notice lines, so copyright and permission text stay together."""
    lines, blocks, done = text.split("\n"), [], 0
    for i, ln in enumerate(lines):
        if i < done or not SOURCE_NOTICE.match(ln):
            continue
        a = b = i
        while a > done and COMMENT.match(lines[a - 1]):
            a -= 1
        while b + 1 < len(lines) and COMMENT.match(lines[b + 1]):
            b += 1
        blocks.append("\n".join(x.strip() for x in lines[a : b + 1]))
        done = b + 1
    return blocks

def read_crate(path):
    """{relative path: bytes} of the regular files in a .crate; links and escaping paths are refused."""
    with open(path, "rb") as f:
        raw = f.read()
    files, refused = {}, []
    prefix = os.path.basename(path)[: -len(".crate")] + "/"
    with tarfile.open(fileobj=io.BytesIO(raw), mode="r:gz") as tar:
        for m in tar:
            name = posixpath.normpath(m.name)
            if m.isdir():
                continue
            if not m.isreg() or not name.startswith(prefix) or "\\" in name:
                refused.append(m.name)
                continue
            files[name[len(prefix):]] = tar.extractfile(m).read()
    return sha256(raw), files, refused


def evidence_of(pkg, lock_checksum, crate_path, src_dir):
    out = {"files": {}, "source_notices": {}, "problems": [], "verified": False}
    if not crate_path or not os.path.isfile(crate_path):
        out["problems"].append("package archive not in local cache")
        return out
    digest, files, refused = read_crate(crate_path)
    if digest != lock_checksum:
        out["problems"].append("package archive hash differs from Cargo.lock checksum")
        return out
    if refused:
        out["problems"].append("archive has links or paths outside the package")
    out["blobs"] = {rel: git_blob(data) for rel, data in files.items()}
    if ".cargo_vcs_info.json" in files:
        info = json.loads(files[".cargo_vcs_info.json"])
        out["vcs_sha1"] = info["git"]["sha1"]
        out["vcs_path"] = info.get("path_in_vcs", "")
        out["vcs_dirty"] = bool(info["git"].get("dirty"))
    # A source file that happens to be called copying.rs or license.rs is code, not a license text.
    wanted = {r for r in files if EVIDENCE_NAME.match(posixpath.basename(r)) and not r.endswith(CODE_SUFFIX)}
    declared = pkg.get("license_file")
    if declared:
        d = posixpath.normpath(declared.replace("\\", "/"))
        if d in files:
            wanted.add(d)
        else:
            out["problems"].append("license_file is missing or outside the package")
    for rel in sorted(wanted):
        out["files"][rel] = {"sha256": sha256(files[rel]), "text": text_of(files[rel])}
    for rel in sorted(files):
        if rel.endswith(SOURCE_SUFFIX):
            blocks = notice_blocks(text_of(files[rel]))
            if blocks:
                out["source_notices"][rel] = {"sha256": sha256(files[rel]), "blocks": blocks}
    # The unpacked copy that rustc compiles must match the verified archive for every evidence file.
    if src_dir and os.path.isdir(src_dir):
        root = os.path.realpath(src_dir)
        for rel in sorted(set(out["files"]) | set(out["source_notices"])):
            p = os.path.realpath(os.path.join(src_dir, rel))
            if os.path.commonpath([root, p]) != root or not os.path.isfile(p):
                out["problems"].append(f"unpacked evidence missing or outside package: {rel}")
                continue
            with open(p, "rb") as f:
                if sha256(f.read()) != sha256(files[rel]):
                    out["problems"].append(f"unpacked evidence differs from archive: {rel}")
    out["verified"] = not out["problems"]
    return out


# ---------------------------------------------------------------- external evidence (offline)

def allowed_url(url):
    u = urllib.parse.urlsplit(url)
    return u.scheme == "https" and u.hostname in HOSTS and not u.username


def pinned_url(url, commit):
    """A repository URL must name the exact 40-hex commit; branches and tags are not evidence."""
    if url in STABLE_URLS:
        return True
    parts = urllib.parse.urlsplit(url).path.split("/")
    return bool(commit) and re.fullmatch(r"[0-9a-f]{40}", commit) is not None and commit in parts


def git_blob(data):
    return hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest()


class _Text(html.parser.HTMLParser):
    BLOCK = {"p", "div", "h1", "h2", "h3", "h4", "li", "ol", "ul", "br"}

    def __init__(self):
        super().__init__()
        self.out = []

    def handle_starttag(self, tag, attrs):
        if tag in self.BLOCK:
            self.out.append("\n")

    handle_endtag = lambda self, tag: self.handle_starttag(tag, None)

    def handle_data(self, data):
        self.out.append(data)


def html_text(fragment):
    p = _Text()
    p.feed(fragment)
    lines = (" ".join(ln.split()) for ln in "".join(p.out).split("\n"))
    return "\n".join(ln for ln in lines if ln) + "\n"


def html_div(page, cls):
    """The complete <div class="... cls ..."> element, found by counting nested divs."""
    start = re.search(rf'<div[^>]*(?:class|id)="[^"]*\b{re.escape(cls)}\b[^"]*"[^>]*>', page)
    if not start:
        raise ValueError(f"no div.{cls} in page")
    depth = 0
    for m in re.finditer(r"<(/?)div\b[^>]*>", page[start.start():]):
        depth += -1 if m[1] else 1
        if depth == 0:
            return page[start.start() : start.start() + m.end()] + "\n"
    raise ValueError("unbalanced divs")


def withheld_evidence(root, records):
    """Ids of the records whose file is kept out of the published source on purpose.

    Only a proof of origin can be one, never a license or a notice; the release manifest has to name
    its exact path, and the tree must not claim to hold it: where Git tracks the file, a missing one
    is a loss and stays a finding.
    """
    named = {p for g in read_json(root, MANIFEST, {"exclude": []})["exclude"] for p in g["paths"]}
    held = set(source_files.tracked(root))
    return {r["id"] for r in records
            if r["kind"] == "source-proof" and r.get("path") in named and r["path"] not in held
            and re.fullmatch(r"[0-9a-f]{64}", r.get("sha256", ""))
            and not os.path.exists(os.path.join(root, r["path"]))}


def load_evidence(root, records, inv, withheld=()):
    """Verify every stored record against the files and the inventory.

    Returns ({package name@version: [record with "text"]}, [problems]).
    """
    packages = {(p["name"], p["version"]): p for p in external(inv)}
    by_id, problems, out = {r["id"]: r for r in records}, [], {}
    for r in records:
        bad = []
        if not allowed_url(r["url"]):
            bad.append("URL host or scheme not allowed")
        if r["kind"] != "reference" or "raw.githubusercontent.com" in r["url"]:
            if not pinned_url(r["url"], r.get("commit") or url_commit(r["url"])):
                bad.append("URL is not pinned to an exact commit")
        data = None
        if r["kind"] != "reference":
            path = r.get("path", "")
            full = os.path.realpath(os.path.join(root, path))
            inside = os.path.realpath(os.path.join(root, EVIDENCE_DIR))
            if not path.startswith(EVIDENCE_DIR) or os.path.commonpath([inside, full]) != inside:
                bad.append("evidence path outside docs/licenses")
            elif r["id"] in withheld:
                pass  # everything but the content is still checked
            elif not os.path.isfile(full):
                bad.append("evidence file missing")
            else:
                with open(full, "rb") as f:
                    data = f.read()
                if not data.strip():
                    bad.append("evidence file is empty")
                if sha256(data) != r.get("sha256"):
                    bad.append("evidence file hash differs from the record")
        if data is not None and r.get("derived_from") and not bad:
            bad += derivation_problems(root, r, data, by_id)
        own_repository = r.get("origin") == "package-repository"
        for want in r["packages"]:
            p = packages.get((want["name"], want["version"]))
            if p is None:
                bad.append(f'{want["name"]}@{want["version"]} is not a locked package')
                continue
            if p["checksum"] != want["checksum"]:
                bad.append(f'{want["name"]}: package checksum differs')
            if "upstream" in r:
                bad += upstream_problems(r, p)
            # A text taken from the package's own repository must come from the commit the
            # published archive names; an archive without that record cannot be tied to a commit.
            if own_repository and p["evidence"].get("vcs_sha1") != r.get("commit"):
                bad.append(f'{want["name"]}: commit is not the one in the archive\'s .cargo_vcs_info.json')
        if bad:
            problems += [f'evidence {r["id"]}: {b}' for b in bad]
            continue
        for want in r["packages"]:
            key = f'{want["name"]}@{want["version"]}'
            out.setdefault(key, []).append(dict(r, text=text_of(data) if data is not None else None))
    return out, problems


def url_commit(url):
    m = re.search(r"/([0-9a-f]{40})/", url)
    return m[1] if m else None


def derivation_problems(root, r, data, by_id):
    source = by_id.get(r["derived_from"])
    if not source or source.get("url") != r["url"]:
        return ["derived from a missing or different source"]
    try:
        with open(os.path.join(root, source["path"]), "rb") as f:
            raw = f.read()
    except OSError:
        return ["derivation source missing"]
    if sha256(raw) != source["sha256"]:
        return ["derivation source hash differs"]
    how = r.get("derivation", "")
    if how == "html-text":
        want = html_text(raw.decode("utf-8")).encode("utf-8")
    elif m := re.fullmatch(r"lines:(\d+)-(\d+)", how):
        want = b"\n".join(raw.split(b"\n")[int(m[1]) - 1 : int(m[2])]) + b"\n"
    else:
        return ["unknown derivation"]
    return [] if want == data else ["derived file does not match its source"]


def upstream_problems(r, p):
    """The recorded upstream commit must be the one the published archive came from."""
    name, ev = p["name"], p["evidence"]
    vcs = ev.get("vcs_sha1")
    if vcs and vcs != r.get("commit"):
        return [f"{name}: commit differs from the archive's .cargo_vcs_info.json"]
    recorded = r["upstream"]["files"].get(name)
    if not recorded:
        return [f"{name}: no upstream file match recorded"]
    have = ev.get("blobs", {})
    if any(have.get(rel) != blob for rel, blob in recorded.items()):
        return [f"{name}: archive files differ from the recorded upstream blobs"]
    unmatched = set(have) - set(recorded) - {".cargo_vcs_info.json", "Cargo.lock", "Cargo.toml"}
    if unmatched or ("Cargo.toml" not in recorded and "Cargo.toml.orig" not in recorded):
        return [f"{name}: archive has files without an upstream match"]
    return []


# ---------------------------------------------------------------- inventory

def build_inventory(meta, target_meta, lock, locate):
    """`locate(package)` -> (crate archive path, unpacked source dir)."""
    scopes = reachability(meta, target_meta)
    members = set(meta["workspace_members"])
    locked = {(p["name"], p["version"], p.get("source")): p.get("checksum") for p in lock["package"]}
    ids = {p["id"]: f'{p["name"]}@{p["version"]}' for p in meta["packages"]}
    full = {n["id"]: n for n in meta["resolve"]["nodes"]}
    direct = {d["pkg"] for m in members for d in full.get(m, {}).get("deps", [])} - members
    features = {n["id"]: sorted(n.get("features", [])) for n in target_meta["resolve"]["nodes"]}
    packages, coverage = [], []
    seen_keys = set()
    for p in meta["packages"]:
        key = (p["name"], p["version"], p.get("source"))
        seen_keys.add(key)
        entry = {
            "name": p["name"],
            "version": p["version"],
            "source": p.get("source"),
            "workspace_member": p["id"] in members,
            "license_declared": p.get("license"),
            "repository": p.get("repository"),
            "authors": p.get("authors") or [],
            "direct": p["id"] in direct,
            "scopes": sorted(scopes[p["id"]]),
            "features": features.get(p["id"], []) if scopes[p["id"]] != {"other-target"} else [],
            "proc_macro": any("proc-macro" in t["kind"] for t in p.get("targets", [])),
            "depends_on": sorted(ids[d["pkg"]] for d in full.get(p["id"], {}).get("deps", [])),
        }
        if p["id"] not in members:
            if key not in locked:
                coverage.append(f'{ids[p["id"]]}: not in Cargo.lock')
            if p.get("source") is None:
                coverage.append(f'{ids[p["id"]]}: path package that is not a workspace member')
            entry["checksum"] = locked.get(key)
            crate, src = locate(p)
            entry["evidence"] = evidence_of(p, locked.get(key), crate, src)
        packages.append(entry)
    for key in locked:
        if key not in seen_keys:
            coverage.append(f"{key[0]}@{key[1]}: in Cargo.lock but not in cargo metadata")
    packages.sort(key=lambda e: (e["name"], e["version"], e["source"] or ""))
    return {"packages": packages, "coverage_problems": sorted(coverage)}


def external(inv):
    return [p for p in inv["packages"] if not p["workspace_member"]]


def counts(inv):
    ext = external(inv)
    scope = lambda s: sum(1 for p in ext if s in p["scopes"])
    return {
        "external_records": len(ext),
        "external_names": len({p["name"] for p in ext}),
        "workspace_members": len(inv["packages"]) - len(ext),
        "windows_normal": scope("normal"),
        "windows_build": scope("build"),
        "windows_dev": scope("dev"),
        "other_target_only": scope("other-target"),
        "windows_reachable_unique": sum(1 for p in ext if p["scopes"] != ["other-target"]),
        "proc_macro_crates": sum(1 for p in ext if p["proc_macro"]),
        "proc_macro_crates_windows": sum(1 for p in ext if p["proc_macro"] and p["scopes"] != ["other-target"]),
        "overlap_normal_build": sum(1 for p in ext if {"normal", "build"} <= set(p["scopes"])),
        "overlap_normal_dev": sum(1 for p in ext if {"normal", "dev"} <= set(p["scopes"])),
    }


# ---------------------------------------------------------------- evaluation

def pid(p):
    return f'{p["name"]}@{p["version"]}'


def approval_key(p):
    ev = p["evidence"]
    return {
        "name": p["name"],
        "version": p["version"],
        "source": p["source"],
        "checksum": p["checksum"],
        "license_declared": p["license_declared"],
        "scopes": p["scopes"],
        "features": p["features"],
        "external_evidence": {
            r["id"]: r.get("sha256") or r.get("page_sha256") for r in p.get("external", [])
        },
        "evidence": {r: f["sha256"] for r, f in ev["files"].items()},
        "source_notices": {r: f["sha256"] for r, f in ev["source_notices"].items()},
    }


def selection(p, policy, approval):
    """(license terms that apply to us, problem or None).

    A recorded review decides first, then the policy table, then the expression itself: of its
    alternatives the first one, in the order of the allow list, that the allow list covers whole.
    """
    expr = p["license_declared"]
    if not expr:
        return [], "no license expression"
    if approval and approval.get("selected"):
        return list(approval["selected"]), None
    rule = policy["expressions"].get(expr)
    if rule is not None:
        return list(rule), None
    try:
        chosen = spdx_expr.choose(expr, policy["allowed"])
    except spdx_expr.ExpressionError:
        if approval and approval.get("manual_reason"):
            return [], None
        return [], f"expression needs manual review: {expr}"
    if chosen is None:
        return [], f"no alternative of the expression is in the allow list: {expr}"
    return chosen, None


def block_id(block):
    return sha256(block.encode("utf-8"))


def technical_reasons(p, policy, approval, templates=None, reviewed=None):
    """What the evidence itself lacks; none of it is a matter of somebody's approval."""
    why = list(p["evidence"]["problems"])
    ids, problem = selection(p, policy, approval)
    if problem:
        why.append(problem)
    for i in ids:
        if i not in policy["allowed"]:
            why.append(f"license not in allow list: {i}")
    texts = [f["text"] for r, f in p["evidence"]["files"].items()]
    texts += [r["text"] for r in p.get("external", []) if r["kind"] == "license"]
    if not texts:
        why.append("no license text in the package")
    for i in ids:
        name = i.split(" WITH ")[0]
        marker = policy["text_markers"].get(i)
        if not texts:
            continue
        if templates and name in templates:
            found = any(name in identify(t, templates) for t in texts)
        else:
            found = bool(marker) and any(marker in " ".join(t.split()) for t in texts)
        if not found:
            why.append(f"no text for selected license {i}")
    notices = " ".join(
        " ".join(f["blocks"]) for f in p["evidence"]["source_notices"].values()
    )
    supplied = [" ".join(r["text"].split()) for r in p.get("external", []) if r["kind"] == "notice"]
    for need in policy.get("required_notices", []):
        if need["when_source_mentions"] in notices:
            if not any(all(s in t for s in need["must_contain"]) for t in supplied):
                why.append(f'required notice missing: {need["name"]}')
    blocks = [b for f in p["evidence"]["source_notices"].values() for b in f["blocks"]]
    unread = [b for b in blocks if block_id(b) not in (reviewed or {})]
    if unread and not (approval and approval.get("source_notice_review")):
        if approval is not None or reviewed is not None:
            why.append("embedded third-party notices not reviewed")
    return why


def review_reasons(p, approval):
    """What a person still has to sign: the review record of this exact package."""
    if approval is None:
        return ["not in approval list"]
    why = []
    current = approval_key(p)
    changed = [k for k, v in current.items() if approval.get(k) != v]
    if changed:
        why.append("approval is stale: " + ", ".join(changed))
    for issue in approval.get("open_issues", []):
        why.append("open issue: " + issue)
    return why


def evaluate_package(p, policy, approval, templates=None, reviewed=None):
    """Reasons this package is not acceptable (empty list = locally approved)."""
    return technical_reasons(p, policy, approval, templates, reviewed) + review_reasons(p, approval)


def attach(inv, by_package):
    for p in external(inv):
        p["external"] = by_package.get(pid(p), [])


def evaluate(inv, policy, approvals, templates=None, reviewed=None):
    """{package or group: reasons}. Each external package also gets its `selected` terms and the two
    lists the reasons come from: `technical_open` (evidence) and `review_open` (a person's record)."""
    index = {(a["name"], a["version"], a["source"]): a for a in approvals["packages"]}
    findings = {"coverage": list(inv["coverage_problems"])}
    used = set()
    for p in external(inv):
        key = (p["name"], p["version"], p["source"])
        used.add(key)
        approval = index.get(key)
        p["selected"] = selection(p, policy, approval)[0]
        p["technical_open"] = technical_reasons(p, policy, approval, templates, reviewed)
        p["review_open"] = review_reasons(p, approval)
        why = p["technical_open"] + p["review_open"]
        if why:
            findings[pid(p)] = why
    for key in sorted(set(index) - used, key=str):
        findings[f"{key[0]}@{key[1]}"] = ["approval entry for a package that is no longer locked"]
    if not findings["coverage"]:
        del findings["coverage"]
    return findings


# ---------------------------------------------------------------- classification

CLASSES = {
    "evidence-complete": "Technical evidence complete",
    "attribution-required": "Attribution required",
    "license-text-missing": "License text missing",
    "source-info-missing": "Source information missing",
    "version-feature-mismatch": "Version or feature mismatch",
    "third-party-code-review": "Third-party source code review required",
    "not-distributed": "Development dependency that is not distributed",
    "human-approval-required": "Human approval required",
    "legal-opinion-required": "Legal opinion required",
    "possible-conflict": "Possible real license conflict",
    "release-blocker": "Verified problem that blocks a release",
    "unverified": "Not verified yet",
}
# Terms that would oblige to publish source or to keep a license on the whole work.
RECIPROCAL = re.compile(r"^(A?GPL|LGPL|MPL|EPL|CDDL|EUPL|SSPL|OSL|CECILL|CC-BY-SA|CC-BY-NC|RPL|QPL)")
SHIPPED = ("windows-exe", "windows-exe-optional")
WEIGHT = {"windows-exe": "high", "windows-exe-optional": "high", "build-host": "medium",
          "workspace-dev": "low", "other-target": "low"}


def classify(p):
    """Findings of one external package: [{class, status, risk, detail}].

    status: open (something is missing), obligation (to be met when distributing), info, done.
    A missing human record never raises the technical risk and a complete technical record never
    stands for an approval.
    """
    place = p.get("distribution", "other-target")
    weight = WEIGHT[place]
    out = []

    def add(cls, status, risk, detail):
        out.append({"class": cls, "status": status, "risk": risk, "detail": detail})

    for why in p.get("technical_open", []):
        if why.startswith(("no license text", "no text for selected license")):
            add("license-text-missing", "open", weight, why)
        elif why.startswith("required notice missing"):
            add("attribution-required", "open", weight, why)
        elif why.startswith(("license not in allow list", "no alternative of the expression")):
            add("possible-conflict", "open", "critical" if place in SHIPPED else "medium", why)
        elif why.startswith("embedded third-party notices"):
            add("third-party-code-review", "open", weight, why)
        else:
            add("unverified", "open", weight, why)
    ev = p["evidence"]
    if not p.get("repository") and not ev.get("vcs_sha1"):
        add("source-info-missing", "open", "low", "no repository and no commit recorded in the package")
    own = [r for r in p.get("external", []) if r.get("origin") == "package-repository"]
    if own and ev.get("vcs_dirty"):
        add("unverified", "open", "low",
            "license text comes from the repository commit, and the archive was packed from a modified tree")
    for why in p.get("review_open", []):
        if why.startswith("approval is stale"):
            add("version-feature-mismatch", "open", "low", why)
        elif why.startswith("open issue"):
            add("legal-opinion-required", "open", "medium" if place in SHIPPED else "low", why)
        else:
            add("human-approval-required", "open", "low", why)
    if place in SHIPPED:
        add("attribution-required", "obligation", "none",
            "license text and copyright notices of " + " AND ".join(p.get("selected") or ["?"])
            + " go with every binary")
    else:
        add("not-distributed", "info", "none", f"{place}: not part of the Windows binary")
    if not p.get("technical_open"):
        add("evidence-complete", "done", "none", "expression, selected license text and notices verified")
    return out


def reciprocal_terms(p):
    """Reciprocal licenses the expression offers, and those among the selected ones."""
    try:
        offered = spdx_expr.terms(p["license_declared"] or "")
    except spdx_expr.ExpressionError:
        offered = []
    return ([t for t in offered if RECIPROCAL.match(t)],
            [t for t in p.get("selected", []) if RECIPROCAL.match(t)])


# ---------------------------------------------------------------- outputs

def render_inventory(inv, findings):
    packages = []
    for p in inv["packages"]:
        q = dict(p)
        if "evidence" in q:
            ev = q.pop("evidence")
            q["evidence"] = {r: f["sha256"] for r, f in ev["files"].items()}
            q["source_notices"] = {r: f["sha256"] for r, f in ev["source_notices"].items()}
            q["archive_verified"] = ev["verified"]
            q["upstream_commit"] = ev.get("vcs_sha1")
            q["upstream_path"] = ev.get("vcs_path")
            q["upstream_dirty"] = ev.get("vcs_dirty", False)
            q["external_evidence"] = {
                r["id"]: r.get("sha256") or r.get("page_sha256") for r in q.pop("external", [])
            }
            q["status"] = "open" if pid(p) in findings else "locally-approved"
            q["open_reasons"] = findings.get(pid(p), [])
            q["technical"] = "incomplete" if q.pop("technical_open", []) else "complete"
            q.pop("review_open", None)
            q.pop("text_ids", None)
        packages.append(q)
    doc = {
        "schema": SCHEMA,
        "note": "Project-specific format; not CycloneDX or SPDX. Not a release approval.",
        "target": TARGET,
        "counts": counts(inv),
        "coverage_problems": inv["coverage_problems"],
        "resolver_notes": inv.get("resolver_notes", []),
        "packages": packages,
    }
    return json.dumps(doc, indent=1, sort_keys=True, ensure_ascii=False) + "\n"


def summary(inv, approvals):
    """The numbers every report starts with."""
    ext = external(inv)
    place = lambda label: [p for p in ext if p.get("distribution") == label]
    done = lambda group: sum(1 for p in group if not p.get("technical_open"))
    out = {
        "external_packages": len(ext),
        "external_names": len({p["name"] for p in ext}),
        "workspace_members": len(inv["packages"]) - len(ext),
        "distribution": {label: len(place(label)) for label in DISTRIBUTION},
        "technical_complete": {label: done(place(label)) for label in DISTRIBUTION},
        "technical_open_packages": sum(1 for p in ext if p.get("technical_open")),
        "review_record_missing": sum(1 for p in ext if "not in approval list" in p.get("review_open", [])),
        "review_record_stale": sum(
            1 for p in ext if any(w.startswith("approval is stale") for w in p.get("review_open", []))),
        "open_issues": sum(
            1 for p in ext if any(w.startswith("open issue") for w in p.get("review_open", []))),
        "human_approval": approvals.get("human_approval"),
    }
    out["review_record_current"] = (
        len(ext) - out["review_record_missing"] - out["review_record_stale"])
    return out


STATUS = ("open", "obligation", "info", "done")
RISKS = ("critical", "high", "medium", "low", "none")
DECIDERS = ("engineering", "owner", "legal", "none")
PROJECT_FIELDS = ("id", "class", "risk", "status", "decision", "title", "where", "evidence", "reason", "fix")


def owner_digest(p):
    """What an acceptance of one package stands for: this version, content, license choice."""
    keys = ("name", "version", "source", "checksum", "license_declared", "scopes", "features",
            "external_evidence", "evidence", "source_notices", "selected")
    return hashlib.sha256(json.dumps([p.get(k) for k in keys], sort_keys=True).encode("utf-8")).hexdigest()


def owner_approval_problems(human, packages):
    """Why the owner's acceptance does not cover the packages linked into the Windows program.

    `packages` are the records of docs/sbom/lean-workspace.json. The acceptance names every package
    with a digest; a new, changed or missing one is open again. Packages of other platforms and of
    the build are never covered by it.
    """
    if not human:
        return ["no human approval is recorded"]
    if not isinstance(human, dict) or not isinstance(human.get("packages"), dict) \
            or not all(human.get(k) for k in ("by", "date", "statement")):
        return ["the human approval does not say who accepted what, and when"]
    linked = {pid(p): owner_digest(p) for p in packages
              if p.get("distribution") == "windows-exe" and not p.get("workspace_member")}
    out = [f"{k}: not covered by the human approval" for k in sorted(set(linked) - set(human["packages"]))]
    out += [f"{k}: changed since the human approval" for k in sorted(linked)
            if k in human["packages"] and human["packages"][k] != linked[k]]
    out += [f"{k}: approved, but not linked any more" for k in sorted(set(human["packages"]) - set(linked))]
    return out or ([] if linked else ["no linked package is known"])


def lock_problems(packages, lock):
    """Where the stored inventory and Cargo.lock name other packages or other archives.

    The owner's acceptance is compared with the stored inventory; it says something about the program
    only as long as the inventory describes the packages the build takes, and those are in the lock.
    """
    key = lambda p: (p["name"], p["version"], p["source"])
    stored = {key(p): p.get("checksum") for p in packages if p.get("source") and not p.get("workspace_member")}
    locked = {key(p): p.get("checksum") for p in lock.get("package", []) if p.get("source")}
    out = [f"{k[0]}@{k[1]}: in Cargo.lock, not in the inventory" for k in sorted(set(locked) - set(stored))]
    out += [f"{k[0]}@{k[1]}: in the inventory, not in Cargo.lock" for k in sorted(set(stored) - set(locked))]
    out += [f"{k[0]}@{k[1]}: other archive in Cargo.lock than in the inventory"
            for k in sorted(set(stored) & set(locked)) if stored[k] != locked[k]]
    return out


def project_problems(project):
    """The hand-written project findings must use the same words as the generated ones."""
    out, seen = [], set()
    for n, f in enumerate(project):
        name = f.get("id") or f"entry {n + 1}"
        missing = [k for k in PROJECT_FIELDS if not str(f.get(k, "")).strip()]
        if missing:
            out.append(f"{name}: no {', '.join(missing)}")
        for key, allowed in (("class", CLASSES), ("status", STATUS), ("risk", RISKS), ("decision", DECIDERS)):
            if f.get(key) and f[key] not in allowed:
                out.append(f"{name}: unknown {key} {f[key]}")
        if name in seen:
            out.append(f"{name}: id used twice")
        seen.add(name)
        if f.get("status") == "done" and f.get("class") not in ("evidence-complete", "not-distributed"):
            out.append(f"{name}: a finding of class {f.get('class')} cannot be marked done here; remove it "
                       "when it is solved and say so in the report")
    return out


def project_summary(project):
    open_ = [f for f in project if f.get("status") == "open"]
    count = lambda key: {v: sum(1 for f in open_ if f.get(key) == v)
                         for v in sorted({f.get(key) for f in open_})}
    return {"entries": len(project), "open": len(open_), "open_by_class": count("class"),
            "open_by_decision": count("decision"), "open_by_risk": count("risk")}


def render_findings(inv, approvals):
    rows, offered, chosen = [], {}, {}
    for p in external(inv):
        for f in classify(p):
            rows.append({"package": pid(p), "distribution": p.get("distribution"), **f})
        a, b = reciprocal_terms(p)
        if a:
            offered[pid(p)] = {"expression": p["license_declared"], "offered": a,
                               "selected": p.get("selected", [])}
        if b:
            chosen[pid(p)] = b
    by_class = {}
    for r in rows:
        if r["status"] == "open":
            by_class[r["class"]] = by_class.get(r["class"], 0) + 1
    doc = {
        "schema": "leandicom-findings/1",
        "note": "Engineering record of a local audit. Not legal advice and not a release approval.",
        "classes": CLASSES,
        "summary": summary(inv, approvals),
        "open_by_class": dict(sorted(by_class.items())),
        "reciprocal_license_offered_not_selected": offered,
        "reciprocal_license_selected": chosen,
        "coverage_problems": inv["coverage_problems"],
        "resolver_notes": inv.get("resolver_notes", []),
        "package_findings": rows,
    }
    return json.dumps(doc, indent=1, ensure_ascii=False) + "\n"


def expression(p):
    """The declared expression in today's SPDX spelling, or the text as written if it does not parse."""
    try:
        alts = spdx_expr.alternatives(p["license_declared"] or "")
    except spdx_expr.ExpressionError:
        return p["license_declared"]
    parts = [" AND ".join(a) if len(a) == 1 or len(alts) == 1 else "(" + " AND ".join(a) + ")" for a in alts]
    return " OR ".join(parts)


def render_table(inv):
    """One row per external package, for a spreadsheet."""
    head = ["name", "version", "distribution", "direct", "scopes", "proc_macro", "license_declared",
            "license_spdx", "license_selected", "license_texts", "notice_files", "embedded_notice_files",
            "repository", "upstream_commit", "authors", "checksum_sha256", "features", "technical",
            "open_classes", "highest_risk", "open_reasons"]
    order = ["none", "low", "medium", "high", "critical"]
    out = io.StringIO()
    w = csv.writer(out, lineterminator="\n")
    w.writerow(head)
    for p in external(inv):
        ev = p["evidence"]
        found = classify(p)
        opened = [f for f in found if f["status"] == "open"]
        texts = [f"{rel} [{'+'.join(ids) or 'unrecognised'}]" for rel, ids in sorted(p.get("text_ids", {}).items())]
        notice = [rel for rel in ev["files"] if posixpath.basename(rel).lower().startswith("notice")]
        w.writerow([
            p["name"], p["version"], p.get("distribution", ""), "yes" if p.get("direct") else "no",
            " ".join(p["scopes"]), "yes" if p["proc_macro"] else "no", p["license_declared"] or "",
            expression(p) or "", " AND ".join(p.get("selected", [])), "; ".join(texts), "; ".join(notice),
            len(ev["source_notices"]), p.get("repository") or "", ev.get("vcs_sha1") or "",
            "; ".join(p.get("authors", [])), p.get("checksum") or "", " ".join(p["features"]),
            "incomplete" if p.get("technical_open") else "complete",
            " ".join(sorted({f["class"] for f in opened})),
            max((f["risk"] for f in opened), key=order.index, default="none"),
            " | ".join(p.get("technical_open", []) + p.get("review_open", [])),
        ])
    return out.getvalue()


def render_cyclonedx(inv, product_version):
    """CycloneDX 1.5 JSON. No timestamp and no serial number: the same inputs give the same bytes."""
    components = []
    for p in external(inv):
        ev = p["evidence"]
        c = {
            "type": "library",
            "bom-ref": f'pkg:cargo/{p["name"]}@{p["version"]}',
            "name": p["name"],
            "version": p["version"],
            "purl": f'pkg:cargo/{p["name"]}@{p["version"]}',
            "scope": "required" if p.get("distribution") == "windows-exe" else "excluded",
            "licenses": [{"expression": expression(p)}] if p["license_declared"] else [],
            "properties": [
                {"name": "leandicom:distribution", "value": p.get("distribution", "")},
                {"name": "leandicom:license-selected", "value": " AND ".join(p.get("selected", []))},
                {"name": "leandicom:technical-evidence",
                 "value": "incomplete" if p.get("technical_open") else "complete"},
            ],
        }
        if p.get("checksum"):
            c["hashes"] = [{"alg": "SHA-256", "content": p["checksum"]}]
        if p.get("repository"):
            ref = {"type": "vcs", "url": p["repository"]}
            if ev.get("vcs_sha1"):
                ref["comment"] = "commit " + ev["vcs_sha1"]
            c["externalReferences"] = [ref]
        components.append(c)
    doc = {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "version": 1,
        "metadata": {
            "component": {"type": "application", "bom-ref": "leandicom-rs", "name": "LeanDicom",
                          "version": product_version},
            "properties": [
                {"name": "leandicom:target", "value": TARGET},
                {"name": "leandicom:note",
                 "value": "scope required = linked into the Windows binary built with default features; "
                          "excluded = build host, tests or other platforms. The Rust standard library and "
                          "the Windows system libraries are not Cargo packages and are not listed."},
            ],
        },
        "components": components,
    }
    return json.dumps(doc, indent=1, ensure_ascii=False) + "\n"


def fenced(text):
    fence = "```"
    while fence in text:
        fence += "`"
    return f"{fence}text\n{text.rstrip(chr(10))}\n{fence}\n"


STD_NOTE = """## Rust standard library

The binary links the Rust standard library statically. It is licensed `MIT OR Apache-2.0`; parts carry
other notices (Unicode data under `Unicode-3.0`, compiler-builtins and LLVM-derived parts under
`Apache-2.0 WITH LLVM-exception`, and the bundled crates listed by the toolchain). The complete notice
file is the one the Rust project ships with the toolchain that built the binary,
`share/doc/rust/COPYRIGHT-library.html`; the copy kept with this project is
`docs/licenses/rust/COPYRIGHT-library.html` and goes with every binary.

## Windows components

The binary loads the Microsoft C runtime (`VCRUNTIME140.dll`, Universal CRT) and Windows system
libraries at run time. None of them is part of this binary and none is redistributed with it. The user
interface text is drawn with the Segoe UI font installed with Windows; no font is part of this binary.

## Material in the project's own code

- Tone curve of the cinematic renderer (`cinematic_film.wgsl`, function `curve`): the fitted curve
  published by Krzysztof Narkowicz, "ACES Filmic Tone Mapping Curve" (2016), offered by its author
  under CC0 or the MIT license; used here under CC0-1.0.
- DICOM tag and UID tables reach the binary through `dicom-dictionary-std` (see its entry and the
  OFFIS notice there).

DICOM® is the registered trademark of the National Electrical Manufacturers Association for its
Standards publications relating to digital communications of medical information.
"""


def render_notices(inv, findings, only=None, title="Third-party notices"):
    """`only`: the distribution labels to include; None lists every locked package."""
    chosen = [p for p in external(inv) if only is None or p.get("distribution") in only]
    out = [f"# {title}\n"]
    open_technical = sum(1 for p in chosen if p.get("technical_open"))
    if open_technical:
        out.append(
            f"**DRAFT — INCOMPLETE.** {open_technical} of these packages lack evidence "
            "(see docs/sbom/findings.json). Do not ship this file as the final notice set.\n"
        )
    elif findings:
        out.append(
            "**Engineering draft.** The evidence for these packages is complete; no human release "
            "approval is recorded (see `tools/license_approvals.json`).\n"
        )
    if only is None:
        out.append(
            "Generated by `python tools/license_audit.py report`. Lists every locked third-party package "
            "(wider than what a Windows binary links).\n"
        )
    else:
        out.append(
            "Generated by `python tools/license_audit.py report`. Lists the third-party packages linked "
            f"into the Windows binary built with default features ({len(chosen)} packages), with the license "
            "selected for each where the package offers a choice.\n"
        )
    extra = " selected |" if only is not None else ""
    out.append(f"## Packages\n\n| package | declared |{extra} scope | texts |\n|---|---|{'---|' if extra else ''}---|---|")
    texts = {}
    for p in chosen:
        refs = []
        own = [(rel, f["sha256"], f["text"]) for rel, f in p["evidence"]["files"].items()]
        own += [
            (r["path"], r["sha256"], r["text"])
            for r in p.get("external", []) if r["kind"] in ("license", "notice")
        ]
        for rel, digest, text in own:
            short = digest[:16]
            texts.setdefault(short, [text, []])[1].append(f"{pid(p)}: {rel}")
            refs.append(short)
        picked = f' {" AND ".join(p.get("selected", []))} |' if extra else ""
        out.append(
            f'| {pid(p)} | {p["license_declared"]} |{picked} {", ".join(p["scopes"])} | '
            f'{" ".join(refs) or "**MISSING**"} |'
        )
    out.append("\n## Notices embedded in source files\n")
    notices = {}
    for p in chosen:
        for rel, f in p["evidence"]["source_notices"].items():
            for block in f["blocks"]:
                notices.setdefault(block, []).append(f"{pid(p)}: {rel}")
    for block, users in notices.items():
        out.append(f"### {'; '.join(users)}\n\n" + fenced(block))
    if only is not None:
        out.append(STD_NOTE)
    out.append("## License, copyright and NOTICE texts\n")
    for short in sorted(texts):
        text, users = texts[short]
        out.append(f"### {short}\n\nUsed by: {'; '.join(users)}\n\n" + fenced(text))
    return "\n".join(out)


# ---------------------------------------------------------------- command line

def lab_workspaces(root, policy):
    """The separate experiment workspaces under tools/ have lock files of their own. For each one:
    the registry packages the root lock does not have, with the license their archive declares.
    Nothing in them is built into the product; they matter when the source tree is published."""
    listed = [p for p in source_files.tracked(root) if p.rsplit("/", 1)[-1] == "Cargo.lock"]
    with open(os.path.join(root, "Cargo.lock"), "rb") as f:
        known = {(p["name"], p["version"]) for p in tomllib.load(f)["package"]}
    home = os.environ.get("CARGO_HOME") or os.path.join(os.path.expanduser("~"), ".cargo")
    caches = []
    cache_root = os.path.join(home, "registry", "cache")
    if os.path.isdir(cache_root):
        caches = sorted(os.path.join(cache_root, d) for d in os.listdir(cache_root))
    out = []
    for rel in sorted(listed):
        if rel == "Cargo.lock":
            continue
        with open(os.path.join(root, rel), "rb") as f:
            lock = tomllib.load(f)
        extra = []
        for p in lock.get("package", []):
            if not p.get("source") or (p["name"], p["version"]) in known:
                continue
            row = {"name": p["name"], "version": p["version"], "license_declared": None,
                   "selected": [], "archive": "not in local cache"}
            for cache in caches:
                path = os.path.join(cache, f'{p["name"]}-{p["version"]}.crate')
                if not os.path.isfile(path):
                    continue
                digest, files, _ = read_crate(path)
                if digest != p.get("checksum"):
                    row["archive"] = "hash differs from the lock"
                    break
                row["archive"] = "verified"
                manifest = tomllib.loads(text_of(files.get("Cargo.toml", b"")))
                row["license_declared"] = manifest.get("package", {}).get("license")
                row["selected"] = selection(row, policy, None)[0]
                break
            extra.append(row)
        extra.sort(key=lambda r: (r["name"], r["version"]))
        out.append({"lock": rel, "packages": len(lock.get("package", [])), "not_in_root_lock": extra})
    return out


def cargo(root, *args):
    r = subprocess.run(["cargo", *args], cwd=root, capture_output=True, check=True)
    return r.stdout.decode("utf-8")


def locate(package):
    src = os.path.dirname(package["manifest_path"])
    index_dir = os.path.dirname(src)
    registry = os.path.dirname(os.path.dirname(index_dir))
    if package.get("source", "") and package["source"].startswith("registry+"):
        name = os.path.basename(src) + ".crate"
        return os.path.join(registry, "cache", os.path.basename(index_dir), name), src
    return None, src


def apply_tree(root, inv, features):
    """Scopes come from the graph cargo resolves and builds (`cargo tree`), not from the wider
    dependency table of `cargo metadata`, which also lists optional edges no build enables.
    Where the two differ the difference is recorded, and the tree decides."""
    scopes, _ = tree_graph(root, ["--workspace"], features)
    place = distribution(root)
    known = {(p["name"], p["version"]) for p in inv["packages"]}
    for key in sorted(set(scopes) - known):
        inv["coverage_problems"].append(f"{key[0]}@{key[1]}: built by cargo tree but not in cargo metadata")
    notes = []
    for p in inv["packages"]:
        key = (p["name"], p["version"])
        new = sorted(scopes.get(key, {"other-target"}))
        if not p["workspace_member"] and new != p["scopes"]:
            notes.append(f'{pid(p)}: cargo metadata lists it as {"+".join(p["scopes"])}, '
                         f'the resolved Windows graph has it as {"+".join(new)}')
        p["scopes"] = new
        if new == ["other-target"]:
            p["features"] = []
        p["distribution"] = place.get(key) or ("other-target" if new == ["other-target"] else "workspace-dev")
    inv["resolver_notes"] = notes


def optional_only(lock, full_ids, default_ids):
    """Split the lock for the default graph: entries only optional features pull in are set aside.
    An entry unknown to both graphs stays, so it is still reported as a coverage problem."""
    skip = full_ids - default_ids
    kept, dropped = [], []
    for p in lock["package"]:
        pid = f"{p['name']}@{p['version']}"
        (dropped if pid in skip else kept).append(pid if pid in skip else p)
    return {**lock, "package": kept}, sorted(dropped)


def load(root, default_graph=False):
    """Inventory of the whole lock (`--all-features`), or of the graph built without optional features."""
    base = ["metadata", "--format-version", "1", "--locked", "--offline"]
    features = [] if default_graph else ["--all-features"]
    full = json.loads(cargo(root, *base, "--all-features"))
    base += features
    meta = json.loads(cargo(root, *base))
    target_meta = json.loads(cargo(root, *base, "--filter-platform", TARGET))
    with open(os.path.join(root, "Cargo.lock"), "rb") as f:
        lock = tomllib.load(f)
    dropped = []
    if default_graph:
        ids = lambda m: {f"{p['name']}@{p['version']}" for p in m["packages"]}
        lock, dropped = optional_only(lock, ids(full), ids(meta))
    inv = build_inventory(meta, target_meta, lock, locate)
    apply_tree(root, inv, features)
    inv["optional_excluded"] = dropped
    return inv


def read_json(root, rel, default=None):
    path = os.path.join(root, rel)
    if default is not None and not os.path.exists(path):
        return default
    with open(path, encoding="utf-8") as f:
        return json.load(f)


def write(root, rel, text):
    path = os.path.join(root, rel)
    os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)


def stale(root, outputs):
    bad = []
    for rel, want in outputs.items():
        try:
            with open(os.path.join(root, rel), "rb") as f:
                have = text_of(f.read())
        except OSError:
            have = None
        if have != want.replace("\r\n", "\n"):
            bad.append(rel)
    return bad


def path_leaks(outputs):
    """Local paths or the local user name must never reach generated files."""
    home = os.path.expanduser("~")
    user = os.path.basename(home)
    needles = [home, home.replace("\\", "/"), "file://", ".cargo\\registry", ".cargo/registry"]
    bad = [rel for rel, t in outputs.items() if any(n in t for n in needles)]
    if len(user) > 2:
        rx = re.compile(rf"[\\/]{re.escape(user)}[\\/]")
        bad += [rel for rel, t in outputs.items() if rx.search(t) and rel not in bad]
    return bad


MODES = (["report"], ["check"], ["propose"], ["check", "--default-features"], ["check", "--technical"])


def main(argv, root):
    if argv not in MODES:
        print(__doc__)
        return 2
    default_graph = argv == ["check", "--default-features"]
    technical_only = argv == ["check", "--technical"]
    inv = load(root, default_graph)
    policy = read_json(root, POLICY)
    approvals = read_json(root, APPROVALS, {"packages": []})
    records = read_json(root, EVIDENCE, {"records": []})["records"]
    reviewed = read_json(root, NOTICE_REVIEW, {"blocks": {}})["blocks"]
    project = read_json(root, PROJECT_FINDINGS, {"findings": []})["findings"]
    templates, template_problems = load_templates(root)
    withheld = withheld_evidence(root, records)
    by_package, evidence_problems = load_evidence(root, records, inv, withheld)
    attach(inv, by_package)
    for p in external(inv):
        ids = {rel: identify(f["text"], templates) for rel, f in p["evidence"]["files"].items()}
        ids.update({r["path"]: identify(r["text"], templates)
                    for r in p["external"] if r["kind"] == "license"})
        p["text_ids"] = ids
    findings = evaluate(inv, policy, approvals, templates, reviewed)
    if evidence_problems or template_problems:
        findings["evidence"] = evidence_problems + template_problems
    if project_problems(project):
        findings["project-findings"] = project_problems(project)
    version = next((p["version"] for p in inv["packages"] if p["name"] == PRODUCT), "0")
    outputs = {
        INVENTORY: render_inventory(inv, findings),
        NOTICES: render_notices(inv, findings),
        EXE_NOTICES: render_notices(inv, findings, ("windows-exe",),
                                    "Third-party notices for the LeanDicom Windows binary"),
        FINDINGS: render_findings(inv, approvals),
        TABLE: render_table(inv),
        CYCLONEDX: render_cyclonedx(inv, version),
    }
    labs = lab_workspaces(root, policy)
    if labs:  # the published source holds none of them
        outputs[LABS] = json.dumps({"lab_workspaces": labs}, indent=1, ensure_ascii=False) + "\n"
    leaks = path_leaks(outputs)
    print(json.dumps(counts(inv)))
    if default_graph:
        argv = ["check"]
        print(f"default features: {len(inv['optional_excluded'])} optional-only lock entries excluded; "
              "generated reports describe the all-features graph and are not compared")
        outputs = {}
    if argv == ["propose"]:
        entries = []
        for p in external(inv):
            e = approval_key(p)
            e["selected"] = p["selected"]
            entries.append(e)
        write(root, PROPOSAL, json.dumps({"packages": entries}, indent=1) + "\n")
        print(f"candidates written to {PROPOSAL}; review before copying anything into {APPROVALS}")
        return 0
    if argv == ["report"]:
        if leaks:
            print("path leak, nothing written:", ", ".join(leaks))
            return 1
        for rel, text in outputs.items():
            write(root, rel, text)
        print(f"wrote {', '.join(outputs)}; open findings: {len(findings)}")
        return 0
    old = stale(root, outputs)
    for rel in old:
        print(f"STALE generated file: {rel} (run `report`)")
    for rel in leaks:
        print(f"PATH LEAK: {rel}")
    for name in sorted(withheld):
        print(f"WITHHELD evidence {name}: not part of the published source ({MANIFEST}); its address, commit "
              "and SHA-256 are recorded, its content was not checked here")
    groups = [n for n in ("coverage", "evidence", "project-findings") if n in findings]
    ext = external(inv)
    technical = groups + [pid(p) for p in ext if p["technical_open"]]
    if technical_only:
        for name in groups:
            print(f"OPEN {name}: {'; '.join(findings[name])}")
        for p in ext:
            if p["technical_open"]:
                print(f"OPEN {pid(p)} [{p['distribution']}]: {'; '.join(p['technical_open'])}")
    else:
        for name, why in findings.items():
            print(f"OPEN {name}: {'; '.join(why)}")
    for label, pred in (
        ("windows distribution candidates (normal)", lambda s: "normal" in s),
        ("windows build and dev only", lambda s: "normal" not in s and s != ["other-target"]),
        ("other targets only", lambda s: s == ["other-target"]),
    ):
        group = [p for p in ext if pred(p["scopes"])]
        print(f"{label}: {sum(pid(p) in findings for p in group)} open of {len(group)}")
    s = summary(inv, approvals)
    for label in DISTRIBUTION:
        print(f"{label}: technical evidence complete for {s['technical_complete'][label]} "
              f"of {s['distribution'][label]}")
    print(f"technical findings: {len(technical)} open")
    print(f"review records: {s['review_record_current']} current, {s['review_record_stale']} stale, "
          f"{s['review_record_missing']} missing; open issues: {s['open_issues']}")
    if not os.path.exists(os.path.join(root, PROJECT_FINDINGS)):
        print("project findings (not about one package): not part of this source; the project owner keeps the list")
    else:
        ps = project_summary(project)
        who = ", ".join(f"{k} {v}" for k, v in ps["open_by_decision"].items())
        print(f"project findings (not about one package): {ps['open']} open of {ps['entries']}"
              + (f" ({who})" if who else ""))
    with open(os.path.join(root, "docs", "sbom", "lean-workspace.json"), encoding="utf-8") as f:
        unapproved = owner_approval_problems(s["human_approval"], json.load(f)["packages"])
    for why in unapproved:
        print(f"OPEN human approval: {why}")
    print("human approval: " + ("NOT COMPLETE" if unapproved else
          f"recorded for the {len(s['human_approval']['packages'])} packages linked into the Windows program, no others"))
    if technical_only:
        failed = bool(technical or old or leaks)
        print(f"technical evidence check: {'FAIL' if failed else 'PASS'} ({len(technical)} open). "
              "This is not a license approval and not a release approval.")
        return 1 if failed else 0
    failed = bool(findings or old or leaks or unapproved)
    print(f"local license check: {'FAIL' if failed else 'PASS'} ({len(findings)} open). "
          "This is not a release approval.")
    return 1 if failed else 0


if __name__ == "__main__":
    try:
        sys.stdout.reconfigure(encoding="utf-8")
        sys.exit(main(sys.argv[1:], os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
    except (OSError, subprocess.CalledProcessError, ValueError, KeyError, tarfile.TarError) as e:
        print(f"tool error: {type(e).__name__}: {e}", file=sys.stderr)
        sys.exit(2)
