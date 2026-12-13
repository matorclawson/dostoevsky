//go:build cgo && dost_native

// Package engine provides the native, in-process engine binding.
package engine

/*
#cgo CFLAGS: -I${SRCDIR}/../../../rust/crates/dostoevsky-capi/include
#include <stdlib.h>
#include "dostoevsky.h"
static int32_t open_with_detail(dost_bytes dir, dost_bytes name, dost_topic *topics, size_t count, uint64_t *id, dost_owned *detail) {
    int32_t status = dost_node_open(dir, name, topics, count, id);
    if (status != DOST_OK) (void)dost_error_copy(detail);
    return status;
}
static int32_t close_with_detail(uint64_t id, dost_owned *detail) {
    int32_t status = dost_node_close(id);
    if (status != DOST_OK) (void)dost_error_copy(detail);
    return status;
}
*/
import "C"

import (
	"fmt"
	"sync"
	"unsafe"

	dost "github.com/rodriveracom/dostoevsky/clients/go"
)

type Node struct {
	mu sync.Mutex
	id C.uint64_t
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
	text := C.GoStringN((*C.char)(unsafe.Pointer(detail.data)), C.int(detail.len))
	_ = C.dost_owned_free(detail)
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
	if len(config.Nodes) > 1 || len(config.Nodes) == 1 && config.Nodes[0] != config.Node {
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

// Close consumes the handle exactly once, including when native close reports an error.
func (n *Node) Close() error {
	n.mu.Lock()
	defer n.mu.Unlock()
	if n.id == 0 {
		return dost.ErrClosed
	}
	id := n.id
	n.id = 0
	var detail C.dost_owned
	return result(C.close_with_detail(id, &detail), &detail)
}
