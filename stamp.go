package dostoevsky

import (
	"bytes"
	"errors"
	"fmt"
	"hash/crc32"
	"strconv"
	"strings"
)

// stamp is what the STAMP file of a store directory says: the store's format, and the last writer that knew the stamp.
// The bytes are defined in contracts/v1/stamp.
type stamp struct {
	format          uint32
	engine, version string
}

var errStamp = errors.New("the STAMP file is not one this version can read")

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
