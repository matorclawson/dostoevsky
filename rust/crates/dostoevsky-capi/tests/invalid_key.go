// Verify Go's publish validation order for the raw input exercised by the C test.
package main

import (
	"context"
	"errors"
	"os"

	dostoevsky "github.com/rodriveracom/dostoevsky"
)

func main() {
	dir, err := os.MkdirTemp("", "dost-capi-go-order-")
	if err != nil {
		panic(err)
	}
	defer os.RemoveAll(dir)
	node, err := dostoevsky.Open(dir, dostoevsky.Config{Node: "a", Nodes: []string{"a"}, Topics: map[string]int{"events": 1}})
	if err != nil {
		panic(err)
	}
	defer node.Close()
	raw := make([]byte, 4097)
	for i := range raw {
		raw[i] = 0xff
	}
	_, err = node.Publish(context.Background(), "events", dostoevsky.Message{Key: string(raw)})
	if !errors.Is(err, dostoevsky.ErrLimit) {
		panic("Go must report limit before invalid UTF-8")
	}
	_, err = node.Publish(context.Background(), "unknown", dostoevsky.Message{Key: string(raw)})
	if !errors.Is(err, dostoevsky.ErrInvalid) {
		panic("Go must reject the topic before size")
	}
}
