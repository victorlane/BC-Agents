#!/usr/bin/env python3
"""Tests for native-manifest.py (python3 scripts/release/test_native_manifest.py)."""
import importlib.util
import json
import os
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("nm", os.path.join(os.path.dirname(__file__), "native-manifest.py"))
nm = importlib.util.module_from_spec(spec)
spec.loader.exec_module(nm)


class NativeManifest(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp()

    def file(self, name, text="x"):
        path = os.path.join(self.dir, name)
        with open(path, "w", encoding="utf-8") as f:
            f.write(text)
        return path

    def test_dev_points_at_the_dev_feed_with_the_build(self):
        exe = self.file("BC-Agents_0.4.16-dev.1764790000_x64-setup.exe")
        self.file("BC-Agents_0.4.16-dev.1764790000_x64-setup.exe.sig", "SIG\n")
        out = os.path.join(self.dir, "m.json")
        nm.main(["dev", "--version", "0.4.16", "--build", "1764790000", "--package", f"windows-x86_64={exe}", "--out", out])
        m = json.load(open(out))
        self.assertEqual((m["version"], m["build"]), ("0.4.16", 1764790000))
        self.assertEqual(m["platforms"]["windows-x86_64"]["url"],
                         "https://github.com/victorlane/BC-Agents/releases/download/update-feed-dev/BC-Agents_0.4.16-dev.1764790000_x64-setup.exe")
        self.assertEqual(m["platforms"]["windows-x86_64"]["signature"], "SIG")
        with self.assertRaises(SystemExit):
            nm.main(["dev", "--version", "0.4.16", "--build", "42", "--package", f"windows-x86_64={exe}", "--out", out])

    def test_make_names_each_package_with_its_signature(self):
        exe = self.file("BC-Agents_0.4.16_x64-setup.exe")
        self.file("BC-Agents_0.4.16_x64-setup.exe.sig", "SIG\n")
        out = os.path.join(self.dir, "m.json")
        nm.main(["make", "--tag", "native-v0.4.16", "--package", f"windows-x86_64={exe}", "--out", out])
        m = json.load(open(out))
        self.assertEqual(m["version"], "0.4.16")
        self.assertEqual(m["platforms"]["windows-x86_64"]["signature"], "SIG")
        self.assertTrue(m["platforms"]["windows-x86_64"]["url"].endswith("/native-v0.4.16/BC-Agents_0.4.16_x64-setup.exe"))

    def test_make_refuses_a_package_without_signature_or_of_another_version(self):
        exe = self.file("BC-Agents_0.4.15_x64-setup.exe")
        self.file("BC-Agents_0.4.15_x64-setup.exe.sig")
        out = os.path.join(self.dir, "m.json")
        with self.assertRaises(SystemExit):
            nm.main(["make", "--tag", "native-v0.4.16", "--package", f"windows-x86_64={exe}", "--out", out])
        bare = self.file("BC-Agents_0.4.16_x64-setup.exe")
        with self.assertRaises(SystemExit):
            nm.main(["make", "--tag", "native-v0.4.16", "--package", f"windows-x86_64={bare}", "--out", out])

    def test_feed_takes_the_notes_and_refuses_to_go_back(self):
        url = f"https://github.com/{nm.REPO}/releases/download/native-v0.4.16/a.exe"
        manifest = self.file("m.json", json.dumps({"version": "0.4.16", "platforms": {"windows-x86_64": {"url": url, "signature": "s"}}}))
        release = self.file("r.json", json.dumps({"body": " notes ", "publishedAt": "2026-12-02T10:00:00Z", "isDraft": False}))
        newer = self.file("c.json", json.dumps({"version": "0.5.0", "platforms": {}}))
        out = os.path.join(self.dir, "f.json")
        with self.assertRaises(SystemExit) as e:
            nm.main(["feed", "--manifest", manifest, "--release", release, "--current", newer, "--out", out])
        self.assertEqual(e.exception.code, 3)
        nm.main(["feed", "--manifest", manifest, "--release", release, "--current", newer, "--force", "--out", out])
        m = json.load(open(out))
        self.assertEqual((m["notes"], m["pub_date"]), ("notes", "2026-12-02T10:00:00Z"))


if __name__ == "__main__":
    unittest.main()
