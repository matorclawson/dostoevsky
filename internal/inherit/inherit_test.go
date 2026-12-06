package inherit

import (
	"net"
	"os"
	"strconv"
	"testing"
)

func TestNamesTheBoundAddress(t *testing.T) {
	loop := &net.TCPAddr{IP: net.ParseIP("127.0.0.1"), Port: 8788}
	every := &net.TCPAddr{IP: net.IPv6unspecified, Port: 8788}
	for _, c := range []struct {
		bound *net.TCPAddr
		given string
		want  bool
	}{
		{loop, "127.0.0.1:8788", true},
		{loop, "127.0.0.1:8789", false},
		{loop, "127.0.0.1:0", false},
		{loop, "127.0.0.2:8788", false},
		{loop, ":8788", false},
		{loop, "0.0.0.0:8788", false},
		{every, ":8788", true},
		{every, "0.0.0.0:8788", true},
		{every, "[::]:8788", true},
		{every, "127.0.0.1:8788", false},
		{loop, "no-port", false},
	} {
		if got := Names(c.bound, c.given); got != c.want {
			t.Errorf("Names(%v, %q) = %v", c.bound, c.given, got)
		}
	}
}

// Nothing here opens descriptor 3: these are the answers that come before it is looked at.
func TestVariablesAreTakenAndAnotherProcessesSocketIsLeft(t *testing.T) {
	for _, c := range []struct {
		pid, count string
		refused    bool
	}{
		{"", "", false},
		{"", "1", false},
		{strconv.Itoa(os.Getpid() + 1), "1", false},
		{strconv.Itoa(os.Getpid()), "", true},
		{strconv.Itoa(os.Getpid()), "0", true},
		{strconv.Itoa(os.Getpid()), "2", true},
	} {
		t.Setenv("LISTEN_PID", c.pid)
		t.Setenv("LISTEN_FDS", c.count)
		t.Setenv("LISTEN_FDNAMES", "x")
		ln, err := Listener()
		if ln != nil || (err != nil) != c.refused {
			t.Errorf("LISTEN_PID=%q LISTEN_FDS=%q: %v, %v", c.pid, c.count, ln, err)
		}
		for _, name := range []string{"LISTEN_PID", "LISTEN_FDS", "LISTEN_FDNAMES"} {
			if _, set := os.LookupEnv(name); set {
				t.Errorf("%s was left in the environment", name)
			}
		}
	}
}
