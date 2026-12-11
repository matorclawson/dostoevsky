// Command serve starts one engine server for a benchmark trial and keeps it running until
// its standard input closes or it receives SIGTERM or SIGINT. It is the one place the
// language client benchmarks get their servers from, so they run exactly the code the Go
// comparison runs (internal/servers).
//
//	serve -engine gateway|redis|nats -bin /path/to/server
//
// Standard output carries two lines for the driver and nothing else:
//
//	READY addr=127.0.0.1:PORT pid=N token=SECRET
//	STOPPED server_rss_KiB=N rss_source=VmHWM|ps-sampled fresh_ready_ms=F boot_peak_KiB=N steady_rss_KiB=N steady_samples=N verdict=clean
//
// The token is private to this trial: a driver must never copy the READY line into a
// receipt or a log. Memory is the server tree's peak resident size, and rss_source says how it
// was measured: VmHWM (Linux, the kernel's peak, as in the Go comparison) or ps-sampled (macOS,
// the largest `ps -o rss=` sample; never compare it with VmHWM). On any failure serve prints
// "FAILED: ..." to standard error and exits non-zero.
package main

import (
	"bytes"
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"os/signal"
	"strings"
	"syscall"
	"time"

	"github.com/rodriveracom/dostoevsky/benchmarks/embedded/internal/servers"
)

func main() {
	engine, bin, code, done := arguments(os.Args[1:], os.Getenv, os.Stdout, os.Stderr)
	if done {
		os.Exit(code)
	}
	ctx, stop := signal.NotifyContext(context.Background(), syscall.SIGTERM, syscall.SIGINT) // before any start
	defer stop()
	if err := serve(ctx, engine, bin, os.Stdin, os.Stdout); err != nil {
		fmt.Fprintln(os.Stderr, "FAILED:", err)
		os.Exit(1)
	}
}

// arguments reads the command line. done means there is nothing to serve: exit with code. Usage goes to stdout when
// it was asked for and to stderr when it comes with an error; which of the two is decided by the result of parsing, so
// a -help after a bad flag does not move the diagnostic to stdout.
func arguments(args []string, getenv func(string) string, stdout, stderr io.Writer) (engine, bin string, code int, done bool) {
	var usage bytes.Buffer
	engine, bin, err := parseArgs(args, getenv, &usage)
	if err == nil {
		return engine, bin, 0, false
	}
	if code = exitCodeForArgs(err); code == 0 {
		stdout.Write(usage.Bytes())
		return "", "", 0, true
	}
	stderr.Write(usage.Bytes())
	fmt.Fprintln(stderr, "FAILED:", err)
	return "", "", code, true
}

// parseArgs reads the command line and resolves the server executable in the documented order:
// -bin, else BENCH_<ENGINE>_SERVER, else BENCH_SERVER_BIN. The flag's own default is EMPTY: a
// default taken from BENCH_SERVER_BIN would beat the engine-specific variable.
func parseArgs(args []string, getenv func(string) string, usage io.Writer) (engine, bin string, err error) {
	fs := flag.NewFlagSet("serve", flag.ContinueOnError)
	fs.SetOutput(usage)
	e := fs.String("engine", "", "gateway, redis, nats or kafka")
	b := fs.String("bin", "", "server executable; default $BENCH_<ENGINE>_SERVER (BENCH_REDIS_SERVER, BENCH_NATS_SERVER, BENCH_GATEWAY_SERVER), else $BENCH_SERVER_BIN; not used by kafka")
	if err = fs.Parse(args); err != nil {
		return "", "", err
	}
	return *e, serverBin(*e, *b, getenv), nil
}

// exitCodeForArgs: asking for help (flag.ErrHelp) is a success, any other argument error is a usage error.
func exitCodeForArgs(err error) int {
	if errors.Is(err, flag.ErrHelp) {
		return 0
	}
	return 2
}

// serverBin picks the server executable: the flag, else BENCH_<ENGINE>_SERVER, else BENCH_SERVER_BIN.
func serverBin(engine, flagValue string, getenv func(string) string) string {
	if flagValue != "" {
		return flagValue
	}
	if v := getenv("BENCH_" + strings.ToUpper(engine) + "_SERVER"); v != "" {
		return v
	}
	return getenv("BENCH_SERVER_BIN")
}

// serve runs one server until stdin closes or ctx is cancelled. ctx comes from main, which
// installs the signal handling BEFORE anything is started, so a SIGTERM that arrives while the
// server is still starting stops it instead of orphaning it (it has its own process group).
func serve(ctx context.Context, engine, bin string, stdin io.Reader, out io.Writer) (err error) {
	dir, err := os.MkdirTemp("", "embedded-serve-")
	if err != nil {
		return err
	}
	cleanup := func() error {
		if dir == "" {
			return nil
		}
		d := dir
		dir = ""
		return os.RemoveAll(d)
	}
	defer func() {
		if rerr := cleanup(); rerr != nil && err == nil {
			err = rerr
		}
	}()
	start := time.Now()
	s, err := servers.Start(engine, servers.Options{Ctx: ctx, Bin: bin, Home: os.Getenv("BENCH_KAFKA_HOME"), Java: os.Getenv("BENCH_JAVA_HOME"), Dir: dir})
	if err != nil {
		return err
	}
	readyMS := float64(time.Since(start)) / 1e6
	s.Proc.Sample()
	bootPeak, bootErr := s.Proc.PeakKiB()
	stopped := false
	defer func() {
		if !stopped {
			s.Stop()
		}
	}()
	token := s.Token
	if token == "" {
		token = "none" // kafka has no token
	}
	if _, err = fmt.Fprintf(out, "READY addr=%s pid=%d token=%s\n", s.Addr, s.Proc.Pid(), token); err != nil {
		return fmt.Errorf("writing the READY line: %w", err)
	}

	s.Proc.MarkSteady() // the steady figure is about the server at work, from here to the stop
	closed := make(chan struct{})
	go func() { io.Copy(io.Discard, stdin); close(closed) }()
	select {
	case <-closed:
	case <-ctx.Done():
	}

	s.Proc.Sample() // a last reading before the server is signaled
	kib, merr := s.Proc.PeakKiB()
	steady, steadyN := s.Proc.SteadyKiB()
	stopped = true
	if err = s.Stop(); err != nil {
		return fmt.Errorf("the server did not stop cleanly: %w", err)
	}
	if bootErr != nil {
		return fmt.Errorf("boot memory: %w", bootErr)
	}
	if merr != nil {
		return fmt.Errorf("server memory: %w", merr)
	}
	// The verdict is printed only after the server is gone AND its files are removed.
	if err = cleanup(); err != nil {
		return fmt.Errorf("removing the trial directory: %w", err)
	}
	if _, err = fmt.Fprintf(out, "STOPPED server_rss_KiB=%d rss_source=%s fresh_ready_ms=%.3f boot_peak_KiB=%d steady_rss_KiB=%d steady_samples=%d verdict=clean\n", kib, s.Proc.Source(), readyMS, bootPeak, steady, steadyN); err != nil {
		return fmt.Errorf("writing the STOPPED line: %w", err)
	}
	return nil
}
