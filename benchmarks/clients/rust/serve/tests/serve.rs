//! The driver as its callers run it, against the stand-in server.

use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Scratch(PathBuf);
impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("serve-test-{name}-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    /// What the driver left in its temporary directory.
    fn left(&self) -> Vec<String> {
        std::fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("bench-serve-"))
            .collect()
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn serve(engine: &str, scratch: &Scratch) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_serve"));
    c.args(["-engine", engine, "-bin", env!("CARGO_BIN_EXE_bench-stub")])
        .env("SERVERS_STUB", engine)
        .env("TMPDIR", &scratch.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}

fn finish(mut child: Child) -> (Option<i32>, String, String) {
    let (mut out, mut err) = (String::new(), String::new());
    if let Some(mut s) = child.stdout.take() {
        s.read_to_string(&mut out).unwrap();
    }
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    (child.wait().unwrap().code(), out, err)
}

#[test]
fn ready_then_stopped_with_memory() {
    for engine in ["gateway", "redis", "nats"] {
        let scratch = Scratch::new(engine);
        let mut child = serve(engine, &scratch).spawn().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut ready = String::new();
        stdout.read_line(&mut ready).unwrap();
        if !ready.starts_with("READY ") {
            drop(child.stdin.take());
            panic!("{engine}: {ready:?} {:?}", finish(child));
        }
        for want in ["READY addr=127.0.0.1:", " pid=", " token="] {
            assert!(ready.contains(want), "{engine}: {ready:?}");
        }
        std::thread::sleep(Duration::from_millis(500));
        drop(child.stdin.take()); // the driver is done
        let mut stopped = String::new();
        stdout.read_to_string(&mut stopped).unwrap();
        let (code, _, err) = finish(child);
        assert_eq!(code, Some(0), "{engine}: {err}");
        assert!(
            stopped.starts_with("STOPPED server_rss_KiB=")
                && stopped.ends_with(" verdict=clean\n")
                && stopped.lines().count() == 1,
            "{engine}: {stopped:?}"
        );
        assert!(
            !stopped.contains(" steady_rss_KiB=0 ") && !stopped.contains(" steady_samples=0 "),
            "{stopped}"
        );
        assert!(scratch.left().is_empty());
    }
}

/// A stand-in that stalls the start (never listens, or never answers) leaves nothing behind when the driver is told
/// to stop, and does not delay it.
fn signalled_while_starting(engine: &str, stall: &str) {
    let scratch = Scratch::new(stall);
    let pid_file = scratch.0.join("hang.pid");
    let child = serve(engine, &scratch)
        .env(stall, &pid_file)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let pid = loop {
        match std::fs::read_to_string(&pid_file) {
            Ok(s) if !s.is_empty() => break s,
            _ => {}
        }
        assert!(Instant::now() < deadline, "the hanging stub never started");
        std::thread::sleep(Duration::from_millis(20));
    };
    let signal = |target: &str, sig: &str| {
        Command::new("kill")
            .args([sig, target])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    let told = Instant::now();
    assert!(signal(&child.id().to_string(), "-TERM"));
    let (code, out, err) = finish(child);
    assert!(
        told.elapsed() < Duration::from_secs(3),
        "{stall}: {:?}",
        told.elapsed()
    );
    assert_eq!(code, Some(1), "{err}");
    assert!(
        out.is_empty() && err.contains("cancelled"),
        "{out:?} {err:?}"
    );
    assert!(!signal(&pid, "-0"), "pid {pid} was orphaned");
    assert!(scratch.left().is_empty());
}

#[test]
fn a_signal_during_startup_leaves_nothing_behind() {
    signalled_while_starting("redis", "SERVERS_STUB_HANG");
}

#[test]
fn a_signal_is_not_held_up_by_a_probe_in_flight() {
    signalled_while_starting("nats", "SERVERS_STUB_MUTE");
}

#[test]
fn what_it_cannot_start_is_refused() {
    let scratch = Scratch::new("refuse");
    for (args, want) in [
        (&["-engine", "nope"][..], "unknown engine"),
        (&["-engine", "redis"], "no server binary"),
        (&["-engine", "kafka"], "BENCH_KAFKA_HOME"),
    ] {
        let child = Command::new(env!("CARGO_BIN_EXE_serve"))
            .args(args)
            .env_clear()
            .env("TMPDIR", &scratch.0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (code, out, err) = finish(child);
        assert_eq!(code, Some(1), "{args:?}: {err}");
        assert!(
            out.is_empty() && err.contains(want),
            "{args:?}: {out:?} {err:?}"
        );
    }
    assert!(scratch.left().is_empty());
}
