#!/usr/bin/env python3
"""A clean source tree and a Windows program built from it, without paths of this machine
(standard library only).

    python tools/release.py all     [--out DIR] [--crt static|dynamic]   # the four steps below
    python tools/release.py source  [--out DIR]    # DIR/source: files of the allow list only
    python tools/release.py build   [--out DIR] [--crt static|dynamic]   # cargo build in DIR/source
    python tools/release.py verify  [--out DIR]    # privacy and content checks of tree and program
    python tools/release.py package [--out DIR]    # DIR/windows-x64: program, license, notices
    python tools/release.py guard   [--out DIR]    # what must hold for every commit; for CI
    python tools/release.py check   [--out DIR]    # is this a release? Says what is still open
    python tools/release.py check --scope source|windows   # the same, only what concerns that delivery
    python tools/release.py cargo   [--out DIR] -- ARGS...   # any cargo command in DIR/source, same flags

`--out` defaults to `artifacts/release` (ignored by Git). Nothing is uploaded, tagged or published.

source   The allow list is `tools/release_manifest.json`. Only files Git knows are read; the folder
         is brought to exactly that content (unchanged files keep their time, so Cargo rebuilds
         only what changed).
build    `cargo build --release --locked --offline -p lean-viewer --target x86_64-pc-windows-msvc`
         in the clean tree. The compiler is told to write every folder of this machine as a neutral
         name (`--remap-path-prefix`): messages of a panic keep the file and line inside a package,
         not the place of the package on the disk. The flags are made when the tool runs; no user
         name is written into a file. Panics, checks and debug assertions are untouched.
verify   Fails when the tree or the program holds an identity word of this machine, a user
         profile path, a secret, a patient file, a folder of this build, a network library, a path
         in the debug record, or when the program is not a GUI program with its icon.
guard    Copies the tree and fails on a blocking privacy finding, a picture the owner did not approve
         (path and SHA-256), or a Cargo.lock that differs from the stored license inventory.
check    Never says "ready" by itself: it lists what a person still has to decide.
"""
import fnmatch
import glob
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tomllib

import privacy_scan
import license_audit
import source_files

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MANIFEST = "tools/release_manifest.json"
REVIEW = "tools/privacy_review.json"
DEFAULT_OUT = "artifacts/release"
TARGET_DIR = "target/public-release"
TRIPLE = "x86_64-pc-windows-msvc"
PACKAGE = "lean-viewer"
BINARY = "lean-viewer.exe"
# The name the program is handed out under. Cargo keeps building `lean-viewer.exe`.
PRODUCT = "LeanDicom.exe"
CRT_DLL = re.compile(r"^(vcruntime|msvcp|ucrtbase|api-ms-win-crt-)", re.I)


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def run(args, cwd=ROOT, env=None, check=True):
    out = subprocess.run(args, cwd=cwd, env=env, capture_output=True)
    if check and out.returncode:
        sys.stderr.write(out.stderr.decode("utf-8", "replace")[-2000:])
        raise SystemExit(f"failed: {' '.join(args[:3])} ...")
    return out.stdout.decode("utf-8", "replace")


def load_manifest(root=ROOT):
    with open(os.path.join(root, MANIFEST), encoding="utf-8") as f:
        return json.load(f)


def classify(rel, manifest):
    """The class of a file of the allow list, or None when it stays private."""
    for group in manifest["exclude"]:
        if any(fnmatch.fnmatchcase(rel, p) for p in group["paths"]):
            return None
    for group in manifest["include"]:
        if any(fnmatch.fnmatchcase(rel, p) for p in group["paths"]):
            return group["class"]
    return None


SCOPES = ("source", "windows")


def known_files(root=ROOT):
    """Files Git tracks or would track (new, not ignored), with how their line ends are kept.

    An unpacked source archive has no Git: there every file of the tree counts, as it is. The allow
    list decides in both cases what is copied.
    """
    if not source_files.is_checkout(root):
        return {rel: False for rel in source_files.walk(root)}
    out = run(["git", "ls-files", "--eol", "--cached", "--others", "--exclude-standard", "-z"], cwd=root)
    files = {}
    for row in out.split("\0"):
        if "\t" not in row:
            continue
        info, rel = row.split("\t", 1)
        index, work, attr = (info.split() + ["", "", ""])[:3]
        # Text that Git stores with LF and this checkout holds with CRLF goes out as Git stores it.
        to_lf = work == "w/crlf" and "-text" not in attr and index in ("i/lf", "i/")
        files[rel] = to_lf
    return files


def plan(root, manifest):
    rows = []
    for rel, to_lf in sorted(known_files(root).items()):
        kind = classify(rel, manifest)
        if kind is None or not os.path.isfile(os.path.join(root, rel)):
            continue
        rows.append((rel, kind, to_lf))
    return rows


def inside(base, path):
    base, path = os.path.abspath(base), os.path.abspath(path)
    return os.path.commonpath([base, path]) == base and path != base


def make_source(out, root=ROOT):
    manifest = load_manifest(root)
    dest = os.path.join(out, "source")
    if os.path.abspath(dest) == os.path.abspath(root) or inside(dest, root):
        raise SystemExit("the output folder must not be the repository")
    os.makedirs(dest, exist_ok=True)
    rows, written, kept = plan(root, manifest), 0, 0
    wanted, listing, classes = set(), [], {}
    for rel, kind, to_lf in rows:
        with open(os.path.join(root, rel), "rb") as f:
            data = f.read()
        if to_lf:
            data = data.replace(b"\r\n", b"\n")
        target = os.path.join(dest, rel)
        wanted.add(os.path.normcase(os.path.abspath(target)))
        os.makedirs(os.path.dirname(target), exist_ok=True)
        same = False
        if os.path.isfile(target):
            with open(target, "rb") as f:
                same = f.read() == data
        if same:
            kept += 1
        else:
            with open(target, "wb") as f:
                f.write(data)
            written += 1
        listing.append({"path": rel, "class": kind, "bytes": len(data), "sha256": sha256(data)})
        classes[kind] = classes.get(kind, 0) + 1
    removed = 0
    for folder, dirs, files in os.walk(dest, topdown=False):
        for name in files:
            full = os.path.join(folder, name)
            if os.path.normcase(os.path.abspath(full)) not in wanted and inside(dest, full):
                os.remove(full)
                removed += 1
        if folder != dest and not os.listdir(folder):
            os.rmdir(folder)
    everything = known_files(root)
    private = sorted(r for r in everything if classify(r, manifest) is None)
    head, dirty = "(no Git checkout)", False
    if source_files.is_checkout(root):
        head = run(["git", "rev-parse", "--verify", "-q", "HEAD"], cwd=root, check=False).strip() or "(no commit yet)"
        dirty = bool(run(["git", "status", "--porcelain", "--untracked-files=no"], cwd=root).strip())
    doc = {
        "schema": "leandicom-source-snapshot/1",
        "note": "Made by tools/release.py from the allow list tools/release_manifest.json. No Git history is in it.",
        "from_commit": head, "uncommitted_changes_included": dirty,
        "files": len(listing), "bytes": sum(r["bytes"] for r in listing),
        "by_class": dict(sorted(classes.items())),
        "kept_private": len(private),
        "kept_private_by_top_folder": top_folders(private),
        "listing": listing,
    }
    write_report(out, "source-manifest.json", doc)
    print(f"source: {len(listing)} files ({written} written, {kept} unchanged, {removed} removed); "
          f"{len(private)} files of the repository stay private")
    return doc


def top_folders(paths):
    out = {}
    for p in paths:
        key = p.split("/")[0] + "/" if "/" in p else "(root)"
        out[key] = out.get(key, 0) + 1
    return dict(sorted(out.items()))


def write_report(out, name, doc):
    folder = os.path.join(out, "reports")
    os.makedirs(folder, exist_ok=True)
    with open(os.path.join(folder, name), "w", encoding="utf-8", newline="\n") as f:
        f.write(json.dumps(doc, indent=1, ensure_ascii=False) + "\n")


def read_report(out, name):
    try:
        with open(os.path.join(out, "reports", name), encoding="utf-8") as f:
            return json.load(f)
    except (OSError, ValueError):
        return None


# ---------------------------------------------------------------- build

def toolchain():
    text = run(["rustc", "-vV"])
    commit = re.search(r"commit-hash: ([0-9a-f]{40})", text)
    return {
        "rustc": text.splitlines()[0],
        "commit": commit[1] if commit else "unknown",
        "host": (re.search(r"host: (\S+)", text) or [None, "unknown"])[1],
        "cargo": run(["cargo", "-V"]).strip(),
        "sysroot": os.path.normpath(run(["rustc", "--print", "sysroot"]).strip()),
    }


def machine_folders(out, tc):
    """(label, folder, neutral name). Later entries win where two match, so the narrowest is last."""
    home = os.environ.get("USERPROFILE") or os.path.expanduser("~")
    cargo_home = os.path.normpath(os.environ.get("CARGO_HOME") or os.path.join(home, ".cargo"))
    rustup_home = os.path.normpath(os.environ.get("RUSTUP_HOME") or os.path.join(home, ".rustup"))
    source = os.path.normpath(os.path.abspath(os.path.join(out, "source")))
    target = os.path.normpath(os.path.join(ROOT, TARGET_DIR))
    return [
        ("user-profile", os.path.normpath(home), "/user-profile"),
        ("repository", os.path.normpath(ROOT), "/workspace"),
        ("rustup-home", rustup_home, "/rustup"),
        ("toolchain", tc["sysroot"], "/rustup/toolchain"),
        ("cargo-home", cargo_home, "/cargo"),
        ("build-output", target, "/target"),
        ("source-tree", source, "/leandicom-rs"),
        ("std-sources", os.path.join(tc["sysroot"], "lib", "rustlib", "src", "rust"), "/rustc/" + tc["commit"]),
    ]


def rustflags(folders, crt):
    flags = [f"--remap-path-prefix={folder}={name}" for _, folder, name in folders]
    if crt == "static":
        flags += ["-C", "target-feature=+crt-static"]
    # The linker writes a hash where the time of the build would be.
    flags += ["-C", "link-arg=/Brepro"]
    return flags


def cargo_env(out, crt):
    tc = toolchain()
    folders = machine_folders(out, tc)
    env = dict(os.environ)
    env["CARGO_TARGET_DIR"] = os.path.join(ROOT, TARGET_DIR)
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(rustflags(folders, crt))
    env.pop("RUSTFLAGS", None)
    return env, tc, folders


def build(out, crt):
    source = os.path.join(out, "source")
    if not os.path.isfile(os.path.join(source, "Cargo.lock")):
        raise SystemExit("no clean tree: run `source` first")
    env, tc, folders = cargo_env(out, crt)
    args = ["cargo", "build", "--release", "--locked", "--offline", "-p", PACKAGE, "--target", TRIPLE]
    print(" ".join(args), f"(in {os.path.relpath(source, ROOT)}, C runtime {crt})", flush=True)
    done = subprocess.run(args, cwd=source, env=env)
    if done.returncode:
        raise SystemExit("build failed")
    built = os.path.join(ROOT, TARGET_DIR, TRIPLE, "release", BINARY)
    folder = os.path.join(out, "windows-x64")
    os.makedirs(folder, exist_ok=True)
    shutil.copyfile(built, os.path.join(folder, PRODUCT))
    with open(built, "rb") as f:
        data = f.read()
    shown = [f"--remap-path-prefix=<{label}>={name}" for label, _, name in folders]
    doc = {
        "schema": "leandicom-release-build/1",
        "command": " ".join(args),
        "rustc": tc["rustc"], "cargo": tc["cargo"], "target": TRIPLE, "features": "default",
        "c_runtime": crt,
        "flags": shown + [f for f in rustflags([], crt)],
        "note": "Folders are shown by their label; the real ones are read from the machine when the tool runs.",
        "program": PRODUCT, "bytes": len(data), "sha256": sha256(data),
    }
    write_report(out, "build.json", doc)
    print(f"built {PRODUCT}: {len(data)} bytes, sha256 {doc['sha256']}")
    return doc


# ---------------------------------------------------------------- verify

def verify(out, crt=None):
    privacy_scan.needles_cache["words"] = privacy_scan.needles()
    words = len(privacy_scan.needles_cache["words"])
    problems = []
    if not words:
        problems.append("no identity word could be read from this machine")
    tree = scan_source(out)
    tree["identity_words_known"] = words
    write_report(out, "privacy-source.json", tree)
    if tree["blocking_total"]:
        problems.append(f"source tree: {summary(tree['blocking'])}")
    exe = os.path.join(out, "windows-x64", PRODUCT)
    binary = None
    if os.path.isfile(exe):
        tc = toolchain()
        folders = [(label, folder) for label, folder, _ in machine_folders(out, tc)]
        folders.append(("temp", os.environ.get("TEMP", "")))
        binary = privacy_scan.scan_exe(exe, folders)
        binary["identity_words_known"] = words
        facts = binary["subject"]
        crt_dlls = [d for d in facts["imports"] if CRT_DLL.search(d)]
        facts["c_runtime_libraries_imported"] = crt_dlls
        build_doc = read_report(out, "build.json") or {}
        crt = crt or build_doc.get("c_runtime")
        with open(exe, "rb") as f:
            facts["sha256"] = sha256(f.read())
        write_report(out, "privacy-exe.json", binary)
        if binary["blocking_total"]:
            problems.append(f"program: {summary(binary['blocking'])}")
        if facts["subsystem"] != "windows-gui":
            problems.append(f"program: subsystem is {facts['subsystem']}, a console would open")
        if facts["resources"].get("group-icon", 0) < 1 or facts["resources"].get("icon", 0) < 1:
            problems.append("program: the application icon is not in the resources")
        # 14B: the check for updates uses WinHTTP. Nothing else may talk to a network.
        others = [d for d in facts["network_libraries_imported"] if d.lower() != "winhttp.dll"]
        if others:
            problems.append(f"program: imports network libraries {others}")
        with open(exe, "rb") as f:
            if b"LEANDICOM_TEST_" in f.read():
                problems.append("program: built with the test mode of the updater")
        extra = [d for d in crt_dlls if d.lower() != RUNTIME and not d.lower().startswith("api-ms-win-crt-")]
        if extra:
            problems.append(f"program: needs runtime files that are not in the package: {extra}")
        if crt == "static" and crt_dlls:
            problems.append(f"program: built with a static C runtime but imports {crt_dlls}")
        if build_doc.get("sha256") not in (None, facts["sha256"]):
            problems.append("program: not the file the build step made")
    else:
        problems.append("no program: run `build`")
    print(f"source tree: {tree['subject']['files']} files, blocking {tree['blocking_total']}, "
          f"for review {tree['review_total']}, expected {tree['expected_total']}")
    if binary:
        print(f"program: blocking {binary['blocking_total']}, for review {binary['review_total']}; "
              f"imports {len(binary['subject']['imports'])} libraries")
    for p in problems:
        print("PROBLEM", p)
    print("verify:", "FAIL" if problems else "PASS (patterns only; not a statement that a release is approved)")
    return problems


def summary(level):
    return ", ".join(f"{k} {v['count']}" for k, v in level.items())


# ---------------------------------------------------------------- package

RUNTIME = "vcruntime140.dll"


def runtime_file():
    """The Visual C++ runtime from the redistributable folder of the newest Visual Studio here."""
    base = os.path.join(os.environ.get("ProgramFiles", ""), "Microsoft Visual Studio")
    found = glob.glob(os.path.join(base, "*", "*", "VC", "Redist", "MSVC", "*", "x64", "Microsoft.VC*.CRT", RUNTIME))
    if not found:
        raise SystemExit(f"{RUNTIME} was not found in the redistributable folder of Visual Studio")
    path = max(found, key=lambda p: [int(n) for n in re.findall(r"MSVC\\(\d+)\.(\d+)\.(\d+)", p)[0]])
    signed = run(["powershell", "-NoProfile", "-Command",
                  "$s = Get-AuthenticodeSignature -LiteralPath $env:LEAN_FILE; $s.Status; $s.SignerCertificate.Subject"],
                 env=dict(os.environ, LEAN_FILE=path, PSModulePath="")).split("\n")
    if signed[0].strip() != "Valid" or "O=Microsoft Corporation" not in signed[1]:
        raise SystemExit(f"{RUNTIME}: no valid signature of Microsoft")
    return path


def package(out):
    manifest = load_manifest(os.path.join(out, "source"))
    folder = os.path.join(out, "windows-x64")
    exe = os.path.join(folder, PRODUCT)
    if not os.path.isfile(exe):
        raise SystemExit("no program: run `build` first")
    names = [PRODUCT]
    for item in manifest["windows_package"]:
        src = os.path.join(out, "source", item["from"])
        if not os.path.isfile(src):
            raise SystemExit(f"missing in the clean tree: {item['from']}")
        shutil.copyfile(src, os.path.join(folder, item["as"]))
        names.append(item["as"])
    # With the dynamic runtime the file and its terms go along; with the static one neither does.
    runtime = {RUNTIME: None, "MICROSOFT-RUNTIME.txt": os.path.join(out, "source", "docs", "release", "MICROSOFT-RUNTIME.txt")}
    if (read_report(out, "build.json") or {}).get("c_runtime") == "dynamic":
        runtime[RUNTIME] = runtime_file()
        for name, src in runtime.items():
            shutil.copyfile(src, os.path.join(folder, name))
            names.append(name)
    for name in os.listdir(folder):
        if name not in names and name != "SHA256SUMS.txt":
            raise SystemExit(f"unexpected file in the package folder: {name}")
    lines = []
    for name in sorted(names):
        with open(os.path.join(folder, name), "rb") as f:
            lines.append(f"{sha256(f.read())}  {name}\n")
    with open(os.path.join(folder, "SHA256SUMS.txt"), "w", encoding="utf-8", newline="\n") as f:
        f.writelines(lines)
    print(f"package: {len(names)} files in windows-x64")
    return names


# ---------------------------------------------------------------- check

def placeholders(out, token):
    found = {}
    base = os.path.join(out, "source")
    for folder, _, files in os.walk(base):
        for name in files:
            rel = os.path.relpath(os.path.join(folder, name), base).replace("\\", "/")
            if rel.startswith(("tools/", "docs/")):
                continue  # they talk about the token
            with open(os.path.join(folder, name), "rb") as f:
                n = f.read().count(token.encode("utf-8"))
            if n:
                found[rel] = n
    return found


def identity(source):
    """The holder and the address are set once, in `[workspace.package]` of Cargo.toml. The files a
    reader sees first must say the same: returns what does not."""
    import tomllib
    try:
        with open(os.path.join(source, "Cargo.toml"), "rb") as f:
            package = tomllib.load(f)["workspace"]["package"]
        holder, address = package["authors"][0], package["repository"]
    except (OSError, ValueError, KeyError, IndexError):
        return ["identity: `authors` and `repository` are not set under [workspace.package] in Cargo.toml"]
    wanted = {
        "NOTICE": [f"Copyright 2026 {holder}", address],
        "CITATION.cff": [f'name: "{holder}"', f'repository-code: "{address}"'],
        "README.md": [f"Copyright 2026 {holder}", address],
    }
    wrong = []
    for rel, texts in wanted.items():
        try:
            with open(os.path.join(source, rel), encoding="utf-8") as f:
                text = f.read()
        except OSError:
            wrong.append(f"identity: {rel} is missing")
            continue
        for want in texts:
            if want not in text:
                wrong.append(f"identity: {rel} does not say `{want}` (Cargo.toml does)")
        for other in re.findall(r"https://github\.com/[\w.-]+/[\w.-]+", text):
            if rel != "README.md" and other.rstrip(".") != address:
                wrong.append(f"identity: {rel} names another repository, {other}")
    return wrong


def unreviewed(doc, reviewed):
    """Review findings beyond what a person looked at: by category, counted per place.

    Pictures are not counted here: a count cannot see that a file was replaced. They are compared
    by content in `picture_problems`.
    """
    new = {}
    for category, found in doc["review"].items():
        if category == "picture":
            continue
        known = reviewed.get(category, {}).get("places", {})
        extra = sum(max(0, n - known.get(place, 0)) for place, n in found["places"].items())
        if extra:
            new[category] = extra
    return new


def tree_files(source):
    """{relative path: SHA-256} of what is really in the tree now."""
    out = {}
    for folder, dirs, files in os.walk(source):
        dirs[:] = [d for d in dirs if d not in privacy_scan.SKIP_DIRS]
        for name in files:
            full = os.path.join(folder, name)
            with open(full, "rb") as f:
                out[os.path.relpath(full, source).replace("\\", "/")] = sha256(f.read())
    return out


def tree_digest(source):
    return sha256(json.dumps(sorted(tree_files(source).items())).encode("utf-8"))


def scan_source(out):
    """The privacy scan of the tree, tied to the bytes it was made from."""
    source = os.path.join(out, "source")
    doc = privacy_scan.scan_tree(source)
    doc["subject"]["tree_sha256"] = tree_digest(source)
    return doc


def is_picture(rel, data):
    """By name or by the first bytes, so that a renamed picture is still one."""
    return rel.lower().endswith(privacy_scan.PICTURES) or data.startswith(
        (b"\x89PNG", b"\xff\xd8\xff", b"GIF8", b"BM", b"II*\0", b"MM\0*")) or (
        data[:4] == b"RIFF" and data[8:12] == b"WEBP")


def tree_pictures(source):
    """{relative path: SHA-256} of the pictures, read from the files themselves."""
    out = {}
    for rel in tree_files(source):
        with open(os.path.join(source, *rel.split("/")), "rb") as f:
            data = f.read()
        if is_picture(rel, data):
            out[rel] = sha256(data)
    return out


def picture_problems(found, review):
    """How the pictures differ from the ones the owner approved, by path and content.

    The approval is written by hand after a person looked at the files. No tool writes it, and
    nothing here proposes a new value for it.
    """
    approval = review.get("owner_approved_pictures")
    if not isinstance(approval, dict) or not all(approval.get(k) for k in ("by", "date", "statement")):
        approval = {}
    known = approval.get("pictures")
    known = known if isinstance(known, dict) else {}
    out = []
    for rel in sorted(set(found) | set(known)):
        want, have = known.get(rel), found.get(rel)
        if have is None:
            out.append(f"{rel}: approved, but missing")
        elif rel not in known:
            out.append(f"{rel}: not approved by the owner")
        elif not isinstance(want, str) or not re.fullmatch("[0-9a-f]{64}", want):
            out.append(f"{rel}: the approval holds no SHA-256")
        elif want != have:
            other = [k for k, v in known.items() if v == have]
            out.append(f"{rel}: not the approved content" + (f"; it is that of {other[0]}" if other else ""))
    return out


def review_digest(review):
    """Stands for the exact list of looked-at findings the owner confirmed."""
    return hashlib.sha256(json.dumps([review.get("tree"), review.get("exe")], sort_keys=True).encode("utf-8")).hexdigest()


def owner_review_problem(review):
    """Why the owner's confirmation does not cover the list of looked-at findings, or None."""
    confirmed = review.get("owner_confirmed")
    if not confirmed:
        return (f"the list of looked-at findings ({REVIEW}) is an engineering review; "
                "the owner has not confirmed it")
    if not isinstance(confirmed, dict) or not all(confirmed.get(k) for k in ("by", "date", "statement")):
        return "the owner's confirmation does not say who confirmed what, and when"
    if confirmed.get("sha256") != review_digest(review):
        return "the list of looked-at findings changed since the owner confirmed it"
    return None


def concerns(finding, scope):
    """A project finding without a known scope counts for every delivery."""
    named = finding.get("scope")
    known = isinstance(named, list) and named and set(named) <= set(SCOPES)
    return scope is None or not known or scope in named


def accepted(finding, scope):
    """Has the owner accepted this open finding for this delivery, on record?

    The finding stays open: it is listed on every run, and only the delivery named in the record
    goes on with it. Without a scope nothing is accepted."""
    a = finding.get("accepted")
    return isinstance(a, dict) and all(a.get(k) for k in ("by", "date", "statement")) \
        and scope is not None and scope in (a.get("scope") or [])


def stale(out, key, report):
    """Whether a report describes other bytes than the ones that lie there now."""
    if key == "tree":
        return report["subject"].get("tree_sha256") != tree_digest(os.path.join(out, "source"))
    try:
        with open(os.path.join(out, "windows-x64", PRODUCT), "rb") as f:
            return report["subject"].get("sha256") != sha256(f.read())
    except OSError:
        return True


def check(out, scope=None):
    """What stands between this candidate and a release. A person closes these, not the tool.

    `scope` leaves out what concerns only the other delivery; without it everything counts.
    """
    if scope is not None and scope not in SCOPES:
        raise SystemExit(f"unknown scope: {scope}")
    open_items = []
    source = os.path.join(out, "source")
    if not os.path.isdir(source):
        raise SystemExit("no candidate: run `all` first")
    manifest = load_manifest(source)
    for rel, n in sorted(placeholders(out, manifest["placeholder"]).items()):
        open_items.append(f"{rel}: {n} field(s) marked \"{manifest['placeholder']}\"")
    open_items.extend(identity(source))
    try:
        with open(os.path.join(source, REVIEW), encoding="utf-8") as f:
            review = json.load(f)
    except (OSError, ValueError):
        review = {}
    later = review.get("after_confirmation", {})
    reports = [("privacy-source.json", "source tree", "tree")]
    if scope != "source":
        reports.append(("privacy-exe.json", "program", "exe"))
    for name, label, key in reports:
        doc = read_report(out, name)
        if doc is None:
            open_items.append(f"{label}: not verified (run `verify`)")
        elif stale(out, key, doc):
            open_items.append(f"{label}: changed since it was verified (run `verify`)")
        elif doc["blocking_total"]:
            open_items.append(f"{label}: {doc['blocking_total']} blocking privacy finding(s)")
        else:
            confirmed, added = review.get(key, {}), later.get(key, {})
            looked = {c: {"places": {**confirmed.get(c, {}).get("places", {}), **added.get(c, {}).get("places", {})}}
                      for c in {*confirmed, *added}}
            waiting = sum(unreviewed(doc, confirmed).values()) - sum(unreviewed(doc, looked).values())
            if waiting > 0:
                text = (f"{label}: {waiting} finding(s) came after the owner's confirmation; "
                        "looked at in an engineering review only")
                # These places are in the source tree; the Windows package holds the program.
                if scope == "windows" and key == "tree":
                    print("NOTE", text)
                else:
                    open_items.append(text)
            new = unreviewed(doc, looked)
            if new:
                open_items.append(f"{label}: {sum(new.values())} finding(s) nobody has looked at yet "
                                  f"({', '.join(f'{k} {v}' for k, v in sorted(new.items()))}); "
                                  f"look, then record them in {REVIEW}")
    open_items.extend(f"picture: {p}" for p in picture_problems(tree_pictures(source), review))
    problem = owner_review_problem(review)
    if problem:
        open_items.append(f"privacy review: {problem}")
    try:
        with open(os.path.join(source, "tools", "license_approvals.json"), encoding="utf-8") as f:
            human = json.load(f).get("human_approval")
        packages = []
        if human:
            with open(os.path.join(source, "docs", "sbom", "lean-workspace.json"), encoding="utf-8") as f:
                packages = json.load(f)["packages"]
            with open(os.path.join(source, "Cargo.lock"), "rb") as f:
                drift = license_audit.lock_problems(packages, tomllib.load(f))
            if drift:
                open_items.append(f"license inventory: {drift[0]}" + (f" (and {len(drift) - 1} more)" if drift[1:] else "")
                                  + " (run `python tools/license_audit.py report` and look at the difference)")
        why = license_audit.owner_approval_problems(human, packages)
        if why:
            open_items.append(f"license review: {why[0]}" + (f" (and {len(why) - 1} more)" if why[1:] else "")
                              + " (tools/license_approvals.json)")
    except (OSError, ValueError):
        open_items.append("license review: tools/license_approvals.json or docs/sbom could not be read")
    try:
        # The list is not published: the candidate has none, the repository it was made from has it.
        listed = [os.path.join(base, "tools", "project_findings.json") for base in (source, ROOT)]
        with open(next((p for p in listed if os.path.isfile(p)), listed[0]), encoding="utf-8") as f:
            findings = [x for x in json.load(f)["findings"]
                        if x.get("status") == "open" and concerns(x, scope)]
        taken = [x["id"] for x in findings if accepted(x, scope)]
        findings = [x for x in findings if not accepted(x, scope)]
        if taken:
            print(f"NOTE project findings still open, accepted by the owner for this delivery: {', '.join(taken)}")
        if findings:
            who = {}
            for x in findings:
                who[x["decision"]] = who.get(x["decision"], 0) + 1
            open_items.append("project findings open: " + ", ".join(f"{k} {v}" for k, v in sorted(who.items()))
                              + (f" ({', '.join(x['id'] for x in findings)})" if scope else ""))
    except (OSError, ValueError, KeyError):
        open_items.append("project findings could not be read")
    for item in open_items:
        print("OPEN", item)
    label = f"release check ({scope} only)" if scope else "release check"
    print(f"{label}: NOT READY ({len(open_items)} open)" if open_items else
          f"{label}: nothing open in what this tool can see. The decision to publish is a person's.")
    return open_items


def guard(out):
    """What must hold for every commit, with or without a program and whatever is still open."""
    make_source(out)
    source = os.path.join(out, "source")
    tree = scan_source(out)
    problems = [f"privacy: {summary(tree['blocking'])}"] if tree["blocking_total"] else []
    with open(os.path.join(source, REVIEW), encoding="utf-8") as f:
        problems += [f"picture: {p}" for p in picture_problems(tree_pictures(source), json.load(f))]
    with open(os.path.join(source, "docs", "sbom", "lean-workspace.json"), encoding="utf-8") as f:
        packages = json.load(f)["packages"]
    with open(os.path.join(source, "Cargo.lock"), "rb") as f:
        problems += [f"license inventory: {p}" for p in license_audit.lock_problems(packages, tomllib.load(f))]
    for p in problems:
        print("PROBLEM", p)
    print("guard:", "FAIL" if problems else "PASS")
    return problems


def main(argv):
    out, crt, scope, rest = DEFAULT_OUT, "static", None, []
    args = list(argv)
    if "--" in args:
        at = args.index("--")
        args, rest = args[:at], args[at + 1:]
    while "--out" in args:
        at = args.index("--out")
        out = args[at + 1]
        del args[at:at + 2]
    while "--crt" in args:
        at = args.index("--crt")
        crt = args[at + 1]
        del args[at:at + 2]
    if "--scope" in args:
        at = args.index("--scope")
        scope = args[at + 1] if at + 1 < len(args) else ""
        del args[at:at + 2]
        if scope not in SCOPES or args != ["check"]:
            print(__doc__)
            return 2
    if len(args) != 1 or crt not in ("static", "dynamic"):
        print(__doc__)
        return 2
    out = os.path.abspath(os.path.join(ROOT, out))
    mode = args[0]
    if mode == "source":
        make_source(out)
        return 0
    if mode == "build":
        build(out, crt)
        return 0
    if mode == "verify":
        return 1 if verify(out) else 0
    if mode == "guard":
        return 1 if guard(out) else 0
    if mode == "package":
        package(out)
        return 0
    if mode == "check":
        return 1 if check(out, scope) else 0
    if mode == "cargo":
        env, _, _ = cargo_env(out, crt)
        return subprocess.run(["cargo", *rest], cwd=os.path.join(out, "source"), env=env).returncode
    if mode == "all":
        make_source(out)
        build(out, crt)
        problems = verify(out, crt)
        if problems:
            return 1
        package(out)
        check(out)
        return 0
    print(__doc__)
    return 2


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.exit(main(sys.argv[1:]))
