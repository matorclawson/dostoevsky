//! One server process of a trial, and its memory. It is the same for every engine, so every engine is measured the
//! same way:
//!
//! - `VmHWM` (Linux): the kernel's own peak resident size of each process, read from procfs.
//! - `ps-sampled` (elsewhere): the current resident size from `ps -o rss=` at each sample; the peak is the largest
//!   sample, so a spike shorter than the sampling interval can be missed. Not comparable with `VmHWM`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const SIGINT: i32 = 2;
pub const SIGKILL: i32 = 9;
pub const SIGTERM: i32 = 15;
/// The status a JVM reports after it trapped SIGTERM and finished a clean shutdown.
const EXIT_SIGTERM: i32 = 128 + SIGTERM;

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

/// Sends `sig` to a process, or to a group when `pid` is negative. False when nothing was there to take it.
fn send(pid: i32, sig: i32) -> bool {
    // SAFETY: kill takes two integers and touches no memory of this process.
    unsafe { kill(pid, sig) == 0 }
}

pub const SOURCE: &str = if cfg!(target_os = "linux") {
    "VmHWM"
} else {
    "ps-sampled"
};

#[derive(Default)]
struct Readings {
    /// pid to the highest reading seen, in KiB.
    peak: HashMap<u32, u64>,
    /// The tree's current resident size at every sample since the last `mark_steady`, in KiB.
    resident: Vec<u64>,
}

/// Reads "Name:   N kB" from a /proc/<pid>/status text.
fn status_kib(status: &str, name: &str) -> Option<u64> {
    status
        .lines()
        .find_map(|l| l.strip_prefix(name))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// `root` and every process below it, given each process's parent.
fn descendants(parent: &HashMap<u32, u32>, root: u32) -> Vec<u32> {
    let mut out = vec![root];
    let mut seen = HashSet::from([root]);
    loop {
        let before = out.len();
        for (&pid, ppid) in parent {
            if seen.contains(ppid) && seen.insert(pid) {
                out.push(pid);
            }
        }
        if out.len() == before {
            return out;
        }
    }
}

/// The reading of each process of the tree, and the tree's current resident size.
fn snapshot(root: u32) -> Result<(HashMap<u32, u64>, u64), String> {
    let mut readings = HashMap::new();
    let mut now = 0;
    if cfg!(target_os = "linux") {
        let mut parent = HashMap::new();
        for entry in fs::read_dir("/proc")
            .map_err(|e| format!("/proc: {e}"))?
            .flatten()
        {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            // pid (comm) state ppid ...: comm can contain spaces and parentheses.
            let ppid = stat
                .rfind(')')
                .and_then(|i| stat[i + 1..].split_whitespace().nth(1))
                .and_then(|p| p.parse().ok());
            if let Some(ppid) = ppid {
                parent.insert(pid, ppid);
            }
        }
        for pid in descendants(&parent, root) {
            let Ok(status) = fs::read_to_string(format!("/proc/{pid}/status")) else {
                continue;
            };
            if let Some(kib) = status_kib(&status, "VmHWM:") {
                readings.insert(pid, kib);
                now += status_kib(&status, "VmRSS:").unwrap_or(0);
            }
        }
    } else {
        let out = Command::new("ps")
            .args(["-A", "-o", "pid=,ppid=,rss="])
            .output()
            .map_err(|e| format!("ps: {e}"))?;
        if !out.status.success() {
            return Err(format!("ps: {}", out.status));
        }
        let mut parent = HashMap::new();
        let mut rss = HashMap::new();
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let f: Vec<_> = line.split_whitespace().collect();
            if f.is_empty() {
                continue;
            }
            match (
                f.len(),
                f[0].parse::<u32>(),
                f.get(1).map(|x| x.parse::<u32>()),
                f.get(2).map(|x| x.parse::<u64>()),
            ) {
                (3, Ok(pid), Some(Ok(ppid)), Some(Ok(kib))) => {
                    parent.insert(pid, ppid);
                    rss.insert(pid, kib);
                }
                _ => return Err(format!("unexpected ps line {line:?}")),
            }
        }
        for pid in descendants(&parent, root) {
            if let Some(&kib) = rss.get(&pid) {
                readings.insert(pid, kib);
                now += kib;
            }
        }
    }
    if readings.is_empty() {
        return Err(format!("no {SOURCE} reading for pid {root}"));
    }
    Ok((readings, now))
}

fn record(root: u32, readings: &Mutex<Readings>) {
    // A missed sample is allowed; `peak_kib` fails if the server was never measured.
    let Ok((seen, now)) = snapshot(root) else {
        return;
    };
    let mut r = readings.lock().unwrap_or_else(|e| e.into_inner());
    for (pid, kib) in seen {
        let at = r.peak.entry(pid).or_insert(0);
        *at = (*at).max(kib);
    }
    if now > 0 {
        r.resident.push(now);
    }
}

/// The middle value, the lower of the two of an even count.
fn median(mut v: Vec<u64>) -> u64 {
    v.sort_unstable();
    v.get(v.len().saturating_sub(1) / 2).copied().unwrap_or(0)
}

/// A running server, in its own process group, and its sampler. Dropping it without `stop` kills the group.
pub struct Proc {
    child: Child,
    readings: Arc<Mutex<Readings>>,
    done: Arc<AtomicBool>,
    sampler: Option<JoinHandle<()>>,
    stopped: bool,
}

impl Proc {
    /// Starts `bin` with stdout and stderr appended to `log`, and samples its process tree every `interval`.
    pub fn start(
        bin: &str,
        args: &[String],
        env: &[(String, String)],
        log: &std::path::Path,
        interval: Duration,
    ) -> Result<Self, String> {
        // Each ps sample lists every process on the machine, so it is taken less often.
        let interval = if cfg!(target_os = "linux") {
            interval
        } else {
            interval.max(Duration::from_millis(200))
        };
        // Memory is part of every server receipt, so a host that cannot report it fails the trial.
        snapshot(std::process::id())
            .map_err(|e| format!("server memory cannot be measured ({SOURCE}): {e}"))?;
        let out = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .map_err(|e| format!("{}: {e}", log.display()))?;
        let err = out.try_clone().map_err(|e| e.to_string())?;
        let child = Command::new(bin)
            .args(args)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .process_group(0)
            .spawn()
            .map_err(|e| format!("start {bin}: {e}"))?;
        let readings = Arc::new(Mutex::new(Readings::default()));
        let done = Arc::new(AtomicBool::new(false));
        let pid = child.id();
        // One reading before this returns: a server that stops at once still has a measurement.
        record(pid, &readings);
        let (r, d) = (readings.clone(), done.clone());
        let sampler = std::thread::spawn(move || {
            while !d.load(Ordering::Relaxed) {
                std::thread::park_timeout(interval);
                record(pid, &r);
            }
        });
        Ok(Self {
            child,
            readings,
            done,
            sampler: Some(sampler),
            stopped: false,
        })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Whether the server has already exited.
    pub fn exited(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }

    /// Takes one reading now.
    pub fn sample(&self) {
        record(self.pid(), &self.readings)
    }

    /// The sum over every process the tree ever held of its highest reading. It fails, rather than reporting zero,
    /// when the server process itself was never measured.
    pub fn peak_kib(&self) -> Result<u64, String> {
        let r = self.readings.lock().unwrap_or_else(|e| e.into_inner());
        if r.peak.get(&self.pid()).is_none_or(|&v| v == 0) {
            return Err(format!(
                "server memory unavailable: no {SOURCE} reading was ever taken for pid {}",
                self.pid()
            ));
        }
        Ok(r.peak.values().sum())
    }

    /// Forgets the resident sizes so far, so that the steady figure speaks about the server at work.
    pub fn mark_steady(&self) {
        self.readings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .resident
            .clear()
    }

    /// The median current resident size of the tree since `mark_steady`, and the number of samples.
    pub fn steady_kib(&self) -> (u64, usize) {
        let v = self
            .readings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .resident
            .clone();
        let n = v.len();
        (median(v), n)
    }

    /// Asks the whole group to terminate and kills it after `grace`.
    ///
    /// A SIGTERM death, or exit 143 confirmed by `clean` from the server's own files, counts as success only when
    /// the server was running when it was signaled. A server that had to be killed has failed.
    pub fn stop(
        &mut self,
        grace: Duration,
        clean: Option<&dyn Fn() -> Result<(), String>>,
    ) -> Result<(), String> {
        if self.stopped {
            return Ok(());
        }
        self.sample();
        let pid = self.pid() as i32;
        let mut status = self.exited();
        let exited_first = status.is_some();
        // The child is not reaped yet, so its pid cannot have been reused.
        let delivered = !exited_first && send(pid, SIGTERM);
        send(-pid, SIGTERM);
        let mut killed = false;
        let deadline = Instant::now() + grace;
        while status.is_none() {
            if Instant::now() >= deadline {
                killed = true;
                send(-pid, SIGKILL);
                status = Some(self.child.wait().map_err(|e| e.to_string())?);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            status = self.exited();
        }
        let left_over = reap_group(pid, Duration::from_secs(1));
        self.finish();
        let status = status.ok_or("no exit status")?;
        if killed {
            return Err(format!(
                "server did not stop within the grace period and was killed: {status}"
            ));
        }
        judge(status, exited_first, delivered, clean)?;
        if left_over {
            return Err("the server left processes in its group that had to be killed".into());
        }
        Ok(())
    }

    fn finish(&mut self) {
        self.stopped = true;
        self.done.store(true, Ordering::Relaxed);
        if let Some(h) = self.sampler.take() {
            h.thread().unpark();
            let _ = h.join();
        }
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        if !self.stopped {
            send(-(self.pid() as i32), SIGKILL);
            let _ = self.child.wait();
            self.finish();
        }
    }
}

/// Waits briefly for the members of the leader's group to exit, then kills what is left. True when it had to.
fn reap_group(group: i32, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    while send(-group, 0) {
        if Instant::now() >= deadline {
            return send(-group, SIGKILL);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// Runs a blocking call on a thread of its own, so that a stop does not wait for it. A call that is given up on is
/// left behind: the driver is on its way out.
pub fn cancellable<T: Send + 'static>(
    cancelled: &dyn Fn() -> bool,
    call: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (done, result) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = done.send(call());
    });
    loop {
        match result.recv_timeout(Duration::from_millis(20)) {
            Ok(r) => return r,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !cancelled() => {}
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return Err("start cancelled".into()),
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// Whether the leader's exit is a clean stop.
fn judge(
    status: ExitStatus,
    exited_first: bool,
    delivered: bool,
    clean: Option<&dyn Fn() -> Result<(), String>>,
) -> Result<(), String> {
    if status.success() || (status.signal() == Some(SIGTERM) && delivered && !exited_first) {
        return Ok(());
    }
    if status.code() != Some(EXIT_SIGTERM) {
        return Err(format!("server ended with {status}"));
    }
    if exited_first {
        return Err(format!(
            "server exited with status {EXIT_SIGTERM} on its own, before it was stopped"
        ));
    }
    if !delivered {
        return Err(format!(
            "server exited with status {EXIT_SIGTERM} but our SIGTERM was not delivered to it"
        ));
    }
    match clean {
        None => Err(format!(
            "server exited with status {EXIT_SIGTERM} and no clean-shutdown check was given"
        )),
        Some(check) => check().map_err(|e| {
            format!("server exited with status {EXIT_SIGTERM} but its shutdown is not confirmed clean: {e}")
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exit(code: i32) -> ExitStatus {
        ExitStatus::from_raw(code << 8)
    }

    #[test]
    fn exit_143_counts_only_after_our_signal_and_a_clean_shutdown() {
        let clean: &dyn Fn() -> Result<(), String> = &|| Ok(());
        let dirty: &dyn Fn() -> Result<(), String> = &|| Err("no marker".into());
        assert!(judge(exit(143), false, true, Some(clean)).is_ok());
        assert!(judge(exit(143), false, true, Some(dirty)).is_err());
        assert!(judge(exit(143), false, true, None).is_err());
        assert!(judge(exit(143), true, false, Some(clean)).is_err());
        assert!(judge(exit(143), false, false, Some(clean)).is_err());
        assert!(judge(exit(1), false, true, Some(clean)).is_err());
        assert!(judge(ExitStatus::from_raw(SIGTERM), false, true, None).is_ok());
        assert!(judge(ExitStatus::from_raw(SIGTERM), true, false, None).is_err());
        assert!(judge(ExitStatus::from_raw(SIGKILL), false, true, None).is_err());
    }

    #[test]
    fn the_tree_the_median_and_status_lines() {
        let parent = HashMap::from([(2, 1), (3, 2), (4, 1), (5, 9)]);
        let mut got = descendants(&parent, 2);
        got.sort_unstable();
        assert_eq!(got, [2, 3]);
        assert_eq!(median(vec![]), 0);
        assert_eq!(median(vec![5, 1, 9, 3]), 3);
        assert_eq!(
            status_kib("Name:\tx\nVmHWM:\t  42 kB\n", "VmHWM:"),
            Some(42)
        );
        assert_eq!(status_kib("VmRSS: 7 kB\n", "VmHWM:"), None);
    }

    #[test]
    fn a_descendant_that_has_to_be_killed_fails_the_trial() {
        let log = std::env::temp_dir().join(format!("serve-orphan-{}.log", std::process::id()));
        let script = "/bin/sh -c \"trap '' TERM; exec sleep 30\" & wait";
        let args = ["-c".to_string(), script.to_string()];
        let mut p = Proc::start("/bin/sh", &args, &[], &log, Duration::from_millis(50)).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let group = p.pid() as i32;
        let e = p.stop(Duration::from_secs(5), None).unwrap_err();
        assert!(e.contains("left processes"), "{e}");
        std::thread::sleep(Duration::from_millis(100));
        assert!(!send(-group, 0));
        let _ = fs::remove_file(log);
    }

    #[test]
    fn a_server_that_ignores_sigterm_is_killed_and_fails() {
        let log = std::env::temp_dir().join(format!("serve-ignore-{}.log", std::process::id()));
        let args = [
            "-c".to_string(),
            "trap '' TERM; sleep 30 & wait".to_string(),
        ];
        let mut p = Proc::start("/bin/sh", &args, &[], &log, Duration::from_millis(50)).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(p.peak_kib().unwrap() > 0);
        let e = p.stop(Duration::from_millis(300), None).unwrap_err();
        assert!(e.contains("was killed"), "{e}");
        assert!(!send(p.pid() as i32, 0));
        let _ = fs::remove_file(log);
    }
}
