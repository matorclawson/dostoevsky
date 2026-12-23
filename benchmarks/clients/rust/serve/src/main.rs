//! serve starts one engine server for a benchmark trial and keeps it running until its standard input closes or it
//! receives SIGTERM or SIGINT. The language client benchmarks get their servers from here.
//!
//! ```text
//! serve -engine gateway|native|redis|nats|kafka -bin /path/to/server
//! ```
//!
//! Standard output carries two lines for the driver and nothing else:
//!
//! ```text
//! READY addr=127.0.0.1:PORT pid=N token=SECRET
//! STOPPED server_rss_KiB=N rss_source=VmHWM|ps-sampled fresh_ready_ms=F boot_peak_KiB=N steady_rss_KiB=N steady_samples=N verdict=clean
//! ```
//!
//! The token is private to the trial: a driver must never copy the READY line into a receipt or a log. On any failure
//! serve prints "FAILED: ..." to standard error and exits non-zero.

mod kafka;
mod proc;
mod servers;

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const USAGE: &str = "usage: serve -engine gateway|native|redis|nats|kafka [-bin PATH]
  -engine  the server to start
  -bin     server executable; default $BENCH_<ENGINE>_SERVER, else $BENCH_SERVER_BIN; not used by kafka
";

static SIGNALLED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: i32) {
    SIGNALLED.store(true, Ordering::SeqCst);
}

extern "C" {
    fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
}

enum Args {
    Help,
    Run { engine: String, bin: String },
}

/// The command line, with the server executable resolved: `-bin`, else `BENCH_<ENGINE>_SERVER`, else
/// `BENCH_SERVER_BIN`.
fn arguments(args: &[String], env: &dyn Fn(&str) -> Option<String>) -> Result<Args, String> {
    let (mut engine, mut bin) = (String::new(), String::new());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let Some(flag) = a.strip_prefix('-') else {
            return Err(format!("unexpected argument {a:?}"));
        };
        let flag = flag.strip_prefix('-').unwrap_or(flag);
        let (name, value) = match flag.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (flag, None),
        };
        let slot = match name {
            "h" | "help" => return Ok(Args::Help),
            "engine" => &mut engine,
            "bin" => &mut bin,
            _ => return Err(format!("unknown flag {a:?}")),
        };
        *slot = value
            .or_else(|| it.next().cloned())
            .ok_or_else(|| format!("{a} needs a value"))?;
    }
    if bin.is_empty() {
        bin = env(&format!("BENCH_{}_SERVER", engine.to_uppercase()))
            .filter(|v| !v.is_empty())
            .or_else(|| env("BENCH_SERVER_BIN"))
            .unwrap_or_default();
    }
    Ok(Args::Run { engine, bin })
}

/// A private directory that is removed when the trial is over. It holds the token.
struct Trial(Option<PathBuf>);
impl Trial {
    fn create() -> Result<Self, String> {
        use std::os::unix::fs::DirBuilderExt;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!("bench-serve-{}-{nanos}", std::process::id()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self(Some(path)))
    }
    fn remove(&mut self) -> Result<(), String> {
        match self.0.take() {
            Some(p) => std::fs::remove_dir_all(&p)
                .map_err(|e| format!("removing the trial directory: {e}")),
            None => Ok(()),
        }
    }
}
impl Drop for Trial {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

fn serve(engine: &str, bin: &str) -> Result<(), String> {
    // Declared before the server, so that it is removed after the server is gone.
    let mut trial = Trial::create()?;
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    let (home, java) = (var("BENCH_KAFKA_HOME"), var("BENCH_JAVA_HOME"));
    let started = Instant::now();
    let mut s = servers::start(
        engine,
        &servers::Options {
            bin,
            home: &home,
            java: &java,
            dir: trial.0.as_deref().ok_or("no trial directory")?,
            cancelled: &|| SIGNALLED.load(Ordering::SeqCst),
        },
    )?;
    let ready_ms = started.elapsed().as_secs_f64() * 1e3;
    s.proc.sample();
    let boot_peak = s.proc.peak_kib();
    let token = if s.token.is_empty() { "none" } else { &s.token };
    let mut out = std::io::stdout();
    writeln!(
        out,
        "READY addr={} pid={} token={token}",
        s.addr,
        s.proc.pid()
    )
    .and_then(|()| out.flush())
    .map_err(|e| format!("writing the READY line: {e}"))?;

    s.proc.mark_steady();
    static CLOSED: AtomicBool = AtomicBool::new(false);
    std::thread::spawn(|| {
        let mut sink = [0; 512];
        let mut stdin = std::io::stdin().lock();
        loop {
            match stdin.read(&mut sink) {
                Ok(0) => break,
                Err(e) if e.kind() != std::io::ErrorKind::Interrupted => break,
                _ => {}
            }
        }
        CLOSED.store(true, Ordering::SeqCst);
    });
    while !CLOSED.load(Ordering::SeqCst) && !SIGNALLED.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(10));
    }

    s.proc.sample();
    let peak = s.proc.peak_kib();
    let (steady, samples) = s.proc.steady_kib();
    s.stop()
        .map_err(|e| format!("the server did not stop cleanly: {e}"))?;
    let boot_peak = boot_peak.map_err(|e| format!("boot memory: {e}"))?;
    let peak = peak.map_err(|e| format!("server memory: {e}"))?;
    // The verdict is printed only after the server is gone and its files are removed.
    trial.remove()?;
    writeln!(
        out,
        "STOPPED server_rss_KiB={peak} rss_source={} fresh_ready_ms={ready_ms:.3} boot_peak_KiB={boot_peak} steady_rss_KiB={steady} steady_samples={samples} verdict=clean",
        proc::SOURCE
    )
    .map_err(|e| format!("writing the STOPPED line: {e}"))
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (engine, bin) = match arguments(&args, &|k| std::env::var(k).ok()) {
        Ok(Args::Help) => {
            print!("{USAGE}");
            return std::process::ExitCode::SUCCESS;
        }
        Ok(Args::Run { engine, bin }) => (engine, bin),
        Err(e) => {
            eprintln!("{USAGE}FAILED: {e}");
            return std::process::ExitCode::from(2);
        }
    };
    // Installed before anything is started: the server has its own process group.
    // SAFETY: the handler only stores to an atomic.
    unsafe {
        signal(proc::SIGTERM, on_signal);
        signal(proc::SIGINT, on_signal);
    }
    match serve(&engine, &bin) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("FAILED: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_binary_comes_from_the_flag_then_the_engine_variable_then_the_generic_one() {
        let env = |k: &str| match k {
            "BENCH_REDIS_SERVER" => Some("/opt/redis-server".to_string()),
            "BENCH_SERVER_BIN" => Some("/generic".into()),
            _ => None,
        };
        let bin = |a: &[&str]| {
            let a: Vec<String> = a.iter().map(|s| s.to_string()).collect();
            match arguments(&a, &env) {
                Ok(Args::Run { bin, .. }) => bin,
                _ => panic!("{a:?}"),
            }
        };
        assert_eq!(bin(&["-engine", "redis", "-bin", "/flag"]), "/flag");
        assert_eq!(bin(&["-engine", "redis"]), "/opt/redis-server");
        assert_eq!(bin(&["-engine", "nats"]), "/generic");
        assert_eq!(bin(&["--engine=gateway"]), "/generic");
        assert!(arguments(&["-nope".into()], &env).is_err());
        assert!(matches!(arguments(&["-help".into()], &env), Ok(Args::Help)));
    }
}
