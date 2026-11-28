package dostoevsky

import (
	"bytes"
	"context"
	"encoding/json"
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

// At both ends of what JSON can write: a time is moved to UTC when its UTC year stays within 0 to 9999, and otherwise
// keeps its zone, so that it can still be served as JSON and rewritten by retention.
func TestARecordTimeAtTheEdgeOfTheYearRange(t *testing.T) {
	edges := []struct{ written, read string }{
		{"0000-01-01T00:00:00+01:00", "0000-01-01T00:00:00+01:00"},
		{"0000-01-01T01:00:00+01:00", "0000-01-01T00:00:00Z"},
		{"9999-12-31T22:59:59-01:00", "9999-12-31T23:59:59Z"},
		{"9999-12-31T23:00:00-01:00", "9999-12-31T23:00:00-01:00"},
	}
	dir, ctx, p := t.TempDir(), context.Background(), Partition{"events", 0}
	n, err := Open(dir, reopenConfig())
	if err != nil {
		t.Fatal(err)
	}
	// Offset 0 is there for retention to drop, so that it rewrites the others.
	stamps := []time.Time{time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC)}
	for _, edge := range edges {
		stamp, err := time.Parse(time.RFC3339, edge.written)
		if err != nil {
			t.Fatal(err)
		}
		stamps = append(stamps, stamp)
	}
	var frames []byte
	for offset, stamp := range stamps {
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
	if n, err = Open(dir, reopenConfig()); err != nil {
		t.Fatal(err)
	}
	defer n.Close()
	read := func() {
		t.Helper()
		for i, edge := range edges {
			r, err := n.Read(ctx, p, int64(i+1), false)
			if err != nil {
				t.Fatal(err)
			}
			if got := r.Time.Format(time.RFC3339Nano); got != edge.read {
				t.Fatalf("%s read as %s, want %s", edge.written, got, edge.read)
			}
			if _, err = json.Marshal(r); err != nil {
				t.Fatalf("%s cannot be served: %v", edge.written, err)
			}
		}
	}
	read()
	if err = n.Retain(ctx, map[Partition]int64{p: 1}); err != nil {
		t.Fatal(err)
	}
	read()
	raw, err := os.ReadFile(filepath.Join(dir, "journal.v1"))
	if err != nil {
		t.Fatal(err)
	}
	for _, edge := range edges {
		if !bytes.Contains(raw, []byte(`"`+edge.read+`"`)) {
			t.Fatalf("the rewritten journal does not hold %s", edge.read)
		}
	}
}
