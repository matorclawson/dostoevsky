// Package inherit takes a listening socket that another process opened and handed to this one: descriptor 3, with
// LISTEN_PID naming this process and LISTEN_FDS=1. Whoever holds the socket keeps connections waiting while one
// server takes over from another.
package inherit

import (
	"errors"
	"fmt"
	"net"
	"os"
	"strconv"
	"syscall"
)

const descriptor = 3

// Listener returns the socket handed to this process, or nil when none was. It takes the LISTEN_ variables out of
// the environment either way. Closing the listener closes this process's copy and removes no socket path.
func Listener() (net.Listener, error) {
	pid, count := os.Getenv("LISTEN_PID"), os.Getenv("LISTEN_FDS")
	for _, name := range []string{"LISTEN_PID", "LISTEN_FDS", "LISTEN_FDNAMES"} {
		if err := os.Unsetenv(name); err != nil {
			return nil, err
		}
	}
	if pid != strconv.Itoa(os.Getpid()) {
		return nil, nil
	}
	if count != "1" {
		return nil, fmt.Errorf("LISTEN_FDS is %q: exactly one socket can be inherited", count)
	}
	syscall.CloseOnExec(descriptor)
	kind, err := syscall.GetsockoptInt(descriptor, syscall.SOL_SOCKET, syscall.SO_TYPE)
	if err != nil {
		return nil, fmt.Errorf("inherited descriptor 3 is not a socket: %w", err)
	}
	if kind != syscall.SOCK_STREAM {
		return nil, errors.New("inherited descriptor 3 is not a stream socket")
	}
	// macOS does not answer SO_ACCEPTCONN (ENOPROTOOPT); there a socket that is not listening is only found
	// when the first connection is awaited. Linux, the production platform, answers.
	accepting, err := syscall.GetsockoptInt(descriptor, syscall.SOL_SOCKET, syscall.SO_ACCEPTCONN)
	if err == syscall.ENOPROTOOPT {
		accepting, err = 1, nil
	}
	if err != nil {
		return nil, fmt.Errorf("inherited descriptor 3: %w", err)
	}
	if accepting == 0 {
		return nil, errors.New("inherited descriptor 3 is not listening")
	}
	file := os.NewFile(descriptor, "inherited socket")
	defer file.Close() // FileListener holds a copy of its own
	ln, err := net.FileListener(file)
	if err != nil {
		return nil, fmt.Errorf("inherited descriptor 3: %w", err)
	}
	switch ln.(type) {
	case *net.TCPListener, *net.UnixListener:
		return ln, nil
	}
	ln.Close()
	return nil, fmt.Errorf("inherited descriptor 3 is neither a TCP nor a unix socket: %v", ln.Addr())
}

// Names reports whether the -listen value given names the address bound.
func Names(bound *net.TCPAddr, given string) bool {
	want, err := net.ResolveTCPAddr("tcp", given)
	if err != nil || want.Port != bound.Port {
		return false
	}
	if len(want.IP) == 0 || want.IP.IsUnspecified() {
		return bound.IP.IsUnspecified()
	}
	return want.IP.Equal(bound.IP)
}
