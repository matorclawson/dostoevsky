package dostoevsky

import (
	"errors"
	"testing"
)

// faultyState has eight partitions, ids 1 to 8, each at offset 10 with eight groups, "a" to "h", at 2.
func faultyState(t *testing.T) *logState {
	t.Helper()
	s := newLogState()
	for pid := uint32(1); pid <= 8; pid++ {
		if err := s.define(pid, Partition{"events", int(pid)}); err != nil {
			t.Fatal(err)
		}
		ps := s.parts[pid]
		ps.next, ps.groups = 10, map[string]Position{}
		for g := 'a'; g <= 'h'; g++ {
			ps.groups[string(g)] = Position{Next: 2}
		}
	}
	return s
}

// A map is walked in a different order each time, so each check is repeated: with several faults present, one that
// follows the map would soon report a different one.
func reportsAlways(t *testing.T, check func() error, sentinel error, want string) {
	t.Helper()
	for range [100]int{} {
		err := check()
		if err == nil || err.Error() != want || sentinel != nil && !errors.Is(err, sentinel) {
			t.Fatalf("got %v, want %s", err, want)
		}
	}
}

func TestRetainReportsTheFirstFaultByIDThenGroup(t *testing.T) {
	s := faultyState(t)
	// Id 1 would pass its groups; every later floor is past the end.
	floors := map[uint32]int64{1: 5}
	for pid := uint32(2); pid <= 9; pid++ {
		floors[pid] = 11
	}
	reportsAlways(t, func() error { return s.retain(floors) }, errLogLagging,
		errLogLagging.Error()+`: group "a" is at 2, floor 5, partition id 1`)
	for pid := uint32(1); pid <= 8; pid++ {
		if s.parts[pid].base != 0 {
			t.Fatalf("a refused retention moved the floor of id %d", pid)
		}
	}
}

func TestEqualReportsTheFirstFaultByIDThenGroup(t *testing.T) {
	s, o := faultyState(t), faultyState(t)
	for pid := uint32(1); pid <= 8; pid++ {
		for g := range o.parts[pid].groups {
			o.parts[pid].groups[g] = Position{Next: 3}
		}
	}
	reportsAlways(t, func() error { return s.equal(o) }, nil, `group "a" of partition id 1 differs`)
}

func TestCheckpointFollowsReportsTheFirstFaultByIDThenGroup(t *testing.T) {
	s, o := faultyState(t), faultyState(t)
	// Id 1 raises its floor past every group; every later id has another next offset.
	o.parts[1].base = 5
	for pid := uint32(2); pid <= 8; pid++ {
		o.parts[pid].next = 11
	}
	reportsAlways(t, func() error { return s.checkpointFollows(o) }, errLogLagging,
		errLogLagging.Error()+`: floor of partition id 1 ({events 1}) raised to 5 past group "a" at 2`)

	// With no floor moved, only the groups differ.
	o = faultyState(t)
	for pid := uint32(1); pid <= 8; pid++ {
		for g := range o.parts[pid].groups {
			o.parts[pid].groups[g] = Position{Next: 3}
		}
	}
	reportsAlways(t, func() error { return s.checkpointFollows(o) }, nil, `group "a" of partition id 1 differs`)
}
