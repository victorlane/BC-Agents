#!/usr/bin/env python3
"""Tests for relink-docs.py: which links in a package stay relative and which go to GitHub.

    python3 scripts/release/test_relink_docs.py
"""
import importlib.util
import os
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True  # no __pycache__ next to the release scripts
HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("relink_docs", os.path.join(HERE, "relink-docs.py"))
rd = importlib.util.module_from_spec(spec)
spec.loader.exec_module(rd)

REF = "remote-v1.2.3-preview.1"
BLOB = f"https://github.com/victorlane/BC-Agents/blob/{REF}"


class RelinkTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.pkg = self.tmp.name
        os.makedirs(os.path.join(self.pkg, "docs", "images"))
        self.write("docs/STEPFUN.md", "# StepFun\n")
        self.write("docs/images/shot.png", "")

    def tearDown(self):
        self.tmp.cleanup()

    def write(self, rel, text):
        with open(os.path.join(self.pkg, rel), "w", encoding="utf-8") as fh:
            fh.write(text)

    def read(self, rel):
        with open(os.path.join(self.pkg, rel), encoding="utf-8") as fh:
            return fh.read()

    def relink(self, rel, text, origins=None):
        self.write(rel, text)
        changed = rd.relink(self.pkg, REF, origins or {})
        return self.read(rel), changed

    def test_target_in_package_is_kept(self):
        out, changed = self.relink("docs/GUIDE.md", "See [StepFun](STEPFUN.md#english).\n")
        self.assertEqual(out, "See [StepFun](STEPFUN.md#english).\n")
        self.assertEqual(changed, 0)

    def test_missing_target_goes_to_github_at_the_ref_with_its_anchor(self):
        out, changed = self.relink("docs/GUIDE.md", "[Back](../README.md) · [Qwen](QWEN.md#english)\n")
        self.assertEqual(out, f"[Back]({BLOB}/README.md) · [Qwen]({BLOB}/docs/QWEN.md#english)\n")
        self.assertEqual(changed, 2)

    def test_anchor_only_link_is_kept(self):
        out, changed = self.relink("docs/GUIDE.md", "[Up](#upgrading)\n")
        self.assertEqual(out, "[Up](#upgrading)\n")
        self.assertEqual(changed, 0)

    def test_external_url_is_kept(self):
        text = "[Release](https://github.com/victorlane/BC-Agents/releases) and [mail](mailto:a@example.com)\n"
        out, changed = self.relink("docs/GUIDE.md", text)
        self.assertEqual(out, text)
        self.assertEqual(changed, 0)

    def test_images_follow_the_same_rule(self):
        out, changed = self.relink("docs/GUIDE.md", "![here](images/shot.png) ![gone](images/demo.gif)\n")
        self.assertEqual(out, f"![here](images/shot.png) ![gone]({BLOB}/docs/images/demo.gif)\n")
        self.assertEqual(changed, 1)

    def test_renamed_file_resolves_from_its_repo_path(self):
        out, _ = self.relink("使用说明.md", "[English](REMOTE-RELAY.md)\n", {"使用说明.md": "docs/REMOTE-RELAY.zh-CN.md"})
        self.assertEqual(out, f"[English]({BLOB}/docs/REMOTE-RELAY.md)\n")

    def test_code_is_left_alone_and_apps_are_not_entered(self):
        text = "`[x](gone.md)`\n\n```\n[y](gone.md)\n```\n"
        out, changed = self.relink("docs/GUIDE.md", text)
        self.assertEqual(out, text)
        os.makedirs(os.path.join(self.pkg, "BC Agents.app"))
        self.write("BC Agents.app/NOTE.md", "[z](gone.md)\n")
        rd.relink(self.pkg, REF, {})
        self.assertEqual(self.read("BC Agents.app/NOTE.md"), "[z](gone.md)\n")
        self.assertEqual(changed, 0)


if __name__ == "__main__":
    unittest.main()
