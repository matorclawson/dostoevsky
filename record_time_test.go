package dostoevsky

import (
	"bytes"
	"context"
	"os"
	"path/filepath"
	"testing"
	"time"
)

// The engine stamps records in UTC. A journal written by something else may carry another zone; what is read from it,
// and what retention writes back, says the same instant in UTC.
func TestARecordTimeInAnotherZoneIsReadAndRewrittenInUTC(t *testing.T) {
	dir, ctx, p := t.TempDir(), context.Background(), Partition{"events", 0}
	n, err := Open(dir, reopenConfig())
	if err != nil {
		t.Fatal(err)
	}
	stamp := time.Date(2026, 1, 2, 5, 4, 5, 6, time.FixedZone("", 2*60*60))
	var frames []byte
	for offset := range []int{0, 1} {
		record := &Record{Partition: p, Message: Message{Value: []byte("v")}, Offset: int64(offset), Time: stamp}
		if frames, err = appendEncodedFrame(frames, entry{Record: record}, 1<<30); err != nil {
			t.Fatal(err)
		}
	}
	if err = n.j.writeFrames(frames); err != nil {
		t.Fatal(err)
	}
	if err = n.Close(); err != nil {
		t.Fatal(err)
	}
	journal := filepath.Join(dir, "journal.v1")
	zoned := func() int {
		raw, err := os.ReadFile(journal)
		if err != nil {
			t.Fatal(err)
		}
		return bytes.Count(raw, []byte("+02:00"))
	}
	if got := zoned(); got != 2 {
		t.Fatalf("the journal holds %d zoned times before it is read, want 2", got)
	}

	if n, err = Open(dir, reopenConfig()); err != nil {
		t.Fatal(err)
	}
	defer n.Close()
	read := func() {
		t.Helper()
		r, err := n.Read(ctx, p, 1, false)
		if err != nil {
			t.Fatal(err)
		}
		if got, want := r.Time.Format(time.RFC3339Nano), "2026-01-02T03:04:05.000000006Z"; got != want {
			t.Fatalf("time read: %s, want %s", got, want)
		}
	}
	read()
	if err = n.Retain(ctx, map[Partition]int64{p: 1}); err != nil {
		t.Fatal(err)
	}
	if got := zoned(); got != 0 {
		t.Fatalf("retention wrote %d zoned times back", got)
	}
	read()
}
