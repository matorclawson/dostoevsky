//! The workload, histogram, receipt line and command line shared by every engine adapter of the Rust worker.
//! It follows the retired Go harness and the Python, JavaScript and Java workers: 512-byte records
//! whose first eight bytes are the big-endian message index (the rest is fixed, incompressible filler here, zeros there), concurrent synchronous publishes acknowledged only
//! after the engine's durable acknowledgment, no retries, every acknowledged record read back, and the stop
//! reasons reached / window / failed / verification-failed. Standard library only, so it is tested offline and
//! without any client library.
use std::collections::BTreeMap;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const RECORD_BYTES: usize = 512;
pub const HIST_BINS: usize = 2400;
/// A longer window overflows nanosecond arithmetic in some languages; every worker refuses it.
pub const MAX_WINDOW_SECONDS: f64 = 24.0 * 3600.0;
/// The largest BENCH_BATCH_SIZE, as in the JavaScript worker.
pub const MAX_BATCH: usize = 256;

pub const REACHED: &str = "reached";
pub const WINDOW: &str = "window";
pub const FAILED: &str = "failed";
pub const VERIFY: &str = "verification-failed";

// ---- the 1% histogram ----

/// 1% wide bins from 1 microsecond up. A quantile is the UPPER EDGE of the bin holding it, in whole nanoseconds,
/// accurate to 1% and never below the true value within the bin domain (1 microsecond up to the last bin's edge).
#[derive(Clone)]
pub struct Hist {
    n: Vec<u64>,
}

impl Default for Hist {
    fn default() -> Self {
        Hist {
            n: vec![0; HIST_BINS],
        }
    }
}

impl Hist {
    pub fn index(ns: u64) -> usize {
        let us = ns as f64 / 1e3;
        if us < 1.0 {
            return 0;
        }
        ((us.ln() / 1.01f64.ln()) as usize).min(HIST_BINS - 1)
    }
    pub fn add_ns(&mut self, ns: u64) {
        self.n[Self::index(ns)] += 1;
    }
    pub fn merge(&mut self, other: &Hist) {
        for (a, b) in self.n.iter_mut().zip(&other.n) {
            *a += *b;
        }
    }
    pub fn total(&self) -> u64 {
        self.n.iter().sum()
    }
    pub fn quantile_ns(&self, q: f64) -> u64 {
        let total = self.total();
        if total == 0 {
            return 0;
        }
        let rank = ((q * total as f64).ceil() as u64).max(1);
        let mut seen = 0;
        for (i, c) in self.n.iter().enumerate() {
            seen += c;
            if seen >= rank {
                return (1.01f64.powf((i + 1) as f64) * 1e3) as u64;
            }
        }
        0
    }
    /// As receipts print it: microseconds with three decimals, nothing rounded away.
    pub fn quantile_us_text(&self, q: f64) -> String {
        format!("{:.3}", self.quantile_ns(q) as f64 / 1000.0)
    }
}

/// Record `i`: its index in the first eight bytes, then 504 bytes that look random and are fixed by the index
/// (splitmix64 seeded with the index), so every engine is handed the same bytes, no two records are alike, and
/// nothing in a record can be compressed or deduplicated. The other language workers fill theirs with zeros.
pub fn payload(i: u64) -> Vec<u8> {
    let mut b = vec![0u8; RECORD_BYTES];
    b[..8].copy_from_slice(&i.to_be_bytes());
    let mut x = i ^ 0x6A09_E667_F3BC_C908;
    for chunk in b[8..].chunks_mut(8) {
        x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = x;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        let n = chunk.len();
        chunk.copy_from_slice(&z.to_be_bytes()[..n]);
    }
    b
}

// ---- engines ----

/// What an engine call can say about its failure. Only the class name and the kind ever reach a receipt, never the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Timeout,
    /// No answer before the deadline: the publish may or may not have been stored.
    AmbiguousTimeout,
    Connection,
    Protocol,
    Other,
}

#[derive(Debug, Clone)]
pub struct EngineError {
    /// A name the ADAPTER wrote into its source (a `'static` string): a message built at run time cannot be put here,
    /// so nothing an engine said can reach a receipt through this field.
    pub class: &'static str,
    pub kind: Kind,
}

impl EngineError {
    pub fn new(class: &'static str, kind: Kind) -> Self {
        EngineError { class, kind }
    }
}

/// `Class:word`: the error class and one fixed word. A class that is not a plain identifier (letters, digits and
/// underscores, not starting with a digit, at most 64 characters) is reported as `Error`, never filtered or kept.
pub fn reason(e: &EngineError) -> String {
    let c = e.class;
    let ident = !c.is_empty()
        && c.len() <= 64
        && !c.chars().next().is_some_and(|x| x.is_ascii_digit())
        && c.chars().all(|x| x.is_ascii_alphanumeric() || x == '_');
    let class = if ident { c } else { "Error" };
    let word = match e.kind {
        Kind::AmbiguousTimeout => "ambiguous-timeout",
        Kind::Timeout => "timeout",
        Kind::Connection => "connection",
        Kind::Protocol => "protocol",
        Kind::Other => "engine-error",
    };
    format!("{class}:{word}")
}

/// One engine. `publish` returns the offset only after the engine's durable acknowledgment. Never retried.
pub trait Adapter: Send + Sync {
    fn publish(&self, data: &[u8]) -> Result<u64, EngineError>;
    fn read(&self, offset: u64) -> Result<Vec<u8>, EngineError>;
    /// How `read` gets a record, printed as `verify_mode`: `per_record` when every read is one request to the engine,
    /// `stream` when the client fetches many records a request and `read` is served from what it fetched. The
    /// read-back times of the two are different measurements and are never set in one column.
    fn read_mode(&self) -> &'static str {
        "per_record"
    }
    /// Called once in every trial, before the clock starts, with the number of producer threads and the group size
    /// (1: one record a request). Whatever the engine's client needs before its first publish (producers,
    /// connections) is made and warmed here, so that no engine's start-up is inside the timed part.
    fn prepare(&self, _workers: usize, _batch: usize) -> Result<(), String> {
        Ok(())
    }
    /// Hands the engine a group of records by the engine's own means and returns once every one of them is
    /// acknowledged or failed: one result per record, in order. Never retried. Without an override the records are
    /// published one after another.
    fn publish_batch(&self, records: &[Vec<u8>]) -> Vec<Result<u64, EngineError>> {
        records.iter().map(|r| self.publish(r)).collect()
    }
    fn close(&self) {}
    fn client_name(&self) -> String;
    fn client_build(&self) -> String {
        "n/a".to_string()
    }
}

#[derive(Default)]
pub struct Outcome {
    pub acked: u64,
    pub elapsed_s: f64,
    pub stop: String,
    pub detail: String,
    pub hist: Hist,
    /// (message index, engine offset) of every acknowledgment
    pub records: Vec<(u64, u64)>,
    pub ambiguous: bool,
}

struct Shared {
    next: u64,
    stop: Option<(String, String)>,
    ambiguous: bool,
}

/// A mutex lock that survives poisoning: a panicking producer must not take the bookkeeping of the others with it.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Part {
    hist: Hist,
    records: Vec<(u64, u64)>,
}

/// Publishes with `workers` synchronous producers until `target` messages are acknowledged, the window (seconds)
/// ends, or a publish fails. The failing publish is not counted and nothing is retried. A failure is never hidden by
/// an earlier "reached" or "window". A producer thread that PANICS is a failure too (the run is FAILED, never
/// "reached"), and every record a producer had acknowledged before it panicked is kept, so the read-back still covers
/// it: each acknowledgment is stored the moment it happens, not when the thread ends.
pub fn run_workload(
    adapter: Arc<dyn Adapter>,
    workers: usize,
    target: u64,
    window_s: f64,
) -> Outcome {
    run_workload_batched(adapter, workers, target, window_s, 1)
}

/// `run_workload` with every producer taking `batch` message indexes a turn (the last turn takes what is left) and
/// handing them to `Adapter::publish_batch`. With a batch of 1 it is `run_workload` exactly. With more, the histogram
/// holds ONE value per group that was acknowledged whole: the time from handing the group over until its last
/// acknowledgment. Every acknowledged record of a group is kept and read back, also when another record of the
/// group failed; the first failure of a group ends the run as a failed publish does.
pub fn run_workload_batched(
    adapter: Arc<dyn Adapter>,
    workers: usize,
    target: u64,
    window_s: f64,
    batch: usize,
) -> Outcome {
    let batch = batch.max(1) as u64;
    let shared = Arc::new(Mutex::new(Shared {
        next: 0,
        stop: None,
        ambiguous: false,
    }));
    let start = Instant::now();
    let deadline = if window_s > 0.0 {
        Some(start + Duration::from_secs_f64(window_s))
    } else {
        None
    };
    let parts: Vec<Arc<Mutex<Part>>> = (0..workers)
        .map(|_| {
            Arc::new(Mutex::new(Part {
                hist: Hist::default(),
                records: Vec::new(),
            }))
        })
        .collect();
    let mut handles = Vec::new();
    for part in &parts {
        let (shared, adapter, part) = (shared.clone(), adapter.clone(), part.clone());
        handles.push(std::thread::spawn(move || loop {
            let i = {
                let mut s = lock(&shared);
                if s.stop.is_none() && deadline.is_some_and(|d| Instant::now() >= d) {
                    s.stop = Some((WINDOW.to_string(), String::new()));
                }
                if s.stop.is_some() {
                    break;
                }
                let i = s.next;
                if i >= target {
                    s.stop = Some((REACHED.to_string(), String::new()));
                    break;
                }
                s.next = i + batch.min(target - i);
                i
            };
            if batch > 1 {
                let size = batch.min(target - i);
                let group: Vec<Vec<u8>> = (i..i + size).map(payload).collect();
                let begin = Instant::now();
                let results = adapter.publish_batch(&group);
                let elapsed = begin.elapsed().as_nanos() as u64;
                let mut failure: Option<(String, bool)> = None;
                if results.len() as u64 != size {
                    failure = Some((format!("batch {i}: IncompleteBatch:protocol"), false));
                }
                {
                    let mut p = lock(&part);
                    for (j, r) in results.iter().enumerate().take(size as usize) {
                        match r {
                            Ok(offset) => p.records.push((i + j as u64, *offset)), // kept at once, as a single publish is
                            Err(e) if failure.is_none() => {
                                failure = Some((
                                    format!("publish {}: {}", i + j as u64, reason(e)),
                                    e.kind == Kind::AmbiguousTimeout,
                                ))
                            }
                            Err(_) => {}
                        }
                    }
                    if failure.is_none() {
                        p.hist.add_ns(elapsed);
                    }
                }
                if let Some((text, ambiguous)) = failure {
                    let mut s = lock(&shared);
                    if s.stop.as_ref().is_none_or(|(k, _)| k != FAILED) {
                        s.stop = Some((FAILED.to_string(), text));
                    }
                    s.ambiguous |= ambiguous;
                    break;
                }
                continue;
            }
            let begin = Instant::now();
            match adapter.publish(&payload(i)) {
                Ok(offset) => {
                    let mut p = lock(&part);
                    p.hist.add_ns(begin.elapsed().as_nanos() as u64);
                    p.records.push((i, offset)); // kept at once: a later panic cannot lose it
                }
                Err(e) => {
                    let mut s = lock(&shared);
                    if s.stop.as_ref().is_none_or(|(k, _)| k != FAILED) {
                        s.stop = Some((FAILED.to_string(), format!("publish {i}: {}", reason(&e))));
                    }
                    s.ambiguous |= e.kind == Kind::AmbiguousTimeout;
                    break;
                }
            }
        }));
    }
    let panicked = handles
        .into_iter()
        .map(|h| h.join().is_err())
        .filter(|p| *p)
        .count();
    let mut out = Outcome {
        elapsed_s: start.elapsed().as_secs_f64(),
        ..Default::default()
    };
    for part in &parts {
        let p = lock(part);
        out.hist.merge(&p.hist);
        out.records.extend(p.records.iter().copied());
    }
    out.acked = out.records.len() as u64;
    let mut s = lock(&shared);
    if panicked > 0 {
        // Whatever else was decided, a panicking producer makes this a failed run.
        s.stop = Some((
            FAILED.to_string(),
            format!("ProducerPanic:panic in {panicked} producer threads"),
        ));
    }
    let (kind, text) = s
        .stop
        .clone()
        .unwrap_or((REACHED.to_string(), String::new()));
    out.detail = if kind == FAILED {
        format!("{text} (after {} acknowledged)", out.acked)
    } else {
        text
    };
    out.stop = kind;
    out.ambiguous = s.ambiguous;
    out
}

/// Reads every acknowledged record back in offset order; returns "" or a plain-words failure.
pub fn verify(adapter: &dyn Adapter, records: &[(u64, u64)]) -> String {
    let mut sorted = records.to_vec();
    sorted.sort_by_key(|r| r.1);
    for (i, offset) in sorted {
        match adapter.read(offset) {
            Err(e) => return format!("record {i} at {offset}: read {}", reason(&e)),
            Ok(got) if got != payload(i) => {
                return format!(
                    "record {i} at {offset}: the bytes read back differ from the bytes published"
                )
            }
            Ok(_) => {}
        }
    }
    String::new()
}

/// A stream ID is "<milliseconds>-<sequence>"; packed into one integer as the other harnesses do.
pub fn pack_id(id: &str) -> Result<u64, String> {
    let (ms, seq) = id.split_once('-').ok_or("stream id has no sequence")?;
    let (ms, seq): (u64, u64) = (
        ms.parse().map_err(|_| "bad milliseconds")?,
        seq.parse().map_err(|_| "bad sequence")?,
    );
    if seq >= 1 << 16 {
        return Err("stream id sequence does not fit".into());
    }
    Ok((ms << 16) | seq)
}

pub fn unpack_id(offset: u64) -> String {
    format!("{}-{}", offset >> 16, offset & 0xFFFF)
}

/// A value that stays ONE whitespace-free token, so the line parses as key=value pairs.
fn token(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join("_")
}

/// One line. `result=FAILED` whenever the run failed or its read-back did not verify; `records/s` counts verified
/// messages only.
#[allow(clippy::too_many_arguments)]
pub fn receipt_line(
    engine: &str,
    workers: usize,
    res: &Outcome,
    verified: u64,
    client: &str,
    rss_kib: u64,
    rss_source: &str,
    build: &str,
) -> String {
    let ok = res.stop == REACHED || res.stop == WINDOW;
    let rate = if res.elapsed_s > 0.0 {
        verified as f64 / res.elapsed_s
    } else {
        0.0
    };
    let mut f: Vec<String> = vec![
        format!("engine={engine}"),
        format!("workers={workers}"),
        format!("result={}", if ok { "ok" } else { "FAILED" }),
        format!("acked={}", res.acked),
        format!("verified={verified}"),
        format!("records/s={rate:.0}"),
        format!("elapsed_s={:.2}", res.elapsed_s),
        format!("p50_us={}", res.hist.quantile_us_text(0.50)),
        format!("p95_us={}", res.hist.quantile_us_text(0.95)),
        format!("p99_us={}", res.hist.quantile_us_text(0.99)),
        format!("p99_9_us={}", res.hist.quantile_us_text(0.999)),
        format!("p99_99_us={}", res.hist.quantile_us_text(0.9999)),
        "quantiles=bin-upper-1pct".to_string(),
        format!("client_rss_KiB={rss_kib}"),
        format!("client_rss_source={rss_source}"),
        "lang=rust".to_string(),
        format!("client={}", token(client)),
        format!("client_build={}", token(build)),
    ];
    if res.ambiguous {
        f.push("ambiguous=1".to_string());
    }
    f.push(format!("stop={}", res.stop));
    if !res.detail.is_empty() {
        let d: String = res
            .detail
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || "_.:,()/-".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .take(200)
            .collect();
        f.push(format!("detail={d}"));
    }
    f.join(" ")
}

// ---- client memory ----

/// This process's peak resident size: the kernel's VmHWM on Linux, else the largest `ps` sample (a thread samples
/// every 200 ms from `start`). The two are different measurements and the receipt names which one it is.
pub struct Rss {
    max: Arc<AtomicU64>,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

fn vm_hwm_kib() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = text.lines().find(|l| l.starts_with("VmHWM:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

fn ps_rss_kib() -> Option<u64> {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

impl Rss {
    pub fn start() -> Rss {
        let r = Rss {
            max: Arc::new(AtomicU64::new(0)),
            stop: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        if vm_hwm_kib().is_none() {
            let (max, stop) = (r.max.clone(), r.stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if let Some(k) = ps_rss_kib() {
                        max.fetch_max(k, Ordering::Relaxed);
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            });
        }
        r
    }
    pub fn peak_kib(&self) -> u64 {
        vm_hwm_kib().unwrap_or_else(|| self.max.load(Ordering::Relaxed))
    }
    pub fn source(&self) -> &'static str {
        if vm_hwm_kib().is_some() {
            "VmHWM"
        } else {
            "ps-sampled"
        }
    }
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

// ---- panics ----

/// The sentence a panic prints, in place of the default hook's message and payload: a panic raised by an adapter or by a
/// client library can carry anything (an address, a credential), and the default hook would print it to stderr.
pub const PANIC_SENTENCE: &str = "worker: an internal error stopped the run (details are withheld)";

/// Replaces the panic hook with one that prints only `PANIC_SENTENCE`. Call it first thing in `main`.
pub fn quiet_panics() {
    std::panic::set_hook(Box::new(|_| {
        let _ = writeln!(std::io::stderr(), "{PANIC_SENTENCE}");
    }));
}

// ---- the command line ----

/// Creates one adapter from (address, token, workers); it may connect.
pub type Factory = Box<dyn Fn(&str, &str, usize) -> Result<Arc<dyn Adapter>, String> + Send + Sync>;

fn parse_args(argv: &[String]) -> Result<(BTreeMap<String, String>, bool), String> {
    let mut map = BTreeMap::new();
    let mut require_known_build = false;
    let mut i = 0;
    while i < argv.len() {
        let k = &argv[i];
        if k == "--require-known-build" {
            require_known_build = true;
            i += 1;
            continue;
        }
        if !k.starts_with("--") || i + 1 >= argv.len() {
            return Err(format!("usage error near {k}"));
        }
        map.insert(k[2..].to_string(), argv[i + 1].clone());
        i += 2;
    }
    Ok((map, require_known_build))
}

/// One trial; prints one receipt line to `out`. Usage errors return 2. A publish failure is a result, never an exit code.
pub fn run(
    argv: &[String],
    env: &BTreeMap<String, String>,
    out: &mut dyn Write,
    err: &mut dyn Write,
    engines: &BTreeMap<String, Factory>,
) -> i32 {
    let usage = "usage: --engine E --addr host:port [--workers N>=1] [--target N>=1] [--window S, 0 to 86400] [--require-known-build]; BENCH_BATCH_SIZE=N (1 to 256) in the environment publishes in groups of N";
    let (a, require_known_build) = match parse_args(argv) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "{e}\n{usage}");
            return 2;
        }
    };
    let get = |k: &str, d: &str| a.get(k).cloned().unwrap_or_else(|| d.to_string());
    let (workers, target, window): (Result<usize, _>, Result<u64, _>, Result<f64, _>) = (
        get("workers", "1").parse(),
        get("target", "2000").parse(),
        get("window", "0").parse(),
    );
    let (workers, target, window) = match (workers, target, window) {
        (Ok(w), Ok(t), Ok(s))
            if (1..=100_000).contains(&w) && t >= 1 && (0.0..=MAX_WINDOW_SECONDS).contains(&s) =>
        {
            (w, t, s)
        } // NaN fails the range
        _ => {
            let _ = writeln!(err, "--workers and --target must be whole numbers of at least 1 and --window a number from 0 to 86400\n{usage}");
            return 2;
        }
    };
    // The group size comes from the environment, as in the JavaScript worker, so the trial driver needs no new argument.
    let batch = match env.get("BENCH_BATCH_SIZE").map(|v| v.parse::<usize>()) {
        None => 1,
        Some(Ok(n)) if (1..=MAX_BATCH).contains(&n) => n,
        Some(_) => {
            let _ = writeln!(err, "BENCH_BATCH_SIZE must be 1 to {MAX_BATCH}");
            return 2;
        }
    };
    let (Some(engine), Some(addr)) = (a.get("engine"), a.get("addr")) else {
        let _ = writeln!(err, "{usage}");
        return 2;
    };
    let Some(factory) = engines.get(engine) else {
        let _ = writeln!(
            err,
            "unknown engine '{engine}' (have {})",
            engines.keys().cloned().collect::<Vec<_>>().join(", ")
        );
        return 2;
    };
    let adapter = match factory(
        addr,
        env.get("BENCH_TOKEN").map(String::as_str).unwrap_or(""),
        workers,
    ) {
        Ok(ad) => ad,
        Err(_) => {
            // The reason is deliberately not printed: a connection error can carry the address and credentials.
            let _ = writeln!(err, "could not set up the {engine} adapter");
            return 1;
        }
    };
    if require_known_build && adapter.client_build() == "unknown" {
        adapter.close();
        let _ = writeln!(err, "the client build is unknown (no git commit could be read); refusing to run a gated trial");
        return 2;
    }
    // Everything a client needs before its first publish is made here: the clock starts in run_workload_batched.
    if adapter.prepare(workers, batch).is_err() {
        adapter.close();
        let _ = writeln!(
            err,
            "could not set up the {engine} adapter for {workers} producers in groups of {batch}"
        );
        return 1;
    }
    let rss = Rss::start();
    let mut res = run_workload_batched(adapter.clone(), workers, target, window, batch);
    let mut verified = 0;
    let reading = Instant::now();
    if res.stop != FAILED || !res.records.is_empty() {
        // also read back what a failed run acknowledged
        let why = verify(adapter.as_ref(), &res.records);
        if why.is_empty() {
            verified = res.acked;
        } else {
            res.stop = VERIFY.to_string();
            res.detail = why;
        }
    }
    // How long the read-back of every acknowledged record took, in offset order, and how the adapter reads
    // (verify_mode). It is outside the rate and the quantiles; it is printed because an engine that is slow to read
    // its own log should show it. Times of different modes are different measurements.
    let verify_s = reading.elapsed().as_secs_f64();
    let verify_mode = adapter.read_mode();
    adapter.close();
    rss.stop();
    let line = receipt_line(
        &format!("rust-{engine}"),
        workers,
        &res,
        verified,
        &adapter.client_name(),
        rss.peak_kib(),
        rss.source(),
        &adapter.client_build(),
    );
    // As the JavaScript worker marks it: the quantiles of a grouped trial are of whole groups, never of single records.
    let grouped = if batch > 1 {
        format!(" batch_size={batch} latency_unit=batch")
    } else {
        String::new()
    };
    let _ = writeln!(
        out,
        "{line} verify_s={verify_s:.2} verify_mode={verify_mode}{grouped}"
    );
    0
}
