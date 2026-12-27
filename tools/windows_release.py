"""The Windows package of a release: make it, sign it, check it, publish it.

    python tools/windows_release.py pack     # after `release.py all --crt dynamic`
    python tools/windows_release.py sign     # owner only: uses the key of tools/update_key.ps1
    python tools/windows_release.py verify   # the same code an installed program uses
    python tools/windows_release.py publish  # every condition, then tag, draft, check, public

`--out DIR` is the folder of `release.py` (default artifacts/release); the package goes to
DIR/github. `pack`, `sign` and `verify` need no network. `publish` stops at the first condition that
does not hold and has no switch to skip one; it never changes a tag or a file that exists.
"""
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.request
import zipfile

import release

ROOT = release.ROOT
REPO = "teo46ai/LeanDicom"
CLONE = os.path.join(ROOT, "artifacts", "public", "LeanDicom")
TARGET = "windows-x86_64"
KEYS = os.path.join("crates", "lean-update", "src", "update_keys.txt")


def names(version):
    base = f"LeanDicom-v{version}-{TARGET}"
    return base + ".zip", base + ".update.txt"


def read(path):
    with open(path, "rb") as f:
        return f.read()


def version_of(source):
    text = read(os.path.join(source, "crates", "lean-viewer", "Cargo.toml")).decode("utf-8")
    return re.search(r'^version = "(\d+\.\d+\.\d+)"\r?$', text, re.M)[1]


def pack(folder, version, out):
    """ZIP, list for the updater and SHA256SUMS.txt from the files of `folder`. Same input, same bytes."""
    os.makedirs(out, exist_ok=True)
    package, listing = names(version)
    files = sorted(os.listdir(folder))
    if "LeanDicom.exe" not in files or not all(os.path.isfile(os.path.join(folder, f)) for f in files):
        raise SystemExit("the package folder holds the program and plain files only")
    path = os.path.join(out, package)
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for name in files:
            item = zipfile.ZipInfo(name, (2026, 1, 1, 0, 0, 0))
            item.compress_type = zipfile.ZIP_DEFLATED
            item.external_attr = 0o644 << 16
            z.writestr(item, read(os.path.join(folder, name)))
    data = read(path)
    lines = ["lean-dicom-update 1", "product LeanDicom", f"version {version}", f"target {TARGET}",
             f"package {package}", f"size {len(data)}", f"sha256 {release.sha256(data)}"]
    for name in files:
        content = read(os.path.join(folder, name))
        lines.append(f"file {len(content)} {release.sha256(content)} {name}")
    with open(os.path.join(out, listing), "w", encoding="ascii", newline="\n") as f:
        f.write("\n".join(lines) + "\n")
    if os.path.exists(os.path.join(out, listing + ".sig")):
        os.remove(os.path.join(out, listing + ".sig"))  # belongs to other bytes now
    sums(out, version)
    return package


def sums(out, version):
    package, listing = names(version)
    have = [n for n in (package, listing, listing + ".sig") if os.path.isfile(os.path.join(out, n))]
    with open(os.path.join(out, "SHA256SUMS.txt"), "w", encoding="ascii", newline="\n") as f:
        f.writelines(f"{release.sha256(read(os.path.join(out, n)))}  {n}\n" for n in have)


def verify(out, version):
    env = dict(os.environ, CARGO_NET_OFFLINE="true")
    env.setdefault("CARGO_TARGET_DIR", os.path.join(ROOT, release.TARGET_DIR))
    done = subprocess.run(["cargo", "run", "-q", "--locked", "-p", "lean-update", "--example", "check_package",
                           "--", out, version], cwd=ROOT, env=env)
    return done.returncode == 0


def gh(*args):
    return release.run(["gh", *args])


def conditions(base, out, version):
    """Everything that must hold; the first problem is returned."""
    if not verify(out, version):
        return "the signed package is not valid"
    source = os.path.join(base, "source")
    if read(os.path.join(source, KEYS)) != read(os.path.join(ROOT, KEYS)):
        return "the program was built with other update keys"
    folder = os.path.join(base, "windows-x64")
    with zipfile.ZipFile(os.path.join(out, names(version)[0])) as z:
        if sorted(z.namelist()) != sorted(os.listdir(folder)) or any(
                z.read(n) != read(os.path.join(folder, n)) for n in z.namelist()):
            return "the package is not the verified program folder"
    if release.verify(base):
        return "the privacy check found something"
    if release.check(base, "windows"):
        return "open points for the Windows package (see above)"
    git = lambda *a: release.run(["git", "-C", CLONE, *a]).strip()  # noqa: E731
    sha = git("rev-parse", "HEAD")
    if git("status", "--porcelain") or gh("api", f"repos/{REPO}/commits/main", "--jq", ".sha").strip() != sha:
        return "the public clone is not the clean, current main"
    tracked = git("ls-files").splitlines()
    ours = sorted(release.tree_files(source))
    if sorted(tracked) != ours or any(
            read(os.path.join(CLONE, r)).replace(b"\r\n", b"\n") != read(os.path.join(source, r)).replace(b"\r\n", b"\n")
            for r in tracked):
        return "the program was not built from the public main"
    runs = json.loads(gh("api", f"repos/{REPO}/actions/runs?head_sha={sha}&branch=main", "--jq",
                         "[.workflow_runs[] | {status, conclusion}]"))
    if not runs or any(r["status"] != "completed" or r["conclusion"] != "success" for r in runs):
        return "the checks of the public main are not all green"
    if f"v{version}" in gh("api", f"repos/{REPO}/tags", "--jq", ".[].name").split():
        return f"the tag v{version} exists already"
    return sha


def anonymous(url):
    """As a visitor without an account."""
    with urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "LeanDicom"}), timeout=60) as r:
        return r.read()


def publish(base, out, version):
    sha = conditions(base, out, version)
    if not re.fullmatch(r"[0-9a-f]{40}", sha):
        print("NOT PUBLISHED:", sha)
        return 1
    tag, (package, listing) = f"v{version}", names(version)
    assets = [package, listing, listing + ".sig", "SHA256SUMS.txt"]
    notes = os.path.join(base, "source", "docs", "release", "RELEASE_BODY.md")
    gh("release", "create", tag, "-R", REPO, "--draft", "--target", sha, "--title", f"LeanDicom {version}",
       "--notes-file", notes, *[os.path.join(out, a) for a in assets])
    with tempfile.TemporaryDirectory() as back:
        gh("release", "download", tag, "-R", REPO, "--dir", back)
        if any(read(os.path.join(back, a)) != read(os.path.join(out, a)) for a in assets):
            print("NOT PUBLISHED: the draft holds other bytes; it stays a draft")
            return 1
    gh("release", "edit", tag, "-R", REPO, "--draft=false", "--latest")
    latest = json.loads(anonymous(f"https://api.github.com/repos/{REPO}/releases/latest"))
    with tempfile.TemporaryDirectory() as back:
        for a in assets:
            with open(os.path.join(back, a), "wb") as f:
                f.write(anonymous(f"https://github.com/{REPO}/releases/download/{tag}/{a}"))
        good = latest["tag_name"] == tag and not latest["prerelease"] and verify(back, version)
    print(f"published {tag} from {sha}; anonymous download", "verified" if good else "FAILED THE CHECK")
    return 0 if good else 1


def main(argv):
    base = release.DEFAULT_OUT
    args = list(argv)
    if "--out" in args:
        at = args.index("--out")
        base = args[at + 1]
        del args[at:at + 2]
    if args not in (["pack"], ["sign"], ["verify"], ["publish"]):
        print(__doc__)
        return 2
    base = os.path.abspath(os.path.join(ROOT, base))
    version, out = version_of(os.path.join(base, "source")), os.path.join(base, "github")
    if args == ["pack"]:
        if os.path.isdir(out):
            shutil.rmtree(out)
        print(pack(os.path.join(base, "windows-x64"), version, out))
        return 0
    if args == ["sign"]:
        script = os.path.join(ROOT, "tools", "update_key.ps1")
        subprocess.run(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script, "sign",
                        "-File", os.path.join(out, names(version)[1])], check=True)
        sums(out, version)
        return 0 if verify(out, version) else 1
    if args == ["verify"]:
        return 0 if verify(out, version) else 1
    return publish(base, out, version)


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.exit(main(sys.argv[1:]))
