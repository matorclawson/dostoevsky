package dostoevsky

import (
	"bytes"
	_ "embed"
	"errors"
	"fmt"
	"hash/crc32"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"strconv"
	"strings"
)

// stamp is what the STAMP file of a store directory says: the store's format, and the last writer that knew the stamp.
// The bytes are defined in contracts/v1/stamp.
type stamp struct {
	format          uint32
	engine, version string
}

const (
	stampName    = "STAMP"
	stampStaging = ".STAMP.tmp"
	// storeFormat is the format this version writes, and the newest it reads. Format 1 is everything a store holds.
	storeFormat = 1
	// longestStamp: the largest format number beside a version of 32 bytes.
	longestStamp = 12 + 18 + 45 + 16
)

//go:embed VERSION
var release string

var errStamp = fmt.Errorf("%w: the STAMP file is not one this version can read", ErrCorruptLog)

func versionText(s string) bool {
	return len(s) >= 1 && len(s) <= 32 && strings.Trim(s, "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz.+-") == ""
}

func (s stamp) encode() []byte {
	body := fmt.Appendf(nil, "DOSTSTAMP 1\nformat %d\nwriter %s %s\n", s.format, s.engine, s.version)
	return fmt.Appendf(body, "crc32c %08x\n", crc32.Checksum(body, crc32.MakeTable(crc32.Castagnoli)))
}

// parseStamp accepts exactly the bytes encode writes.
func parseStamp(b []byte) (stamp, error) {
	lines := strings.Split(string(b), "\n")
	if len(lines) != 5 {
		return stamp{}, errStamp
	}
	number, ok1 := strings.CutPrefix(lines[1], "format ")
	writer, ok2 := strings.CutPrefix(lines[2], "writer ")
	engine, version, ok3 := strings.Cut(writer, " ")
	n, err := strconv.ParseUint(number, 10, 32)
	if !ok1 || !ok2 || !ok3 || err != nil || n == 0 || (engine != "go" && engine != "rust") || !versionText(version) {
		return stamp{}, errStamp
	}
	s := stamp{uint32(n), engine, version}
	// The magic, the number's spelling, the checksum and the end are all settled by writing it again.
	if !bytes.Equal(s.encode(), b) {
		return stamp{}, errStamp
	}
	return s, nil
}

// readStamp returns the stamp of the store in dir, and whether it has one.
func readStamp(dir string) (stamp, bool, error) {
	path := filepath.Join(dir, stampName)
	f, err := os.Open(path)
	if errors.Is(err, fs.ErrNotExist) {
		return stamp{}, false, nil
	}
	if err != nil {
		return stamp{}, false, err
	}
	defer f.Close()
	b, err := io.ReadAll(io.LimitReader(f, longestStamp+1))
	if err != nil {
		return stamp{}, false, err
	}
	s, err := parseStamp(b)
	if err != nil {
		return stamp{}, false, fmt.Errorf("store stamp %s: %w", path, err)
	}
	return s, true, nil
}

// checkStamp refuses a store whose stamp cannot be read or names a newer format. A store without one is in format 1.
// It changes nothing.
func checkStamp(dir string) error {
	s, ok, err := readStamp(dir)
	if err == nil && ok && s.format > storeFormat {
		err = fmt.Errorf("store format %d in %s is newer than this version reads (%d): open it with the version that wrote it, or a newer one",
			s.format, dir, storeFormat)
	}
	return err
}

// writeStamp records this version as the store's last writer, unless the file already says so. The caller holds the
// store's lock, or owns the directory because nothing else knows it yet.
func writeStamp(dir string) error {
	if err := checkStamp(dir); err != nil {
		return err
	}
	want := stamp{storeFormat, "go", strings.TrimSpace(release)}
	if !versionText(want.version) {
		return fmt.Errorf("the version %q cannot be written in a stamp", want.version)
	}
	if have, ok, err := readStamp(dir); err != nil || (ok && have == want) {
		return err
	}
	tmp := filepath.Join(dir, stampStaging)
	f, err := os.OpenFile(tmp, os.O_CREATE|os.O_TRUNC|os.O_WRONLY, 0600)
	if err != nil {
		return err
	}
	if _, err = f.Write(want.encode()); err == nil {
		err = f.Sync()
	}
	if err = errors.Join(err, f.Close()); err != nil {
		return err
	}
	if err = os.Rename(tmp, filepath.Join(dir, stampName)); err != nil {
		return err
	}
	return syncDir(syncPath(dir))
}
