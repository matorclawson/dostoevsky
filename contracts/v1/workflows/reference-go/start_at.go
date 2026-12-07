//go:build startonceat

package main

import (
	"time"

	"github.com/rodriveracom/ephemeral"
)

// StartOnceAt is in no published version of the module. This file builds only against source that has it.
func startOnceAt(s *ephemeral.Store, r request, at time.Time) (bool, error) {
	return s.StartOnceAt(r.Run, r.Name, r.Version, r.Queue, r.Input, r.Attrs, at)
}
