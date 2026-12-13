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
	for _, tc := range []struct {
		topic string
		key   string
		want  error
	}{
		{"events", string([]byte{0xff}), dostoevsky.ErrInvalid},
		{"unknown", string([]byte{0xff}), dostoevsky.ErrInvalid},
		{"events", string(make([]byte, 4097)), dostoevsky.ErrLimit},
		{"unknown", string(make([]byte, 4097)), dostoevsky.ErrInvalid},
	} {
		_, err = node.Publish(context.Background(), tc.topic, dostoevsky.Message{Key: tc.key})
		if !errors.Is(err, tc.want) {
			panic("Go validation-order case returned the wrong error")
		}
	}
}
