#!/usr/bin/env python3
"""The in-app updater's latest.json: written when a release is packaged, and put on the feed when it is published.

    # package.sh, next to the zip: the manifest for this release's updater package
    python3 scripts/release/update-manifest.py make --tag remote-v0.4.4-preview.1 \\
        --package BCAgents-remote-v0.4.4-apple-silicon.app.tar.gz --signature <that>.sig --out latest.json

    # release.yml, before the draft: the manifest names this package and carries its .sig
    python3 scripts/release/update-manifest.py check --tag remote-v0.4.4-preview.1 --manifest latest.json \\
        --package BCAgents-remote-v0.4.4-apple-silicon.app.tar.gz

    # update-feed.yml, once the draft is published: the manifest the app reads, with the release's own notes
    python3 scripts/release/update-manifest.py feed --tag remote-v0.4.4-preview.1 --manifest latest.json \\
        --release release.json [--current feed-latest.json] [--force] --out feed.json

The app (tauri.conf.json plugins.updater) reads FEED_URL. `feed` exits 3 without writing when the feed already
offers a newer release than this one (publishing an older draft late must not move users back), unless --force.
Releases are ordered by their tags, preview number included (0.4.4-preview.1 < 0.4.4-preview.2 < 0.4.4 <
0.4.10-preview.1): the manifest's "version" is only X.Y.Z, so the feed's current release is read from its package
URL. The same tag again is allowed (to refresh its notes). Package URLs must be assets of REPO.
Standard library only.
"""
import argparse
import json
import os
import re
import sys
from datetime import datetime, timezone

REPO = "victorlane/BC-Agents"
FEED_TAG = "update-feed-preview"
FEED_URL = f"https://github.com/{REPO}/releases/download/{FEED_TAG}/latest.json"
PLATFORM = "darwin-aarch64"


def version_of(tag):
    m = re.match(r"remote-v(\d+\.\d+\.\d+)(?:-|$)", tag)
    if not m:
        raise SystemExit(f"tag must look like remote-v1.2.3-...: {tag}")
    return m.group(1)


TAG_RE = re.compile(r"remote-v(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?$")
ASSET_RE = re.compile(r"https://github\.com/([^/]+/[^/]+)/releases/download/([^/]+)/([^/]+)$")


def tag_key(tag):
    """Sort key of a release tag, semver precedence: remote-v0.4.4-preview.1 < -preview.2 < remote-v0.4.4."""
    m = TAG_RE.match(tag)
    if not m:
        raise SystemExit(f"tag must look like remote-v1.2.3 or remote-v1.2.3-preview.N: {tag}")
    core = tuple(int(m.group(i)) for i in (1, 2, 3))
    if m.group(4) is None:
        return core + (1, ())  # a final release sorts after its previews
    # Numeric identifiers compare as numbers and sort before alphanumeric ones (semver 11.4).
    ids = tuple((0, int(p), "") if p.isdigit() else (1, 0, p) for p in m.group(4).split("."))
    return core + (0, ids)


def tag_of_url(url):
    """The release tag a package URL of REPO points into, or None."""
    m = ASSET_RE.match(url or "")
    return m.group(2) if m and m.group(1) == REPO else None


def make(args):
    version = version_of(args.tag)
    repo = os.environ.get("GITHUB_REPOSITORY") or "victorlane/BC-Agents"
    with open(args.signature, encoding="utf-8") as fh:
        signature = fh.read().strip()
    name = os.path.basename(args.package)
    manifest = {
        "version": version,
        "notes": f"BC Agents {version} preview. https://github.com/{repo}/releases/tag/{args.tag}",
        "pub_date": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "platforms": {PLATFORM: {"url": f"https://github.com/{repo}/releases/download/{args.tag}/{name}", "signature": signature}},
    }
    write(args.out, manifest)


def problems_of(manifest, tag, assets):
    """What makes this release's manifest unfit for the feed."""
    found = []
    version = version_of(tag)
    if manifest.get("version") != version:
        found.append(f"manifest version {manifest.get('version')!r}, release is {version}")
    entry = manifest.get("platforms", {}).get(PLATFORM) or {}
    url, signature = entry.get("url", ""), entry.get("signature", "")
    if not signature:
        found.append(f"no {PLATFORM} signature")
    m = ASSET_RE.match(url)
    if not m or m.group(1) != REPO or m.group(2) != tag:
        found.append(f"package URL {url!r} is not an asset of {REPO} {tag}")
    elif m.group(3) not in assets:
        found.append(f"{m.group(3)} is not attached to {tag}")
    return found


def check(args):
    """The release workflow's check of what `make` wrote, before the draft is created."""
    with open(args.manifest, encoding="utf-8") as fh:
        manifest = json.load(fh)
    name = os.path.basename(args.package)
    found = problems_of(manifest, args.tag, {name})
    with open(args.package + ".sig", encoding="utf-8") as fh:
        if manifest.get("platforms", {}).get(PLATFORM, {}).get("signature") != fh.read().strip():
            found.append(f"signature in {args.manifest} is not {name}.sig")
    if found:
        raise SystemExit(f"{args.manifest}:\n  - " + "\n  - ".join(found))
    print(f"{args.manifest} ok: {manifest['version']} → {name}")
    return 0


def feed(args):
    with open(args.manifest, encoding="utf-8") as fh:
        manifest = json.load(fh)
    with open(args.release, encoding="utf-8") as fh:
        release = json.load(fh)  # gh release view --json body,publishedAt,assets,isDraft
    if release.get("isDraft"):
        raise SystemExit(f"{args.tag} is still a draft; the feed only offers published releases")
    assets = {a["name"] for a in release.get("assets", [])}
    found = problems_of(manifest, args.tag, assets)
    if found:
        raise SystemExit(f"{args.tag}: not putting it on the feed:\n  - " + "\n  - ".join(found))
    if args.current and not args.force:
        # update-feed.yml passes --current only when the feed has a latest.json and it was downloaded: a missing
        # file here is an error, not "no feed yet" (that would skip the downgrade check).
        with open(args.current, encoding="utf-8") as fh:
            current = json.load(fh)
        verdict = feed_verdict(current, args.tag)
        if verdict:
            print(verdict)
            return 3
    body = (release.get("body") or "").strip()
    if body:
        manifest["notes"] = body
    if release.get("publishedAt"):
        manifest["pub_date"] = release["publishedAt"]
    write(args.out, manifest)
    print(f"feed: {manifest['version']} from {args.tag}")
    return 0


def feed_verdict(current, tag):
    """Why the feed's current manifest must not be replaced by release `tag`, or None when it may be."""
    url = (current.get("platforms", {}).get(PLATFORM) or {}).get("url", "")
    current_tag = tag_of_url(url)
    if current_tag is None or not TAG_RE.match(current_tag):
        return f"the feed's package URL {url!r} names no {REPO} release; left as it is (--force to replace)"
    if tag_key(current_tag) > tag_key(tag):
        return f"the feed offers {current_tag}, newer than {tag}; left as it is (--force to replace)"
    return None


def write(path, manifest):
    with open(path, "w", encoding="utf-8") as fh:
        json.dump(manifest, fh, ensure_ascii=False, indent=2)
        fh.write("\n")


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    m = sub.add_parser("make")
    m.add_argument("--tag", required=True)
    m.add_argument("--package", required=True)
    m.add_argument("--signature", required=True)
    m.add_argument("--out", required=True)
    c = sub.add_parser("check")
    c.add_argument("--tag", required=True)
    c.add_argument("--manifest", required=True)
    c.add_argument("--package", required=True)
    f = sub.add_parser("feed")
    f.add_argument("--tag", required=True)
    f.add_argument("--manifest", required=True)
    f.add_argument("--release", required=True)
    f.add_argument("--current")
    f.add_argument("--force", action="store_true")
    f.add_argument("--out", required=True)
    args = ap.parse_args()
    if args.cmd == "make":
        make(args)
        return 0
    return check(args) if args.cmd == "check" else feed(args)


if __name__ == "__main__":
    sys.exit(main())
