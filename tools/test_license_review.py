"""Synthetic tests for the 13A parts of the license audit: expressions, the resolved graph, text
recognition and the classes of findings. Nothing here touches the real lock file, registry or network.

    python -m unittest discover -s tools -p "test_*.py" -v
"""
import json
import unittest

import license_audit as A
import spdx_expr as S
from test_license_audit import APACHE, MIT, POLICY, Fixture

MIT_FULL = """MIT License

Copyright (c) 2020 Somebody Else

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
associated documentation files (the "Software"), to deal in the Software without restriction, including
without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the
following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial
portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT
LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.
"""


class Expressions(unittest.TestCase):
    def test_or_and_with_and_groups(self):
        self.assertEqual(S.alternatives("MIT OR Apache-2.0"), [("MIT",), ("Apache-2.0",)])
        self.assertEqual(S.alternatives("MIT AND Zlib"), [("MIT", "Zlib")])
        self.assertEqual(S.alternatives("(MIT OR Apache-2.0) AND Unicode-3.0"),
                         [("MIT", "Unicode-3.0"), ("Apache-2.0", "Unicode-3.0")])
        self.assertEqual(S.alternatives("Apache-2.0 WITH LLVM-exception OR MIT"),
                         [("Apache-2.0 WITH LLVM-exception",), ("MIT",)])
        # AND binds tighter than OR.
        self.assertEqual(S.alternatives("MIT OR Apache-2.0 AND Zlib"), [("MIT",), ("Apache-2.0", "Zlib")])

    def test_old_cargo_slash_is_or(self):
        self.assertEqual(S.alternatives("MIT/Apache-2.0"), S.alternatives("MIT OR Apache-2.0"))

    def test_what_is_not_an_expression_is_refused(self):
        for bad in ("", "MIT OR", "MIT or Apache-2.0", "(MIT", "MIT)", "MIT Apache-2.0", "WITH MIT",
                    "(MIT OR Zlib) WITH LLVM-exception", "MIT, Zlib"):
            with self.assertRaises(S.ExpressionError, msg=bad):
                S.alternatives(bad)

    def test_choice_follows_the_allow_list_and_never_leaves_it(self):
        allowed = ["MIT", "Apache-2.0", "Zlib"]
        self.assertEqual(S.choose("Zlib OR Apache-2.0 OR MIT", allowed), ["MIT"])
        self.assertEqual(S.choose("Apache-2.0 OR GPL-2.0-only", allowed), ["Apache-2.0"])
        self.assertEqual(S.choose("(MIT OR Apache-2.0) AND Zlib", allowed), ["MIT", "Zlib"])
        self.assertIsNone(S.choose("GPL-3.0-only", allowed))
        self.assertIsNone(S.choose("MIT AND GPL-3.0-only", allowed))
        # An exception makes a different term: Apache-2.0 alone being allowed does not allow it.
        self.assertIsNone(S.choose("Apache-2.0 WITH LLVM-exception", allowed))


class Selection(Fixture):
    def test_and_is_met_only_by_every_text(self):
        _, f = self.one({"LICENSE-MIT": MIT, "LICENSE-APACHE": APACHE}, "MIT AND Apache-2.0")
        self.assertEqual(f, {})
        self.crates.clear()
        _, f = self.one({"LICENSE-MIT": MIT}, "MIT AND Apache-2.0")
        self.assertEqual(f["a@1"], ["no text for selected license Apache-2.0"])

    def test_a_reciprocal_alternative_is_never_chosen_and_alone_it_is_refused(self):
        inv, f = self.one({"LICENSE-APACHE": APACHE}, "Apache-2.0 OR GPL-2.0-only")
        p = A.external(inv)[0]
        self.assertEqual((f, p["selected"]), ({}, ["Apache-2.0"]))
        self.assertEqual(A.reciprocal_terms(p), (["GPL-2.0-only"], []))
        self.crates.clear()
        _, f = self.one({"LICENSE": MIT}, "GPL-2.0-only")
        self.assertEqual(f["a@1"], ["no alternative of the expression is in the allow list: GPL-2.0-only"])

    def test_text_is_recognised_by_its_words_not_by_one_phrase(self):
        templates = {"MIT": A.shingles(MIT_FULL.replace("Somebody Else", "<copyright holders>"))}
        self.assertEqual(A.identify(MIT_FULL.replace("\n", "\r\n   "), templates), ["MIT"])
        self.assertEqual(A.identify(MIT, templates), [])  # the first sentence alone is not the license
        self.crate("a", "1", {"LICENSE": MIT})
        inv = self.inventory([("a", "1")], [("root", "a@1", None)])
        f = A.evaluate(inv, POLICY, self.approve(inv), templates)
        self.assertEqual(f["a@1"], ["no text for selected license MIT"])

    def test_a_source_file_named_like_a_license_is_not_evidence(self):
        self.crate("a", "1", {"src/copying.rs": "fn copy() {}", "src/license.py": "x = 1"})
        inv = self.inventory([("a", "1")], [("root", "a@1", None)])
        self.assertEqual(A.external(inv)[0]["evidence"]["files"], {})

    def test_embedded_notices_are_open_until_each_block_is_reviewed(self):
        src = "// Copyright 2001 Someone\n// adapted from another project\nfn f() {}\n"
        self.crate("a", "1", {"LICENSE": MIT, "src/lib.rs": src})
        inv = self.inventory([("a", "1")], [("root", "a@1", None)])
        blocks = [b for f in A.external(inv)[0]["evidence"]["source_notices"].values() for b in f["blocks"]]
        self.assertTrue(blocks)
        ap = self.approve(inv)
        self.assertIn("embedded third-party notices not reviewed", A.evaluate(inv, POLICY, ap, None, {})["a@1"])
        reviewed = {A.block_id(b): {"kind": "own-header"} for b in blocks}
        self.assertEqual(A.evaluate(inv, POLICY, ap, None, reviewed), {})
        reviewed.pop(A.block_id(blocks[0]))
        self.assertIn("a@1", A.evaluate(inv, POLICY, ap, None, reviewed))


TREE = """0root v0.1.0 (C:\\work\\root)|default
1lib v1.0.0|std
2shared v2.0.0|
1mac v1.0.0 (proc-macro)|
2shared v2.0.0| (*)
2only-host v1.0.0|
"""


class Tree(unittest.TestCase):
    def test_repeated_packages_keep_their_edges_and_a_macro_makes_a_host_subtree(self):
        roots, edges, macros, features = A.parse_tree(TREE)
        self.assertEqual(roots, [("root", "0.1.0")])
        self.assertEqual(macros, {("mac", "1.0.0")})
        self.assertEqual(features[("lib", "1.0.0")], ["std"])
        self.assertIn((("mac", "1.0.0"), ("shared", "2.0.0")), edges)
        scopes = A.walk_tree(roots, edges, edges, edges, macros)
        self.assertEqual(scopes[("shared", "2.0.0")], {"normal", "build"})
        self.assertEqual(scopes[("only-host", "1.0.0")], {"build"})
        self.assertEqual(scopes[("lib", "1.0.0")], {"normal"})

    def test_build_and_dev_edges_are_the_ones_the_wider_graphs_add(self):
        root, a, b, c = ("root", "1"), ("a", "1"), ("b", "1"), ("c", "1")
        normal = {(root, a)}
        build = normal | {(root, b)}
        dev = build | {(root, c), (c, a)}
        scopes = A.walk_tree([root], normal, build, dev, set())
        self.assertEqual((scopes[a], scopes[b], scopes[c]), ({"normal", "dev"}, {"build"}, {"dev"}))


class Classes(Fixture):
    def package(self, files, place, approval=True, license="MIT"):
        self.crates.clear()
        self.crate("a", "1", files)
        inv = self.inventory([("a", "1")], [("root", "a@1", None)], licenses={"a@1": license})
        p = A.external(inv)[0]
        p["distribution"] = place
        A.evaluate(inv, POLICY, self.approve(inv) if approval else {"packages": []})
        return inv, p

    def kinds(self, p):
        return {(f["class"], f["status"], f["risk"]) for f in A.classify(p)}

    def test_a_missing_text_weighs_by_where_the_package_goes(self):
        _, shipped = self.package({"README": "x"}, "windows-exe")
        self.assertIn(("license-text-missing", "open", "high"), self.kinds(shipped))
        self.assertNotIn("evidence-complete", {k[0] for k in self.kinds(shipped)})
        _, elsewhere = self.package({"README": "x"}, "other-target")
        self.assertIn(("license-text-missing", "open", "low"), self.kinds(elsewhere))
        self.assertIn(("not-distributed", "info", "none"), self.kinds(elsewhere))

    def test_evidence_and_a_persons_record_are_two_separate_things(self):
        inv, p = self.package({"LICENSE": MIT}, "windows-exe", approval=False)
        kinds = self.kinds(p)
        self.assertIn(("evidence-complete", "done", "none"), kinds)
        self.assertIn(("human-approval-required", "open", "low"), kinds)
        self.assertIn(("attribution-required", "obligation", "none"), kinds)
        s = A.summary(inv, {"packages": [], "human_approval": None})  # nothing is approved by itself
        self.assertEqual((s["technical_open_packages"], s["review_record_missing"], s["human_approval"]),
                         (0, 1, None))

    def test_a_license_outside_the_allow_list_is_a_conflict_not_a_formality(self):
        _, p = self.package({"LICENSE": MIT}, "windows-exe", license="GPL-3.0")
        self.assertIn(("possible-conflict", "open", "critical"), self.kinds(p))
        self.assertEqual(A.reciprocal_terms(p), (["GPL-3.0"], ["GPL-3.0"]))

    def test_outputs_carry_the_same_facts(self):
        inv, p = self.package({"LICENSE": MIT}, "windows-exe", license="MIT/Apache-2.0")
        p["text_ids"] = {"LICENSE": ["MIT"]}
        self.assertEqual(A.expression(p), "MIT OR Apache-2.0")
        bom = json.loads(A.render_cyclonedx(inv, "0.1.0"))
        c = bom["components"][0]
        self.assertEqual((c["scope"], c["licenses"], c["purl"]),
                         ("required", [{"expression": "MIT OR Apache-2.0"}], "pkg:cargo/a@1"))
        row = A.render_table(inv).splitlines()[1].split(",")
        self.assertEqual(row[:3] + row[6:9], ["a", "1", "windows-exe", "MIT/Apache-2.0", "MIT OR Apache-2.0", "MIT"])
        self.assertEqual(A.render_cyclonedx(inv, "0.1.0"), A.render_cyclonedx(inv, "0.1.0"))
        notes = A.render_notices(inv, {}, ("windows-exe",), "t")
        self.assertIn("| a@1 | MIT/Apache-2.0 | MIT |", notes)
        self.assertIn("Rust standard library", notes)
        self.assertNotIn("a@1", A.render_notices(inv, {}, ("other-target",), "t"))


class ProjectFindings(unittest.TestCase):
    ENTRY = {"id": "P1", "class": "source-info-missing", "risk": "medium", "status": "open", "decision": "owner",
             "title": "t", "where": "w", "evidence": "e", "reason": "r", "fix": "f"}

    def test_a_complete_entry_is_accepted_and_counted_by_who_decides(self):
        other = dict(self.ENTRY, id="P2", decision="legal", **{"class": "legal-opinion-required"})
        info = dict(self.ENTRY, id="P3", status="info", **{"class": "not-distributed"})
        self.assertEqual(A.project_problems([self.ENTRY, other, info]), [])
        s = A.project_summary([self.ENTRY, other, info])
        self.assertEqual((s["entries"], s["open"], s["open_by_decision"]), (3, 2, {"legal": 1, "owner": 1}))

    def test_unknown_words_missing_fields_and_repeated_ids_are_findings(self):
        bad = dict(self.ENTRY, risk="tiny", fix=" ", **{"class": "fine"})
        text = " | ".join(A.project_problems([self.ENTRY, bad]))
        for part in ("P1: no fix", "unknown class fine", "unknown risk tiny", "id used twice"):
            self.assertIn(part, text)

    def test_an_open_question_cannot_be_closed_by_writing_done(self):
        closed = dict(self.ENTRY, status="done", **{"class": "legal-opinion-required"})
        self.assertIn("cannot be marked done", A.project_problems([closed])[0])
        self.assertEqual(A.project_problems([dict(self.ENTRY, status="done", **{"class": "evidence-complete"})]), [])


class HumanApproval(unittest.TestCase):
    """The owner accepts exact packages, not a count and not a wish."""

    def setUp(self):
        base = {"version": "1", "source": "r", "checksum": "c", "license_declared": "MIT", "scopes": ["normal"],
                "features": [], "external_evidence": {}, "evidence": {"LICENSE": "e"}, "source_notices": {},
                "selected": ["MIT"], "workspace_member": False}
        self.packages = [dict(base, name="a", distribution="windows-exe"), dict(base, name="b", distribution="windows-exe"),
                         dict(base, name="linux", distribution="other-target"),
                         dict(base, name="own", distribution="windows-exe", workspace_member=True)]
        self.human = {"by": "o", "date": "d", "statement": "s",
                      "packages": {A.pid(p): A.owner_digest(p) for p in self.packages[:2]}}

    def problems(self):
        return A.owner_approval_problems(self.human, self.packages)

    def test_the_exact_set_is_covered(self):
        self.assertEqual(self.problems(), [])

    def test_a_bare_yes_is_not_an_approval(self):
        for human in (None, {}, True, "yes", {"by": "o", "date": "d", "statement": "s"},
                      {"by": "", "date": "d", "statement": "s", "packages": {}}):
            self.assertTrue(A.owner_approval_problems(human, self.packages), human)

    def test_every_part_of_a_package_counts(self):
        for key, other in (("checksum", "x"), ("license_declared", "GPL-3.0"), ("selected", ["Apache-2.0"]),
                           ("evidence", {"LICENSE": "x"}), ("source_notices", {"n": "x"}), ("features", ["f"])):
            old, self.packages[0][key] = self.packages[0][key], other
            self.assertEqual(self.problems(), ["a@1: changed since the human approval"], key)
            self.packages[0][key] = old

    def test_new_and_gone_packages_are_open(self):
        self.packages[0]["version"] = "2"
        self.assertEqual(self.problems(), ["a@2: not covered by the human approval",
                                           "a@1: approved, but not linked any more"])
        self.assertTrue(A.owner_approval_problems(self.human, []))


if __name__ == "__main__":
    unittest.main()
