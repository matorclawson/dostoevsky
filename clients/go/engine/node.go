//go:build cgo && dost_native

// Package engine provides the native, in-process engine binding.
package engine

/*
#cgo CFLAGS: -I${SRCDIR}/include
#include <stdlib.h>
#include "dostoevsky.h"
// A successful empty copy still owns a value under the ABI contract. Free it
// here; nonempty copies are passed to Go, which frees them after copying.
static void copy_detail(dost_owned *detail) {
    if (dost_error_copy(detail) == DOST_OK && detail->data == NULL) {
        (void)dost_owned_free(detail);
    }
}
static int32_t open_with_detail(dost_bytes dir, dost_bytes name, dost_topic *topics, size_t count, uint64_t *id, dost_owned *detail) {
    int32_t status = dost_node_open(dir, name, topics, count, id);
    if (status != DOST_OK) copy_detail(detail);
    return status;
}
static int32_t publish_with_detail(uint64_t id, uint64_t cancel, dost_bytes topic, dost_bytes key, dost_bytes value, uint8_t present, dost_bytes msgid, dost_record *out, dost_owned *detail) {
    int32_t status = dost_node_publish(id, cancel, topic, key, value, present, msgid, out);
    if (status != DOST_OK) copy_detail(detail);
    return status;
}
static int32_t read_with_detail(uint64_t id, uint64_t cancel, dost_bytes topic, int64_t part, int64_t offset, uint8_t wait, dost_record *out, dost_owned *detail) {
    int32_t status = dost_node_read(id, cancel, topic, part, offset, wait, out);
    if (status != DOST_OK) copy_detail(detail);
    return status;
}
static int32_t batch_with_detail(uint64_t id, uint64_t cancel, dost_bytes topic, int64_t part, int64_t offset, int64_t count, int64_t bytes, uint8_t wait, dost_page *out, dost_owned *detail) {
    int32_t status = dost_node_read_batch(id, cancel, topic, part, offset, count, bytes, wait, out);
    if (status != DOST_OK) copy_detail(detail); return status;
}
static int32_t position_with_detail(uint64_t id, uint64_t cancel, dost_bytes topic, int64_t part, dost_bytes group, dost_position *out, dost_owned *detail) {
    int32_t status = dost_node_position(id, cancel, topic, part, group, out);
    if (status != DOST_OK) copy_detail(detail); return status;
}
static int32_t commit_with_detail(uint64_t id, uint64_t cancel, dost_bytes topic, int64_t part, dost_bytes group, int64_t offset, int64_t next, dost_bytes state, uint8_t present, int batch, dost_owned *detail) {
    int32_t status = batch ? dost_node_commit_batch(id, cancel, topic, part, group, offset, next, state, present) : dost_node_commit(id, cancel, topic, part, group, offset, state, present);
    if (status != DOST_OK) copy_detail(detail); return status;
}
static int32_t retain_with_detail(uint64_t id, uint64_t cancel, const dost_floor *floors, size_t count, dost_owned *detail) {
    int32_t status = dost_node_retain(id, cancel, floors, count);
    if (status != DOST_OK) copy_detail(detail); return status;
}
static int32_t close_with_detail(uint64_t id, dost_owned *detail) {
    int32_t status = dost_node_close(id);
    if (status != DOST_OK) copy_detail(detail);
    return status;
}
*/
import "C"

import (
	"context"
	"errors"
	"fmt"
	"sync"
	"time"
	"unsafe"

	dost "github.com/rodriveracom/dostoevsky/clients/go"
)

type Node struct {
	mu         sync.Mutex
	id         C.uint64_t
	active     sync.WaitGroup
	operations map[*operation]struct{}
	closeDone  chan struct{}
}

func input(b []byte) (C.dost_bytes, func()) {
	if len(b) == 0 {
		return C.dost_bytes{}, func() {}
	}
	p := C.CBytes(b)
	return C.dost_bytes{data: (*C.uint8_t)(p), len: C.size_t(len(b))}, func() { C.free(p) }
}

func result(status C.int32_t, detail *C.dost_owned) error {
	if status == C.DOST_OK {
		return nil
	}
	var text string
	if detail.data != nil {
		text = C.GoStringN((*C.char)(unsafe.Pointer(detail.data)), C.int(detail.len))
		_ = C.dost_owned_free(detail)
	}
	var base error
	switch status {
	case C.DOST_INVALID:
		base = dost.ErrInvalid
	case C.DOST_CLOSED:
		base = dost.ErrClosed
	case C.DOST_LIMIT:
		base = dost.ErrLimit
	case C.DOST_OWNER:
		base = dost.ErrOwner
	case C.DOST_CONFLICT:
		base = dost.ErrConflict
	case C.DOST_EXPIRED:
		base = dost.ErrExpired
	case C.DOST_EMPTY:
		base = dost.ErrEmpty
	case C.DOST_CANCELLED:
		base = context.Canceled
	default:
		base = fmt.Errorf("native status %d", int(status))
	}
	if text != "" {
		return fmt.Errorf("%w: %s", base, text)
	}
	return base
}

// Open starts a single-node native engine. Multi-node placement is not supported.
func Open(dir string, config dost.Config) (*Node, error) {
	if len(config.Nodes) != 1 || config.Nodes[0] != config.Node {
		return nil, dost.ErrInvalid
	}
	directory, freeDir := input([]byte(dir))
	defer freeDir()
	name, freeName := input([]byte(config.Node))
	defer freeName()
	var ptr *C.dost_topic
	var releases []func()
	if config.Topics != nil {
		// A non-nil pointer with zero entries preserves an explicitly empty map.
		count := len(config.Topics)
		alloc := count
		if alloc == 0 {
			alloc = 1
		}
		ptr = (*C.dost_topic)(C.calloc(C.size_t(alloc), C.size_t(unsafe.Sizeof(C.dost_topic{}))))
		if ptr == nil {
			return nil, fmt.Errorf("allocating topics")
		}
		defer C.free(unsafe.Pointer(ptr))
		topics := unsafe.Slice(ptr, count)
		i := 0
		for name, partitions := range config.Topics {
			topic, release := input([]byte(name))
			releases = append(releases, release)
			topics[i] = C.dost_topic{name: topic, partitions: C.int64_t(partitions)}
			i++
		}
		defer func() {
			for _, release := range releases {
				release()
			}
		}()
	}
	var id C.uint64_t
	var detail C.dost_owned
	if err := result(C.open_with_detail(directory, name, ptr, C.size_t(len(config.Topics)), &id, &detail), &detail); err != nil {
		return nil, err
	}
	return &Node{id: id}, nil
}

var errNodeClosing = errors.New("native node closing")

type operation struct{ cancel context.CancelCauseFunc }

// Close cancels in-flight operations before consuming their native handle.
func (n *Node) Close() error {
	n.mu.Lock()
	if n.id == 0 {
		done := n.closeDone
		n.mu.Unlock()
		if done != nil {
			<-done
		}
		return nil
	}
	id := n.id
	n.id = 0
	n.closeDone = make(chan struct{})
	done := n.closeDone
	for op := range n.operations {
		op.cancel(errNodeClosing)
	}
	n.mu.Unlock()
	n.active.Wait()
	var detail C.dost_owned
	err := result(C.close_with_detail(id, &detail), &detail)
	close(done)
	return err
}

func (n *Node) begin(ctx context.Context) (C.uint64_t, context.Context, func(), error) {
	n.mu.Lock()
	defer n.mu.Unlock()
	if n.id == 0 {
		return 0, nil, nil, dost.ErrClosed
	}
	derived, cancel := context.WithCancelCause(ctx)
	op := &operation{cancel: cancel}
	if n.operations == nil {
		n.operations = make(map[*operation]struct{})
	}
	n.operations[op] = struct{}{}
	n.active.Add(1)
	return n.id, derived, func() {
		n.mu.Lock()
		delete(n.operations, op)
		n.mu.Unlock()
		cancel(nil)
		n.active.Done()
	}, nil
}

func cancellationError(ctx context.Context) error {
	if context.Cause(ctx) == errNodeClosing {
		return dost.ErrClosed
	}
	return ctx.Err()
}

func withCancel(ctx context.Context, call func(C.uint64_t) error) error {
	if ctx.Err() != nil {
		return cancellationError(ctx)
	}
	if ctx.Done() == nil {
		return call(0)
	}
	var id C.uint64_t
	if status := C.dost_cancel_create(&id); status != C.DOST_OK {
		return fmt.Errorf("create cancellation handle: native status %d", int(status))
	}
	done, joined := make(chan struct{}), make(chan struct{})
	go func() {
		defer close(joined)
		select {
		case <-ctx.Done():
			C.dost_cancel_signal(id)
		case <-done:
		}
	}()
	err := call(id)
	close(done)
	<-joined
	C.dost_cancel_release(id)
	if errors.Is(err, context.Canceled) && ctx.Err() != nil {
		return cancellationError(ctx)
	}
	return err
}

func copyOwned(b C.dost_owned) []byte {
	if b.len == 0 {
		return []byte{}
	}
	return C.GoBytes(unsafe.Pointer(b.data), C.int(b.len))
}
func recordOf(r *C.dost_record) dost.Record {
	var value []byte
	if r.value_present != 0 {
		value = copyOwned(r.value)
	}
	return dost.Record{Partition: dost.Partition{Topic: string(copyOwned(r.topic)), Number: int(r.partition)}, Message: dost.Message{Key: string(copyOwned(r.key)), Value: value, ID: string(copyOwned(r.id))}, Offset: int64(r.offset), Time: time.Unix(0, int64(r.time_ns)).UTC()}
}

func (n *Node) Publish(ctx context.Context, topic string, msg dost.Message) (dost.Record, error) {
	id, ctx, finish, err := n.begin(ctx)
	if err != nil {
		return dost.Record{}, err
	}
	defer finish()
	ct, ft := input([]byte(topic))
	defer ft()
	ck, fk := input([]byte(msg.Key))
	defer fk()
	cv, fv := input(msg.Value)
	defer fv()
	ci, fi := input([]byte(msg.ID))
	defer fi()
	var present C.uint8_t
	if msg.Value != nil {
		present = 1
	}
	var out C.dost_record
	err = withCancel(ctx, func(cancel C.uint64_t) error {
		var detail C.dost_owned
		return result(C.publish_with_detail(id, cancel, ct, ck, cv, present, ci, &out, &detail), &detail)
	})
	if err != nil {
		return dost.Record{}, err
	}
	defer C.dost_record_free(&out)
	return recordOf(&out), nil
}
func (n *Node) Read(ctx context.Context, p dost.Partition, offset int64, wait bool) (dost.Record, error) {
	id, ctx, finish, err := n.begin(ctx)
	if err != nil {
		return dost.Record{}, err
	}
	defer finish()
	return readHandle(ctx, id, p, offset, wait)
}

// readHandle operates on a snapshot; Close may have consumed it already.
func readHandle(ctx context.Context, id C.uint64_t, p dost.Partition, offset int64, wait bool) (dost.Record, error) {
	topic, free := input([]byte(p.Topic))
	defer free()
	var w C.uint8_t
	if wait {
		w = 1
	}
	var out C.dost_record
	err := withCancel(ctx, func(cancel C.uint64_t) error {
		var detail C.dost_owned
		return result(C.read_with_detail(id, cancel, topic, C.int64_t(p.Number), C.int64_t(offset), w, &out, &detail), &detail)
	})
	if err != nil {
		return dost.Record{}, err
	}
	defer C.dost_record_free(&out)
	return recordOf(&out), nil
}

func (n *Node) ReadBatch(ctx context.Context, p dost.Partition, start int64, l dost.Limits, wait bool) (dost.Page, error) {
	id, ctx, finish, err := n.begin(ctx)
	if err != nil {
		return dost.Page{}, err
	}
	defer finish()
	topic, free := input([]byte(p.Topic))
	defer free()
	var w C.uint8_t
	if wait {
		w = 1
	}
	var page C.dost_page
	err = withCancel(ctx, func(cancel C.uint64_t) error {
		var detail C.dost_owned
		return result(C.batch_with_detail(id, cancel, topic, C.int64_t(p.Number), C.int64_t(start), C.int64_t(l.Records), C.int64_t(l.Bytes), w, &page, &detail), &detail)
	})
	if err != nil {
		return dost.Page{}, err
	}
	defer C.dost_page_free(&page)
	records := unsafe.Slice(page.records, int(page.len))
	out := dost.Page{Next: int64(page.next), Records: make([]dost.Record, len(records))}
	for i := range records {
		out.Records[i] = recordOf(&records[i])
	}
	return out, nil
}
func (n *Node) Position(ctx context.Context, p dost.Partition, group string) (dost.Position, error) {
	id, ctx, finish, err := n.begin(ctx)
	if err != nil {
		return dost.Position{}, err
	}
	defer finish()
	topic, ft := input([]byte(p.Topic))
	defer ft()
	g, fg := input([]byte(group))
	defer fg()
	var pos C.dost_position
	err = withCancel(ctx, func(cancel C.uint64_t) error {
		var detail C.dost_owned
		return result(C.position_with_detail(id, cancel, topic, C.int64_t(p.Number), g, &pos, &detail), &detail)
	})
	if err != nil {
		return dost.Position{}, err
	}
	defer C.dost_position_free(&pos)
	var state []byte
	if pos.state_present != 0 {
		state = copyOwned(pos.state)
	}
	return dost.Position{Next: int64(pos.next), State: state}, nil
}
func (n *Node) commit(ctx context.Context, p dost.Partition, group string, offset, next int64, state []byte, batch bool) error {
	id, ctx, finish, err := n.begin(ctx)
	if err != nil {
		return err
	}
	defer finish()
	topic, ft := input([]byte(p.Topic))
	defer ft()
	g, fg := input([]byte(group))
	defer fg()
	data, fd := input(state)
	defer fd()
	var present C.uint8_t
	if state != nil {
		present = 1
	}
	var b C.int
	if batch {
		b = 1
	}
	return withCancel(ctx, func(cancel C.uint64_t) error {
		var detail C.dost_owned
		return result(C.commit_with_detail(id, cancel, topic, C.int64_t(p.Number), g, C.int64_t(offset), C.int64_t(next), data, present, b, &detail), &detail)
	})
}
func (n *Node) Commit(ctx context.Context, p dost.Partition, group string, offset int64, state []byte) error {
	return n.commit(ctx, p, group, offset, 0, state, false)
}
func (n *Node) CommitBatch(ctx context.Context, p dost.Partition, group string, offset, next int64, state []byte) error {
	return n.commit(ctx, p, group, offset, next, state, true)
}

func (n *Node) Retain(ctx context.Context, floors map[dost.Partition]int64) error {
	id, ctx, finish, err := n.begin(ctx)
	if err != nil {
		return err
	}
	defer finish()
	var ptr *C.dost_floor
	var releases []func()
	if len(floors) > 0 {
		ptr = (*C.dost_floor)(C.calloc(C.size_t(len(floors)), C.size_t(unsafe.Sizeof(C.dost_floor{}))))
		if ptr == nil {
			return fmt.Errorf("allocating floors")
		}
		defer C.free(unsafe.Pointer(ptr))
		entries := unsafe.Slice(ptr, len(floors))
		i := 0
		for part, offset := range floors {
			topic, free := input([]byte(part.Topic))
			releases = append(releases, free)
			entries[i] = C.dost_floor{topic: topic, partition: C.int64_t(part.Number), offset: C.int64_t(offset)}
			i++
		}
		defer func() {
			for _, free := range releases {
				free()
			}
		}()
	}
	return withCancel(ctx, func(cancel C.uint64_t) error {
		var detail C.dost_owned
		return result(C.retain_with_detail(id, cancel, ptr, C.size_t(len(floors)), &detail), &detail)
	})
}
