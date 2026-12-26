"""Which files belong to a source tree: the ones Git knows, or, in an unpacked archive without
Git, the files that are there (standard library only)."""
import os
import subprocess

# Folders that are made by building or by the release tool; Git ignores them as well.
MADE = {"target", "artifacts", "Derleme", "__pycache__", ".git"}


def is_checkout(root):
    """True when `root` itself is the top of a Git checkout, not a folder inside another one."""
    return os.path.exists(os.path.join(root, ".git"))


def walk(root):
    """Files of a tree without Git, with forward slashes, sorted. Links are not followed."""
    out = []
    for folder, dirs, files in os.walk(root):
        dirs[:] = [d for d in dirs if d not in MADE and not os.path.islink(os.path.join(folder, d))]
        for name in files:
            full = os.path.join(folder, name)
            if not name.endswith(".pyc") and not os.path.islink(full):
                out.append(os.path.relpath(full, root).replace(os.sep, "/"))
    return sorted(out)


def tracked(root):
    """Files Git tracks; every file of the tree when there is no Git checkout."""
    if not is_checkout(root):
        return walk(root)
    out = subprocess.run(["git", "ls-files", "-z"], cwd=root, capture_output=True, check=True).stdout
    return [p for p in out.decode("utf-8").split("\0") if p]
