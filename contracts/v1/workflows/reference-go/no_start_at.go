//go:build !startonceat

package main

import (
	"errors"
	"time"

	"github.com/rodriveracom/ephemeral"
)

func startOnceAt(*ephemeral.Store, request, time.Time) (bool, error) {
	return false, errors.New("this build of the reference has no StartOnceAt")
}
