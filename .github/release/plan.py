"""The release plan: the next version, computed and never edited.

    python3 plan.py NOTES_FILE >> "$GITHUB_OUTPUT"

Run at the pushed commit, from the repository root, with every tag fetched. The
version is the highest `vX.Y.Z` tag reachable from HEAD (or the newest version a
registry already holds, if that is higher) plus one increment. The increment is
the highest `bump:` of the changelog.d fragments added since that tag; with no
fragment it is a patch. A fragment changed or deleted since the tag fails the
run, and so does a computed version that any registry already has, or a crate or
npm package that does not exist yet: trusted publishing cannot make a project's
first publish, so the run would tag and then fail there. A commit that
already carries a release tag fails the plan: resume that release with "Re-run failed jobs"
of the run that tagged it, which reuses the original artifacts.

Environment:
  REGISTRY_CHECKS  "none" skips every registry question (the tests use it);
                   anything else asks crates.io, PyPI and, if NPM_PACKAGE is set, npm.
  NPM_PACKAGE      the npm package name (e.g. @scope/name), optional.

It prints version= and tag= lines and writes the release notes to NOTES_FILE.
Only the standard library is used.
"""

import json
import os
import re
import subprocess
import sys
import urllib.error
import urllib.request
from pathlib import Path

LEVELS = ("patch", "minor", "major")
CRATES = (
    "dostoevsky-format",
    "dostoevsky-core",
    "dostoevsky-memory",
    "dostoevsky-wire",
    "dostoevsky-workflow",
    "dostoevsky",
)
PYPI_PROJECT = "pydostoevsky"
PREFIX = "v"
SEMVER = re.compile(r"v(\d+)\.(\d+)\.(\d+)")
CHECKS = os.environ.get("REGISTRY_CHECKS", "") != "none"
USER_AGENT = "dostoevsky-release-plan (github-actions)"


def git(*args):
    return subprocess.run(
        ["git", *args], check=True, capture_output=True, text=True
    ).stdout.split()


def fail(message):
    print(f"::error::{message}", file=sys.stderr)
    sys.exit(1)


def versions(tags):
    return sorted(tuple(map(int, m.groups())) for m in map(SEMVER.fullmatch, tags) if m)


def text(version):
    return ".".join(map(str, version))


def ask(url):
    """(status, JSON) for a registry URL; only 200 and 404 are answers."""
    request = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    try:
        with urllib.request.urlopen(request, timeout=30) as answer:
            return 200, json.load(answer)
    except urllib.error.HTTPError as error:
        if error.code == 404:
            return 404, None
        fail(f"{url} answered {error.code}")
    except (urllib.error.URLError, OSError, ValueError) as error:
        fail(f"{url} could not be read: {error}")


def registry_urls(version=None):
    """The (label, URL) of every registry page that names this version, or the project if None."""
    npm = os.environ.get("NPM_PACKAGE", "")
    tail = f"/{version}" if version else ""
    found = [
        (f"crates.io {crate}", f"https://crates.io/api/v1/crates/{crate}{tail}")
        for crate in CRATES
    ]
    found.append(
        (f"PyPI {PYPI_PROJECT}", f"https://pypi.org/pypi/{PYPI_PROJECT}{tail}/json")
    )
    if npm:
        found.append(
            (
                f"npm {npm}",
                f"https://registry.npmjs.org/{npm.replace('/', '%2F')}{tail}",
            )
        )
    return found


def published_versions():
    """Every plain X.Y.Z that crates.io (the facade) or PyPI already holds."""
    held = []
    status, body = ask(f"https://pypi.org/pypi/{PYPI_PROJECT}/json")
    if status == 200:
        held += [
            tuple(map(int, m.groups()))
            for m in map(re.compile(r"(\d+)\.(\d+)\.(\d+)").fullmatch, body["releases"])
            if m
        ]
    status, body = ask("https://crates.io/api/v1/crates/dostoevsky")
    if status == 200:
        held += [
            tuple(map(int, m.groups()))
            for m in (
                re.fullmatch(r"(\d+)\.(\d+)\.(\d+)", v["num"]) for v in body["versions"]
            )
            if m
        ]
    return sorted(held)


def require_projects():
    """Refuse to plan while a crate or the npm package has never been published.

    PyPI is left out: a pending publisher there can create the project.
    """
    missing = [
        label
        for label, url in registry_urls()
        if not label.startswith("PyPI ") and ask(url)[0] == 404
    ]
    if missing:
        fail(
            f"not on its registry yet: {', '.join(missing)}. Publish each once by hand "
            "and add its trusted publisher before releasing"
        )


def main():
    notes_path = Path(sys.argv[1])
    here = versions(git("tag", "--points-at", "HEAD", "--list", PREFIX + "*"))
    if len(here) > 1:
        fail(f"HEAD carries more than one release tag: {here}")
    earlier = [
        v
        for v in versions(git("tag", "--merged", "HEAD", "--list", PREFIX + "*"))
        if v not in here
    ]
    if not earlier and not here:
        fail("no vX.Y.Z tag is reachable from HEAD to count from")

    # Every fragment added since the last release tag, so a merge whose run was
    # cancelled or failed still counts in the next release.
    added = []
    if earlier:
        since = PREFIX + text(earlier[-1])
        status = subprocess.run(
            [
                "git",
                "diff",
                "--name-status",
                "--no-renames",
                since,
                "HEAD",
                "--",
                "changelog.d/",
            ],
            check=True,
            capture_output=True,
            text=True,
        ).stdout.splitlines()
        for line in status:
            code, path = line.split("\t", 1)
            if path == "changelog.d/README.md":
                continue
            if code != "A":
                fail(
                    f"{path} was changed or deleted since {since}; a fragment is added once and kept"
                )
            added.append(path)
    level, notes = "patch", []
    for path in sorted(added):
        first, _, body = Path(path).read_text(encoding="utf-8").partition("\n")
        found = re.fullmatch(r"bump:\s*(patch|minor|major)\s*", first)
        if found is None:
            fail(
                f"{path}'s first line must be 'bump: patch', 'bump: minor' or 'bump: major'"
            )
        level = max(level, found[1], key=LEVELS.index)
        notes.append(body.strip())

    if here:
        # A fresh run would rebuild the archives and wheels, and their bytes differ from the ones a
        # tagged release may already have published, attached or attested. Resume from the run that
        # tagged the commit instead.
        fail(
            f"HEAD already carries {PREFIX}{text(here[0])}, so a release of it has begun: resume it with "
            "'Re-run failed jobs' on the run that tagged it, which keeps its original artifacts. "
            "A new run or 'Re-run all jobs' rebuilds different bytes and cannot complete it"
        )
    else:
        last = earlier[-1]
        if CHECKS:
            require_projects()
        held = published_versions() if CHECKS else []
        major, minor, patch = max(last, held[-1] if held else last)
        version = {
            "major": (major + 1, 0, 0),
            "minor": (major, minor + 1, 0),
            "patch": (major, minor, patch + 1),
        }[level]
        if git("tag", "--list", PREFIX + text(version)):
            fail(f"{PREFIX}{text(version)} already exists at another commit")
        if CHECKS:
            for label, url in registry_urls(text(version)):
                if ask(url)[0] != 404:
                    fail(f"{label} already has {text(version)}")
    version_text = text(version)

    sha = git("rev-parse", "HEAD")[0]
    body = (
        "\n\n".join(notes) or f"A patch release of {sha}, with no changelog fragment."
    )
    notes_path.write_text(f"{body}\n", encoding="utf-8")
    print(f"{level} increment: {PREFIX}{version_text} at {sha}", file=sys.stderr)
    print(f"version={version_text}")
    print(f"tag={PREFIX}{version_text}")


if __name__ == "__main__":
    main()
