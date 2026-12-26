#!/usr/bin/env python3
"""One-off, read-only acquisition of public license evidence (06C.1). NOT used by `check` or `report`.

    python tools/fetch_license_evidence.py        # needs network; writes docs/licenses/

Only anonymous HTTPS GETs to the allowed official hosts; redirects are re-checked; nothing is uploaded and
nothing downloaded is executed. Upstream is accepted only if it matches the locked .crate byte for byte.
NEMA pages and the GPL-2.0 kernel file are referenced by URL and hash, not copied into the repository.
"""
import datetime
import glob
import hashlib
import json
import os
import re
import sys
import urllib.parse
import urllib.request

import license_audit as A

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DIR = "docs/licenses"


class Redirects(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        check_url(newurl)
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def check_url(url):
    if not A.allowed_url(url):
        raise SystemExit(f"refused URL: {url}")


def get(url):
    check_url(url)
    req = urllib.request.Request(url, headers={"User-Agent": "license-evidence-fetch/1"})
    with urllib.request.build_opener(Redirects).open(req, timeout=60) as r:
        return r.read()


def raw(repo, commit, path):
    return f"https://raw.githubusercontent.com/{repo}/{commit}/{path}"


DICOM_RS = "065cd3a8fb085a983790527eeab7cb07a7244194"
ENCODING = "779a7160e3a532a449a28d50c30bc9df76154227"
DCMTK_COPYRIGHT = "f108dbca0d9e23f9a499c4afbe2d248b5ce8d50a"
DCMTK_DIC = "db37a58d69ff6b058eb99c93a17bc308819b0fbb"
LIBC = "ccc2ff4aaab962f7fde7b8edda7379c045b1ca12"
LINUX = "8a696a29c6905594e4abf78eaafcb62165ac61f1"

DICOM_PACKAGES = ["core", "dictionary-std", "encoding", "object", "parser", "transfer-syntax-registry"]
INDEX = ["japanese", "korean", "simpchinese", "singlebyte", "tradchinese"]


def main():
    with open(os.path.join(ROOT, "docs/sbom/lean-workspace.json"), encoding="utf-8") as f:
        locked = {p["name"]: p for p in json.load(f)["packages"] if not p["workspace_member"]}
    old = {}
    try:
        with open(os.path.join(ROOT, DIR, "evidence.json"), encoding="utf-8") as f:
            old = {r["id"]: r for r in json.load(f)["records"]}
    except OSError:
        pass
    today = datetime.date.today().isoformat()
    registry = glob.glob(os.path.expanduser("~/.cargo/registry/cache/*"))

    def archive(name):
        p = locked[name]
        for d in registry:
            path = os.path.join(d, f'{name}-{p["version"]}.crate')
            if os.path.isfile(path):
                digest, files, _ = A.read_crate(path)
                if digest != p["checksum"]:
                    raise SystemExit(f"{name}: archive differs from Cargo.lock")
                return files
        raise SystemExit(f"{name}: archive not cached")

    def pkgs(*names):
        return [{k: locked[n][k] for k in ("name", "version", "checksum")} for n in names]

    def match(repo, commit, name, subdir):
        """Every published file (except cargo's rewritten manifest) must be the upstream git blob."""
        url = f"https://api.github.com/repos/{repo}/git/trees/{commit}?recursive=1"
        tree = {e["path"]: e["sha"] for e in json.loads(get(url))["tree"]}
        files = archive(name)
        rewritten = "Cargo.toml.orig" in files
        out = {}
        for rel, data in files.items():
            if rel in (".cargo_vcs_info.json", "Cargo.lock") or (rewritten and rel == "Cargo.toml"):
                continue
            up = "Cargo.toml" if rel == "Cargo.toml.orig" else rel
            up = f"{subdir}/{up}" if subdir else up
            if tree.get(up) != A.git_blob(data):
                raise SystemExit(f"{name}: {rel} differs from {repo}@{commit[:8]}")
            out[rel] = tree[up]
        return out

    records = []

    def add(id, kind, url, names, scope, reason, data=None, rel=None, **extra):
        r = {"id": id, "kind": kind, "url": url, "packages": pkgs(*names), "scope": scope, "reason": reason}
        r.update(extra)
        if data is not None:
            path = f"{DIR}/{rel}"
            full = os.path.join(ROOT, path)
            os.makedirs(os.path.dirname(full), exist_ok=True)
            with open(full, "wb") as f:
                f.write(data)
            r["path"], r["sha256"] = path, A.sha256(data)
        same = old.get(id, {}).get("sha256") == r.get("sha256")
        r["retrieved"] = old[id]["retrieved"] if id in old and same else today
        records.append(r)
        print("ok", id)

    dicom = ["dicom-" + n for n in DICOM_PACKAGES]
    upstream = {n: match("Enet4/dicom-rs", DICOM_RS, "dicom-" + n, n) for n in DICOM_PACKAGES}
    for name, lic in (("LICENSE-MIT", "MIT"), ("LICENSE-APACHE", "Apache-2.0")):
        url = raw("Enet4/dicom-rs", DICOM_RS, name)
        add(f"dicom-rs-{name}", "license", url, dicom, "all targets",
            "Repository-root license at the commit recorded in each archive; no per-crate license or NOTICE "
            "file exists at that commit. MIT branch is selected.",
            get(url), f"dicom-rs/{name}", license=lic, commit=DICOM_RS,
            upstream={"repo": "Enet4/dicom-rs", "files": {f"dicom-{n}": upstream[n] for n in DICOM_PACKAGES}})

    index = ["encoding-index-" + n for n in INDEX] + ["encoding_index_tests"]
    files = {"encoding-index-" + n: match("lifthrasiir/rust-encoding", ENCODING, "encoding-index-" + n,
                                          "src/index/" + n) for n in INDEX}
    files["encoding_index_tests"] = match("lifthrasiir/rust-encoding", ENCODING, "encoding_index_tests",
                                          "src/index/tests")
    url = raw("lifthrasiir/rust-encoding", ENCODING, "LICENSE.txt")
    add("rust-encoding-LICENSE", "notice", url, index, "all targets",
        "Repository license (MIT, Kang Seonghoon). index_tests.rs refers to it; the index crates declare "
        "CC0-1.0. Kept so the copyright notice travels with the code.",
        get(url), "rust-encoding/LICENSE.txt", license="MIT", commit=ENCODING,
        upstream={"repo": "lifthrasiir/rust-encoding", "files": files})

    url = "https://creativecommons.org/publicdomain/zero/1.0/legalcode.en"
    page = get(url)
    body = A.html_div(page.decode("utf-8"), "legal-code-body").encode("utf-8")
    add("cc0-1.0-fragment", "source-proof", url, index, "all targets",
        "Legal code element cut from the official page.", body, "cc0-1.0/legal-code-body.html",
        page_sha256=A.sha256(page))
    add("cc0-1.0-text", "license", url, index, "all targets",
        "Plain text derived from the fragment; license declared by each crate's own manifest.",
        A.html_text(body.decode("utf-8")).encode("utf-8"), "cc0-1.0/CC0-1.0.txt",
        license="CC0-1.0", derived_from="cc0-1.0-fragment", derivation="html-text")

    url = raw("DCMTK/dcmtk", DCMTK_COPYRIGHT, "COPYRIGHT")
    full = get(url)
    add("dcmtk-COPYRIGHT", "source-proof", url, ["dicom-dictionary-std"], "all targets",
        "Complete upstream file; only the general OFFIS section applies to the dictionary.",
        full, "dcmtk/COPYRIGHT", commit=DCMTK_COPYRIGHT)
    lines = full.split(b"\n")
    end = next(i for i, ln in enumerate(lines) if ln.strip() == b"*/") + 1
    add("dcmtk-OFFIS-notice", "notice", url, ["dicom-dictionary-std"], "all targets",
        "General DCMTK copyright, conditions and disclaimer (BSD-3-Clause form). dicom.dic refers to it. "
        "Other modules' terms are not applied: no DCMTK library is linked.",
        b"\n".join(lines[:end]) + b"\n", "dcmtk/OFFIS-notice.txt", license="BSD-3-Clause",
        commit=DCMTK_COPYRIGHT, derived_from="dcmtk-COPYRIGHT", derivation=f"lines:1-{end}")
    url = raw("DCMTK/dcmtk", DCMTK_DIC, "dcmdata/data/dicom.dic")
    add("dcmtk-dicom.dic", "source-proof", url, ["dicom-dictionary-std"], "all targets",
        "DICOM 2026d dictionary. All 5274 Tag constants of tags.rs occur in it; the previous revision "
        "(2026c) misses one. tags.rs was regenerated 2026-10-10, before any later dictionary. This is "
        "correspondence evidence, not a commit recorded by the publisher.",
        get(url), "dcmtk/dicom.dic", commit=DCMTK_DIC)

    for id, url, names, reason, quote in (
        ("nema-terms", "https://www.dicomstandard.org/dicom-terms-conditions", ["dicom-dictionary-std"],
         "Website terms of the standard's publisher; no redistribution grant for data derived from PS3.6.",
         "any reproduction, distribution, or retransmission of any information contained on this site "
         "without the prior written consent of NEMA is prohibited"),
        ("nema-ps3.6-notice",
         "https://dicom.nema.org/medical/dicom/current/output/chtml/part06/chapter_Notice.html",
         ["dicom-dictionary-std"], "PS3.6 Notice and Disclaimer: contains no redistribution grant.", None),
        ("linux-ioctl.rs", raw("torvalds/linux", LINUX, "rust/kernel/ioctl.rs"), ["libc"],
         "File that libc's linux_like/mod.rs says it was adapted from.", "SPDX-License-Identifier: GPL-2.0"),
    ):
        data = get(url)
        if quote and quote.split()[0] not in data.decode("utf-8", "replace"):
            raise SystemExit(f"{id}: quoted text not found")
        add(id, "reference", url, names, "all targets", reason, page_sha256=A.sha256(data), quote=quote)

    match("rust-lang/libc", LIBC, "libc", "")
    print("ok libc archive matches upstream", LIBC[:8])

    # Records written by fetch_license_texts.py (13A) carry an "origin" and are not this tool's to drop.
    records += [r for r in old.values() if r.get("origin")]
    doc = {"schema": "leandicom-license-evidence/1", "records": records}
    with open(os.path.join(ROOT, DIR, "evidence.json"), "w", encoding="utf-8", newline="\n") as f:
        f.write(json.dumps(doc, indent=1, ensure_ascii=False) + "\n")


if __name__ == "__main__":
    sys.exit(main())
