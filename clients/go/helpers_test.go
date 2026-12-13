package dostoevsky

import (
	"context"
	"errors"
	"testing"
)

func TestNotifications(t *testing.T) {
	n := NewNotifications[string](2)
	a, release, e := n.Subscribe("s")
	if e != nil {
		t.Fatal(e)
	}
	b, done, e := n.Subscribe("s")
	if e != nil || a != b {
		t.Fatal("expected shared channel")
	}
	if _, _, e = n.Subscribe("other"); e != ErrLimit {
		t.Fatal(e)
	}
	n.Signal("other")
	select {
	case <-a:
		t.Fatal("wrong key")
	default:
	}
	n.Signal("s")
	n.Signal("s")
	select {
	case <-b:
	default:
		t.Fatal("lost notification")
	}
	done()
	done()
	c, finish, e := n.Subscribe("s")
	if e != nil || c == a {
		t.Fatal("stale channel")
	}
	release()
	finish()
	if len(n.listenersByKey) != 0 {
		t.Fatal("idle entry retained")
	}
}

type scriptedReader struct {
	pages  []Page
	starts []int64
}

func (r *scriptedReader) ReadBatch(_ context.Context, _ Partition, start int64, _ Limits, wait bool) (Page, error) {
	if !wait {
		panic("expected waiting read")
	}
	r.starts = append(r.starts, start)
	p := r.pages[0]
	r.pages = r.pages[1:]
	return p, nil
}
func TestConsumePagesAdvancesAndPropagates(t *testing.T) {
	stop := errors.New("stop")
	r := &scriptedReader{pages: []Page{{Records: []Record{{Offset: 2}}, Next: 5}, {Records: []Record{{Offset: 5}}, Next: 6}}}
	err := ConsumePages(context.Background(), r, Partition{Topic: "orders"}, 2, Limits{Records: 1, Bytes: 10}, func(_ context.Context, start int64, page Page) error {
		if start == 5 {
			return stop
		}
		if start != 2 || page.Next != 5 {
			t.Fatal(start, page)
		}
		return nil
	})
	if err != stop || len(r.starts) != 2 || r.starts[1] != 5 {
		t.Fatal(err, r.starts)
	}
}
func TestConsumePagesRejectsNonProgressAndHonoursCancellation(t *testing.T) {
	r := &scriptedReader{pages: []Page{{Records: []Record{{}}, Next: 1}}}
	if err := ConsumePages(context.Background(), r, Partition{}, 1, Limits{}, func(context.Context, int64, Page) error { t.Fatal("applied invalid page"); return nil }); err != ErrInvalid {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if err := ConsumePages(ctx, &scriptedReader{}, Partition{}, 0, Limits{}, nil); err != context.Canceled {
		t.Fatal(err)
	}
}
