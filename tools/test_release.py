"""Tests of the release tools with made-up trees and binaries (no cargo, no network, no real data).

    python -m unittest discover -s tools -p "test_*.py"
"""
import io
import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import tomllib
import unittest
from contextlib import redirect_stdout
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import icon_provenance  # noqa: E402
import license_audit  # noqa: E402
import privacy_scan  # noqa: E402
import release  # noqa: E402

PERSON = "zeynepq"  # a made-up identity word
# Test data is put together when the test runs, so that this file passes the scan it tests.
WIN = "C:" + "\\Users" + "\\"
UNIX_HOME, MAC_HOME = "/ho" + "me/", "/Us" + "ers/"


def scan(files, words=(PERSON, PERSON + "@example.org")):
    with tempfile.TemporaryDirectory() as d:
        for rel, data in files.items():
            path = os.path.join(d, rel)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "wb") as f:
                f.write(data if isinstance(data, bytes) else data.encode("utf-8"))
        privacy_scan.needles_cache["words"] = sorted(words)
        return privacy_scan.scan_tree(d)


def pe(strings=(), imports=("KERNEL32.dll",), subsystem=2, pdb=b"lean_viewer.pdb", icons=1):
    """A small PE32+ file with one section: imports, a debug record, a resource folder, texts."""
    sec_rva, raw = 0x1000, 0x400
    body = bytearray()

    def put(data):
        at = len(body)
        body.extend(data)
        return sec_rva + at

    names = [put(n.encode() + b"\0") for n in imports]
    table = b"".join(struct.pack("<IIIII", 0, 0, 0, n, 0) for n in names) + b"\0" * 20
    import_rva = put(table)
    cv = b"RSDS" + b"\x11" * 16 + struct.pack("<I", 1) + pdb + b"\0"
    cv_rva = put(cv)
    debug_rva = put(struct.pack("<IIHHIIII", 0, 0, 0, 0, 2, len(cv), cv_rva, raw + (cv_rva - sec_rva)))
    kinds = ([3] if icons else []) + ([14] if icons else [])
    res = bytearray(struct.pack("<IIHHHH", 0, 0, 0, 0, 0, len(kinds)))
    for i, k in enumerate(kinds):
        res += struct.pack("<II", k, 0x80000000 | (16 + 8 * len(kinds) + 24 * i))
    for _ in kinds:
        res += struct.pack("<IIHHHH", 0, 0, 0, 0, 0, 1) + struct.pack("<II", 1, 0)
    res_rva = put(bytes(res))
    for s in strings:
        put(s if isinstance(s, bytes) else s.encode("utf-8"))
        put(b"\0")
    head = bytearray(b"MZ" + b"\0" * 58 + struct.pack("<I", 0x80)) + b"\0" * (0x80 - 64)
    head += b"PE\0\0" + struct.pack("<HHIIIHH", 0x8664, 1, 0x12345678, 0, 0, 240, 0x22)
    opt = bytearray(240)
    struct.pack_into("<H", opt, 0, 0x20B)
    struct.pack_into("<H", opt, 68, subsystem)
    struct.pack_into("<II", opt, 112 + 8 * 1, import_rva, len(table))
    struct.pack_into("<II", opt, 112 + 8 * 2, res_rva, len(res))
    struct.pack_into("<II", opt, 112 + 8 * 6, debug_rva, 28)
    head += opt
    head += b".rdata\0\0" + struct.pack("<IIII", len(body), sec_rva, len(body), raw) + b"\0" * 16
    head += b"\0" * (raw - len(head))
    return bytes(head) + bytes(body)


def scan_pe(data, build_dirs=(), words=(PERSON,)):
    with tempfile.TemporaryDirectory() as d:
        path = os.path.join(d, "x.exe")
        with open(path, "wb") as f:
            f.write(data)
        privacy_scan.needles_cache["words"] = sorted(words)
        return privacy_scan.scan_exe(path, build_dirs)


class TreeScan(unittest.TestCase):
    def test_identity_is_found_in_text_names_and_addresses_and_never_written(self):
        doc = scan({
            "a/notes.md": f"written by {PERSON.upper()} <{PERSON}@example.org>\n",
            f"b/{PERSON}.txt": "nothing\n",
            "c/ok.rs": "fn main() {}\n",
        })
        # The name once in capitals; the address counts as the name inside it and as the address.
        self.assertEqual(doc["blocking"]["identity"]["places"], {"a/notes.md": 3})
        self.assertIn(f"b/{PERSON}.txt", doc["blocking"]["identity-in-file-name"]["places"])
        self.assertEqual(doc["result"], "BLOCKED")
        dumped = json.dumps({k: v for k, v in doc.items() if k != "blocking"} | {
            "blocking": {k: v["count"] for k, v in doc["blocking"].items()}})
        self.assertNotIn(PERSON, dumped.lower())

    def test_a_short_word_counts_only_as_a_whole_word(self):
        doc = scan({"a.txt": "candle scandal Candy\n"}, words=("cand",))
        self.assertNotIn("identity", doc["blocking"])
        doc = scan({"a.txt": "by cand, and cand.\n"}, words=("cand",))
        self.assertEqual(doc["blocking"]["identity"]["count"], 2)

    def test_profile_paths_real_made_up_and_things_that_only_look_like_one(self):
        doc = scan({
            "real.txt": f"{WIN}somebody\\Desktop\\x and {WIN.lower().replace(chr(92), '/')}Other/y "
                        f"and {UNIX_HOME}dev/z and {MAC_HOME}mac/w\n",
            "made_up.rs": f'let p = "{WIN.replace(chr(92), chr(92) * 2)}biri\\\\AppData"; '
                          f'// %USERPROFILE% {WIN}<name>\\x\n',
            "keys.md": f"PageUp/Down/Home/End, see http://example.org{UNIX_HOME}colorspace\n",
            "regex.py": f'rb"(?:{MAC_HOME}|{UNIX_HOME})([^x]+)"\n',
        })
        self.assertEqual(doc["blocking"]["user-profile-path"]["places"], {"real.txt": 4})
        # A made-up name is kept apart; a placeholder in angle brackets is no path at all.
        self.assertEqual(doc["review"]["user-profile-path-synthetic"]["places"], {"made_up.rs": 1})

    def test_secrets_patient_files_and_key_files_block(self):
        dicom = b"\0" * 128 + b"DICM" + b"\0" * 16
        doc = scan({
            "conf.toml": 'pass' + 'word = "hunter2hunter2"\napi' + '_key: "0123456789abcdef"\n',
            "k.txt": "-----BEGIN RSA " + "PRIVATE KEY-----\n",
            "t.txt": "ghp_" + "a" * 36 + " and https://user" + ":secretpw" + "@example.org/x\n",
            "img/one.bin": dicom,
            "img/two.dcm": b"not really",
            ".env": "A=1\n",
        })
        b = {k: v["count"] for k, v in doc["blocking"].items()}
        self.assertEqual(b["credential-assignment"], 2)
        self.assertEqual(b["private-key"], 1)
        self.assertEqual(b["access-token"], 1)
        self.assertEqual(b["url-credentials"], 1)
        self.assertEqual(doc["blocking"]["dicom-file"]["places"], {"img/one.bin": 1, "img/two.dcm": 1})
        self.assertEqual(b["key-or-secret-file"], 1)

    def test_attribution_keeps_third_party_names_and_review_items_do_not_block(self):
        doc = scan({
            "docs/licenses/x/LICENSE": "Copyright (c) Jane Roe <jane@example.com>\n",
            "src/a.rs": "// contact someone@example.net, host 10.1.2.3, uid 1.3.6.1.4.1.5962.99.1.2.3\n"
                        "// standard 1.2.840.10008.1.2.1 and 127.0.0.1\n",
            "shot.png": b"\x89PNG",
            "run.log": "x\n",
            "CLAUDE.md": "notes\n",
        })
        self.assertEqual(doc["blocking_total"], 0)
        r = {k: v["places"] for k, v in doc["review"].items()}
        # Authors named in license texts must stay: counted apart, never an open item.
        self.assertEqual(doc["expected"]["email-attribution"]["places"], {"docs/licenses/x/LICENSE": 1})
        self.assertNotIn("email-attribution", r)
        self.assertEqual(r["email-other"], {"src/a.rs": 1})
        self.assertEqual(r["ipv4-like"], {"src/a.rs": 1})
        self.assertEqual(r["uid-like-not-standard"], {"src/a.rs": 1})
        self.assertEqual(r["picture"], {"shot.png": 1})
        self.assertEqual(r["log-or-dump"], {"run.log": 1})
        self.assertIn("CLAUDE.md", r["agent-session-file"])
        self.assertEqual(doc["result"], "no blocking finding")

    def test_a_clean_tree_is_clean_and_the_report_is_stable(self):
        files = {"src/lib.rs": "pub fn f() {}\n", "README.md": "# x\n"}
        a, b = scan(files), scan(files)
        self.assertEqual(a, b)
        self.assertEqual((a["blocking_total"], a["review_total"], a["subject"]["files"]), (0, 0, 2))


class ExeScan(unittest.TestCase):
    def test_pe_facts_are_read(self):
        doc = scan_pe(pe(imports=("KERNEL32.dll", "user32.dll")))
        s = doc["subject"]
        self.assertEqual(s["subsystem"], "windows-gui")
        self.assertEqual(s["imports"], ["KERNEL32.dll", "user32.dll"])
        self.assertEqual(s["resources"], {"icon": 1, "group-icon": 1})
        self.assertEqual(s["debug_directory"][0]["pdb_name"], "lean_viewer.pdb")
        self.assertEqual(s["network_libraries_imported"], [])
        self.assertEqual(doc["blocking_total"], 0)

    def test_identity_and_profile_paths_in_any_encoding(self):
        wide = f"{WIN}{PERSON}\\x".encode("utf-16-le")
        doc = scan_pe(pe(strings=[f"{WIN}{PERSON}\\.cargo\\registry\\src\\a.rs", wide,
                                  "/rustc/abc/library/core/src/x.rs", "D:\\Anonim\\cikti"]))
        b = {k: v["count"] for k, v in doc["blocking"].items()}
        self.assertEqual(b["identity"], 2)
        self.assertEqual(b["user-profile-path"], 1)
        self.assertEqual(b["utf16-users"], 1)
        self.assertEqual(doc["subject"]["absolute_path_prefixes"], {"D:\\Anonim": 1})
        self.assertEqual(doc["subject"]["remapped_source_roots"]["/rustc"], 1)
        self.assertNotIn(PERSON, json.dumps(doc).lower())

    def test_a_pdb_path_a_network_library_and_a_build_folder_are_seen(self):
        doc = scan_pe(pe(strings=["E:\\work\\tree\\target\\x.rlib", "e:/work/tree/src/a.rs"],
                         imports=("KERNEL32.dll", "WS2_32.dll"), pdb=b"E:\\work\\out\\lean_viewer.pdb", subsystem=3),
                      build_dirs=[("source-tree", "E:\\work\\tree"), ("unused", "")])
        self.assertEqual(doc["blocking"]["pdb-path"]["count"], 1)
        self.assertEqual(doc["blocking"]["build-folder-source-tree"]["count"], 2)
        self.assertEqual(doc["subject"]["network_libraries_imported"], ["WS2_32.dll"])
        self.assertEqual(doc["subject"]["subsystem"], "console")
        self.assertEqual(doc["subject"]["debug_directory"][0]["pdb_name"], "(a path: not shown)")

    def test_not_a_pe_file_is_an_error(self):
        with self.assertRaises((ValueError, struct.error)):
            scan_pe(b"MZ" + b"\0" * 200)


MANIFEST = {
    "include": [{"class": "project", "why": "", "paths": ["LICENSE", "NOTICE", "README.md", ".gitattributes"]},
                {"class": "build", "why": "", "paths": ["Cargo.toml", "src/*"]},
                {"class": "tools", "why": "", "paths": ["tools/release_manifest.json", "tools/keep.py",
                                                         "tools/license_approvals.json", "tools/project_findings.json"]}],
    "exclude": [{"why": "", "paths": ["*/__pycache__/*", "src/private/*"]}],
    "placeholder": "TO BE CONFIRMED",
    "windows_package": [{"as": "LICENSE", "from": "LICENSE"}, {"as": "NOTICE", "from": "NOTICE"}],
}


class Repo:
    """A throw-away Git repository with a manifest."""

    def __init__(self, files, sub="repo"):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = os.path.join(self.tmp.name, sub)
        self.out = os.path.join(self.tmp.name, "out")
        os.makedirs(self.root)
        self.git("init", "-q")
        self.write("tools/release_manifest.json", json.dumps(MANIFEST))
        for rel, data in files.items():
            self.write(rel, data)

    def git(self, *args):
        subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.org", "-c", "core.autocrlf=false",
                        *args], cwd=self.root, check=True, capture_output=True)

    def write(self, rel, data):
        path = os.path.join(self.root, rel)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as f:
            f.write(data if isinstance(data, bytes) else data.encode("utf-8"))

    def listing(self):
        found = []
        base = os.path.join(self.out, "source")
        for folder, _, files in os.walk(base):
            found += [os.path.relpath(os.path.join(folder, f), base).replace("\\", "/") for f in files]
        return sorted(found)

    def close(self):
        self.tmp.cleanup()


class SourceSnapshot(unittest.TestCase):
    def setUp(self):
        self.repo = Repo({
            "LICENSE": "license text\n", "NOTICE": "Copyright [TO BE CONFIRMED]\n", "README.md": "# r\n",
            "Cargo.toml": "[package]\n", "src/lib.rs": "pub fn f() {}\n", "src/private/secret.rs": "x\n",
            "src/__pycache__/a.pyc": b"\0", "notes/plan.md": "private\n", "CLAUDE.md": "private\n",
            "tools/keep.py": "print(1)\n", "tools/lab/x.py": "private\n", ".gitignore": "ignored/\n*.log\n",
            "ignored/big.bin": b"\1\2", "src/run.log": "x\n",
            "tools/license_approvals.json": json.dumps({"human_approval": None, "packages": []}),
            "tools/project_findings.json": json.dumps({"findings": [
                {"id": "P1", "status": "open", "decision": "owner"}, {"id": "P2", "status": "closed", "decision": "owner"}]}),
        })
        self.addCleanup(self.repo.close)

    def test_only_the_allow_list_is_copied_and_git_history_is_not(self):
        self.repo.git("add", "-A")
        self.repo.git("commit", "-q", "-m", "x")
        self.repo.write("src/new.rs", "pub fn g() {}\n")  # new and not ignored: part of the next release
        doc = release.make_source(self.repo.out, self.repo.root)
        self.assertEqual(self.repo.listing(), [
            "Cargo.toml", "LICENSE", "NOTICE", "README.md", "src/lib.rs", "src/new.rs", "tools/keep.py",
            "tools/license_approvals.json", "tools/project_findings.json", "tools/release_manifest.json"])
        self.assertFalse(os.path.exists(os.path.join(self.repo.out, "source", ".git")))
        self.assertEqual(doc["by_class"], {"build": 3, "project": 3, "tools": 4})
        self.assertEqual(doc["kept_private_by_top_folder"], {"(root)": 2, "notes/": 1, "src/": 2, "tools/": 1})
        self.assertTrue(doc["uncommitted_changes_included"] is False and len(doc["from_commit"]) == 40)

    def test_an_unpacked_archive_without_git_gives_the_same_files(self):
        first = release.make_source(self.repo.out, self.repo.root)
        with tempfile.TemporaryDirectory() as d:
            root = os.path.join(d, "unpacked")
            shutil.copytree(os.path.join(self.repo.out, "source"), root)
            os.makedirs(os.path.join(root, "target"))
            with open(os.path.join(root, "target", "built.rs"), "w") as f:
                f.write("x")
            again = release.make_source(os.path.join(root, "artifacts", "release"), root)
        self.assertEqual(again["from_commit"], "(no Git checkout)")
        self.assertEqual([r["path"] for r in again["listing"]], [r["path"] for r in first["listing"]])

    def test_a_second_run_writes_nothing_and_a_changed_tree_is_followed(self):
        release.make_source(self.repo.out, self.repo.root)
        target = os.path.join(self.repo.out, "source", "src", "lib.rs")
        os.utime(target, (1_000_000_000, 1_000_000_000))
        stray = os.path.join(self.repo.out, "source", "src", "left_over.rs")
        with open(stray, "w") as f:
            f.write("old")
        self.repo.write("README.md", "# changed\n")
        os.remove(os.path.join(self.repo.root, "tools", "keep.py"))
        release.make_source(self.repo.out, self.repo.root)
        self.assertEqual(os.path.getmtime(target), 1_000_000_000)  # unchanged file: untouched, cargo stays quiet
        self.assertFalse(os.path.exists(stray))
        self.assertNotIn("tools/keep.py", self.repo.listing())
        with open(os.path.join(self.repo.out, "source", "README.md")) as f:
            self.assertEqual(f.read(), "# changed\n")

    def test_line_ends_go_out_as_git_stores_them(self):
        self.repo.write(".gitattributes", "*.md text\nLICENSE -text\n")
        self.repo.write("README.md", b"a\r\nb\r\n")
        self.repo.write("LICENSE", b"kept\r\nas is\r\n")
        release.make_source(self.repo.out, self.repo.root)
        with open(os.path.join(self.repo.out, "source", "README.md"), "rb") as f:
            self.assertEqual(f.read(), b"a\nb\n")
        with open(os.path.join(self.repo.out, "source", "LICENSE"), "rb") as f:
            self.assertEqual(f.read(), b"kept\r\nas is\r\n")

    def test_the_output_may_not_be_the_repository(self):
        # The folder is brought to exactly the snapshot: a repository inside it would be emptied.
        inner = Repo({"LICENSE": "x\n"}, sub=os.path.join("source", "inner"))
        self.addCleanup(inner.close)
        with self.assertRaises(SystemExit):
            release.make_source(inner.tmp.name, inner.root)
        self.assertTrue(os.path.isfile(os.path.join(inner.root, "LICENSE")))

    def test_check_lists_what_is_open_and_never_says_ready_with_open_items(self):
        release.make_source(self.repo.out, self.repo.root)
        items = release.check(self.repo.out)
        text = "\n".join(items)
        self.assertIn('NOTICE: 1 field(s) marked "TO BE CONFIRMED"', text)
        self.assertIn("source tree: not verified", text)
        self.assertIn("program: not verified", text)
        self.assertIn("no human approval", text)
        self.assertIn("project findings open: owner 1", text)

    def test_an_accepted_finding_stays_open_and_passes_only_the_named_delivery(self):
        yes = {"by": "owner", "date": "2026-12-26", "scope": ["windows"], "statement": "I accept."}
        finding = lambda id, a: {"id": id, "status": "open", "decision": "legal",
                                 "scope": ["source", "windows"], "accepted": a}
        self.repo.write("tools/project_findings.json", json.dumps({"findings": [
            finding("A", yes), finding("B", {**yes, "statement": ""}), finding("C", {**yes, "scope": []}),
            finding("D", True), finding("E", None)]}))
        release.make_source(self.repo.out, self.repo.root)
        line = lambda scope: [x for x in release.check(self.repo.out, scope) if x.startswith("project")][0]
        self.assertEqual(line("windows"), "project findings open: legal 4 (B, C, D, E)")
        self.assertEqual(line("source"), "project findings open: legal 5 (A, B, C, D, E)")
        self.assertEqual(line(None), "project findings open: legal 5")

    def test_a_scope_hides_only_what_is_known_to_concern_the_other_delivery(self):
        self.repo.write("tools/project_findings.json", json.dumps({"findings": [
            {"id": "W", "status": "open", "decision": "owner", "scope": ["windows"]},
            {"id": "S", "status": "open", "decision": "legal", "scope": ["source", "windows"]},
            {"id": "none", "status": "open", "decision": "legal"},
            {"id": "empty", "status": "open", "decision": "legal", "scope": []},
            {"id": "odd", "status": "open", "decision": "legal", "scope": ["windws"]}]}))
        release.make_source(self.repo.out, self.repo.root)
        line = lambda scope: [x for x in release.check(self.repo.out, scope) if x.startswith("project")][0]
        self.assertEqual(line(None), "project findings open: legal 4, owner 1")
        self.assertIn("legal 4 (S, none, empty, odd)", line("source"))
        self.assertIn("(W, S, none, empty, odd)", line("windows"))
        text = "\n".join(release.check(self.repo.out, "source"))
        self.assertIn("source tree: not verified", text)
        self.assertNotIn("program:", text)
        with self.assertRaises(SystemExit):
            release.check(self.repo.out, "everything")

    def test_an_owner_approval_does_not_outlive_a_changed_lock_file(self):
        package = {"name": "dep", "version": "1.0.0", "source": "registry+x", "checksum": "a" * 64,
                   "distribution": "windows-exe"}
        human = {"by": "o", "date": "2026-01-01", "statement": "s",
                 "packages": {"dep@1.0.0": license_audit.owner_digest(package)}}
        lock = '[[package]]\nname = "{0}"\nversion = "{1}"\nsource = "registry+x"\nchecksum = "{2}"\n'
        release.make_source(self.repo.out, self.repo.root)
        source = os.path.join(self.repo.out, "source")
        os.makedirs(os.path.join(source, "docs", "sbom"))

        def put(rel, text):
            with open(os.path.join(source, rel), "w", encoding="utf-8") as f:
                f.write(text)

        put("tools/license_approvals.json", json.dumps({"human_approval": human, "packages": []}))
        put("docs/sbom/lean-workspace.json", json.dumps({"packages": [package]}))
        same = lock.format("dep", "1.0.0", "a" * 64)
        for text, expected in ((same, ""), (lock.format("dep", "1.0.0", "b" * 64), "other archive"),
                               (lock.format("dep", "1.0.1", "a" * 64), "not in the inventory"),
                               (same + lock.format("more", "1.0.0", "c" * 64), "more@1.0.0: in Cargo.lock")):
            put("Cargo.lock", text)
            with redirect_stdout(io.StringIO()):
                items = [i for i in release.check(self.repo.out) if i.startswith("license")]
            self.assertEqual(len(items), 1 if expected else 0, items)
            self.assertIn(expected, "".join(items))

    def test_the_inventory_of_the_repository_describes_its_lock_file(self):
        root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
        with open(os.path.join(root, "docs", "sbom", "lean-workspace.json"), encoding="utf-8") as f:
            packages = json.load(f)["packages"]
        with open(os.path.join(root, "Cargo.lock"), "rb") as f:
            self.assertEqual(license_audit.lock_problems(packages, tomllib.load(f)), [])

    def test_an_owner_confirmation_holds_only_for_the_list_it_was_given_for(self):
        review = {"tree": {"ipv4-like": {"what": "x", "places": {"a.png": 1}}}, "exe": {}, "owner_confirmed": None}
        self.assertIn("has not confirmed", release.owner_review_problem(review))
        review["owner_confirmed"] = True
        self.assertIn("does not say who", release.owner_review_problem(review))
        review["owner_confirmed"] = {"by": "o", "date": "d", "statement": "s", "sha256": release.review_digest(review)}
        self.assertIsNone(release.owner_review_problem(review))
        review["after_confirmation"] = {"tree": {"ipv4-like": {"what": "x", "places": {"b.png": 1}}}}
        self.assertIsNone(release.owner_review_problem(review))
        with open(os.path.join(self.repo.root, "tools", "release_manifest.json"), encoding="utf-8") as f:
            manifest = f.read()
        self.repo.write("tools/release_manifest.json", manifest.replace(
            '"tools/keep.py"', '"tools/keep.py", "tools/privacy_review.json"'))
        self.repo.write("tools/privacy_review.json", json.dumps(review))
        release.make_source(self.repo.out, self.repo.root)
        report = {"blocking_total": 0, "subject": {"tree_sha256": release.tree_digest(os.path.join(self.repo.out, "source"))},
                  "review": {"ipv4-like": {"count": 3, "places": {"a.png": 1, "b.png": 1, "c.png": 1}}}}
        os.makedirs(os.path.join(self.repo.out, "reports"), exist_ok=True)
        with open(os.path.join(self.repo.out, "reports", "privacy-source.json"), "w") as f:
            json.dump(report, f)
        text = "\n".join(release.check(self.repo.out, "source"))
        self.assertIn("1 finding(s) came after the owner's confirmation", text)
        self.assertIn("1 finding(s) nobody has looked at yet", text)
        review["tree"]["ipv4-like"]["places"]["c.png"] = 1
        self.assertIn("changed since", release.owner_review_problem(review))

    # The owner's approval of 2026-12-26 and the synthetic pictures of 0.3.0, written down a second time: a changed picture and a changed
    # record together still fail here.
    APPROVED = {
        "docs/images/cinematic-render.png": "e2111354e9d48c0e8789d5ed5b3bd31eaf8fd893d7c3e119fa89e77feac28773",
        "docs/images/main-window.png": "9d86a61733de5206bfaed25b1ce98a40b4371ee07e35976611f95b7255094e71",
        "docs/images/mpr.png": "4f3b98da0ede1d1d82242c24b3cfa819cc7c5433506f5a7ba3462a2e077cdda7",
        "docs/images/vessel-analysis.png": "d20217a887f30aaad863615be63a6b2d6a1e7f089e2546d613b4824eb4a383cf",
        "docs/images/virtual-endoscopy.png": "2d157dc456a7738bfdd54901a6eec641a6cb1cc8f709ac005a153f0018b2dea1",
        "docs/images/volume-3d.png": "07fd41c93a79a32836c13e9055f04e1faa6ba85950ba7db2277dcfb53dbbf6d5",
        "docs/images/volumetry-compare.png": "feb970b621f55c91321a42d6d0dcbee07af86d106d5b56bc1bea80c5c7dad491",
        "docs/images/volumetry.png": "d65ba29df16807d782b59964efcde742bf18ea1c2acbce5443116c5c124486a0",
    }

    def test_the_pictures_of_the_repository_are_the_approved_ones(self):
        with open(os.path.join(release.ROOT, release.REVIEW), encoding="utf-8") as f:
            review = json.load(f)
        self.assertEqual(review["owner_approved_pictures"]["pictures"], self.APPROVED)
        found = {}
        for rel, _, _ in release.plan(release.ROOT, release.load_manifest(release.ROOT)):
            with open(os.path.join(release.ROOT, *rel.split("/")), "rb") as f:
                data = f.read()
            if release.is_picture(rel, data):
                found[rel] = release.sha256(data)
        self.assertEqual(release.picture_problems(found, review), [])
        self.assertIsNone(release.owner_review_problem(review))  # the earlier confirmation still stands

    def test_a_replaced_picture_is_found_in_the_files_not_in_a_report(self):
        png = lambda text: b"\x89PNG\r\n\x1a\n" + text
        a, b = png(b"first"), png(b"second")
        approval = {"by": "o", "date": "d", "statement": "s",
                    "pictures": {"src/a.png": release.sha256(a), "src/b.png": release.sha256(b)}}
        with open(os.path.join(self.repo.root, "tools", "release_manifest.json"), encoding="utf-8") as f:
            manifest = f.read()
        self.repo.write("tools/release_manifest.json", manifest.replace(
            '"tools/keep.py"', '"tools/keep.py", "tools/privacy_review.json"'))
        self.repo.write("tools/privacy_review.json", json.dumps({"tree": {}, "exe": {}, "owner_approved_pictures": approval}))
        self.repo.write("src/a.png", a)
        self.repo.write("src/b.png", b)
        release.make_source(self.repo.out, self.repo.root)
        privacy_scan.needles_cache["words"] = [PERSON]
        source = os.path.join(self.repo.out, "source")

        def state(rescan, **files):
            for name, data in {"a.png": a, "b.png": b, "c.png": None, "c.bin": None, **files}.items():
                path = os.path.join(source, "src", name)
                if data is not None:
                    with open(path, "wb") as f:
                        f.write(data)
                elif os.path.exists(path):
                    os.remove(path)
            if rescan:
                release.write_report(self.repo.out, "privacy-source.json", release.scan_source(self.repo.out))
            items = release.check(self.repo.out, "source")
            return ([x for x in items if x.startswith("picture")], any("changed since it was verified" in x for x in items))

        self.assertEqual(state(True), ([], False))
        cases = [
            ({"a.png": png(b"third")}, ["picture: src/a.png: not the approved content"]),
            ({"a.png": a[:-1] + b"T"}, ["picture: src/a.png: not the approved content"]),
            ({"a.png": b, "b.png": a}, ["picture: src/a.png: not the approved content; it is that of src/b.png",
                                        "picture: src/b.png: not the approved content; it is that of src/a.png"]),
            ({"c.png": a}, ["picture: src/c.png: not approved by the owner"]),
            ({"c.bin": a}, ["picture: src/c.bin: not approved by the owner"]),
            ({"b.png": None}, ["picture: src/b.png: approved, but missing"]),
        ]
        for files, expected in cases:
            state(True)
            self.assertEqual(state(False, **files), (expected, True), files)   # with the report of before
            release.write_report(self.repo.out, "source-manifest.json", {"listing": []})
            self.assertEqual(state(True, **files), (expected, False), files)   # with a new report

    def test_an_approval_without_a_digest_approves_nothing(self):
        good = {"by": "o", "date": "d", "statement": "s", "pictures": {"a.png": "0" * 64}}
        found = {"a.png": "0" * 64}
        self.assertEqual(release.picture_problems(found, {"owner_approved_pictures": good}), [])
        for value in (None, 1, "", "0" * 63, "0" * 16):
            bad = {**good, "pictures": {"a.png": value}}
            self.assertIn("no SHA-256", release.picture_problems(found, {"owner_approved_pictures": bad})[0])
        for bad in (None, True, {**good, "by": ""}, {**good, "pictures": None}, {**good, "pictures": ["a.png"]}):
            self.assertEqual(release.picture_problems(found, {"owner_approved_pictures": bad}),
                             ["a.png: not approved by the owner"])

    def test_a_link_to_a_local_file_is_blocking(self):
        link = "file:" + "///"
        for text in (link + "C:/x.html", link + "c%3A/x", link + "home/x", link.upper() + "D:/x"):
            self.assertIn("local-file-link", scan({"docs/a.html": text})["blocking"], text)
        self.assertNotIn("local-file-link", scan({"docs/a.md": "a file: C is a file://-like word"})["blocking"])

    def test_the_forms_and_the_workflow_for_github_are_published(self):
        manifest = release.load_manifest(release.ROOT)
        for rel in (".github/workflows/ci.yml", ".github/ISSUE_TEMPLATE/bug_report.yml",
                    ".github/ISSUE_TEMPLATE/feature_request.yml", ".github/ISSUE_TEMPLATE/config.yml"):
            self.assertTrue(os.path.isfile(os.path.join(release.ROOT, rel)), rel)
            self.assertEqual(release.classify(rel, manifest), "github", rel)
        self.assertIsNone(release.classify(".github/workflows/other.yml", manifest))

    def test_only_findings_beyond_the_looked_at_list_are_open(self):
        doc = {"review": {"ipv4-like": {"count": 3, "places": {"a.rs": 2, "b.rs": 1}},
                          "uid-like": {"count": 1, "places": {"x.png": 1}}}}
        seen = {"ipv4-like": {"what": "test data", "places": {"a.rs": 2, "b.rs": 1, "gone.rs": 4}},
                "uid-like": {"what": "test data", "places": {"x.png": 1}}}
        self.assertEqual(release.unreviewed(doc, seen), {})
        doc["review"]["ipv4-like"]["places"]["a.rs"] = 3        # one more in a known file
        doc["review"]["uid-like"]["places"]["new.png"] = 1       # a new file
        self.assertEqual(release.unreviewed(doc, seen), {"ipv4-like": 1, "uid-like": 1})
        self.assertEqual(release.unreviewed(doc, {}), {"ipv4-like": 4, "uid-like": 2})

    def test_the_looked_at_list_of_the_repository_holds_no_blocking_category(self):
        with open(os.path.join(release.ROOT, release.REVIEW), encoding="utf-8") as f:
            review = json.load(f)
        blocking = {"identity", "identity-in-file-name", "user-profile-path", "private-key", "access-token",
                    "credential-assignment", "url-credentials", "dicom-file", "key-or-secret-file", "pdb-path"}
        for part in ("tree", "exe"):
            self.assertFalse(blocking & set(review[part]))
            self.assertTrue(all(v["what"].strip() for v in review[part].values()))

    def test_the_first_files_must_name_the_holder_and_address_of_the_manifest(self):
        with tempfile.TemporaryDirectory() as d:
            def put(name, text):
                with open(os.path.join(d, name), "w", encoding="utf-8") as f:
                    f.write(text)
            self.assertIn("not set", release.identity(d)[0])
            put("Cargo.toml", '[workspace.package]\nauthors = ["someone"]\nrepository = "https://github.com/someone/thing"\n')
            put("NOTICE", "Thing\nCopyright 2026 someone\nProject home: https://github.com/someone/thing\n")
            put("CITATION.cff", 'authors:\n  - name: "someone"\nrepository-code: "https://github.com/someone/thing"\n')
            put("README.md", "Copyright 2026 someone. Home: <https://github.com/someone/thing>, built with https://github.com/other/tool\n")
            self.assertEqual(release.identity(d), [])
            put("NOTICE", "Thing\nCopyright 2026 somebody else\nProject home: https://github.com/old/place\n")
            wrong = "\n".join(release.identity(d))
            self.assertIn("NOTICE does not say `Copyright 2026 someone`", wrong)
            self.assertIn("NOTICE names another repository, https://github.com/old/place", wrong)
            os.remove(os.path.join(d, "CITATION.cff"))
            self.assertIn("identity: CITATION.cff is missing", release.identity(d))

    def test_package_takes_the_notice_files_from_the_clean_tree(self):
        release.make_source(self.repo.out, self.repo.root)
        with self.assertRaises(SystemExit):
            release.package(self.repo.out)  # no program yet
        folder = os.path.join(self.repo.out, "windows-x64")
        os.makedirs(folder)
        with open(os.path.join(folder, release.PRODUCT), "wb") as f:
            f.write(b"MZ")
        self.assertEqual(release.package(self.repo.out), [release.PRODUCT, "LICENSE", "NOTICE"])
        with open(os.path.join(folder, "SHA256SUMS.txt")) as f:
            self.assertEqual([line.split()[1] for line in f], ["LICENSE", release.PRODUCT, "NOTICE"])
        with open(os.path.join(folder, "stray.txt"), "w") as f:
            f.write("x")
        with self.assertRaises(SystemExit):
            release.package(self.repo.out)


class BuildFlags(unittest.TestCase):
    def test_every_machine_folder_is_renamed_and_no_name_is_fixed_in_the_tool(self):
        tc = {"sysroot": os.path.join("Q:\\", "people", PERSON, ".rustup", "toolchains", "stable"), "commit": "c" * 40}
        old = dict(os.environ)
        try:
            os.environ["USERPROFILE"] = os.path.join("Q:\\", "people", PERSON)
            os.environ.pop("CARGO_HOME", None)
            os.environ.pop("RUSTUP_HOME", None)
            folders = release.machine_folders(os.path.join("Q:\\", "out"), tc)
        finally:
            os.environ.clear()
            os.environ.update(old)
        flags = release.rustflags(folders, "static")
        labels = [f[0] for f in folders]
        self.assertEqual(labels.index("std-sources"), len(labels) - 1)  # the narrowest prefix is the last
        self.assertLess(labels.index("user-profile"), labels.index("cargo-home"))
        self.assertIn(f"--remap-path-prefix={os.path.join(tc['sysroot'], 'lib', 'rustlib', 'src', 'rust')}=/rustc/{'c' * 40}", flags)
        self.assertTrue(all(name.startswith("/") and PERSON not in name for _, _, name in folders))
        self.assertEqual(flags[-4:], ["-C", "target-feature=+crt-static", "-C", "link-arg=/Brepro"])
        self.assertNotIn("target-feature=+crt-static", release.rustflags(folders, "dynamic"))
        with open(release.__file__, encoding="utf-8") as f:
            source = f.read().lower()
        for word in privacy_scan.needles():
            self.assertNotIn(word, source)

    def test_classify_follows_the_manifest(self):
        self.assertEqual(release.classify("src/a/b.rs", MANIFEST), "build")
        self.assertIsNone(release.classify("src/private/x.rs", MANIFEST))
        self.assertIsNone(release.classify("docs/plan.md", MANIFEST))
        self.assertIsNone(release.classify("tools/other.py", MANIFEST))

    def test_the_real_manifest_names_no_private_file(self):
        manifest = release.load_manifest()
        for rel in ("CLAUDE.md", "BASLA.md", "YOL_HARITASI.md", "docs/PROJECT_STATE.md", "reference/generate.cpp",
                    "reference/cpp/window_lut.h", "tools/08g3a/lab/Cargo.lock", "tools/maintenance/env.sh",
                    "docs/COMMERCIAL_READINESS_13A.md", "docs/LICENSE_MASTER_AUDIT_13A.md", "docs/RELEASE_13B.md",
                    "docs/release/WINDOWS_RUNTIME_13B.md", "tools/project_findings.json", "docs/sbom/lab-workspaces.json",
                    "docs/raw/x.csv", "LeanDicom_13A.md", "artifacts/x", "target/x", "Derleme/LeanDicom-RS.exe"):
            self.assertIsNone(release.classify(rel, manifest), rel)
        for rel in ("LICENSE", "NOTICE", "Cargo.lock", "crates/lean-viewer/src/main.rs", "reference/lut.bin",
                    "docs/licenses/spdx/MIT.txt", "docs/PROVENANCE.md", "docs/ICON_PROVENANCE_13B.md",
                    "docs/licenses/dcmtk/OFFIS-notice.txt", "docs/licenses/dcmtk/COPYRIGHT", "docs/release/README-windows.txt",
                    "tools/release.py"):
            self.assertIsNotNone(release.classify(rel, manifest), rel)


class Guard(unittest.TestCase):
    def test_it_stops_a_secret_an_unapproved_picture_and_a_changed_lock_file(self):
        with tempfile.TemporaryDirectory() as t:
            source = os.path.join(t, "source")
            shutil.copytree(os.path.join(release.ROOT, "docs", "images"), os.path.join(source, "docs", "images"))
            os.makedirs(os.path.join(source, "tools"))
            os.makedirs(os.path.join(source, "docs", "sbom"))
            for rel in ("Cargo.lock", "tools/privacy_review.json", "docs/sbom/lean-workspace.json"):
                shutil.copy(os.path.join(release.ROOT, rel), os.path.join(source, rel))

            def found():
                with mock.patch.object(release, "make_source"), redirect_stdout(io.StringIO()):
                    return [p.split(":")[0] for p in release.guard(t)]

            self.assertEqual(found(), [])
            with open(os.path.join(source, "note.txt"), "w", encoding="utf-8") as f:
                f.write("ghp_" + "a1B2" * 9 + "\n")
            with open(os.path.join(source, "docs", "images", "mpr.png"), "ab") as f:
                f.write(b"x")
            with open(os.path.join(source, "Cargo.lock"), encoding="utf-8") as f:
                lock = f.read()
            with open(os.path.join(source, "Cargo.lock"), "w", encoding="utf-8") as f:
                f.write(lock.replace('checksum = "', 'checksum = "0', 1))
            self.assertEqual(sorted(set(found())), ["license inventory", "picture", "privacy"])


class Icons(unittest.TestCase):
    def test_traces_of_tools_libraries_and_rights_holders_are_named(self):
        plain = b'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><path d="M1 2L3 4"/></svg>'
        self.assertEqual(icon_provenance.traces(plain), [])
        marked = (b'<!-- Font Awesome Free 6 by @fontawesome - https://fontawesome.com License -->'
                  b'<svg xmlns="http://www.w3.org/2000/svg" xmlns:inkscape="http://www.inkscape.org/x" '
                  b'class="lucide lucide-eye" viewBox="0 0 24 24"><metadata/><path d="M1 2"/></svg>')
        found = icon_provenance.traces(marked)
        for want in ("comment", "element:metadata", "namespace:inkscape", "attribute:class", "library-word:lucide",
                     "library-word:font awesome", "editor-word:inkscape", "legal-word:license", "url"):
            self.assertIn(want, found)

    def test_every_icon_with_a_source_in_the_repository_is_drawn_the_same_again(self):
        doc = icon_provenance.check(icon_provenance.ROOT)
        self.assertEqual(doc["regenerated_and_different"], [])
        self.assertEqual(doc["drawings_in_data_file_without_a_listed_icon"], [])
        self.assertGreaterEqual(doc["regenerated_and_equal"], 27)
        self.assertEqual(doc["icons"], doc["regenerated_and_equal"] + len(doc["source_not_in_tree"]))

    def test_ico_directory_is_read(self):
        data = struct.pack("<HHH", 0, 1, 2) + struct.pack("<BBBBHHII", 16, 16, 0, 0, 1, 32, 100, 38) \
            + struct.pack("<BBBBHHII", 0, 0, 0, 0, 1, 32, 900, 138)
        self.assertEqual(icon_provenance.ico_entries(data),
                         [{"px": "16x16", "bits": 32, "bytes": 100}, {"px": "256x256", "bits": 32, "bytes": 900}])
        self.assertIsNone(icon_provenance.ico_entries(b"\x89PNG\r\n\x1a\n"))


if __name__ == "__main__":
    unittest.main()
