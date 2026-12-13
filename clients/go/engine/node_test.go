//go:build cgo && dost_native

package engine

import (
	"context"
	"errors"
	dost "github.com/rodriveracom/dostoevsky/clients/go"
	"testing"
	"time"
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
	if err := n.Close(); err != nil {
		t.Fatalf("second close: %v", err)
	}
}
func TestRejectsMultiNode(t *testing.T) {
	_, err := Open(t.TempDir(), dost.Config{Node: "a", Nodes: []string{"a", "b"}})
	if !errors.Is(err, dost.ErrInvalid) {
		t.Fatal(err)
	}
}
func TestOpenRequiresMatchingSingleNode(t *testing.T) {
	for _, nodes := range [][]string{nil, {}, {"b"}, {"a", "b"}} {
		n, err := Open(t.TempDir(), dost.Config{Node: "a", Nodes: nodes, Topics: map[string]int{"orders": 1}})
		if n != nil {
			n.Close()
		}
		if !errors.Is(err, dost.ErrInvalid) {
			t.Fatalf("nodes %v: %v", nodes, err)
		}
	}
}

func TestOpenError(t *testing.T) {
	_, err := Open(t.TempDir(), dost.Config{Node: "a", Nodes: []string{"a"}, Topics: map[string]int{"invalid name": 1}})
	if !errors.Is(err, dost.ErrInvalid) {
		t.Fatalf("open error: %v", err)
	}
}

func TestPublishReadAndCancellation(t *testing.T) {
	n, err := Open(t.TempDir(), dost.Config{Node: "a", Nodes: []string{"a"}, Topics: map[string]int{"orders": 1}})
	if err != nil {
		t.Fatal(err)
	}
	defer n.Close()
	ctx := context.Background()
	for i, value := range [][]byte{nil, {}} {
		got, err := n.Publish(ctx, "orders", dost.Message{Key: "k", Value: value})
		if err != nil {
			t.Fatal(err)
		}
		if got.Offset != int64(i) || (got.Value == nil) != (value == nil) {
			t.Fatalf("published: %#v", got)
		}
		read, err := n.Read(ctx, dost.Partition{Topic: "orders"}, int64(i), false)
		if err != nil || (read.Value == nil) != (value == nil) {
			t.Fatalf("read: %#v %v", read, err)
		}
	}
	if _, err := n.Read(ctx, dost.Partition{Topic: "orders"}, 2, false); !errors.Is(err, dost.ErrEmpty) {
		t.Fatal(err)
	}
	cancelled, cancel := context.WithTimeout(ctx, 30*time.Millisecond)
	defer cancel()
	if _, err := n.Read(cancelled, dost.Partition{Topic: "orders"}, 2, true); !errors.Is(err, context.DeadlineExceeded) {
		t.Fatal(err)
	}
}

func TestBatchAndCheckpoints(t *testing.T) {
	n, err := Open(t.TempDir(), dost.Config{Node: "a", Nodes: []string{"a"}, Topics: map[string]int{"orders": 1}})
	if err != nil {
		t.Fatal(err)
	}
	defer n.Close()
	ctx := context.Background()
	p := dost.Partition{Topic: "orders"}
	for _, value := range []string{"one", "two"} {
		if _, err := n.Publish(ctx, "orders", dost.Message{Value: []byte(value)}); err != nil {
			t.Fatal(err)
		}
	}
	page, err := n.ReadBatch(ctx, p, 0, dost.Limits{Records: 2, Bytes: 100}, false)
	if err != nil || page.Next != 2 || len(page.Records) != 2 || string(page.Records[0].Value) != "one" {
		t.Fatalf("page %#v %v", page, err)
	}
	if err := n.CommitBatch(ctx, p, "group", 0, 2, []byte("state")); err != nil {
		t.Fatal(err)
	}
	if err := n.CommitBatch(ctx, p, "group", 0, 2, nil); !errors.Is(err, dost.ErrConflict) {
		t.Fatal(err)
	}
	pos, err := n.Position(ctx, p, "group")
	if err != nil || pos.Next != 2 || string(pos.State) != "state" {
		t.Fatalf("position %#v %v", pos, err)
	}
	if string(page.Records[1].Value) != "two" {
		t.Fatal("page data lost after free")
	}
}

func TestRetainExpiresRecords(t *testing.T) {
	n, err := Open(t.TempDir(), dost.Config{Node: "a", Nodes: []string{"a"}, Topics: map[string]int{"orders": 1}})
	if err != nil {
		t.Fatal(err)
	}
	defer n.Close()
	ctx := context.Background()
	p := dost.Partition{Topic: "orders"}
	for _, v := range []string{"one", "two"} {
		if _, err := n.Publish(ctx, "orders", dost.Message{Value: []byte(v)}); err != nil {
			t.Fatal(err)
		}
	}
	if err := n.Retain(ctx, map[dost.Partition]int64{p: 1}); err != nil {
		t.Fatal(err)
	}
	if _, err := n.Read(ctx, p, 0, false); !errors.Is(err, dost.ErrExpired) {
		t.Fatal(err)
	}
	r, err := n.Read(ctx, p, 1, false)
	if err != nil || string(r.Value) != "two" {
		t.Fatal(r, err)
	}
}

func TestCheckpointNilAndEmpty(t *testing.T) {
	n, err := Open(t.TempDir(), dost.Config{Node: "a", Nodes: []string{"a"}, Topics: map[string]int{"orders": 1}})
	if err != nil {
		t.Fatal(err)
	}
	defer n.Close()
	p := dost.Partition{Topic: "orders"}
	if _, err := n.Publish(context.Background(), "orders", dost.Message{Value: []byte("record")}); err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct {
		group string
		state []byte
	}{{"nil", nil}, {"empty", []byte{}}} {
		if err := n.Commit(context.Background(), p, tc.group, 0, tc.state); err != nil {
			t.Fatal(err)
		}
		pos, err := n.Position(context.Background(), p, tc.group)
		if err != nil || (pos.State == nil) != (tc.state == nil) || len(pos.State) != 0 {
			t.Fatalf("%s: %#v, %v", tc.group, pos, err)
		}
	}
}

func TestConcurrentCloseReadAndCancel(t *testing.T) {
	for i := 0; i < 20; i++ {
		n, err := Open(t.TempDir(), dost.Config{Node: "a", Nodes: []string{"a"}, Topics: map[string]int{"orders": 1}})
		if err != nil {
			t.Fatal(err)
		}
		ctx, cancel := context.WithCancel(context.Background())
		started, done := make(chan struct{}), make(chan error, 1)
		go func() {
			close(started)
			_, err := n.Read(ctx, dost.Partition{Topic: "orders"}, 0, true)
			done <- err
		}()
		<-started
		closed := make(chan error, 1)
		go func() { closed <- n.Close() }()
		cancel()
		select {
		case err := <-done:
			if !errors.Is(err, context.Canceled) && !errors.Is(err, dost.ErrClosed) {
				t.Fatalf("read: %v", err)
			}
		case <-time.After(5 * time.Second):
			t.Fatal("read did not finish")
		}
		select {
		case err := <-closed:
			if err != nil {
				t.Fatalf("close: %v", err)
			}
		case <-time.After(5 * time.Second):
			t.Fatal("close did not finish")
		}
	}
}

func TestInvalidArgumentsAndCanceledContext(t *testing.T) {
	n, err := Open(t.TempDir(), dost.Config{Node: "a", Nodes: []string{"a"}, Topics: map[string]int{"orders": 1}})
	if err != nil {
		t.Fatal(err)
	}
	defer n.Close()
	ctx := context.Background()
	if _, err := n.Publish(ctx, "\xff", dost.Message{}); !errors.Is(err, dost.ErrInvalid) {
		t.Fatalf("invalid UTF-8 topic: %v", err)
	}
	if _, err := n.Publish(ctx, "orders", dost.Message{Key: "\xff"}); !errors.Is(err, dost.ErrInvalid) {
		t.Fatalf("invalid UTF-8 key: %v", err)
	}
	canceled, cancel := context.WithCancel(ctx)
	cancel()
	if _, err := n.Read(canceled, dost.Partition{Topic: "orders"}, 0, true); !errors.Is(err, context.Canceled) {
		t.Fatalf("already canceled read: %v", err)
	}
	if _, err := n.Publish(ctx, "orders", dost.Message{Value: []byte("still open")}); err != nil {
		t.Fatalf("node after rejected calls: %v", err)
	}
}

func TestCloseUnblocksWaitingRead(t *testing.T) {
	n, err := Open(t.TempDir(), dost.Config{Node: "a", Nodes: []string{"a"}, Topics: map[string]int{"orders": 1}})
	if err != nil {
		t.Fatal(err)
	}
	entered := make(chan struct{})
	result := make(chan error, 1)
	go func() {
		close(entered)
		_, err := n.Read(context.Background(), dost.Partition{Topic: "orders"}, 0, true)
		result <- err
	}()
	<-entered
	// Give the read an opportunity to reach the native wait. A close before it
	// enters native code is also valid and must return a closed error.
	time.Sleep(30 * time.Millisecond)
	closed := make(chan error, 1)
	go func() { closed <- n.Close() }()
	select {
	case err := <-closed:
		if err != nil {
			t.Fatalf("close: %v", err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("close did not finish")
	}
	select {
	case err := <-result:
		if !errors.Is(err, dost.ErrClosed) {
			t.Fatalf("waiting read after close: %v", err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("waiting read did not finish after close")
	}
}

func TestCloseBeforeReadEntersNative(t *testing.T) {
	n, err := Open(t.TempDir(), dost.Config{Node: "a", Nodes: []string{"a"}, Topics: map[string]int{"orders": 1}})
	if err != nil {
		t.Fatal(err)
	}
	id, ctx, finish, err := n.begin(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	closed := make(chan error, 1)
	go func() { closed <- n.Close() }()
	<-ctx.Done()
	_, err = readHandle(ctx, id, dost.Partition{Topic: "orders"}, 0, false)
	if !errors.Is(err, dost.ErrClosed) {
		t.Fatalf("read after close: %v", err)
	}
	finish()
	if err := <-closed; err != nil {
		t.Fatal(err)
	}
}

func TestCloseDrainsMultipleRegisteredReads(t *testing.T) {
	n, err := Open(t.TempDir(), dost.Config{Node: "a", Nodes: []string{"a"}, Topics: map[string]int{"orders": 1}})
	if err != nil {
		t.Fatal(err)
	}
	const readers = 8
	results := make(chan error, readers)
	// Register each read before close, then release all of them into native code.
	release := make(chan struct{})
	for i := 0; i < readers; i++ {
		id, ctx, finish, err := n.begin(context.Background())
		if err != nil {
			t.Fatal(err)
		}
		go func() {
			defer finish()
			<-release
			_, err := readHandle(ctx, id, dost.Partition{Topic: "orders"}, 0, true)
			results <- err
		}()
	}
	close(release)
	closed := make(chan error, 1)
	go func() { closed <- n.Close() }()
	select {
	case err := <-closed:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("close did not drain registered reads")
	}
	for i := 0; i < readers; i++ {
		select {
		case err := <-results:
			if !errors.Is(err, dost.ErrClosed) {
				t.Fatalf("reader %d: %v", i, err)
			}
		case <-time.After(5 * time.Second):
			t.Fatal("reader did not finish")
		}
	}
	if _, err := n.Read(context.Background(), dost.Partition{Topic: "orders"}, 0, false); !errors.Is(err, dost.ErrClosed) {
		t.Fatalf("read after close: %v", err)
	}
}

func TestCallerCancellationCauseDoesNotChangeContextError(t *testing.T) {
	n, err := Open(t.TempDir(), dost.Config{Node: "a", Nodes: []string{"a"}, Topics: map[string]int{"orders": 1}})
	if err != nil {
		t.Fatal(err)
	}
	defer n.Close()
	ctx, cancel := context.WithCancelCause(context.Background())
	cause := errors.New("application detail")
	cancel(cause)
	_, err = n.Read(ctx, dost.Partition{Topic: "orders"}, 0, true)
	if !errors.Is(err, context.Canceled) || errors.Is(err, cause) {
		t.Fatalf("caller cancellation: %v", err)
	}
}

func TestCloseUnblocksWaitingBatch(t *testing.T) {
	n, err := Open(t.TempDir(), dost.Config{Node: "a", Nodes: []string{"a"}, Topics: map[string]int{"orders": 1}})
	if err != nil {
		t.Fatal(err)
	}
	result := make(chan error, 1)
	go func() {
		_, err := n.ReadBatch(context.Background(), dost.Partition{Topic: "orders"}, 0, dost.Limits{Records: 2, Bytes: 100}, true)
		result <- err
	}()
	// Confirm registration before initiating close; this does not prove entry into native code.
	deadline := time.After(5 * time.Second)
	for {
		n.mu.Lock()
		registered := len(n.operations) != 0
		n.mu.Unlock()
		if registered {
			break
		}
		select {
		case err := <-result:
			t.Fatalf("batch returned before close: %v", err)
		case <-deadline:
			t.Fatal("batch did not register")
		default:
			time.Sleep(time.Millisecond)
		}
	}
	closed := make(chan error, 1)
	go func() { closed <- n.Close() }()
	select {
	case err := <-closed:
		if err != nil {
			t.Fatalf("close: %v", err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("close did not finish")
	}
	select {
	case err := <-result:
		if !errors.Is(err, dost.ErrClosed) {
			t.Fatalf("batch after close: %v", err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("batch did not finish")
	}
}

func TestConcurrentCloseWaitsForTeardown(t *testing.T) {
	dir := t.TempDir()
	config := dost.Config{Node: "a", Nodes: []string{"a"}, Topics: map[string]int{"orders": 1}}
	n, err := Open(dir, config)
	if err != nil {
		t.Fatal(err)
	}
	_, ctx, finish, err := n.begin(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	first := make(chan error, 1)
	second := make(chan error, 1)
	go func() { first <- n.Close() }()
	<-ctx.Done()
	go func() { second <- n.Close() }()
	select {
	case err := <-second:
		t.Fatalf("second close returned before teardown: %v", err)
	case <-time.After(30 * time.Millisecond):
	}
	finish()
	for _, ch := range []chan error{first, second} {
		select {
		case err := <-ch:
			if err != nil {
				t.Fatalf("close: %v", err)
			}
		case <-time.After(5 * time.Second):
			t.Fatal("close did not finish")
		}
	}
	reopened, err := Open(dir, config)
	if err != nil {
		t.Fatalf("reopen after close: %v", err)
	}
	defer reopened.Close()
}
