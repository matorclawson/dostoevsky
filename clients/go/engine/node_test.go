//go:build cgo && dost_native

package engine

import (
	"errors"
	dost "github.com/rodriveracom/dostoevsky/clients/go"
	"testing"
)

func TestLifecycle(t *testing.T) {
	config := dost.Config{Node: "a", Nodes: []string{"a"}, Topics: map[string]int{"orders": 1}}
	n, err := Open(t.TempDir(), config)
	if err != nil {
		t.Fatal(err)
	}
	if err := n.Close(); err != nil {
		t.Fatal(err)
	}
	if err := n.Close(); !errors.Is(err, dost.ErrClosed) {
		t.Fatalf("second close: %v", err)
	}
}
func TestRejectsMultiNode(t *testing.T) {
	_, err := Open(t.TempDir(), dost.Config{Node: "a", Nodes: []string{"a", "b"}})
	if !errors.Is(err, dost.ErrInvalid) {
		t.Fatal(err)
	}
}
func TestOpenError(t *testing.T) {
	_, err := Open(t.TempDir(), dost.Config{Node: "a", Topics: map[string]int{"invalid name": 1}})
	if !errors.Is(err, dost.ErrInvalid) {
		t.Fatalf("open error: %v", err)
	}
}
