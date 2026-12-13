package dostoevsky

import (
	"context"
	"errors"
	"time"
)

var (
	ErrInvalid  = errors.New("invalid argument")
	ErrOwner    = errors.New("partition belongs to another node")
	ErrLimit    = errors.New("size limit exceeded")
	ErrClosed   = errors.New("node closed")
	ErrConflict = errors.New("checkpoint or message ID conflict")
	ErrExpired  = errors.New("offset expired by retention")
	ErrEmpty    = errors.New("offset at end of log")
)

const MaxValue = 1 << 20

// Config fixes partition placement. Node identifies this process in the ordered Nodes list.
type Config struct {
	Node   string
	Nodes  []string
	Topics map[string]int
}
type Partition struct {
	Topic  string
	Number int
}
type Message struct {
	Key   string
	Value []byte
	ID    string
}
type Record struct {
	Partition
	Message
	Offset int64
	Time   time.Time
}

// Position holds the next offset and the most recently committed processor state.
type Position struct {
	Next  int64
	State []byte
}
type Limits struct{ Records, Bytes int }
type Page struct {
	Records []Record
	Next    int64
}
type BatchReader interface {
	ReadBatch(context.Context, Partition, int64, Limits, bool) (Page, error)
}
type BatchCheckpointer interface {
	Position(context.Context, Partition, string) (Position, error)
	CommitBatch(context.Context, Partition, string, int64, int64, []byte) error
}

// ConsumePages waits for pages and invokes apply once per page. The callback
// owns the transaction that writes its output and advances the expected cursor.
// On failure restart from the durable cursor. Source cursor values may be sparse.
func ConsumePages(ctx context.Context, r BatchReader, p Partition, start int64, l Limits, apply func(context.Context, int64, Page) error) error {
	for {
		if err := ctx.Err(); err != nil {
			return err
		}
		page, e := r.ReadBatch(ctx, p, start, l, true)
		if e != nil {
			return e
		}
		if page.Next <= start || len(page.Records) == 0 {
			return ErrInvalid
		}
		if e = apply(ctx, start, page); e != nil {
			return e
		}
		start = page.Next
	}
}
