//go:build ignore

// Writes a journal with the Go engine, and what the Go engine reads back from it, for tests/go_journal.rs:
//
//	go run go_journal_vectors.go DIR > go-journal-go.txt
//	cp DIR/journal.v1 go-journal.v1
//
// DIR must not exist. Run it in a checkout of commit 6f35c74be497 (the Go engine, before the port). Record times are
// the writer's clock, so a new run gives a new pair of files; replace both together.
package main

import (
	"context"
	"fmt"
	"os"
	"strings"

	d "github.com/rodriveracom/dostoevsky"
)

func must(err error) {
	if err != nil {
		panic(err)
	}
}

func main() {
	ctx := context.Background()
	n, err := d.Open(os.Args[1], d.Config{Node: "a", Nodes: []string{"a"}, Topics: map[string]int{"events": 1}})
	must(err)
	p := d.Partition{Topic: "events", Number: 0}
	publish := func(i int) {
		// Keys with characters Go's JSON encoder escapes, and one outside ASCII.
		_, err := n.Publish(ctx, p.Topic, d.Message{
			Key:   fmt.Sprintf("k<&>é%d", i%3),
			ID:    fmt.Sprintf("id-%d", i),
			Value: []byte(strings.Repeat("v", i%5) + fmt.Sprint(i)),
		})
		must(err)
	}
	for i := 0; i < 30; i++ {
		publish(i)
	}
	for i := 0; i < 10; i++ {
		must(n.Commit(ctx, p, "g", int64(i), []byte(fmt.Sprintf(`{"i":%d}`, i))))
	}
	must(n.CommitBatch(ctx, p, "g", 10, 15, []byte(`{"i":14}`)))
	must(n.Retain(ctx, map[d.Partition]int64{p: 5}))
	for i := 30; i < 35; i++ {
		publish(i)
	}
	pos, err := n.Position(ctx, p, "g")
	must(err)
	fmt.Printf("pos %d %x\n", pos.Next, pos.State)
	for offset := int64(5); offset < 35; offset++ {
		r, err := n.Read(ctx, p, offset, false)
		must(err)
		fmt.Printf("rec %d %d %x %x %x\n", r.Offset, r.Time.UnixNano(), r.Key, r.ID, r.Value)
	}
	must(n.Close())
}
