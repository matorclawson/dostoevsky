package dostoevsky

import (
	"errors"
	"testing"
)

// A checkpoint can lack an id that the frames before it defined. When that id's partition is the zero Partition, the
// missing definition compares equal to it, and the comparison once went on to read a part that is not there.
func TestACheckpointWithoutAnIDOfTheZeroPartitionIsRefused(t *testing.T) {
	before, described := newLogState(), newLogState()
	if err := before.define(1, Partition{}); err != nil {
		t.Fatal(err)
	}
	if err := described.define(2, Partition{"events", 0}); err != nil {
		t.Fatal(err)
	}
	replayer := newReplayer3(before)
	err := replayer.adopt(described.snapshot(1, 1))
	want := errCheckpointInvalid.Error() + ": a checkpoint disagrees with the frames before it: partition id 1 ({ 0}) is not in the checkpoint"
	if !errors.Is(err, errCheckpointInvalid) || err.Error() != want {
		t.Fatalf("adopt: %v, want %s", err, want)
	}
}
