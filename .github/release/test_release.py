"""Tests of plan.py and stamp.py: python3 .github/release/test_release.py (standard library only)."""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
PLAN = HERE / "plan.py"
STAMP = HERE / "stamp.py"
ENV = {
    **os.environ,
    "REGISTRY_CHECKS": "none",
    "GIT_CONFIG_GLOBAL": "/dev/null",
    "GIT_CONFIG_SYSTEM": "/dev/null",
}


class Repo:
    def __init__(self, directory):
        self.path = Path(directory)
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.email", "release@example.invalid")
        self.git("config", "user.name", "release")
        (self.path / "changelog.d").mkdir()
        (self.path / "changelog.d" / "README.md").write_text("readme\n")
        self.commit("first")
        self.git("tag", "v0.5.0")

    def git(self, *args):
        return subprocess.run(
            ["git", *args],
            cwd=self.path,
            check=True,
            capture_output=True,
            text=True,
            env=ENV,
        ).stdout

    def commit(self, message):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)

    def fragment(self, name, text):
        (self.path / "changelog.d" / name).write_text(text)
        self.commit(name)

    def plan(self):
        return subprocess.run(
            ["python3", str(PLAN), "notes.md"],
            cwd=self.path,
            capture_output=True,
            text=True,
            env=ENV,
        )


class PlanTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.repo = Repo(self.directory.name)

    def tearDown(self):
        self.directory.cleanup()

    def test_no_fragment_is_a_patch(self):
        (self.repo.path / "x").write_text("x")
        self.repo.commit("work")
        done = self.repo.plan()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("version=0.5.1", done.stdout)
        self.assertIn("tag=v0.5.1", done.stdout)

    def test_highest_bump_wins_and_notes_are_kept(self):
        self.repo.fragment("a.md", "bump: minor\nAdds a thing.\n")
        self.repo.fragment("b.md", "bump: patch\nFixes a thing.\n")
        done = self.repo.plan()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("version=0.6.0", done.stdout)
        notes = (self.repo.path / "notes.md").read_text()
        self.assertIn("Adds a thing.", notes)
        self.assertIn("Fixes a thing.", notes)

    def test_major_bump(self):
        self.repo.fragment("a.md", "bump: major\nBreaks.\n")
        self.assertIn("version=1.0.0", self.repo.plan().stdout)

    def test_bad_first_line_fails(self):
        self.repo.fragment("a.md", "bump: huge\nx\n")
        done = self.repo.plan()
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("first line", done.stderr)

    def test_changed_fragment_since_the_tag_fails(self):
        self.repo.fragment("a.md", "bump: minor\nx\n")
        self.repo.git("tag", "v0.6.0")
        (self.repo.path / "changelog.d" / "a.md").write_text("bump: major\nx\n")
        self.repo.commit("edit a fragment that a release has counted")
        done = self.repo.plan()
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("changed or deleted", done.stderr)

    def test_a_fragment_older_than_the_last_tag_is_not_counted_again(self):
        self.repo.fragment("a.md", "bump: minor\nx\n")
        self.repo.git("tag", "v0.6.0")
        (self.repo.path / "y").write_text("y")
        self.repo.commit("work after the release")
        done = self.repo.plan()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("version=0.6.1", done.stdout)

    def test_a_rerun_reuses_its_tag(self):
        self.repo.fragment("a.md", "bump: minor\nx\n")
        self.repo.git("tag", "v0.6.0")
        done = self.repo.plan()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("version=0.6.0", done.stdout)

    def test_no_tag_fails(self):
        self.repo.git("tag", "-d", "v0.5.0")
        self.assertNotEqual(self.repo.plan().returncode, 0)


class StampTest(unittest.TestCase):
    def test_refuses_a_version_that_is_not_plain(self):
        for bad in ("1.2", "v1.2.3", "1.2.3-rc1", ""):
            done = subprocess.run(
                ["python3", str(STAMP), bad], capture_output=True, text=True
            )
            self.assertNotEqual(done.returncode, 0, bad)

    def test_stops_on_a_tree_without_the_manifests(self):
        with tempfile.TemporaryDirectory() as directory:
            done = subprocess.run(
                ["python3", str(STAMP), "1.2.3", directory],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(done.returncode, 0)


if __name__ == "__main__":
    unittest.main()
