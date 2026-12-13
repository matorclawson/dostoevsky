package compatibility_test

import (
	"context"
	"testing"

	dost "github.com/rodriveracom/dostoevsky/clients/go"
)

type reader struct{}

func (reader) ReadBatch(context.Context, dost.Partition, int64, dost.Limits, bool) (dost.Page, error) {
	return dost.Page{}, nil
}

var _ dost.BatchReader = reader{}

func TestPureTypes(t *testing.T) {
	p := dost.Partition{Topic: "unread", Number: 0}
	record := dost.Record{Partition: p, Message: dost.Message{Key: "seat", ID: "id"}, Offset: 3}
	if record.Topic != "unread" || record.Offset != 3 {
		t.Fatal(record)
	}
}
