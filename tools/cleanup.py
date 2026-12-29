"""Size report and safe cleaning of what the development of LeanDicom-RS leaves on the disk.

    python tools/cleanup.py                    what is there, and what `--apply` would delete
    python tools/cleanup.py --apply            deletes it
    python tools/cleanup.py --apply --builds   also every build output (the next build starts cold)
    python tools/cleanup.py --budget 15        limit of `target` in GB before builds are cleaned

Only four kinds of things are ever deleted:

  temp      folders and files in the temporary folder that carry a name of our tests AND the id of
            a process that no longer runs, untouched for an hour
  builds    folders of `target` that Cargo wrote (they hold `.cargo-lock` or are named below), and
            what an interrupted cleaning left; never `target/work`
  candidate the export of `publish.py prepare`, once its commit is the published one
  release   unpacked source and package folders of an `artifacts/release*` run; its ZIP files,
            lists and reports stay

Never: files Git tracks or would show as untracked, deliveries, `Derleme`, other projects, the
Cargo and Rust folders of the user, links and junctions. A build folder in use is left alone: the
lock of Cargo is asked for first, and Windows refuses to rename a folder with a running program.
"""
import argparse
import ctypes
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
GB = 1e9
HOUR = 3600.0
# Names our tests and checks give (a new prefix in the code is added here; test_cleanup.py compares).
TEMP = re.compile(
    r"(?:lean-(?:09d1|09f|audit|codec|decode|decode-bench|dicom-test|export|index|index-worker|jpeg50-measure|prefs-test|render|replace|"
    r"series-volume|transfer-test|update|usage|viewer|vol|winpos)(?:-[a-z]+)*|ld-10d1-rapor)-(?:[a-z_0-9]*[a-z_][a-z_0-9]*-)?(\d+)(?:-[a-z0-9_]+)*(?:\.dcm)?|"
    r"lean-update-real-[a-z0-9_]{8}"
)
PROFILES = {"debug", "release", "debugging", "public-release", "matrix", "tmp"}
TRASH = ".cleanup-"
LEFT = re.compile(r"\.cleanup-(\d+)-.+")


def is_link(path):
    st = os.lstat(path)
    return stat.S_ISLNK(st.st_mode) or bool(getattr(st, "st_file_attributes", 0) & 0x400)


def measure(path):
    """(bytes, files, newest change, holds a link). Links are not followed."""
    st = os.lstat(path)
    if not stat.S_ISDIR(st.st_mode):
        return st.st_size, 1, st.st_mtime, is_link(path)
    size, files, newest, links, stack = 0, 0, st.st_mtime, False, [path]
    while stack:
        try:
            entries = list(os.scandir(stack.pop()))
        except OSError:
            continue
        for e in entries:
            try:
                s = e.stat(follow_symlinks=False)
            except OSError:
                continue
            newest = max(newest, s.st_mtime)
            if s.st_file_attributes & 0x400 if hasattr(s, "st_file_attributes") else e.is_symlink():
                links = True
            elif e.is_dir(follow_symlinks=False):
                stack.append(e.path)
            else:
                size += s.st_size
                files += 1
    return size, files, newest, links


def running(pid):
    if pid >= 1 << 32:
        return False
    if os.name != "nt":
        return os.path.exists(f"/proc/{pid}")
    k = ctypes.windll.kernel32
    k.OpenProcess.restype = ctypes.c_void_p
    handle = k.OpenProcess(0x1000, False, pid)
    if not handle:
        return k.GetLastError() == 5  # there, but not ours to open
    code = ctypes.c_ulong()
    k.GetExitCodeProcess(ctypes.c_void_p(handle), ctypes.byref(code))
    k.CloseHandle(ctypes.c_void_p(handle))
    return code.value == 259


def git(*args, cwd=ROOT):
    return subprocess.run(["git", *args], cwd=cwd, capture_output=True, text=True)


def ignored(path, root=ROOT):
    """Git ignores the path and tracks nothing below it: no source and no uncommitted work."""
    rel = os.path.relpath(path, root).replace("\\", "/")
    if rel.startswith("..") or os.path.isabs(rel):
        return False
    return (git("check-ignore", "-q", "--", rel, cwd=root).returncode == 0
            and git("ls-files", "--", rel, cwd=root).stdout == "")


def locked(folder):
    """Does a running Cargo hold this build folder?"""
    return any(held(os.path.join(folder, n)) for n in (".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"))


def held(path):
    if os.name != "nt" or not os.path.exists(path):
        return False
    import msvcrt

    class Overlapped(ctypes.Structure):
        _fields_ = [("a", ctypes.c_void_p), ("b", ctypes.c_void_p), ("c", ctypes.c_ulong), ("d", ctypes.c_ulong), ("e", ctypes.c_void_p)]

    with open(path, "rb+") as f:
        handle, over = ctypes.c_void_p(msvcrt.get_osfhandle(f.fileno())), Overlapped()
        k = ctypes.windll.kernel32
        # exclusive, fail at once: the call Cargo itself makes on the file
        if not k.LockFileEx(handle, 3, 0, 0xFFFFFFFF, 0xFFFFFFFF, ctypes.byref(over)):
            return True
        k.UnlockFileEx(handle, 0, 0xFFFFFFFF, 0xFFFFFFFF, ctypes.byref(over))
    return False


def build_folders(target):
    """Folders of `target` that Cargo wrote, also below a `--target` or matrix folder."""
    found = []
    if not os.path.isdir(target):
        return found
    for e in os.scandir(target):
        if not e.is_dir(follow_symlinks=False) or e.name == "work":
            continue
        locks = [e.path] + [d.path for d in os.scandir(e.path) if d.is_dir(follow_symlinks=False)]
        locks += [d.path for p in locks[1:] for d in os.scandir(p) if d.is_dir(follow_symlinks=False)]
        if e.name in PROFILES or e.name.startswith(TRASH) or any(os.path.exists(os.path.join(p, ".cargo-lock")) for p in locks):
            found.append((e.path, locks))
    return found


def plan(root=ROOT, temp=None, builds=False, budget=15.0, now=None):
    """[(kind, path, bytes, reason)] and [(path, why it stays)]."""
    temp, now = temp or tempfile.gettempdir(), now or time.time()
    out, kept = [], []

    def add(kind, path, reason, inside=True):
        size, _, _, links = measure(path)
        if links or is_link(path):
            kept.append((path, "holds a link"))
        elif inside and not ignored(path, root):
            kept.append((path, "Git knows it"))
        else:
            out.append((kind, path, size, reason))

    artifacts = os.path.join(root, "artifacts")
    public = os.path.join(artifacts, "public")
    for e in os.scandir(temp):
        m = TEMP.fullmatch(e.name) or LEFT.fullmatch(e.name)
        if not m:
            continue
        if m.group(1) and running(int(m.group(1))):
            kept.append((e.path, "its process runs"))
        elif now - measure(e.path)[2] < HOUR:
            kept.append((e.path, "changed within the hour"))
        else:
            add("temp", e.path, "left by a finished test", inside=False)

    folders = build_folders(os.path.join(root, "target"))
    total = sum(measure(p)[0] for p, _ in folders)
    for path, locks in folders:
        name = os.path.basename(path)
        if any(locked(p) for p in locks):
            kept.append((path, "a build is running"))
        elif name.startswith(TRASH):
            add("builds", path, "an interrupted cleaning")
        elif builds:
            add("builds", path, "asked with --builds")
        elif total > budget * GB:
            add("builds", path, f"target is over {budget:g} GB")
        elif name == "matrix":
            add("builds", path, "an interrupted feature matrix")

    candidate = os.path.join(public, "candidate")
    if os.path.isdir(candidate):
        try:
            with open(os.path.join(root, "tools", "public_repo.json"), encoding="utf-8") as f:
                last = json.load(f).get("last_published")
        except (OSError, ValueError):
            last = None
        clone = os.path.join(public, "LeanDicom")
        head = git("rev-parse", "HEAD", cwd=clone).stdout.strip() if os.path.isdir(os.path.join(clone, ".git")) else ""
        if last and head == last and not git("status", "--porcelain", cwd=clone).stdout:
            add("candidate", candidate, "its commit is published")
        else:
            kept.append((candidate, "not published yet"))
    if os.path.isdir(artifacts):
        for base in [artifacts, public] + [e.path for e in os.scandir(artifacts) if e.name.startswith("release")]:
            for e in os.scandir(base) if os.path.isdir(base) else ():
                m = LEFT.fullmatch(e.name)
                if m and not running(int(m.group(1))):
                    add("release", e.path, "an interrupted cleaning")
        for e in os.scandir(artifacts):
            if e.is_dir(follow_symlinks=False) and re.fullmatch(r"release(-[0-9a-z.]+)?", e.name):
                for sub in ("source", "package"):
                    path = os.path.join(e.path, sub)
                    if os.path.isdir(path) and now - measure(e.path)[2] > 24 * HOUR:
                        add("release", path, "unpacked copy of a finished run")
    return out, kept


def remove(path):
    """Renames first: a folder in use refuses that as a whole, so nothing is half deleted."""
    def writable(func, p, _):
        os.chmod(p, stat.S_IWRITE)
        func(p)

    trash = os.path.join(os.path.dirname(path), f"{TRASH}{os.getpid()}-{os.path.basename(path)}")
    os.rename(path, trash)
    if os.path.isdir(trash):
        shutil.rmtree(trash, onerror=writable)
    else:
        os.chmod(trash, stat.S_IWRITE)
        os.remove(trash)


def report(root, temp):
    print(f"free on the disk: {shutil.disk_usage(root).free / GB:.1f} GB")
    for base in ("target", "artifacts", ".git"):
        path = os.path.join(root, base)
        if not os.path.isdir(path):
            continue
        rows = sorted(((measure(e.path)[0], e.name) for e in os.scandir(path)), reverse=True) if base != ".git" else []
        print(f"{base:10} {measure(path)[0] / GB:7.2f} GB  " + ", ".join(f"{n} {s / GB:.2f}" for s, n in rows[:6] if s > 5e6))
    ours = [measure(e.path)[0] for e in os.scandir(temp) if TEMP.fullmatch(e.name)]
    print(f"{'temp':10} {sum(ours) / GB:7.2f} GB  {len(ours)} entries with our names")


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--apply", action="store_true", help="delete; without it nothing is changed")
    ap.add_argument("--builds", action="store_true", help="also every build output")
    ap.add_argument("--budget", type=float, default=15.0, metavar="GB")
    a = ap.parse_args(argv)
    temp = tempfile.gettempdir()
    report(ROOT, temp)
    items, kept = plan(builds=a.builds, budget=a.budget)
    kinds = {}
    for kind, path, size, reason in items:
        n = kinds.setdefault((kind, reason), [0, 0])
        n[0] += 1
        n[1] += size
    for (kind, reason), (n, size) in sorted(kinds.items()):
        print(f"{'delete' if a.apply else 'would delete'}: {kind:9} {size / GB:7.2f} GB  {n:4} x {reason}")
    for path, why in kept:
        print(f"stays: {os.path.basename(path)} ({why})")
    if not items:
        print("nothing to delete")
    if not a.apply:
        if items:
            print("dry run; --apply deletes")
        return 0
    failed = done = 0
    for _, path, size, _ in items:
        try:
            remove(path)
            done += size
        except OSError as e:
            failed += 1
            print(f"stays: {os.path.basename(path)} ({e.strerror})")
    print(f"deleted {done / GB:.2f} GB" + (f", {failed} in use" if failed else ""))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
