//! The engine servers the benchmarks talk to, one per trial, with the durability settings listed in
//! benchmarks/comparison/ENGINES.md. Each gets a private loopback port and a random token, and the process answering
//! is checked to be the launched one.

use crate::kafka;
use crate::proc::{cancellable, Proc};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const ENGINES: [&str; 5] = ["gateway", "native", "redis", "nats", "kafka"];

/// The persistence part of every Redis and Valkey configuration: the append-only file synced on every write.
const REDIS_DURABILITY: &str = "appendonly yes\nappendfsync always\nsave \"\"\n";

pub fn redis_config(dir: &Path, port: u16, token: &str) -> String {
    format!(
        "port {port}\nbind 127.0.0.1\nprotected-mode yes\nrequirepass {token}\ndir {:?}\n{REDIS_DURABILITY}",
        dir.display().to_string()
    )
}

/// `sync_interval: always` syncs every write (nats-server v2.15.3, server/opts.go).
pub fn nats_config(dir: &Path, port: u16, token: &str, name: &str) -> String {
    format!(
        "listen: 127.0.0.1:{port}\nserver_name: {name:?}\nauthorization {{ token: {token:?} }}\njetstream {{ store_dir: {:?}\n sync_interval: always }}\n",
        dir.join("nats").display().to_string()
    )
}

pub struct Options<'a> {
    /// The server executable; not used by kafka.
    pub bin: &'a str,
    /// kafka: the unpacked distribution and the JDK.
    pub home: &'a str,
    pub java: &'a str,
    /// A private directory for this trial.
    pub dir: &'a Path,
    /// Stops the start.
    pub cancelled: &'a dyn Fn() -> bool,
}

pub struct Server {
    pub addr: String,
    /// Empty for kafka, which has none.
    pub token: String,
    pub proc: Proc,
    /// kafka: where the clean-shutdown marker appears.
    kafka_logs: Option<PathBuf>,
}

impl Server {
    /// Ends the server and its children and reports whether it stopped cleanly.
    pub fn stop(&mut self) -> Result<(), String> {
        match self.kafka_logs.clone() {
            Some(logs) => self.proc.stop(
                Duration::from_secs(60),
                Some(&|| kafka::clean_shutdown(&logs)),
            ),
            None => self.proc.stop(Duration::from_secs(30), None),
        }
    }
}

fn random_hex(bytes: usize) -> Result<String, String> {
    let mut raw = vec![0; bytes];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut raw))
        .map_err(|e| format!("/dev/urandom: {e}"))?;
    Ok(raw.iter().map(|b| format!("{b:02x}")).collect())
}

/// A loopback port that was free a moment ago. Another process could still take it, which fails the trial.
pub fn free_port() -> Result<u16, String> {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .map_err(|e| format!("no free port: {e}"))
}

/// Starts the engine's server and returns once it answers as the launched process.
pub fn start(engine: &str, o: &Options) -> Result<Server, String> {
    let sample = Duration::from_millis(50);
    if !ENGINES.contains(&engine) {
        return Err(format!(
            "unknown engine {engine:?} (have {})",
            ENGINES.join(", ")
        ));
    }
    if engine == "kafka" {
        let ports = (free_port()?, free_port()?);
        let k = kafka::start(o.home, o.java, o.dir, ports, sample, o.cancelled)
            .map_err(|e| format!("kafka: {e}"))?;
        return Ok(Server {
            addr: k.addr,
            token: String::new(),
            proc: k.proc,
            kafka_logs: Some(k.log_dir),
        });
    }
    if o.bin.is_empty() {
        return Err(format!("{engine}: no server binary given"));
    }
    let port = free_port()?;
    let token = random_hex(32)?;
    // A separate random value: the server's name is not derived from its secret.
    let name = format!("bench-{}", random_hex(8)?);
    let addr = format!("127.0.0.1:{port}");
    let conf = o.dir.join("server.conf");
    let write =
        |text: String| std::fs::write(&conf, text).map_err(|e| format!("{}: {e}", conf.display()));
    let mut env = vec![];
    let args = match engine {
        "redis" => {
            write(redis_config(o.dir, port, &token))?;
            vec![conf.display().to_string()]
        }
        "nats" => {
            write(nats_config(o.dir, port, &token, &name))?;
            vec!["-c".to_string(), conf.display().to_string()]
        }
        _ => {
            env.push(("DOSTOEVSKY_TOKEN".to_string(), token.clone()));
            vec![
                "-listen".to_string(),
                addr.clone(),
                "-data".to_string(),
                o.dir.join("data").display().to_string(),
            ]
        }
    };
    let mut proc = Proc::start(o.bin, &args, &env, &o.dir.join("server.log"), sample)?;
    let deadline = Instant::now() + Duration::from_secs(60);
    // A server that stops the start, by exiting or by a cancel, is killed when `proc` is dropped.
    loop {
        if (o.cancelled)() {
            return Err(format!("{engine}: start cancelled"));
        }
        if let Some(s) = proc.exited() {
            return Err(format!("{engine}: server exited before it was ready: {s}"));
        }
        if TcpStream::connect(&addr).is_ok() {
            break;
        }
        if Instant::now() >= deadline {
            return Err(format!("{engine}: server not ready on {addr}"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let probe = (engine.to_string(), addr.clone(), token.clone(), name);
    cancellable(o.cancelled, move || {
        confirm(&probe.0, &probe.1, &probe.2, &probe.3)
    })
    .map_err(|e| format!("{engine}: {e}"))?;
    proc.sample();
    Ok(Server {
        addr,
        token,
        proc,
        kafka_logs: None,
    })
}

/// Checks that the process answering on `addr` is the launched server, by a secret only it was given.
fn confirm(engine: &str, addr: &str, token: &str, name: &str) -> Result<(), String> {
    let io = |e: std::io::Error| e.to_string();
    let wait = Some(Duration::from_secs(10));
    let mut c = TcpStream::connect(addr).map_err(io)?;
    c.set_read_timeout(wait).map_err(io)?;
    c.set_write_timeout(wait).map_err(io)?;
    match engine {
        "native" => {
            // HELLO: magic, version 1, zero, token length, token. WELCOME: 17 bytes, little-endian.
            let mut hello = b"DSTV\x01\0\0\0".to_vec();
            hello.extend((token.len() as u16).to_le_bytes());
            hello.extend(token.as_bytes());
            c.write_all(&hello).map_err(io)?;
            let mut w = [0; 17];
            c.read_exact(&mut w).map_err(io)?;
            let max_body = u32::from_le_bytes(w[7..11].try_into().unwrap());
            let window = u16::from_le_bytes(w[11..13].try_into().unwrap());
            let window_bytes = u32::from_le_bytes(w[13..17].try_into().unwrap());
            if &w[..4] != b"DSTV"
                || w[4] != 0
                || w[5..7] != [1, 0]
                || max_body != (1 << 20) + (8 << 10)
                || window < 1
                || window_bytes < max_body + 10
            {
                return Err(format!(
                    "the server did not welcome this trial's token: {w:?}"
                ));
            }
        }
        "gateway" => {
            // Each probe goes out in one write: a server may act on the first packet it reads.
            let request = format!("GET /dostoevsky/client/v1/read?topic=events&partition=0&offset=0&wait_ms=0 HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n");
            c.write_all(request.as_bytes()).map_err(io)?;
            let mut line = String::new();
            BufReader::new(c).read_line(&mut line).map_err(io)?;
            if !matches!(line.split_whitespace().nth(1), Some("200" | "204")) {
                return Err(format!(
                    "the gateway answered {:?} to an authorized read",
                    line.trim()
                ));
            }
        }
        "redis" => {
            c.write_all(format!("AUTH {token}\r\nPING\r\n").as_bytes())
                .map_err(io)?;
            let mut r = BufReader::new(c);
            for want in ["+OK", "+PONG"] {
                let mut line = String::new();
                r.read_line(&mut line).map_err(io)?;
                if line.trim() != want {
                    return Err(format!("redis answered {:?}, wanted {want}", line.trim()));
                }
            }
        }
        _ => {
            let mut line = String::new();
            BufReader::new(c).read_line(&mut line).map_err(io)?;
            if !line.starts_with("INFO ") || !line.contains(&format!("\"server_name\":\"{name}\""))
            {
                return Err(format!(
                    "the process answering is not the launched nats-server: {line:?}"
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configs_carry_the_documented_durability() {
        let dir = Path::new("/tmp/a b\"c");
        let redis = redis_config(dir, 1, "t");
        assert!(
            redis.contains("appendfsync always\n") && redis.contains("dir \"/tmp/a b\\\"c\"\n")
        );
        let nats = nats_config(dir, 1, "t", "bench-x");
        assert!(
            nats.contains("sync_interval: always") && nats.contains("server_name: \"bench-x\"")
        );
        assert!(kafka::config(dir, 1, 2).contains("\nlog.flush.interval.messages=1\n"));
    }
}
