"""TEST: updates with the package that is really delivered, signed with the key of the project.

    python tools/14b/update_real.py OLD.exe NEWER.exe FOLDER [--github | OLD_VERSION]

OLD and NEWER are builds with `--features update-test` (OLD is 0.0.9 unless its version is given): they
trust the published key like every build and take the steps that a person would click. FOLDER holds
the signed package. The files come from a server on 127.0.0.1; with --github the one case is the real
way: api.github.com and the public files. The installed program is the delivered one, without any
test function. The signing key is not used here.
"""
import os
import shutil
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from update_e2e import Case, Site, open_exclusive, read, release, snapshot, windows_release, write  # noqa: E402

FIXTURE = os.path.join(release.ROOT, "tools", "12c", "fixtures", "tercihler_v1.txt")


def stop(program):
    """Ends the programs that run from this folder of the test; were there any with a window?"""
    ask = ("Get-Process Viewer -ErrorAction SilentlyContinue | Where-Object Path -eq $env:LEAN_EXE | "
           "ForEach-Object { \"window=$($_.MainWindowHandle -ne 0)\"; $_.Kill() }")
    return "window=True" in subprocess.run(["powershell", "-NoProfile", "-Command", ask], capture_output=True, text=True,
                                           env=dict(os.environ, LEAN_EXE=os.path.join(program, "Viewer.exe"))).stdout


def main(old_exe, newer_exe, package, mode="0.0.9"):
    root = tempfile.mkdtemp(prefix="lean-update-real-")
    # the version of the package, which may be older than these sources
    version = next(n for n in os.listdir(package) if n.endswith(".zip")).split("-v")[1].split("-")[0]
    zip_name, listing = windows_release.names(version)
    for name, exe in (("old", old_exe), ("newer", newer_exe)):
        write(os.path.join(root, name, "LeanDicom.exe"), read(exe))
        write(os.path.join(root, name, release.RUNTIME), read(release.runtime_file()))
        write(os.path.join(root, name, "DISCLAIMER.md"), b"old text")
    want = os.path.join(root, "package")
    shutil.unpack_archive(os.path.join(package, zip_name), want)
    want = snapshot(want)
    want["Viewer.exe"] = want.pop("LeanDicom.exe")

    def changed(name, file, at):
        out = os.path.join(root, "site-" + name)
        shutil.copytree(package, out)
        data = bytearray(read(os.path.join(out, file)))
        data[at if at >= 0 else len(data) // 2] ^= 1
        write(os.path.join(out, file), bytes(data))
        return out

    tag = "v" + version
    old, newer = os.path.join(root, "old", "LeanDicom.exe"), os.path.join(root, "newer", "LeanDicom.exe")
    gone = Site(package, tag)
    gone.server.shutdown()
    gone.server.server_close()
    real = type("GitHub", (), {"url": None, "asked": []})()
    # name: (site, program, part of the line in the log, or None: the new version runs)
    cases = {"from GitHub": (real, old, None)} if mode == "--github" else {
        "success": (Site(package, tag), old, None),
        "bad signature": (Site(changed("sig", listing + ".sig", 40), tag), old, "missing or not valid"),
        "changed list": (Site(changed("list", listing, -1), tag), old, "missing or not valid"),
        "damaged package": (Site(changed("zip", zip_name, -1), tag), old, "does not match the signed list"),
        "cut download": (Site(package, tag, cut=True), old, "signed list (size)"),
        "newer version stays": (Site(package, tag), newer, "up to date"),
        "no internet": (gone, old, mode),
        "file in use, back to the old version": (Site(package, tag), old, f"{mode} started again after a failure"),
    }

    def one(item):
        name, (site, exe, line) = item
        case = Case(os.path.join(root, "".join(c for c in name if c.isalnum())), "", exe)
        prefs = os.path.join(case.settings, "LeanDicom-RS", "tercihler.txt")
        write(prefs, read(FIXTURE))
        before, problems = snapshot(case.program), []
        free = open_exclusive(os.path.join(case.program, "DISCLAIMER.md")) if "in use" in name else lambda: None
        env = {k: v for k, v in os.environ.items() if not k.startswith("LEANDICOM_TEST")}
        env.update(APPDATA=case.settings, LOCALAPPDATA=case.settings, LEANDICOM_TEST_LOG=case.log)
        if site.url:
            env["LEANDICOM_TEST_UPDATES"] = site.url
        p = subprocess.Popen([os.path.join(case.program, "Viewer.exe")], env=env, cwd=case.base,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            p.wait(120)
        except subprocess.TimeoutExpired:
            problems.append("the old program did not end")
        end = time.time() + 30
        work = os.path.join(case.program, ".leandicom-update")
        while time.time() < end and (os.path.exists(work) if line is None else not os.path.exists(case.log)):
            time.sleep(0.2)
        time.sleep(1)
        free()
        got = read(case.log).decode().strip() if os.path.exists(case.log) else ""
        window = stop(case.program)
        after = snapshot(case.program)
        if line is None:
            if not window:
                problems.append("the delivered program shows no window")
            expected = {**before, **want}
        else:
            if line not in got:
                problems.append(f"log: {got!r}")
            expected = before
        if after != expected:
            problems.append("files: " + ", ".join(k for k in {*after, *expected} if after.get(k) != expected.get(k)))
        if os.path.exists(work):
            problems.append("the work folder is still there")
        if read(prefs) != read(FIXTURE):
            problems.append("the settings changed")
        print(f"{'FAIL' if problems else 'ok  '} {name}: {got.splitlines()[0][:120] if got else 'delivered program runs'}",
              *problems, sep="\n     " if problems else "", flush=True)
        return not problems

    with ThreadPoolExecutor(3) as pool:
        results = list(pool.map(one, cases.items()))
    shutil.rmtree(root, ignore_errors=True)
    print(f"{sum(results)}/{len(results)} cases as expected")
    return 0 if all(results) else 1


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.exit(main(*sys.argv[1:5]))
