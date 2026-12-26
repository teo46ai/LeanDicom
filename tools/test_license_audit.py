"""Synthetic tests for license_audit.py. Nothing here touches the real lock file or registry.

    python -m unittest discover -s tools -p "test_*.py" -v
"""
import copy
import hashlib
import io
import json
import os
import subprocess
import tarfile
import tempfile
import unittest

import license_audit as A

MIT = "Permission is hereby granted, free of charge, to any person"
APACHE = "Apache License\nVersion 2.0"
POLICY = {
    "allowed": ["MIT", "Apache-2.0", "Unicode-3.0"],
    "expressions": {"MIT": ["MIT"], "MIT OR Apache-2.0": ["MIT"], "GPL-3.0": ["GPL-3.0"]},
    "text_markers": {"MIT": "Permission is hereby granted, free of charge", "Apache-2.0": "Apache License",
                     "Unicode-3.0": "UNICODE LICENSE V3"},
}
REG = "registry+https://example.invalid/index"


class Fixture(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.crates = {}

    def crate(self, name, version, files, links=()):
        path = os.path.join(self.tmp.name, f"{name}-{version}.crate")
        with tarfile.open(path, "w:gz") as tar:
            for rel, data in files.items():
                info = tarfile.TarInfo(rel if rel.startswith("/") else f"{name}-{version}/{rel}")
                info.size = len(data.encode())
                tar.addfile(info, io.BytesIO(data.encode()))
            for rel, target in links:
                info = tarfile.TarInfo(f"{name}-{version}/{rel}")
                info.type, info.linkname = tarfile.SYMTYPE, target
                tar.addfile(info)
        with open(path, "rb") as f:
            self.crates[(name, version)] = (path, hashlib.sha256(f.read()).hexdigest())

    def graph(self, externals, edges, proc_macros=(), licenses=None, other_target=()):
        """externals: [(name, version)]; edges: [(from, to, kind)] using ids like 'a@1' or 'root'."""
        licenses = licenses or {}
        def pkg(i, name, version, source):
            kind = ["proc-macro"] if i in proc_macros else ["lib"]
            return {"id": i, "name": name, "version": version, "source": source,
                    "license": licenses.get(i, "MIT") if source else None, "targets": [{"kind": kind}]}
        packages = [pkg("root", "root", "0.1.0", None)]
        packages += [pkg(f"{n}@{v}", n, v, REG) for n, v in externals]
        def nodes(drop):
            return [{"id": p["id"], "deps": [
                {"pkg": t, "dep_kinds": [{"kind": k}]} for f, t, k in edges if f == p["id"] and t not in drop
            ]} for p in packages]
        meta = {"packages": packages, "workspace_members": ["root"], "resolve": {"nodes": nodes(())}}
        target = dict(meta, resolve={"nodes": nodes(set(other_target))})
        lock = {"package": [{"name": "root", "version": "0.1.0"}]}
        for n, v in externals:
            if (n, v) not in self.crates:
                self.crate(n, v, {"LICENSE": MIT})
            lock["package"].append({"name": n, "version": v, "source": REG, "checksum": self.crates[(n, v)][1]})
        return meta, target, lock

    def inventory(self, *args, **kw):
        meta, target, lock = self.graph(*args, **kw)
        return A.build_inventory(meta, target, lock, lambda p: (self.crates[(p["name"], p["version"])][0], None))

    def approve(self, inv, **extra):
        return {"packages": [dict(A.approval_key(p), **extra) for p in A.external(inv)]}

    def one(self, files, license="MIT", approval=None):
        self.crate("a", "1", files)
        inv = self.inventory([("a", "1")], [("root", "a@1", None)], licenses={"a@1": license})
        return inv, A.evaluate(inv, POLICY, approval or self.approve(inv))


class Graph(Fixture):
    def test_two_versions_scopes_and_target_filter(self):
        ext = [("syn", "2"), ("syn", "3"), ("mac", "1"), ("under_mac", "1"), ("bld", "1"), ("under_bld", "1"),
               ("dev", "1"), ("under_dev", "1"), ("unix", "1")]
        inv = self.inventory(ext, [
            ("root", "syn@2", None), ("root", "mac@1", None), ("mac@1", "under_mac@1", None),
            ("under_mac@1", "syn@3", None), ("root", "bld@1", "build"), ("bld@1", "under_bld@1", None),
            ("root", "dev@1", "dev"), ("dev@1", "under_dev@1", None), ("dev@1", "syn@2", None),
            ("root", "unix@1", None),
        ], proc_macros={"mac@1"}, other_target={"unix@1"})
        scopes = {f'{p["name"]}@{p["version"]}': p["scopes"] for p in A.external(inv)}
        self.assertEqual(scopes["syn@2"], ["dev", "normal"])
        self.assertEqual(scopes["syn@3"], ["build"])
        for host in ("mac@1", "under_mac@1", "bld@1", "under_bld@1"):
            self.assertEqual(scopes[host], ["build"], host)
        self.assertEqual(scopes["under_dev@1"], ["dev"])
        self.assertEqual(scopes["unix@1"], ["other-target"])
        c = A.counts(inv)
        self.assertEqual((c["proc_macro_crates"], c["overlap_normal_build"], c["overlap_normal_dev"]), (1, 0, 1))
        self.assertEqual((c["external_records"], c["external_names"], c["windows_reachable_unique"]), (9, 8, 8))

    def test_lock_and_metadata_coverage_and_foreign_path_package(self):
        meta, target, lock = self.graph([("a", "1")], [("root", "a@1", None)])
        lock["package"].append({"name": "ghost", "version": "1", "source": REG, "checksum": "x"})
        meta["packages"].append({"id": "p@1", "name": "p", "version": "1", "source": None, "license": "MIT"})
        inv = A.build_inventory(meta, target, lock, lambda p: (None, None))
        text = " | ".join(inv["coverage_problems"])
        self.assertIn("ghost@1: in Cargo.lock but not in cargo metadata", text)
        self.assertIn("p@1: path package that is not a workspace member", text)
        self.assertIn("coverage", A.evaluate(inv, POLICY, {"packages": []}))


class Licenses(Fixture):
    def test_or_is_accepted_only_with_text_for_the_chosen_branch(self):
        _, ok = self.one({"LICENSE-MIT": MIT}, "MIT OR Apache-2.0")
        self.assertEqual(ok, {})
        self.crates.clear()
        _, bad = self.one({"LICENSE-APACHE": APACHE}, "MIT OR Apache-2.0")
        self.assertIn("no text for selected license MIT", bad["a@1"])

    def test_and_parentheses_unknown_and_gpl_are_not_automatic(self):
        for expr in ("MIT AND Apache-2.0", "(MIT OR Apache-2.0) AND Unicode-3.0", "Apache-2.0 WITH LLVM-exception", None):
            _, f = self.one({"LICENSE": MIT}, expr)
            self.assertIn("a@1", f, expr)
        _, f = self.one({"LICENSE": MIT}, "GPL-3.0")
        self.assertIn("license not in allow list: GPL-3.0", f["a@1"])

    def test_manual_and_needs_every_selected_text(self):
        inv, _ = self.one({"LICENSE-MIT": MIT}, "(MIT) AND Unicode-3.0")
        ap = self.approve(inv, manual_reason="reviewed", selected=["MIT", "Unicode-3.0"])
        self.assertEqual(A.evaluate(inv, POLICY, ap)["a@1"], ["no text for selected license Unicode-3.0"])

    def test_missing_text_and_disappeared_notice(self):
        _, f = self.one({"README": "MIT"})
        self.assertIn("no license text in the package", f["a@1"])
        inv, _ = self.one({"LICENSE": MIT, "NOTICE": "attribution"})
        approvals = self.approve(inv)
        _, f = self.one({"LICENSE": MIT}, approval=approvals)
        self.assertTrue(any(w.startswith("approval is stale") for w in f["a@1"]), f)

    def test_unapproved_changed_and_removed_packages(self):
        inv, _ = self.one({"LICENSE": MIT})
        self.assertIn("not in approval list", A.evaluate(inv, POLICY, {"packages": []})["a@1"])
        approvals = self.approve(inv)
        approvals["packages"].append(dict(approvals["packages"][0], name="gone"))
        approvals["packages"][0]["checksum"] = "0" * 64
        f = A.evaluate(inv, POLICY, approvals)
        self.assertEqual(f["a@1"], ["approval is stale: checksum"])
        self.assertIn("gone@1", f)

    def test_embedded_notice_keeps_whole_block_and_needs_review(self):
        src = "// Portions Copyright (c) 2001 Someone\n//\n// Permission text line.\nfn f() {}\n"
        inv, f = self.one({"LICENSE": MIT, "src/x.rs": src})
        self.assertIn("embedded third-party notices not reviewed", f["a@1"])
        self.assertIn("// Permission text line.", A.render_notices(inv, f))
        self.assertEqual(A.evaluate(inv, POLICY, self.approve(inv, source_notice_review="ok")), {})

    def test_different_copyright_lines_are_both_kept(self):
        self.crate("a", "1", {"LICENSE": "Copyright (c) 2001 Alice\n" + MIT})
        self.crate("b", "1", {"LICENSE": "Copyright (c) 2002 Bob\n" + MIT})
        inv = self.inventory([("a", "1"), ("b", "1")], [("root", "a@1", None), ("root", "b@1", None)])
        out = A.render_notices(inv, {})
        self.assertIn("2001 Alice", out)
        self.assertIn("2002 Bob", out)


class Features(unittest.TestCase):
    def test_default_graph_sets_aside_only_optional_entries(self):
        lock = {"package": [{"name": n, "version": "1.0.0"} for n in ("base", "gpu", "unknown")]}
        kept, dropped = A.optional_only(lock, {"base@1.0.0", "gpu@1.0.0"}, {"base@1.0.0"})
        self.assertEqual(dropped, ["gpu@1.0.0"])
        self.assertEqual([p["name"] for p in kept["package"]], ["base", "unknown"])


class Integrity(Fixture):
    def test_archive_hash_mismatch_is_a_finding(self):
        meta, target, lock = self.graph([("a", "1")], [("root", "a@1", None)])
        lock["package"][1]["checksum"] = "f" * 64
        inv = A.build_inventory(meta, target, lock, lambda p: (self.crates[("a", "1")][0], None))
        self.assertIn("package archive hash differs from Cargo.lock checksum", A.evaluate(inv, POLICY, {"packages": []})["a@1"])

    def test_links_escaping_paths_and_license_file_outside_package(self):
        self.crate("a", "1", {"LICENSE": MIT, "/etc/LICENSE": "x"}, links=[("COPYING", "../../secret")])
        path, digest = self.crates[("a", "1")]
        ev = A.evidence_of({"license_file": "../LICENSE"}, digest, path, None)
        self.assertEqual(list(ev["files"]), ["LICENSE"])
        self.assertIn("archive has links or paths outside the package", ev["problems"])
        self.assertIn("license_file is missing or outside the package", ev["problems"])

    def test_modified_unpacked_source_is_detected(self):
        self.crate("a", "1", {"LICENSE": MIT})
        src = os.path.join(self.tmp.name, "src")
        os.makedirs(src)
        with open(os.path.join(src, "LICENSE"), "w") as f:
            f.write("edited")
        path, digest = self.crates[("a", "1")]
        ev = A.evidence_of({}, digest, path, src)
        self.assertEqual(ev["problems"], ["unpacked evidence differs from archive: LICENSE"])

    def test_stale_output_determinism_and_path_leak(self):
        inv, f = self.one({"LICENSE": MIT})
        outputs = {"o.json": A.render_inventory(inv, f), "n.md": A.render_notices(inv, f)}
        again = copy.deepcopy(inv)
        self.assertEqual(outputs["o.json"], A.render_inventory(again, f))
        self.assertEqual(outputs["n.md"], A.render_notices(again, f))
        self.assertEqual(A.stale(self.tmp.name, outputs), ["o.json", "n.md"])
        for rel, text in outputs.items():
            A.write(self.tmp.name, rel, text)
        self.assertEqual(A.stale(self.tmp.name, outputs), [])
        A.write(self.tmp.name, "n.md", outputs["n.md"] + "x")
        self.assertEqual(A.stale(self.tmp.name, outputs), ["n.md"])
        self.assertEqual(A.path_leaks(outputs), [])
        leak = {"o.json": os.path.expanduser("~").replace("\\", "/") + "/x"}
        self.assertEqual(A.path_leaks(leak), ["o.json"])


COMMIT = "a" * 40
URL = f"https://raw.githubusercontent.com/o/r/{COMMIT}/LICENSE"


class Evidence(Fixture):
    """External evidence: every negative case must produce a finding."""

    def setUp(self):
        super().setUp()
        self.root = os.path.join(self.tmp.name, "repo")

    def package(self, version="1", source=None, vcs=COMMIT):
        files = {"src/lib.rs": source or "fn f() {}\n"}
        if vcs:
            files[".cargo_vcs_info.json"] = '{"git": {"sha1": "%s"}}' % vcs
        self.crate("a", version, files)
        return self.inventory([("a", version)], [("root", f"a@{version}", None)])

    def record(self, inv, text=MIT, kind="license", id="e", **over):
        data = text.encode()
        A.write(self.root, f"docs/licenses/{id}", text)
        p = A.external(inv)[0]
        r = {"id": id, "kind": kind, "url": URL, "commit": COMMIT, "path": f"docs/licenses/{id}",
             "sha256": hashlib.sha256(data).hexdigest(),
             "packages": [{k: p[k] for k in ("name", "version", "checksum")}]}
        r.update(over)
        return r

    def run_eval(self, inv, records, approval=None, policy=POLICY):
        by_package, problems = A.load_evidence(self.root, records, inv)
        A.attach(inv, by_package)
        return A.evaluate(inv, policy, approval or self.approve(inv)), problems

    def test_valid_external_text_closes_the_missing_text_finding(self):
        inv = self.package()
        self.assertEqual(self.run_eval(inv, [self.record(inv)]), ({}, []))
        self.assertIn("a@1", self.run_eval(inv, [])[0])

    def test_a_proof_kept_out_of_the_published_source_is_named_not_missing(self):
        inv = self.package()
        path = "docs/licenses/full"
        proof = self.record(inv, "a\nb\n", "source-proof", "full")
        os.remove(os.path.join(self.root, path))
        manifest = lambda *paths: A.write(self.root, A.MANIFEST, json.dumps({"exclude": [{"why": "w", "paths": paths}]}))
        problems = lambda r: A.load_evidence(self.root, [r], inv, A.withheld_evidence(self.root, [r]))[1]
        gone = ["evidence full: evidence file missing"]
        manifest()
        self.assertEqual(problems(proof), gone)
        manifest("docs/licenses/*")
        self.assertEqual(problems(proof), gone, "a pattern names no file")
        manifest(path)
        self.assertEqual(problems(proof), [])
        self.assertEqual(problems(dict(proof, kind="license")), gone, "a license text is never withheld")
        self.assertEqual(problems(dict(proof, kind="notice")), gone)
        self.assertEqual(problems(dict(proof, sha256="")), gone)
        self.assertTrue(problems(dict(proof, commit="0" * 40, url="https://example.com/x")), "the rest is still checked")
        wrong = [dict(proof["packages"][0], checksum="0" * 64)]
        self.assertTrue(problems(dict(proof, packages=wrong)))
        # The file is there again, but it is another one: found as before.
        A.write(self.root, path, "other\n")
        self.assertEqual(problems(proof), ["evidence full: evidence file hash differs from the record"])
        # Where Git tracks it, a missing file is a loss.
        git = lambda *a: subprocess.run(["git", *a], cwd=self.root, check=True, capture_output=True)
        git("init", "-q")
        git("add", "-A")
        os.remove(os.path.join(self.root, path))
        self.assertEqual(problems(proof), gone)

    def test_unrelated_url_branch_and_wrong_commit(self):
        inv = self.package()
        for url in ("https://example.com/%s/LICENSE" % COMMIT, "http://github.com/o/r/%s/L" % COMMIT,
                    "https://raw.githubusercontent.com/o/r/master/LICENSE"):
            f, problems = self.run_eval(inv, [self.record(inv, url=url)])
            self.assertTrue(problems and "a@1" in f, url)
        other = "b" * 40
        r = self.record(inv, url=URL.replace(COMMIT, other), commit=other,
                        upstream={"files": {"a": {}}})
        f, problems = self.run_eval(inv, [r])
        self.assertIn("commit differs", problems[0])
        self.assertIn("a@1", f)

    def test_upstream_blobs_must_match_the_archive(self):
        inv = self.package(vcs=None)
        blobs = A.external(inv)[0]["evidence"]["blobs"]
        files = dict(blobs, **{"Cargo.toml": "0" * 40})
        del files["Cargo.toml"]
        r = self.record(inv, upstream={"files": {"a": {"src/lib.rs": "0" * 40}}})
        self.assertIn("differ", self.run_eval(inv, [r])[1][0])
        r = self.record(inv, upstream={"files": {}})
        self.assertIn("no upstream file match", self.run_eval(inv, [r])[1][0])

    def test_empty_modified_missing_or_escaping_evidence(self):
        inv = self.package()
        self.assertIn("empty", " ".join(self.run_eval(inv, [self.record(inv, text="  \n")])[1]))
        r = self.record(inv)
        A.write(self.root, r["path"], MIT + " edited")
        self.assertIn("hash differs", self.run_eval(inv, [r])[1][0])
        os.remove(os.path.join(self.root, r["path"]))
        self.assertIn("missing", self.run_eval(inv, [r])[1][0])
        r = self.record(inv, path="docs/licenses/../../x")
        self.assertIn("outside docs/licenses", self.run_eval(inv, [r])[1][0])

    def test_wrong_package_checksum_or_version(self):
        inv = self.package()
        good = self.record(inv)
        for change in ({"version": "2"}, {"name": "b"}, {"checksum": "0" * 64}):
            r = copy.deepcopy(good)
            r["packages"][0].update(change)
            f, problems = self.run_eval(inv, [r])
            self.assertTrue(problems and "a@1" in f, change)
        approval = self.approve(inv)
        self.run_eval(inv, [good], approval)
        approval = self.approve(inv)
        v2 = self.package(version="2")
        f, _ = self.run_eval(v2, [self.record(v2)], approval)
        self.assertIn("not in approval list", f["a@2"], "approval must not spread to another version")

    def test_changed_evidence_features_or_scope_invalidate_approval(self):
        inv = self.package()
        self.run_eval(inv, [self.record(inv)])
        approval = self.approve(inv)
        f, _ = self.run_eval(inv, [self.record(inv, text=MIT + " v2")], approval)
        self.assertEqual(f["a@1"], ["approval is stale: external_evidence"])
        for key, value in (("features", ["rle"]), ("scopes", ["build"])):
            changed = copy.deepcopy(inv)
            A.external(changed)[0][key] = value
            self.assertEqual(A.evaluate(changed, POLICY, self.approve(inv))["a@1"], [f"approval is stale: {key}"])

    def test_missing_offis_notice(self):
        policy = dict(POLICY, required_notices=[{"name": "DCMTK OFFIS", "when_source_mentions": "DCMTK project",
                                                 "must_contain": ["OFFIS e.V.", "AS IS"]}])
        inv = self.package(source="//! Adapted from the DCMTK project.\n")
        approval = lambda: self.approve(inv, source_notice_review="ok")
        lic = self.record(inv)
        self.run_eval(inv, [lic])
        f, _ = self.run_eval(inv, [lic], approval(), policy)
        self.assertIn("required notice missing: DCMTK OFFIS", f["a@1"])
        partial = self.record(inv, "OFFIS e.V.", "notice", "n")
        self.run_eval(inv, [lic, partial])
        self.assertIn("a@1", self.run_eval(inv, [lic, partial], approval(), policy)[0])
        full = self.record(inv, "OFFIS e.V. ... \"AS IS\"", "notice", "n")
        self.run_eval(inv, [lic, full])
        self.assertEqual(self.run_eval(inv, [lic, full], approval(), policy)[0], {})

    def test_derived_text_must_match_its_source(self):
        inv = self.package()
        source = self.record(inv, "a\nb\nc\n", "source-proof", "full")
        good = self.record(inv, "a\nb\n", "notice", "cut", derived_from="full", derivation="lines:1-2")
        self.assertEqual(self.run_eval(inv, [source, good])[1], [])
        bad = self.record(inv, "a\nX\n", "notice", "cut", derived_from="full", derivation="lines:1-2")
        self.assertIn("does not match", self.run_eval(inv, [source, bad])[1][0])

    def test_check_path_has_no_network_code(self):
        with open(A.__file__, encoding="utf-8") as f:
            source = f.read()
        for banned in ("urllib.request", "import socket", "http.client", "fetch_license_evidence"):
            self.assertNotIn(banned, source)
        self.assertEqual(source.count('"--offline"'), 2, "every cargo call is offline")


if __name__ == "__main__":
    unittest.main()
