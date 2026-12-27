"""Runs a window check and watches, from outside, whether a pointer crossed its windows.

    python tools/14c1/pointer_probe.py EXE REPORT.json {vulkan,dx12} [--post] [--flag --mpr-smoke]

--post sends WM_MOUSEMOVE to the windows of the started program, all the time: the disturbance a
hand on the mouse causes, on demand. The pointer of the desktop is never moved. Prints one line."""
import argparse
import ctypes
import json
import os
import subprocess
import time
from ctypes import wintypes as w

u = ctypes.windll.user32
u.WindowFromPoint.argtypes = [w.POINT]
u.WindowFromPoint.restype = w.HWND
u.PostMessageW.argtypes = [w.HWND, w.UINT, w.WPARAM, w.LPARAM]
u.GetWindowThreadProcessId.argtypes = [w.HWND, ctypes.POINTER(w.DWORD)]
ENUM = ctypes.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)


def owner(hwnd):
    pid = w.DWORD()
    u.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
    return pid.value


def windows(pid):
    found = []

    def one(hwnd, _):
        if owner(hwnd) == pid and u.IsWindowVisible(hwnd):
            found.append(hwnd)
        return True

    u.EnumWindows(ENUM(one), 0)
    return found


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("exe")
    ap.add_argument("report")
    ap.add_argument("present")
    ap.add_argument("--post", action="store_true")
    ap.add_argument("--flag", default="--mpr-smoke")
    ap.add_argument("--limit", type=float, default=90)
    a = ap.parse_args()
    t0 = time.time()
    log = open(a.report + ".log", "w")
    p = subprocess.Popen(
        [os.path.abspath(a.exe), a.flag, a.report, "--present", a.present, "--prefs-dir", a.report + ".prefs"],
        stdout=log, stderr=log,
    )
    last, moved, over, posted = None, 0, 0, 0
    while p.poll() is None and time.time() - t0 < a.limit:
        pt = w.POINT()
        u.GetCursorPos(ctypes.byref(pt))
        if last is not None and (pt.x, pt.y) != last:
            moved += 1
            over += owner(u.WindowFromPoint(pt)) == p.pid
        last = (pt.x, pt.y)
        if a.post:
            for h in windows(p.pid):
                posted += 1
                u.PostMessageW(h, 0x0200, 0, (300 + posted % 40) << 16 | 300 + posted % 60)
        time.sleep(0.01)
    if p.poll() is None:
        p.kill()
        print("TIMEOUT", a.present)
        return 2
    if not os.path.exists(a.report):
        print(a.present, f"NO REPORT, exit {p.returncode & 0xFFFFFFFF:#x}, {time.time() - t0:.0f}s moved={moved} over={over}")
        return 1
    r = json.load(open(a.report, encoding="utf-8"))
    bad = [c[0] for c in r["checks"] if not c[1]]
    print(a.present, "pass" if not bad else "FAIL", f"{time.time() - t0:.0f}s moved={moved} over={over} posted={posted}",
          f"idle={r.get('bosta_cizim')} timeouts={r.get('zaman_asiminda_cizim_4s')}", bad)
    return int(bool(bad))


if __name__ == "__main__":
    raise SystemExit(main())
