"""TEST: the whole way of an update on this computer, with real windows and real file exchange.

    python tools/14b/update_e2e.py OLD.exe NEW.exe [OLD_VERSION NEW_VERSION]

Both are builds with `--features update-test` (LEANDICOM_TEST_VERSION, by default 0.1.9 and 0.1.10). Every case
has its own program folder, settings folder and server on 127.0.0.1, and one key made for this run.
The program takes the steps itself that a person would click. Nothing outside the temporary folder
is written and no address outside this computer is asked.
"""
import http.server
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
import release  # noqa: E402
import windows_release  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))
OLD, NEW = sys.argv[3:5] if __name__ == "__main__" and len(sys.argv) > 4 else ("0.1.9", "0.1.10")


def read(p):
    with open(p, "rb") as f:
        return f.read()


def write(p, data):
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p, "wb") as f:
        f.write(data)


class Site:
    """The two parts of GitHub the program uses."""

    def __init__(self, folder, tag, **changes):
        self.folder, self.tag, self.changes, self.asked = folder, tag, changes, []
        site = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_GET(self):
                site.asked.append((self.path, {k.lower(): v for k, v in self.headers.items()}))
                site.answer(self)

            def log_message(self, *a):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def answer(self, h):
        def send(code, data=b"", length=None, **headers):
            h.send_response(code)
            h.send_header("Content-Length", str(len(data) if length is None else length))
            # The client must not use this connection again.
            h.send_header("Connection", "close")
            for k, v in headers.items():
                h.send_header(k, v)
            h.end_headers()
            h.wfile.write(data)
            h.close_connection = True

        c = self.changes
        if h.path == "/latest":
            if c.get("limited"):
                return send(429)
            assets = [{"name": n, "size": os.path.getsize(os.path.join(self.folder, n))}
                      for n in os.listdir(self.folder)]
            doc = {"tag_name": self.tag, "draft": False, "prerelease": bool(c.get("prerelease")),
                   "body": "Test notes", "assets": assets}
            return send(200, json.dumps(doc).encode())
        if h.path.startswith("/download/") and not h.path.endswith("?moved"):
            return send(302, Location=c.get("redirect", f"{self.url}{h.path}?moved"))  # as GitHub does
        name = h.path.split("?")[0].rsplit("/", 1)[1]
        if name in c.get("missing", ()):
            return send(404)
        data = read(os.path.join(self.folder, name))
        if name.endswith(".zip") and c.get("cut"):
            return send(200, data[: len(data) // 2], length=len(data))
        return send(200, data)


def snapshot(folder):
    return {f: release.sha256(read(os.path.join(folder, f))) for f in sorted(os.listdir(folder))
            if os.path.isfile(os.path.join(folder, f))}


class Case:
    def __init__(self, base, key, exe):
        self.base, self.key = base, key
        self.program = os.path.join(base, "Program Files ü")
        self.log = os.path.join(base, "log.txt")
        shutil.copytree(os.path.dirname(exe), self.program)
        # A name chosen by the user, an old file of the package and a file that is none of it.
        os.rename(os.path.join(self.program, "LeanDicom.exe"), os.path.join(self.program, "Viewer.exe"))
        write(os.path.join(self.program, "my notes.txt"), b"mine")
        self.settings = os.path.join(base, "data")
        os.makedirs(self.settings)

    def run(self, site, hang=False, hold=None, seconds=50):
        env = dict(os.environ, APPDATA=self.settings, LOCALAPPDATA=self.settings, LEANDICOM_TEST_KEY=self.key,
                   LEANDICOM_TEST_UPDATES=site.url, LEANDICOM_TEST_LOG=self.log)
        if hang:
            env["LEANDICOM_TEST_HANG"] = "1"
        p = subprocess.Popen([os.path.join(self.program, "Viewer.exe")], env=env, cwd=self.base,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            p.wait(seconds)
        except subprocess.TimeoutExpired:
            p.kill()  # started here
            return "did not end", None
        # A program that was started again writes its line a moment later.
        end = time.time() + 15
        while time.time() < end and not os.path.exists(self.log):
            time.sleep(0.1)
        time.sleep(0.5)
        return (read(self.log).decode().strip() if os.path.exists(self.log) else "no line"), p.returncode


def main(old_exe, new_exe):
    root = tempfile.mkdtemp(prefix="lean-update-e2e-")
    old, new = os.path.join(root, "old"), os.path.join(root, "new")
    for folder, exe in ((old, old_exe), (new, new_exe)):
        write(os.path.join(folder, "LeanDicom.exe"), read(exe))
        # Loaded by the running program while it is replaced.
        write(os.path.join(folder, release.RUNTIME), read(release.runtime_file()))
        write(os.path.join(folder, "LICENSE"), b"license of " + os.path.basename(folder).encode())
    write(os.path.join(new, "ADDED.txt"), b"new in this version")

    def site_files(name, source, version=NEW):
        out = os.path.join(root, "site-" + name)
        windows_release.pack(source, version, out)
        return out

    dead = os.path.join(root, "dead")
    shutil.copytree(new, dead)
    write(os.path.join(dead, "LeanDicom.exe"),
          read(os.path.join(os.environ["SystemRoot"], "System32", "where.exe")))
    good = site_files("good", new)
    broken = site_files("dead", dead)
    damaged = site_files("damaged", new)
    foreign = site_files("foreign", new)
    lists = [os.path.join(d, windows_release.names(NEW)[1]) for d in (good, broken, damaged, foreign)]
    sign = ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", os.path.join(HERE, "test_sign.ps1")]
    key = subprocess.run([*sign, *lists[:3]], capture_output=True, text=True, check=True).stdout.strip()
    subprocess.run([*sign, lists[3]], capture_output=True, check=True)  # another key
    zip_name = windows_release.names(NEW)[0]
    data = bytearray(read(os.path.join(damaged, zip_name)))
    data[len(data) // 2] ^= 1
    write(os.path.join(damaged, zip_name), bytes(data))
    sig = windows_release.names(NEW)[1] + ".sig"
    tag = "v" + NEW

    # A correct old list under the names of a later release.
    replay = os.path.join(root, "site-replay")
    os.mkdir(replay)
    for name in os.listdir(good):
        shutil.copyfile(os.path.join(good, name), os.path.join(replay, name.replace(NEW, "0.9.11")))

    # name: (site, part of the line in the log, new files in place, options of the run)
    cases = {
        "success": (Site(good, tag), f"{NEW} started after the update", True, {}),
        "bad signature": (Site(foreign, tag), "signature of the update is missing or not valid", False, {}),
        "no signature file": (Site(good, tag, missing=[sig]), "signature of the update is missing", False, {}),
        "damaged package": (Site(damaged, tag), "does not match the signed list", False, {}),
        "cut download": (Site(good, tag, cut=True), "signed list (size)", False, {}),
        "redirect elsewhere": (Site(good, tag, redirect="http://127.0.0.2:9/x"), "unknown place", False, {}),
        "rate limit": (Site(good, tag, limited=True), "no more requests", False, {}),
        "prerelease": (Site(good, tag, prerelease=True), "not a stable release", False, {}),
        "older release": (Site(good, "v0.0.8"), f"{OLD} up to date", False, {}),
        "list of another version": (Site(replay, "v0.9.11"), "signed list (version)", False, {}),
        "new version ends at once": (Site(broken, tag), f"{OLD} started again after a failure", False, {}),
        "new version shows nothing": (Site(good, tag), f"{OLD} started again after a failure", False, {"hang": True}),
        "file in use": (Site(good, tag), f"{OLD} started again after a failure", False, {"hold": True}),
        "installing elsewhere": (Site(good, tag), "already installing", False, {"lock": True}),
        "folder not writable": (Site(good, tag), "cannot be written", False, {"deny": True}),
    }

    def one(item):
        name, (site, line, updated, how) = item
        case = Case(os.path.join(root, name.replace(" ", "-")), key, os.path.join(old, "LeanDicom.exe"))
        before = snapshot(case.program)
        held, extra = None, None
        me = f"{os.environ['USERDOMAIN']}\\{os.environ['USERNAME']}"
        if how.get("hold"):
            held = open_exclusive(os.path.join(case.program, "LICENSE"))
        if how.get("lock"):
            extra = os.path.join(case.program, ".leandicom-update")
            os.mkdir(extra)
            held = open_exclusive(os.path.join(extra, "lock"), create=True)
        if how.get("deny"):
            subprocess.run(["icacls", case.program, "/deny", f"{me}:(WD,AD)"], capture_output=True, check=True)
        try:
            got, code = case.run(site, hang=how.get("hang", False))
        finally:
            if held:
                held()
            if how.get("deny"):
                subprocess.run(["icacls", case.program, "/remove:d", me], capture_output=True, check=True)
        problems = []
        if line not in got or "\n" in got:
            problems.append(f"line: {got!r}")
        after = snapshot(case.program)
        want = dict(before)
        if updated:
            fresh = snapshot(new)
            want.update({"Viewer.exe": fresh["LeanDicom.exe"], "LICENSE": fresh["LICENSE"],
                         "ADDED.txt": fresh["ADDED.txt"]})
        if after != want:
            problems.append("files: " + ", ".join(k for k in {*after, *want} if after.get(k) != want.get(k)))
        if not extra and os.path.exists(os.path.join(case.program, ".leandicom-update")):
            problems.append("the work folder is still there")
        for path, headers in site.asked:
            told = set(headers) - {"host", "user-agent", "accept", "connection", "x-github-api-version"}
            if told or headers.get("user-agent") != "LeanDicom":
                problems.append(f"the request tells more: {headers}")
        print(f"{'ok  ' if not problems else 'FAIL'} {name}: {got.splitlines()[0][:110] if got else ''}",
              *problems, sep="\n     " if problems else "", flush=True)
        return not problems

    with ThreadPoolExecutor(3) as pool:
        results = list(pool.map(one, cases.items()))
    shutil.rmtree(root, ignore_errors=True)
    print(f"{sum(results)}/{len(results)} cases as expected")
    return 0 if all(results) else 1


def open_exclusive(path, create=False):
    """Opens a file so that nobody else can move or open it; returns the function that closes it."""
    import ctypes
    from ctypes import wintypes
    k = ctypes.WinDLL("kernel32", use_last_error=True)
    k.CreateFileW.restype = wintypes.HANDLE
    k.CreateFileW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, wintypes.LPVOID, wintypes.DWORD,
                              wintypes.DWORD, wintypes.HANDLE]
    k.CloseHandle.argtypes = [wintypes.HANDLE]
    h = k.CreateFileW(path, 0x80000000, 0, None, 1 if create else 3, 0, None)
    if h == wintypes.HANDLE(-1).value:
        raise OSError(ctypes.get_last_error(), path)
    return lambda: k.CloseHandle(h)


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.exit(main(*sys.argv[1:3]))
