"""Tests of the cleaning: what may go, and above all what must stay."""
import contextlib
import io
import os
import re
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

import cleanup

OLD = time.time() - 48 * 3600


def dead_pid():
    p = subprocess.Popen([sys.executable, "-c", ""])
    p.wait()
    return p.pid


class Cleanup(unittest.TestCase):
    def setUp(self):
        t = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(t.cleanup)
        self.root, self.temp = os.path.join(t.name, "repo"), os.path.join(t.name, "temp")
        os.makedirs(self.temp)
        subprocess.run(["git", "init", "-q", self.root], check=True)
        self.put(self.root, ".gitignore", b"/target/\n/artifacts/\n")
        self.dead = dead_pid()

    def put(self, *parts, age=OLD):
        *parts, data = parts
        path = os.path.join(*parts)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as f:
            f.write(data)
        folder = path
        while len(folder) > len(self.temp) and folder not in (self.root, self.temp):
            os.utime(folder, (age, age))
            folder = os.path.dirname(folder)
        return path

    def plan(self, **more):
        items, kept = cleanup.plan(self.root, self.temp, **more)
        return {os.path.basename(p) for _, p, _, _ in items}, {os.path.basename(p): why for p, why in kept}

    def test_temp_needs_our_name_a_dead_process_and_an_hour(self):
        gone, runs = f"lean-viewer-demo-{self.dead}-0", f"lean-viewer-demo-{os.getpid()}-0"
        young = f"lean-audit-out-{self.dead}-3"
        for name in (gone, runs, f"LeanDicom-test-{self.dead}", "lean-notes", "session", f"other-{self.dead}"):
            self.put(self.temp, name, "a.dcm", b"1")
        self.put(self.temp, young, "a", b"1", age=time.time())
        go, stay = self.plan()
        self.assertEqual(go, {gone})
        self.assertEqual(set(stay), {runs, young})

    def test_the_number_taken_is_the_process(self):
        for name in ("lean-viewer-demo-4711-0", "lean-decode-4711-12-tag", "lean-export-a1-4711", "lean-winpos-4711",
                     "lean-dicom-test-4711-3.dcm", "ld-10d1-rapor-4711-99"):
            self.assertEqual(cleanup.TEMP.fullmatch(name).group(1), "4711", name)

    def test_every_name_of_the_code_is_known(self):
        names, base = set(), os.path.join(cleanup.ROOT, "crates")
        for folder, _, files in os.walk(base):
            for f in files:
                if f.endswith(".rs"):
                    with open(os.path.join(folder, f), encoding="utf-8") as h:
                        text = h.read()
                    names |= set(re.findall(r'(?:DemoDir::empty|claim)\([^)"]*"(lean-[a-z0-9-]+)"', text))
                    if "temp_dir()" in text:
                        names |= {n.rstrip("-") for n in re.findall(r'format!\(\s*"(l(?:ean|d)-[a-z0-9-]+)\{', text)}
        self.assertGreater(len(names), 10)
        self.assertEqual([n for n in sorted(names) if not cleanup.TEMP.fullmatch(f"{n}-123-0")], [])

    def test_builds_go_on_request_or_over_the_budget(self):
        self.put(self.root, "target", "debug", ".cargo-lock", b"")
        self.put(self.root, "target", "debug", "big", b"x" * 1000)
        self.put(self.root, "target", "mine", "notes.txt", b"not from Cargo")
        self.put(self.root, "target", "work", "script.py", b"scratch")
        self.assertEqual(self.plan()[0], set())
        self.assertEqual(self.plan(builds=True)[0], {"debug"})
        self.assertEqual(self.plan(budget=1e-7)[0], {"debug"})

    @unittest.skipUnless(os.name == "nt", "the lock of Cargo on Windows")
    def test_a_running_build_is_left_alone(self):
        import msvcrt

        for name in (".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"):
            lock = self.put(self.root, "target", "debug", name, b"0")
            with open(lock, "rb+") as f:
                msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)
                go, stay = self.plan(builds=True)
                f.seek(0)
                msvcrt.locking(f.fileno(), msvcrt.LK_UNLCK, 1)
            self.assertEqual((go, stay), (set(), {"debug": "a build is running"}), name)

    def test_what_git_knows_or_would_show_stays(self):
        self.put(self.root, ".gitignore", b"/artifacts/\n")
        self.put(self.root, "target", "debug", "new.rs", b"uncommitted")
        self.assertEqual(self.plan(builds=True), (set(), {"debug": "Git knows it"}))
        self.put(self.root, ".gitignore", b"/target/\n")
        subprocess.run(["git", "add", "-f", "target/debug/new.rs"], cwd=self.root, check=True, capture_output=True)
        self.assertEqual(self.plan(builds=True)[0], set())

    def test_deliveries_stay_and_unpacked_copies_go(self):
        for name in ("source", "package", "github"):
            self.put(self.root, "artifacts", "release-9x", name, "f", b"1")
        self.put(self.root, "artifacts", "9X", "source", "f", b"1")
        self.assertEqual(self.plan()[0], {"source", "package"})
        self.assertEqual({os.path.dirname(p) for _, p, _, _ in cleanup.plan(self.root, self.temp)[0]},
                         {os.path.join(self.root, "artifacts", "release-9x")})

    def test_an_unpublished_candidate_stays(self):
        self.put(self.root, "artifacts", "public", "candidate", "f", b"1")
        self.assertEqual(self.plan(), (set(), {"candidate": "not published yet"}))

    def test_an_interrupted_cleaning_is_finished(self):
        self.put(self.root, "target", f".cleanup-{self.dead}-debug", "f", b"1")
        self.put(self.temp, f".cleanup-{self.dead}-lean-viewer-demo-1-0", "f", b"1")
        self.assertEqual(len(self.plan()[0]), 2)

    def test_the_dry_run_changes_nothing_and_apply_deletes(self):
        path = os.path.dirname(self.put(self.temp, f"lean-viewer-demo-{self.dead}-0", "a.dcm", b"1"))
        os.chmod(os.path.join(path, "a.dcm"), 0o444)
        with mock.patch.object(cleanup, "ROOT", self.root), mock.patch.object(tempfile, "gettempdir", lambda: self.temp), \
                contextlib.redirect_stdout(io.StringIO()):
            for args, there in (([], True), (["--apply"], False)):
                with mock.patch.object(cleanup.plan, "__defaults__", (self.root, None, False, 15.0, None)):
                    self.assertEqual(cleanup.main(args), 0)
                self.assertEqual(os.path.exists(path), there)
        self.assertEqual(os.listdir(self.temp), [])

    @unittest.skipUnless(os.name == "nt", "junctions")
    def test_a_junction_is_never_followed(self):
        outside = os.path.dirname(self.put(self.root, "keep", "file", b"1"))
        folder = os.path.join(self.temp, f"lean-viewer-demo-{self.dead}-0")
        os.makedirs(folder)
        subprocess.run(["cmd", "/c", "mklink", "/J", os.path.join(folder, "j"), outside], check=True, capture_output=True)
        go, stay = self.plan(now=time.time() + 7200)
        self.assertEqual((go, list(stay.values())), (set(), ["holds a link"]))
        self.assertTrue(os.path.exists(os.path.join(outside, "file")))


if __name__ == "__main__":
    unittest.main()
