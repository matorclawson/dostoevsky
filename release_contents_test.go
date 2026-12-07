package dostoevsky_test

import (
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

// releaseSources is the top-level directories a source release has to hold. In a git checkout these are the ones with
// tracked files, so build output and other ignored or untracked directories do not count. Outside one (the extracted
// release itself, which may sit inside a checkout's ignored dist/) they are the directories that are there.
func releaseSources(t *testing.T) []string {
	t.Helper()
	here, err := filepath.Abs(".")
	if err == nil {
		here, err = filepath.EvalSymlinks(here)
	}
	if err != nil {
		t.Fatal(err)
	}
	var names []string
	add := func(name string) {
		if !strings.HasPrefix(name, ".") && !slices.Contains(names, name) {
			names = append(names, name)
		}
	}
	top, err := exec.Command("git", "rev-parse", "--show-toplevel").Output()
	if root, e := filepath.EvalSymlinks(strings.TrimSpace(string(top))); err == nil && e == nil && root == here {
		files, err := exec.Command("git", "ls-files", "-z").Output()
		if err != nil {
			t.Fatal(err)
		}
		for _, file := range strings.Split(string(files), "\x00") {
			if dir, _, nested := strings.Cut(file, "/"); nested {
				add(dir)
			}
		}
		return names
	}
	entries, err := os.ReadDir(".")
	if err != nil {
		t.Fatal(err)
	}
	for _, e := range entries {
		if e.IsDir() && e.Name() != "dist" {
			add(e.Name())
		}
	}
	return names
}

// The source release is built from an explicit list in scripts/release.sh. A directory left off it is missing from the
// tarball: its packages cannot be built there and links into it break. Every source directory must be listed.
func TestTheSourceReleaseCopiesEveryDirectory(t *testing.T) {
	script, err := os.ReadFile("scripts/release.sh")
	if err != nil {
		t.Fatal(err)
	}
	var listed []string
	for _, line := range strings.Split(string(script), "\n") {
		if fields := strings.Fields(line); len(fields) > 3 && fields[0] == "cp" && fields[1] == "-R" {
			listed = append(listed, fields[2:len(fields)-1]...)
		}
	}
	sources := releaseSources(t)
	if !slices.Contains(sources, "scripts") {
		t.Fatalf("the source directories were not found: %v", sources)
	}
	for _, name := range sources {
		if !slices.Contains(listed, name) {
			t.Errorf("scripts/release.sh does not copy %s/ into the source release (copies %v)", name, listed)
		}
	}
}

// scripts/release.sh copies contracts/ whole, so in a checkout it refuses to build while that directory holds anything
// git does not track, ignored files included.
func TestTheSourceReleaseRefusesWhatContractsDoesNotTrack(t *testing.T) {
	script, err := os.ReadFile("scripts/release.sh")
	if err != nil {
		t.Fatal(err)
	}
	dir := t.TempDir()
	write := func(name, content string) {
		t.Helper()
		path := filepath.Join(dir, name)
		if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(content), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	git := func(args ...string) {
		t.Helper()
		c := exec.Command("git", append([]string{"-c", "user.name=t", "-c", "user.email=t@example.invalid",
			"-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null"}, args...)...)
		c.Dir = dir
		if out, err := c.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v\n%s", args, err, out)
		}
	}
	// With "true" for Go the script stops at its Go version check, which comes after the check under test.
	release := func() string {
		t.Helper()
		c := exec.Command("sh", "scripts/release.sh", "v0")
		c.Dir = dir
		c.Env = append(os.Environ(), "GO=true")
		out, err := c.CombinedOutput()
		if err == nil {
			t.Fatalf("the script did not stop:\n%s", out)
		}
		return string(out)
	}
	write("scripts/release.sh", string(script))
	write("contracts/v1/case.json", "{}\n")
	write(".gitignore", "__pycache__/\n")
	git("init", "-q")
	git("add", ".")
	git("commit", "-q", "-m", "tree")
	if out := release(); !strings.Contains(out, "release needs") {
		t.Fatalf("a clean tree was not let through to the version check:\n%s", out)
	}
	for _, name := range []string{"contracts/v1/__pycache__/run.pyc", "contracts/v1/notes.txt", "contracts/v1/case.json"} {
		write(name, "changed\n")
		if out := release(); !strings.Contains(out, "differs from what git tracks") || !strings.Contains(out, "contracts/v1/") {
			t.Fatalf("%s was not refused:\n%s", name, out)
		}
		git("checkout", "-q", "--", ".")
		git("clean", "-q", "-f", "-d", "-x")
	}
}
