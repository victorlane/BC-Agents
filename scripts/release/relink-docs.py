#!/usr/bin/env python3
"""Points a package's Markdown links that would dangle inside the package at the repository on GitHub instead.

    python3 scripts/release/relink-docs.py <package dir> <git ref> [<path in package>=<path in repo> ...]

The guides link each other relatively, which works on GitHub; a package ships only some of them (and the remote
archive renames one), so "Back to BC Agents", the language switch and links to guides left out would lead nowhere.
Every relative link in a .md file of the package whose target is not in the package becomes
https://github.com/victorlane/BC-Agents/blob/<git ref>/<repo path>. A file sits at the same path in the package and in the
repo unless a <path in package>=<path in repo> pair says otherwise. Links that resolve inside the package, absolute
URLs and #anchors are left alone; .app bundles are not entered. Standard library only.
"""
import os
import posixpath
import re
import sys

REPO = "https://github.com/victorlane/BC-Agents/blob"
LINK = re.compile(r"(\]\()([^)\s]+)(\))")


def relink(pkg, ref, origins):
    changed = 0
    for dirpath, dirs, files in os.walk(pkg):
        dirs[:] = [d for d in dirs if not d.endswith(".app")]
        for f in files:
            if not f.endswith(".md"):
                continue
            path = os.path.join(dirpath, f)
            rel = os.path.relpath(path, pkg).replace(os.sep, "/")
            origin = origins.get(rel, rel)

            def fix(m):
                nonlocal changed
                target = m.group(2)
                if re.match(r"[a-zA-Z][\w+.-]*:|#|/", target):
                    return m.group(0)
                file, _, frag = target.partition("#")
                if os.path.exists(os.path.normpath(os.path.join(dirpath, file))):
                    return m.group(0)
                repo_path = posixpath.normpath(posixpath.join(posixpath.dirname(origin), file))
                changed += 1
                return f"{m.group(1)}{REPO}/{ref}/{repo_path}{'#' + frag if frag else ''}{m.group(3)}"

            text = open(path, encoding="utf-8").read()
            # Leave code spans and fenced blocks alone.
            parts = re.split(r"(```.*?```|`[^`\n]*`)", text, flags=re.S)
            new = "".join(p if i % 2 else LINK.sub(fix, p) for i, p in enumerate(parts))
            if new != text:
                with open(path, "w", encoding="utf-8") as fh:
                    fh.write(new)
    return changed


def main(argv):
    if len(argv) < 3:
        print(__doc__.strip().split("\n\n")[1], file=sys.stderr)
        return 2
    origins = dict(a.split("=", 1) for a in argv[3:])
    n = relink(argv[1], argv[2], origins)
    print(f"relink-docs: {n} link(s) pointed at {REPO}/{argv[2]}/")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
