#!/usr/bin/env python3
"""latest-native.json: the native app's update manifest (bca_app_core::update reads it from the feed).

    # release-native.yml, before the draft: one entry per platform package with its .sig next to it
    python3 scripts/release/native-manifest.py make --tag native-v0.4.16 \
        --package windows-x86_64=dist/BC-Agents_0.4.16_x64-setup.exe \
        --package darwin-aarch64=dist/BC-Agents_0.4.16_aarch64.app.tar.gz --out latest-native.json

    # update-feed.yml, once that draft is published: the release's notes and date, refusing to go back a version
    python3 scripts/release/native-manifest.py feed --manifest latest-native.json --release release.json \
        [--current feed-latest-native.json] [--force] --out feed.json

    # dev-feed.yml, for every push to main: the packages on the fixed update-feed-dev release, with the build number
    python3 scripts/release/native-manifest.py dev --version 0.4.16 --build 1764790000         --package windows-x86_64=dist/BC-Agents_0.4.16-dev.1764790000_x64-setup.exe --out latest-native.json

`feed` exits 3 without writing when the feed already offers a newer version, unless --force. Standard library only.
"""
import argparse
import json
import os
import re
import sys
from datetime import datetime, timezone

REPO = "victorlane/BC-Agents"
PLATFORMS = {"windows-x86_64", "windows-aarch64", "darwin-aarch64", "darwin-x86_64"}


def version_of(tag):
    m = re.match(r"native-v(\d+\.\d+\.\d+)$", tag)
    if not m:
        raise SystemExit(f"tag must look like native-v1.2.3: {tag}")
    return m.group(1)


def key(version):
    return tuple(int(p) for p in version.split("."))


def make(args):
    version = version_of(args.tag)
    platforms = {}
    for spec in args.package:
        platform, _, path = spec.partition("=")
        if platform not in PLATFORMS or not path:
            raise SystemExit(f"--package wants <platform>=<file> with platform in {sorted(PLATFORMS)}: {spec}")
        sig = path + ".sig"
        if not os.path.isfile(path) or not os.path.isfile(sig):
            raise SystemExit(f"missing {path} or its .sig")
        name = os.path.basename(path)
        if version not in name:
            raise SystemExit(f"{name} does not carry version {version}")
        platforms[platform] = {
            "url": f"https://github.com/{REPO}/releases/download/{args.tag}/{name}",
            "signature": open(sig, encoding="utf-8").read().strip(),
        }
    if not platforms:
        raise SystemExit("no --package given")
    manifest = {"version": version, "notes": "", "pub_date": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
                "platforms": platforms}
    write(args.out, manifest)


DEV_FEED = "update-feed-dev"


def dev(args):
    if not re.match(r"\d+\.\d+\.\d+$", args.version):
        raise SystemExit(f"--version must look like 1.2.3: {args.version}")
    platforms = {}
    for spec in args.package:
        platform, _, path = spec.partition("=")
        if platform not in PLATFORMS or not path:
            raise SystemExit(f"--package wants <platform>=<file> with platform in {sorted(PLATFORMS)}: {spec}")
        sig = path + ".sig"
        if not os.path.isfile(path) or not os.path.isfile(sig):
            raise SystemExit(f"missing {path} or its .sig")
        name = os.path.basename(path)
        if str(args.build) not in name:
            raise SystemExit(f"{name} does not carry build {args.build}")
        platforms[platform] = {
            "url": f"https://github.com/{REPO}/releases/download/{DEV_FEED}/{name}",
            "signature": open(sig, encoding="utf-8").read().strip(),
        }
    if not platforms:
        raise SystemExit("no --package given")
    manifest = {"version": args.version, "build": args.build, "notes": args.notes,
                "pub_date": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"), "platforms": platforms}
    write(args.out, manifest)


def feed(args):
    manifest = json.load(open(args.manifest, encoding="utf-8"))
    release = json.load(open(args.release, encoding="utf-8"))
    if release.get("isDraft"):
        raise SystemExit("the release is still a draft: its packages cannot be downloaded yet")
    if args.current and not args.force:
        current = json.load(open(args.current, encoding="utf-8"))
        if key(current["version"]) > key(manifest["version"]):
            print(f"feed offers {current['version']}, newer than {manifest['version']}", file=sys.stderr)
            sys.exit(3)
    manifest["notes"] = (release.get("body") or "").strip()
    manifest["pub_date"] = release.get("publishedAt") or manifest.get("pub_date", "")
    for p in manifest["platforms"].values():
        if not p["url"].startswith(f"https://github.com/{REPO}/releases/download/"):
            raise SystemExit(f"package URL is not an asset of {REPO}: {p['url']}")
    write(args.out, manifest)


def write(path, manifest):
    with open(path, "w", encoding="utf-8") as f:
        json.dump(manifest, f, indent=2)
        f.write("\n")


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    m = sub.add_parser("make")
    m.add_argument("--tag", required=True)
    m.add_argument("--package", action="append", default=[])
    m.add_argument("--out", required=True)
    f = sub.add_parser("feed")
    f.add_argument("--manifest", required=True)
    f.add_argument("--release", required=True)
    f.add_argument("--current")
    f.add_argument("--force", action="store_true")
    f.add_argument("--out", required=True)
    d = sub.add_parser("dev")
    d.add_argument("--version", required=True)
    d.add_argument("--build", required=True, type=int)
    d.add_argument("--notes", default="")
    d.add_argument("--package", action="append", default=[])
    d.add_argument("--out", required=True)
    args = p.parse_args(argv)
    {"make": make, "feed": feed, "dev": dev}[args.cmd](args)


if __name__ == "__main__":
    main()
