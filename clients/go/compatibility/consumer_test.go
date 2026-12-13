package compatibility_test

import (
	"context"
	"errors"
	"testing"
	"time"

	dost "github.com/rodriveracom/dostoevsky/clients/go"
	"github.com/rodriveracom/dostoevsky/clients/go/sketch"
)

type unreadReader struct{}

var _ dost.BatchReader = unreadReader{}

func (unreadReader) ReadBatch(_ context.Context, p dost.Partition, after int64, l dost.Limits, _ bool) (dost.Page, error) {
	if p != (dost.Partition{Topic: "unread"}) || l.Records < 1 || l.Bytes < 1 {
		return dost.Page{}, dost.ErrInvalid
	}
	return dost.Page{Next: after + 3, Records: []dost.Record{{Partition: p, Message: dost.Message{Key: "seat", ID: "id", Value: []byte("body")}, Offset: after + 3, Time: time.UnixMilli(1)}}}, nil
}
func TestPureConsumerSurface(t *testing.T) {
	notifications := dost.NewNotifications[string](1)
	ch, release, err := notifications.Subscribe("seat")
	if err != nil {
		t.Fatal(err)
	}
	defer release()
	notifications.Signal("seat")
	select {
	case <-ch:
	default:
		t.Fatal("notification not delivered")
	}
	stop := errors.New("stop")
	err = dost.ConsumePages(context.Background(), unreadReader{}, dost.Partition{Topic: "unread"}, 4, dost.Limits{Records: 1, Bytes: 100}, func(_ context.Context, prior int64, page dost.Page) error {
		if prior != 4 || page.Next != 7 || page.Records[0].ID != "id" {
			t.Fatal(prior, page)
		}
		return stop
	})
	if err != stop {
		t.Fatal(err)
	}
	_ = sketch.NewHyperLogLog
}
