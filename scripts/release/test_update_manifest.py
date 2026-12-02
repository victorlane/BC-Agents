#!/usr/bin/env python3
"""Tests for update-manifest.py: release ordering, the feed's downgrade guard and the repository pin.

    python3 scripts/release/test_update_manifest.py
"""
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True  # no __pycache__ next to the release scripts
HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT = os.path.join(HERE, "update-manifest.py")
spec = importlib.util.spec_from_file_location("update_manifest", SCRIPT)
um = importlib.util.module_from_spec(spec)
spec.loader.exec_module(um)


def package(tag):
    version = um.version_of(tag)
    return f"BCAgents-remote-v{version}-apple-silicon.app.tar.gz"


def url(tag, repo=um.REPO):
    return f"https://github.com/{repo}/releases/download/{tag}/{package(tag)}"


def manifest(tag, repo=um.REPO):
    return {"version": um.version_of(tag), "notes": "n", "pub_date": "2026-01-01T00:00:00Z",
            "platforms": {um.PLATFORM: {"url": url(tag, repo), "signature": "sig"}}}


def dump(path, data):
    with open(path, "w", encoding="utf-8") as fh:
        json.dump(data, fh)


class Ordering(unittest.TestCase):
    def newer(self, a, b):
        return um.tag_key(f"remote-v{a}") > um.tag_key(f"remote-v{b}")

    def test_patch(self):
        self.assertTrue(self.newer("0.4.13-preview.1", "0.4.12-preview.1"))
        self.assertFalse(self.newer("0.4.11-preview.1", "0.4.12-preview.1"))

    def test_numeric_not_lexical(self):
        self.assertTrue(self.newer("0.4.10-preview.1", "0.4.9-preview.1"))
        self.assertTrue(self.newer("0.10.0", "0.9.0"))
        self.assertTrue(self.newer("0.4.4-preview.10", "0.4.4-preview.9"))

    def test_previews_of_one_version(self):
        self.assertTrue(self.newer("0.4.4-preview.2", "0.4.4-preview.1"))
        self.assertFalse(self.newer("0.4.4-preview.1", "0.4.4-preview.2"))
        self.assertTrue(self.newer("0.4.4", "0.4.4-preview.9"))
        self.assertTrue(self.newer("0.4.5-preview.1", "0.4.4"))

    def test_equal(self):
        self.assertEqual(um.tag_key("remote-v0.4.12-preview.1"), um.tag_key("remote-v0.4.12-preview.1"))

    def test_bad_tag(self):
        for tag in ("v0.4.4", "remote-v0.4", "remote-v0.4.4-", "remote-v0.4.4-preview/1"):
            with self.assertRaises(SystemExit, msg=tag):
                um.tag_key(tag)


class Verdict(unittest.TestCase):
    def verdict(self, current, new):
        return um.feed_verdict(manifest(f"remote-v{current}"), f"remote-v{new}")

    def test_downgrade_refused(self):
        self.assertIn("newer than", self.verdict("0.4.12-preview.1", "0.4.11-preview.1"))

    def test_upgrade_accepted(self):
        self.assertIsNone(self.verdict("0.4.12-preview.1", "0.4.13-preview.1"))
        self.assertIsNone(self.verdict("0.4.9-preview.1", "0.4.10-preview.1"))

    def test_same_tag_allowed(self):
        # Re-running the feed for the release it already offers (e.g. after editing its notes).
        self.assertIsNone(self.verdict("0.4.12-preview.1", "0.4.12-preview.1"))

    def test_older_preview_of_same_version_refused(self):
        # The manifest says only "0.4.4" for both; the tag in the URL tells them apart.
        self.assertIn("newer than", self.verdict("0.4.4-preview.2", "0.4.4-preview.1"))
        self.assertIsNone(self.verdict("0.4.4-preview.1", "0.4.4-preview.2"))

    def test_foreign_or_unreadable_current_refused(self):
        self.assertIn("names no", um.feed_verdict(manifest("remote-v0.4.1-preview.1", "someone/bca"),
                                                  "remote-v0.4.13-preview.1"))
        self.assertIn("names no", um.feed_verdict({"version": "0.4.1"}, "remote-v0.4.13-preview.1"))


class Problems(unittest.TestCase):
    def test_ok(self):
        tag = "remote-v0.4.13-preview.1"
        self.assertEqual(um.problems_of(manifest(tag), tag, {package(tag)}), [])

    def test_foreign_repo(self):
        tag = "remote-v0.4.13-preview.1"
        for repo in ("someone/bca", "victorlane/BC-Agents-fork", "evil/Nalu-Lab"):
            found = um.problems_of(manifest(tag, repo), tag, {package(tag)})
            self.assertEqual(len(found), 1, repo)
            self.assertIn("not an asset of victorlane/BC-Agents", found[0])

    def test_other_tag_or_missing_asset(self):
        tag = "remote-v0.4.13-preview.1"
        other = manifest("remote-v0.4.12-preview.1")
        self.assertTrue(any("not an asset" in p for p in um.problems_of(other, tag, {package(tag)})))
        self.assertIn("not attached", um.problems_of(manifest(tag), tag, set())[0])


class FeedCommand(unittest.TestCase):
    """`feed` end to end, as update-feed.yml runs it."""

    def run_feed(self, tag, current=None, force=False, current_missing=False):
        with tempfile.TemporaryDirectory() as d:
            paths = {k: os.path.join(d, k + ".json") for k in ("manifest", "release", "current", "out")}
            dump(paths["manifest"], manifest(tag))
            dump(paths["release"], {"body": "notes", "publishedAt": "2026-12-01T00:00:00Z", "isDraft": False,
                                    "assets": [{"name": package(tag)}]})
            cmd = [sys.executable, SCRIPT, "feed", "--tag", tag, "--manifest", paths["manifest"],
                   "--release", paths["release"], "--out", paths["out"]]
            if current is not None:
                dump(paths["current"], manifest(current))
            if current is not None or current_missing:
                cmd += ["--current", paths["current"]]
            if force:
                cmd.append("--force")
            r = subprocess.run(cmd, capture_output=True, text=True)
            return r.returncode, os.path.exists(paths["out"]), r.stdout + r.stderr

    def test_upgrade_written(self):
        code, wrote, _ = self.run_feed("remote-v0.4.13-preview.1", current="remote-v0.4.12-preview.1")
        self.assertEqual((code, wrote), (0, True))

    def test_downgrade_exits_3(self):
        code, wrote, out = self.run_feed("remote-v0.4.11-preview.1", current="remote-v0.4.12-preview.1")
        self.assertEqual((code, wrote), (3, False))
        self.assertIn("remote-v0.4.12-preview.1", out)

    def test_downgrade_forced(self):
        code, wrote, _ = self.run_feed("remote-v0.4.11-preview.1", current="remote-v0.4.12-preview.1", force=True)
        self.assertEqual((code, wrote), (0, True))

    def test_first_feed(self):
        self.assertEqual(self.run_feed("remote-v0.4.13-preview.1")[:2], (0, True))

    def test_current_named_but_missing_fails(self):
        code, wrote, _ = self.run_feed("remote-v0.4.13-preview.1", current_missing=True)
        self.assertNotIn(code, (0, 3))
        self.assertFalse(wrote)


if __name__ == "__main__":
    unittest.main(verbosity=2)
