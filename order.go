package dostoevsky

import (
	"cmp"
	"slices"
	"strings"
)

// Go iterates a map in a random order. Whatever walks a map and writes what it finds takes its keys from here, so that
// equal states are written as equal bytes: partitions by topic, then number; groups by name. So does a check of the log
// state that can find several faults, so that it always reports the same one: the first by partition id, then group.

func comparePartitions(a, b Partition) int {
	if c := strings.Compare(a.Topic, b.Topic); c != 0 {
		return c
	}
	return cmp.Compare(a.Number, b.Number)
}

func partitionsInOrder[V any](m map[Partition]V) []Partition {
	keys := make([]Partition, 0, len(m))
	for p := range m {
		keys = append(keys, p)
	}
	slices.SortFunc(keys, comparePartitions)
	return keys
}

func groupsInOrder[V any](m map[string]V) []string {
	keys := make([]string, 0, len(m))
	for g := range m {
		keys = append(keys, g)
	}
	slices.Sort(keys)
	return keys
}

func idsInOrder[V any](m map[uint32]V) []uint32 {
	keys := make([]uint32, 0, len(m))
	for id := range m {
		keys = append(keys, id)
	}
	slices.Sort(keys)
	return keys
}
