package dostoevsky

import (
	"bytes"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"testing"
)

func TestStampVectors(t *testing.T) {
	data, err := os.ReadFile("contracts/v1/stamp/vectors.json")
	if err != nil {
		t.Fatal(err)
	}
	var v struct {
		Good []struct {
			Format                 uint32
			Engine, Version, Bytes string
		}
		Bad []struct{ Name, Bytes string }
	}
	if err := json.Unmarshal(data, &v); err != nil {
		t.Fatal(err)
	}
	if len(v.Good) == 0 || len(v.Bad) == 0 {
		t.Fatal("no vectors")
	}
	for _, c := range v.Good {
		want := stamp{c.Format, c.Engine, c.Version}
		got, err := parseStamp([]byte(c.Bytes))
		if err != nil || got != want {
			t.Errorf("%q: %v, %v", c.Bytes, got, err)
		}
		if s := string(want.encode()); s != c.Bytes {
			t.Errorf("wrote %q for %q", s, c.Bytes)
		}
	}
	for _, c := range v.Bad {
		if got, err := parseStamp([]byte(c.Bytes)); err == nil {
			t.Errorf("%s: read as %v", c.Name, got)
		}
	}
}

func TestStampIsWrittenOnceAndAWrongOneIsLeftAlone(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, stampName)
	if err := writeStamp(dir); err != nil {
		t.Fatal(err)
	}
	first, err := os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	if err := writeStamp(dir); err != nil {
		t.Fatal(err)
	}
	second, err := os.Stat(path)
	if err != nil || !os.SameFile(first, second) || first.Size() > longestStamp {
		t.Fatalf("the same stamp was written again: %v", err)
	}
	newer := stamp{storeFormat + 1, "rust", "9.9.9"}.encode()
	for _, planted := range [][]byte{newer, []byte("DOSTSTAMP 1\nformat 1\n"), bytes.Repeat([]byte("x"), longestStamp+1)} {
		if err := os.WriteFile(path, planted, 0600); err != nil {
			t.Fatal(err)
		}
		if checkStamp(dir) == nil || writeStamp(dir) == nil {
			t.Fatalf("accepted %q", planted)
		}
		if left, err := os.ReadFile(path); err != nil || !bytes.Equal(left, planted) {
			t.Fatalf("changed %q: %v", planted, err)
		}
	}
	if _, _, err := readStamp(dir); !errors.Is(err, ErrCorruptLog) {
		t.Fatalf("an unreadable stamp: %v", err)
	}
}
