#!/usr/bin/env python3
"""Read-only acquisition of public license texts (13A). NOT used by `check` or `report`.

    python tools/fetch_license_texts.py templates   # official SPDX texts -> docs/licenses/spdx/
    python tools/fetch_license_texts.py upstream    # texts missing from a published archive -> docs/licenses/upstream/
    python tools/fetch_license_texts.py extra       # texts of projects a package took code from -> docs/licenses/origin/
    python tools/fetch_license_texts.py toolchain   # the Rust standard library notice file -> docs/licenses/rust/

Only anonymous HTTPS GETs to the hosts `license_audit.HOSTS` allows; nothing is uploaded and nothing
downloaded is executed. `upstream` takes a text only from the package's own repository, at the commit
the published archive itself names in `.cargo_vcs_info.json`, from the package's directory or from the
repository root. `extra` reads the hand-written list tools/license_extra_notices.json: a package names another
project as the origin of some code and does not carry that project's notice. `toolchain` copies a file of the installed toolchain and needs no network.
The older `fetch_license_evidence.py` keeps the records it wrote in 06C.1; both tools leave each other's
records alone.
"""
import datetime
import json
import os
import posixpath
import re
import shutil
import subprocess
import sys
import urllib.error
import urllib.parse
import urllib.request

import license_audit as A
import spdx_expr

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SPDX_REPO = "spdx/license-list-data"
SPDX_TAG = "v3.29.0"
SPDX_COMMIT = "31ba1a50e5397e00a304dbadc76531740e89ee48"
# Texts the policy allows, and the ones that appear as the other side of a choice.
SPDX_IDS = ["MIT", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "Zlib", "Unicode-3.0", "CC0-1.0",
            "BSL-1.0", "0BSD", "Unlicense"]
# File names to try for a license, the most specific first.
NAMES = {
    "MIT": ["LICENSE-MIT", "LICENSE-MIT.txt", "LICENSE-MIT.md", "LICENSE_MIT", "license-mit", "LICENSE.MIT",
            "MIT-LICENSE", "LICENSES/MIT.txt"],
    "Apache-2.0": ["LICENSE-APACHE", "LICENSE-APACHE.txt", "LICENSE-APACHE.md", "LICENSE_APACHE",
                   "license-apache", "LICENSE-Apache-2.0", "LICENSE.APACHE", "LICENSES/Apache-2.0.txt"],
    "Zlib": ["LICENSE-ZLIB", "LICENSE-ZLIB.txt", "LICENSE-ZLIB.md", "LICENSES/Zlib.txt"],
    "BSD-3-Clause": ["LICENSE-BSD", "LICENSE-BSD-3-Clause"],
    "BSD-2-Clause": ["LICENSE-BSD", "LICENSE-BSD-2-Clause"],
}
GENERAL = ["LICENSE", "LICENSE.txt", "LICENSE.md", "LICENCE", "LICENCE.txt", "License.txt", "license.txt",
           "license", "COPYING", "COPYING.txt"]
NOTICE = ["NOTICE", "NOTICE.txt", "NOTICE.md"]


class Redirects(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        check_url(newurl)
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def check_url(url):
    if not A.allowed_url(url):
        raise SystemExit(f"refused URL: {url}")


def get(url):
    """The bytes at `url`, or None when the server has no such file."""
    check_url(url)
    req = urllib.request.Request(url, headers={"User-Agent": "license-evidence-fetch/1"})
    try:
        with urllib.request.build_opener(Redirects).open(req, timeout=60) as r:
            return r.read()
    except urllib.error.HTTPError as e:
        if e.code == 404:
            return None
        raise


def raw(repo, commit, path):
    return f"https://raw.githubusercontent.com/{repo}/{commit}/{urllib.parse.quote(path)}"


def save(rel, data):
    path = os.path.join(ROOT, rel)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(data)


def github(url):
    """owner/name of a GitHub repository URL, or None for any other host or shape."""
    m = re.fullmatch(r"https?://github\.com/([\w.\-]+)/([\w.\-]+?)(?:\.git)?/?(?:tree/.*)?", url or "")
    return f"{m[1]}/{m[2]}" if m else None


def templates():
    files = {}
    for name in SPDX_IDS:
        data = get(raw(SPDX_REPO, SPDX_COMMIT, f"text/{name}.txt"))
        if data is None:
            raise SystemExit(f"no SPDX text for {name}")
        save(f"{A.TEMPLATES}{name}.txt", data)
        files[name] = A.sha256(data)
        print("ok", name, len(data))
    doc = {"repository": f"https://github.com/{SPDX_REPO}", "tag": SPDX_TAG, "commit": SPDX_COMMIT,
           "path": "text/<id>.txt", "use": "comparison only; these are not the texts of any package",
           "files": files}
    save(f"{A.TEMPLATES}SOURCE.json", (json.dumps(doc, indent=1) + "\n").encode("utf-8"))


def wanted(p, policy):
    """License ids whose text the package still lacks."""
    ids, problem = A.selection(p, policy, None)
    if problem:
        try:
            ids = spdx_expr.terms(p["license_declared"] or "")
        except spdx_expr.ExpressionError:
            ids = []
    return [i.split(" WITH ")[0] for i in ids]


def upstream():
    inv = A.load(ROOT)
    policy = A.read_json(ROOT, A.POLICY)
    store = A.read_json(ROOT, A.EVIDENCE, {"schema": "leandicom-license-evidence/1", "records": []})
    templates_, _ = A.load_templates(ROOT)
    by_package, _ = A.load_evidence(ROOT, store["records"], inv)
    kept = [r for r in store["records"] if r.get("origin") != "package-repository"]
    today = datetime.date.today().isoformat()
    cache, new, failed = {}, {}, []

    def fetch(repo, commit, path):
        key = (repo, commit, path)
        if key not in cache:
            cache[key] = get(raw(repo, commit, path))
        return cache[key]

    for p in A.external(inv):
        ev = p["evidence"]
        has_text = ev["files"] or any(
            r["kind"] == "license" and r.get("origin") != "package-repository"
            for r in by_package.get(A.pid(p), []))
        if has_text:
            continue
        repo, commit = github(p.get("repository")), ev.get("vcs_sha1")
        if not repo or not commit:
            failed.append(f"{A.pid(p)}: no GitHub repository or no commit in the archive")
            continue
        base = ev.get("vcs_path") or ""
        need, got = wanted(p, policy), []
        for where in dict.fromkeys([base, ""]):
            names = [n for i in need for n in NAMES.get(i, [])] + GENERAL
            for name in dict.fromkeys(names):
                path = posixpath.join(where, name)
                data = fetch(repo, commit, path)
                if data is None or not data.strip():
                    continue
                ids = A.identify(A.text_of(data), templates_)
                if not set(ids) & set(need):
                    continue
                got.append((path, data, ids))
            if {i for _, _, ids in got for i in ids} >= set(need):
                break
        missing = set(need) - {i for _, _, ids in got for i in ids}
        if missing or not need:
            failed.append(f"{A.pid(p)}: no text found for {', '.join(sorted(missing)) or 'an unknown license'}")
            continue
        for where in dict.fromkeys([base, ""]):
            for name in NOTICE:
                path = posixpath.join(where, name)
                data = fetch(repo, commit, path)
                if data is not None and data.strip():
                    got.append((path, data, ["NOTICE"]))
        for path, data, ids in got:
            url = raw(repo, commit, path)
            rel = f"{A.EVIDENCE_DIR}upstream/{repo.replace('/', '__')}/{commit[:12]}/{path.replace('/', '__')}"
            rec = new.setdefault(url, {
                "id": f"up-{repo.replace('/', '-')}-{commit[:12]}-{path.replace('/', '-')}",
                "kind": "notice" if ids == ["NOTICE"] else "license",
                "origin": "package-repository",
                "url": url,
                "packages": [],
                "scope": "all targets",
                "reason": "The published archive has no license file. Text taken from the package's own "
                          "repository at the commit the archive names in .cargo_vcs_info.json.",
                "license": " ".join(ids),
                "commit": commit,
                "path": rel,
                "sha256": A.sha256(data),
                "fetched": today,
            })
            rec["packages"].append({"name": p["name"], "version": p["version"], "checksum": p["checksum"]})
            save(rel, data)
        print("ok", A.pid(p), [path for path, _, _ in got])
    old = {r["url"]: r for r in store["records"] if r.get("origin") == "package-repository"}
    for url, rec in new.items():
        prev = old.get(url)
        if prev and prev["sha256"] == rec["sha256"]:
            rec["fetched"] = prev["fetched"]  # an unchanged text keeps its first date
    store["records"] = kept + sorted(new.values(), key=lambda r: r["id"])
    save(A.EVIDENCE, (json.dumps(store, indent=1, ensure_ascii=False) + "\n").encode("utf-8"))
    for line in failed:
        print("MISSING", line)
    print(f"{len(new)} files for {sum(len(r['packages']) for r in new.values())} package uses; "
          f"{len(failed)} packages without a text")
    return 1 if failed else 0


def extra():
    inv = A.load(ROOT)
    locked = {}
    for p in A.external(inv):
        locked.setdefault(p["name"], []).append(p)
    store = A.read_json(ROOT, A.EVIDENCE, {"schema": "leandicom-license-evidence/1", "records": []})
    old = {r["id"]: r for r in store["records"] if r.get("origin") == "third-party-origin"}
    kept = [r for r in store["records"] if r.get("origin") != "third-party-origin"]
    today = datetime.date.today().isoformat()
    new = []
    for want in A.read_json(ROOT, "tools/license_extra_notices.json")["notices"]:
        url = raw(want["repo"], want["commit"], want["path"])
        data = get(url)
        if data is None or not data.strip():
            raise SystemExit(f'no file at {url}')
        rel = f'{A.EVIDENCE_DIR}origin/{want["repo"].replace("/", "__")}/{want["commit"][:12]}/{want["path"].replace("/", "__")}'
        save(rel, data)
        rec = {
            "id": want["id"], "kind": "notice", "origin": "third-party-origin", "url": url,
            "packages": [{"name": p["name"], "version": p["version"], "checksum": p["checksum"]}
                         for name in want["packages"] for p in locked.get(name, [])],
            "scope": "all targets", "reason": want["reason"], "license": want["license"],
            "commit": want["commit"], "path": rel, "sha256": A.sha256(data), "fetched": today,
        }
        prev = old.get(rec["id"])
        if prev and prev["sha256"] == rec["sha256"]:
            rec["fetched"] = prev["fetched"]
        new.append(rec)
        print("ok", want["id"], len(data))
    store["records"] = kept + sorted(new, key=lambda r: r["id"])
    save(A.EVIDENCE, (json.dumps(store, indent=1, ensure_ascii=False) + "\n").encode("utf-8"))


def toolchain():
    version = subprocess.run(["rustc", "-vV"], capture_output=True, check=True).stdout.decode("utf-8")
    sysroot = subprocess.run(["rustc", "--print", "sysroot"], capture_output=True, check=True)
    src = os.path.join(sysroot.stdout.decode("utf-8").strip(), "share", "doc", "rust", "COPYRIGHT-library.html")
    if not os.path.isfile(src):
        raise SystemExit("the toolchain has no share/doc/rust/COPYRIGHT-library.html (rust-docs component)")
    dst = os.path.join(ROOT, A.EVIDENCE_DIR, "rust", "COPYRIGHT-library.html")
    os.makedirs(os.path.dirname(dst), exist_ok=True)
    shutil.copyfile(src, dst)
    with open(dst, "rb") as f:
        digest = A.sha256(f.read())
    field = lambda name: re.search(rf"^{name}: (.+)$", version, re.M)[1].strip()
    doc = {"what": "Copyright notices for The Rust Standard Library, as shipped with the toolchain",
           "toolchain_path": "share/doc/rust/COPYRIGHT-library.html",
           "rustc_release": field("release"), "rustc_commit": field("commit-hash"), "host": field("host"),
           "sha256": digest}
    save(f"{A.EVIDENCE_DIR}rust/SOURCE.json", (json.dumps(doc, indent=1) + "\n").encode("utf-8"))
    print("ok", doc["rustc_release"], digest[:16])


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    modes = {"templates": templates, "upstream": upstream, "extra": extra, "toolchain": toolchain}
    if len(sys.argv) != 2 or sys.argv[1] not in modes:
        print(__doc__)
        sys.exit(2)
    sys.exit(modes[sys.argv[1]]() or 0)
