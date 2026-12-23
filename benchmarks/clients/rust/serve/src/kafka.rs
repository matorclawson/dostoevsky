//! A fresh single-node Kafka broker for one trial. The two requests the driver makes (Metadata v4 for the cluster ID
//! and the topic's leader, CreateTopics v2) are written out here, so that the driver needs no Kafka library.

use crate::proc::{cancellable, Proc};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The one topic every Kafka trial uses.
pub const TOPIC: &str = "events";

/// One trial's server.properties (KRaft); the durability keys are listed in benchmarks/comparison/ENGINES.md.
pub fn config(dir: &Path, port: u16, controller: u16) -> String {
    [
        "process.roles=broker,controller".to_string(),
        "node.id=1".into(),
        format!("controller.quorum.bootstrap.servers=127.0.0.1:{controller}"),
        format!("listeners=PLAINTEXT://127.0.0.1:{port},CONTROLLER://127.0.0.1:{controller}"),
        format!("advertised.listeners=PLAINTEXT://127.0.0.1:{port}"),
        "controller.listener.names=CONTROLLER".into(),
        "listener.security.protocol.map=CONTROLLER:PLAINTEXT,PLAINTEXT:PLAINTEXT".into(),
        "inter.broker.listener.name=PLAINTEXT".into(),
        format!("log.dirs={}", dir.join("kafka-logs").display()),
        "num.partitions=1".into(),
        "default.replication.factor=1".into(),
        "min.insync.replicas=1".into(),
        "offsets.topic.replication.factor=1".into(),
        "transaction.state.log.replication.factor=1".into(),
        "transaction.state.log.min.isr=1".into(),
        "group.initial.rebalance.delay.ms=0".into(),
        "log.flush.interval.messages=1".into(),
        "auto.create.topics.enable=false".into(),
        String::new(),
    ]
    .join("\n")
}

/// Kafka's log manager writes this marker into each log directory when it shuts down cleanly.
pub fn clean_shutdown(log_dir: &Path) -> Result<(), String> {
    std::fs::metadata(log_dir.join(".kafka_cleanshutdown"))
        .map(|_| ())
        .map_err(|e| {
            format!(
                "no .kafka_cleanshutdown marker in {}: {e}",
                log_dir.display()
            )
        })
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    out.extend((s.len() as i16).to_be_bytes());
    out.extend(s.as_bytes());
}

/// A reader of one response. Every field is bounds-checked.
struct Fields<'a>(&'a [u8]);
impl<'a> Fields<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if n > self.0.len() {
            return Err("short Kafka response".into());
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn i16(&mut self) -> Result<i16, String> {
        Ok(i16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn string(&mut self) -> Result<Option<String>, String> {
        let n = self.i16()?;
        if n < 0 {
            return Ok(None);
        }
        Ok(Some(
            String::from_utf8_lossy(self.take(n as usize)?).into_owned(),
        ))
    }
}

/// Sends one request on a connection of its own and returns the response body.
fn request(
    addr: &str,
    api: i16,
    version: i16,
    body: &[u8],
    wait: Duration,
) -> Result<Vec<u8>, String> {
    let io = |e: std::io::Error| format!("Kafka request: {e}");
    let mut head = Vec::new();
    head.extend(api.to_be_bytes());
    head.extend(version.to_be_bytes());
    head.extend(7i32.to_be_bytes());
    put_str(&mut head, "bench-serve");
    let mut c = TcpStream::connect(addr).map_err(io)?;
    c.set_read_timeout(Some(wait)).map_err(io)?;
    c.set_write_timeout(Some(wait)).map_err(io)?;
    c.write_all(&((head.len() + body.len()) as i32).to_be_bytes())
        .map_err(io)?;
    c.write_all(&head).map_err(io)?;
    c.write_all(body).map_err(io)?;
    let mut size = [0; 4];
    c.read_exact(&mut size).map_err(io)?;
    let size = i32::from_be_bytes(size);
    if !(4..=1 << 20).contains(&size) {
        return Err(format!("Kafka response of {size} bytes"));
    }
    let mut out = vec![0; size as usize];
    c.read_exact(&mut out).map_err(io)?;
    if out[..4] != 7i32.to_be_bytes() {
        return Err("Kafka response to another request".into());
    }
    Ok(out.split_off(4))
}

/// The cluster ID, and whether `TOPIC` (when asked about) has its one partition led.
fn metadata(addr: &str, topic: Option<&str>) -> Result<(Option<String>, bool), String> {
    let mut body = Vec::new();
    body.extend((topic.iter().count() as i32).to_be_bytes());
    if let Some(t) = topic {
        put_str(&mut body, t);
    }
    body.push(0); // no automatic creation
    let raw = request(addr, 3, 4, &body, Duration::from_secs(10))?;
    let mut f = Fields(&raw);
    f.i32()?; // throttle
    for _ in 0..f.i32()? {
        f.i32()?;
        f.string()?;
        f.i32()?;
        f.string()?;
    }
    let cluster = f.string()?;
    f.i32()?; // controller
    let mut ready = false;
    for _ in 0..f.i32()? {
        let error = f.i16()?;
        f.string()?;
        f.take(1)?;
        let partitions = f.i32()?;
        for _ in 0..partitions {
            let partition_error = f.i16()?;
            f.i32()?;
            let leader = f.i32()?;
            for _ in 0..2 {
                let n = f.i32()?;
                f.take(4 * n.max(0) as usize)?;
            }
            ready = error == 0 && partitions == 1 && partition_error == 0 && leader >= 0;
        }
    }
    Ok((cluster, ready))
}

fn create_topic(addr: &str) -> Result<(), String> {
    let mut body = Vec::new();
    body.extend(1i32.to_be_bytes());
    put_str(&mut body, TOPIC);
    body.extend(1i32.to_be_bytes()); // partitions
    body.extend(1i16.to_be_bytes()); // replication factor
    body.extend(0i32.to_be_bytes()); // assignments
    body.extend(0i32.to_be_bytes()); // configs
    body.extend(30_000i32.to_be_bytes());
    body.push(0); // not only validating
    let raw = request(addr, 19, 2, &body, Duration::from_secs(30))?;
    let mut f = Fields(&raw);
    f.i32()?; // throttle
    for _ in 0..f.i32()? {
        let name = f.string()?.unwrap_or_default();
        let error = f.i16()?;
        f.string()?;
        if error != 0 {
            return Err(format!("create topic {name}: error code {error}"));
        }
    }
    Ok(())
}

pub struct Broker {
    pub proc: Proc,
    pub addr: String,
    pub log_dir: PathBuf,
}

/// Formats, starts, waits until the broker reports this trial's cluster ID, and creates the topic. `cancelled` stops
/// every wait.
pub fn start(
    home: &str,
    java: &str,
    dir: &Path,
    ports: (u16, u16),
    sample: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<Broker, String> {
    if home.is_empty() || java.is_empty() {
        return Err("BENCH_KAFKA_HOME and BENCH_JAVA_HOME must be set".into());
    }
    let (port, controller) = ports;
    let env = [
        ("JAVA_HOME".to_string(), java.to_string()),
        ("KAFKA_HEAP_OPTS".into(), "-Xms1g -Xmx1g".into()),
        ("LOG_DIR".into(), dir.join("logs").display().to_string()),
    ];
    let conf = dir.join("server.properties");
    std::fs::write(&conf, config(dir, port, controller)).map_err(|e| e.to_string())?;
    let conf = conf.display().to_string();
    let script = |name: &str| Path::new(home).join("bin").join(name).display().to_string();
    // A tool run is a server run too: it gets a group of its own, and a cancel or a hang ends it.
    let storage = |args: &[&str]| -> Result<String, String> {
        let log = dir.join("storage.log");
        let _ = std::fs::remove_file(&log);
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let mut p = Proc::start(&script("kafka-storage.sh"), &args, &env, &log, sample)?;
        let deadline = Instant::now() + Duration::from_secs(120);
        let status = loop {
            if let Some(s) = p.exited() {
                break s;
            }
            if cancelled() || Instant::now() >= deadline {
                return Err(format!(
                    "kafka-storage.sh {} stopped before it ended",
                    args[0]
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let out = std::fs::read_to_string(&log).unwrap_or_default();
        p.stop(Duration::from_secs(1), None)
            .map_err(|_| format!("kafka-storage.sh {}: {status}: {out}", args[0]))?;
        Ok(out.trim().to_string())
    };
    let cluster = storage(&["random-uuid"])?;
    // The tool may log warnings before it prints the ID.
    let cluster = cluster.lines().last().unwrap_or("").trim().to_string();
    if cluster.is_empty() {
        return Err("kafka-storage.sh random-uuid printed nothing".into());
    }
    storage(&["format", "--standalone", "-t", &cluster, "-c", &conf])?;
    let mut proc = Proc::start(
        &script("kafka-server-start.sh"),
        &[conf],
        &env,
        &dir.join("server.log"),
        sample,
    )?;
    let addr = format!("127.0.0.1:{port}");
    let deadline = Instant::now() + Duration::from_secs(180);
    let wait = |proc: &mut Proc, what: &str| -> Result<(), String> {
        if let Some(s) = proc.exited() {
            return Err(format!("broker exited before it was ready: {s}"));
        }
        if cancelled() {
            return Err("start cancelled".into());
        }
        if Instant::now() >= deadline {
            return Err(format!("broker did not become ready: {what}"));
        }
        std::thread::sleep(Duration::from_millis(200));
        Ok(())
    };
    loop {
        let at = addr.clone();
        match cancellable(cancelled, move || metadata(&at, None)) {
            Ok((Some(id), _)) if id == cluster => break,
            Ok((Some(id), _)) => {
                return Err(format!(
                    "broker reports cluster {id:?}, not this trial's {cluster:?}"
                ))
            }
            Ok((None, _)) => wait(&mut proc, "no cluster ID")?,
            Err(e) => wait(&mut proc, &e)?,
        }
    }
    let at = addr.clone();
    cancellable(cancelled, move || create_topic(&at))?;
    loop {
        let at = addr.clone();
        if cancellable(cancelled, move || metadata(&at, Some(TOPIC))).is_ok_and(|(_, ready)| ready)
        {
            break;
        }
        wait(&mut proc, "the topic has no ready leader")?;
    }
    proc.sample();
    Ok(Broker {
        proc,
        addr,
        log_dir: dir.join("kafka-logs"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A broker that takes a request and never answers must not hold up a stop, for either request.
    #[test]
    fn a_stop_does_not_wait_for_a_request_in_flight() {
        let broker = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = broker.local_addr().unwrap().to_string();
        for api in ["metadata", "create topics"] {
            let at = addr.clone();
            let asked = Instant::now();
            let stop = || asked.elapsed() >= Duration::from_millis(200);
            let got = cancellable(&stop, move || match api {
                "metadata" => metadata(&at, None).map(|_| ()),
                _ => create_topic(&at),
            });
            assert_eq!(got, Err("start cancelled".to_string()), "{api}");
            assert!(asked.elapsed() < Duration::from_secs(3), "{api}");
        }
    }
}
