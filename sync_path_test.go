package dostoevsky

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

// linkedStore returns a data directory spelled with ".." after a symbolic link, and the
// directory its files are made in. The directory the system would reach by the spelling,
// other/store, does not exist, so opening it for a sync fails.
func linkedStore(t *testing.T) (spelled, cleaned string) {
	t.Helper()
	base := t.TempDir()
	if err := os.MkdirAll(filepath.Join(base, "other", "sub"), 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(filepath.Join(base, "other", "sub"), filepath.Join(base, "link")); err != nil {
		t.Fatal(err)
	}
	// Not filepath.Join, which would clean the spelling away.
	spelled = base + "/link/../store"
	t.Cleanup(func() {
		if _, err := os.Lstat(filepath.Join(base, "other", "store")); !os.IsNotExist(err) {
			t.Error("other/store was touched:", err)
		}
	})
	return spelled, filepath.Join(base, "store")
}

// recordSyncs returns the directories given to syncDir from here to the end of the test.
func recordSyncs(t *testing.T) *[]string {
	var synced []string
	original := syncDir
	syncDir = func(path string) error { synced = append(synced, path); return original(path) }
	t.Cleanup(func() { syncDir = original })
	return &synced
}

func TestSyncsTheDirectoryWritten(t *testing.T) {
	cfg := Config{Node: "a", Nodes: []string{"a"}, Topics: map[string]int{"t": 1}}
	for name, open := range map[string]func(string) (func() error, error){
		"journal": func(dir string) (func() error, error) {
			n, err := Open(dir, cfg)
			if err != nil {
				return nil, err
			}
			return n.Close, nil
		},
		"segmented": func(dir string) (func() error, error) {
			n, err := OpenSegmented(dir, cfg)
			if err != nil {
				return nil, err
			}
			return n.Close, nil
		},
		"workflow": func(dir string) (func() error, error) {
			l, err := OpenWorkflowLog(dir)
			if err != nil {
				return nil, err
			}
			return l.Close, nil
		},
	} {
		t.Run(name, func(t *testing.T) {
			spelled, cleaned := linkedStore(t)
			synced := recordSyncs(t)
			closeStore, err := open(spelled)
			if err != nil {
				t.Fatal(err)
			}
			if err := closeStore(); err != nil {
				t.Fatal(err)
			}
			if slices.Contains(*synced, spelled) {
				t.Error("synced the spelled path:", *synced)
			}
			if name != "journal" && !slices.Contains(*synced, cleaned) {
				t.Error("the data directory was not synced:", *synced)
			}
		})
	}
}

func TestCopyDurablySyncsTheDirectoryWritten(t *testing.T) {
	spelled, cleaned := linkedStore(t)
	if err := os.Mkdir(cleaned, 0700); err != nil {
		t.Fatal(err)
	}
	if err := copyDurably(spelled, filepath.Join(spelled, "copy"), strings.NewReader("removed bytes")); err != nil {
		t.Fatal(err)
	}
	if b, err := os.ReadFile(filepath.Join(cleaned, "copy")); err != nil || string(b) != "removed bytes" {
		t.Fatal(string(b), err)
	}
}

func TestClearAbandonedInitSyncsTheDirectoryWritten(t *testing.T) {
	spelled, cleaned := linkedStore(t)
	if err := os.MkdirAll(filepath.Join(cleaned, "segments"), 0700); err != nil {
		t.Fatal(err)
	}
	marker, err := os.Create(filepath.Join(cleaned, "journal.v1"))
	if err != nil {
		t.Fatal(err)
	}
	defer marker.Close()
	synced := recordSyncs(t)
	if err := clearAbandonedInit(marker, spelled, filepath.Join(spelled, "segments")); err != nil {
		t.Fatal(err)
	}
	if want := []string{filepath.Join(cleaned, "segments"), cleaned}; !slices.Equal(*synced, want) {
		t.Fatal(*synced, "want", want)
	}
}

func TestSyncPathLeavesTheEmptyPath(t *testing.T) {
	if got := syncPath(""); got != "" {
		t.Fatalf("%q", got)
	}
}
