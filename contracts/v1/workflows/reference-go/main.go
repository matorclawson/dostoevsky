// Command reference-go drives the Ephemeral engine, the reference, for the cases beside it.
// It reads one JSON request per line and writes one JSON reply per line. It is
// test tooling, not part of a release; ../README.md is the protocol.
package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"strconv"
	"strings"
	"time"

	"github.com/rodriveracom/ephemeral"
)

type request struct {
	Op      string            `json:"op"`
	DB      string            `json:"db"`
	Name    string            `json:"name"`
	Version int               `json:"version"`
	Steps   []ephemeral.Step  `json:"steps"`
	Run     string            `json:"run"`
	Queue   string            `json:"queue"`
	Input   []byte            `json:"input"`
	Attrs   map[string]string `json:"attrs"`
	LeaseMS int64             `json:"lease_ms"`
	Token   string            `json:"token"`
	Value   []byte            `json:"value"`
	Failure []byte            `json:"failure"`
	Key     string            `json:"key"`
	Equal   string            `json:"equal"`
	State   string            `json:"state"`
	After   int64             `json:"after"`
	AfterID string            `json:"after_id"`
	Limit   int               `json:"limit"`
	AtMS    *int64            `json:"at_ms"`
}

type reply struct {
	OK      bool   `json:"ok"`
	Result  any    `json:"result,omitempty"`
	Error   string `json:"error,omitempty"`
	Message string `json:"message,omitempty"`
}

type object = map[string]any

var errClosed = errors.New("no open store")

// code names an error. The engine has few error values, so most are recognized by
// their text here; only the code is compared between implementations.
func code(e error) string {
	switch {
	case errors.Is(e, ephemeral.ErrMissing):
		return "missing"
	case errors.Is(e, ephemeral.ErrStartConflict):
		return "start_conflict"
	case errors.Is(e, errClosed):
		return "not_open"
	}
	m := e.Error()
	// The stand-in migrator fences a SQLite file with triggers that raise this.
	if strings.Contains(m, "the store was migrated away") {
		return "fenced"
	}
	switch m {
	case "stale activity lease":
		return "stale"
	case "version already registered with another definition":
		return "version_conflict"
	case "signal ID conflict":
		return "signal_conflict"
	case "run closed":
		return "run_closed"
	case "name, positive version and steps required",
		"retry_delays_ms needs one delay per retry and zero fixed backoff",
		"retry delay outside supported range",
		"step name required",
		"invalid timer or retry policy",
		"id, queue and JSON input required",
		"empty attribute key",
		"signal ID, name and JSON required",
		"lease must be at least 1ms",
		"failure reason required",
		"invalid JSON result",
		"limit must be 1..1000",
		"switch needs field, cases, default and no next",
		"branch fields require switch",
		"child step needs one child",
		"parallel needs 1..64 children",
		"unexpected children",
		"child needs name and version",
		"run, queue, input and scheduled instant required",
		"scheduled workflow must begin with an activity":
		return "invalid"
	}
	switch {
	case strings.HasPrefix(m, "unknown kind "),
		strings.HasPrefix(m, "invalid or duplicate label "),
		strings.Contains(m, " needs a forward target, got "):
		return "invalid"
	case strings.HasPrefix(m, "register child "):
		return "unknown_definition"
	case strings.Contains(m, "FOREIGN KEY constraint failed"):
		return "unknown_definition"
	case strings.Contains(m, "UNIQUE constraint failed: runs.id"):
		return "exists"
	}
	return "other"
}

type driver struct{ store *ephemeral.Store }

func (d *driver) close() {
	if d.store != nil {
		d.store.Close()
		d.store = nil
	}
}

func (d *driver) do(r request) (any, error) {
	switch r.Op {
	case "open":
		if d.store != nil || r.DB == "" {
			return nil, errors.New("open needs db and no open store")
		}
		s, e := ephemeral.Open(r.DB)
		if e != nil {
			return nil, e
		}
		d.store = s
		return nil, nil
	case "close":
		d.close()
		return nil, nil
	}
	s := d.store
	if s == nil {
		return nil, errClosed
	}
	lease := time.Duration(r.LeaseMS) * time.Millisecond
	switch r.Op {
	case "register":
		return nil, s.Register(r.Name, r.Version, r.Steps)
	case "start":
		return nil, s.Start(r.Run, r.Name, r.Version, r.Queue, r.Input, r.Attrs)
	case "start_once":
		created, e := s.StartOnce(r.Run, r.Name, r.Version, r.Queue, r.Input, r.Attrs)
		return object{"created": created}, e
	case "start_once_at":
		var at time.Time
		if r.AtMS != nil {
			at = time.UnixMilli(*r.AtMS)
		}
		created, e := startOnceAt(s, r, at)
		return object{"created": created}, e
	case "poll":
		t, e := s.Poll(r.Queue, lease)
		if e != nil || t == nil {
			return object{"task": nil}, e
		}
		return object{"task": object{"run": t.Run, "activity": t.Activity, "token": t.Token,
			"step": t.Step, "attempt": t.Attempt, "input": []byte(t.Input)}}, nil
	case "finish":
		return nil, s.Finish(r.Run, r.Token, r.Value, string(r.Failure))
	case "fail_permanent":
		return nil, s.FailPermanent(r.Run, r.Token, string(r.Failure))
	case "heartbeat":
		return nil, s.Heartbeat(r.Run, r.Token, lease)
	case "signal":
		return nil, s.Signal(r.Run, r.Key, r.Name, r.Value)
	case "cancel":
		return nil, s.Cancel(r.Run)
	case "attributes":
		return nil, s.SetAttributes(r.Run, r.Attrs)
	case "describe":
		x, e := s.Describe(r.Run)
		if e != nil {
			return nil, e
		}
		return object{"id": x.ID, "name": x.Name, "queue": x.Queue, "state": x.State, "version": x.Version,
			"step": x.Step, "attempt": x.Attempt, "due": strconv.FormatInt(x.DueMillis, 10),
			"value": []byte(x.Value), "attrs": x.Attributes}, nil
	case "history":
		events, e := s.History(r.Run, r.After, r.Limit)
		if e != nil {
			return nil, e
		}
		out := []object{}
		for _, v := range events {
			out = append(out, object{"sequence": v.Sequence, "time": strconv.FormatInt(v.TimeMillis, 10),
				"kind": v.Kind, "step": v.Step, "data": []byte(v.Data)})
		}
		return object{"events": out}, nil
	case "list":
		ids, e := s.List(r.State, r.AfterID, r.Limit)
		return object{"runs": ids}, e
	case "find":
		ids, e := s.FindInState(r.Key, r.Equal, r.State, r.AfterID, r.Limit)
		return object{"runs": ids}, e
	case "next_due":
		due, ok, e := s.NextDue(r.Queue)
		if e != nil || !ok {
			return object{"due": nil}, e
		}
		return object{"due": strconv.FormatInt(due, 10)}, nil
	}
	return nil, fmt.Errorf("unknown op %q", r.Op)
}

func run(in io.Reader, out io.Writer) error {
	d := &driver{}
	defer d.close()
	requests := json.NewDecoder(in)
	requests.DisallowUnknownFields()
	replies := json.NewEncoder(out)
	for {
		var r request
		if e := requests.Decode(&r); e == io.EOF {
			return nil
		} else if e != nil {
			return e
		}
		v, e := d.do(r)
		answer := reply{OK: true, Result: v}
		if e != nil {
			answer = reply{Error: code(e), Message: e.Error()}
		}
		if e = replies.Encode(answer); e != nil {
			return e
		}
	}
}

func main() {
	if e := run(os.Stdin, os.Stdout); e != nil {
		fmt.Fprintln(os.Stderr, e)
		os.Exit(1)
	}
}
