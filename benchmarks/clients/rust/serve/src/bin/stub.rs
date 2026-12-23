//! A stand-in server for the driver's tests: it answers just enough of each engine's protocol for the readiness
//! check. `SERVERS_STUB` names the engine; `SERVERS_STUB_HANG` makes it never listen and leave its pid behind.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};

/// The text after `key` up to the end of its line.
fn field(conf: &str, key: &str) -> String {
    conf.lines()
        .find_map(|l| l.trim().strip_prefix(key))
        .unwrap_or("")
        .trim()
        .to_string()
}

fn listen(addr: &str, handle: impl Fn(TcpStream) + Send + Clone + 'static) {
    let l = TcpListener::bind(addr).expect("stub: listen");
    for c in l.incoming().flatten() {
        let handle = handle.clone();
        std::thread::spawn(move || handle(c));
    }
}

fn main() {
    let engine = std::env::var("SERVERS_STUB").expect("SERVERS_STUB");
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(pid_file) = std::env::var("SERVERS_STUB_HANG") {
        std::fs::write(pid_file, std::process::id().to_string()).expect("stub: pid");
        std::thread::sleep(std::time::Duration::from_secs(600));
        return;
    }
    // A server that accepts and never answers.
    if let Ok(pid_file) = std::env::var("SERVERS_STUB_MUTE") {
        let conf = std::fs::read_to_string(&args[1]).expect("stub: config");
        let l = TcpListener::bind(field(&conf, "listen:")).expect("stub: listen");
        let mut held = Vec::new();
        for c in l.incoming().flatten() {
            held.push(c);
            // The first connection is the driver's port check, the second its identity check.
            if held.len() == 2 {
                std::fs::write(&pid_file, std::process::id().to_string()).expect("stub: pid");
            }
        }
    }
    match engine.as_str() {
        "gateway" => {
            let addr = args[1].clone();
            let want = format!(
                "Authorization: Bearer {}",
                std::env::var("DOSTOEVSKY_TOKEN").unwrap_or_default()
            );
            listen(&addr, move |mut c| {
                let (mut request, mut part) = (Vec::new(), [0; 1024]);
                while !request.ends_with(b"\r\n\r\n") {
                    match c.read(&mut part) {
                        Ok(n) if n > 0 => request.extend(&part[..n]),
                        _ => return,
                    }
                }
                let ok = String::from_utf8_lossy(&request).contains(&want);
                let status = if ok {
                    "204 No Content"
                } else {
                    "401 Unauthorized"
                };
                let _ = write!(
                    c,
                    "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
            });
        }
        "redis" => {
            let conf = std::fs::read_to_string(&args[0]).expect("stub: config");
            let auth = format!("AUTH {}", field(&conf, "requirepass"));
            listen(&format!("127.0.0.1:{}", field(&conf, "port")), move |c| {
                let mut out = c.try_clone().expect("stub: clone");
                for line in BufReader::new(c).lines().map_while(Result::ok) {
                    let reply = if line.trim() == auth {
                        "+OK"
                    } else if line.trim() == "PING" {
                        "+PONG"
                    } else {
                        "-ERR"
                    };
                    let _ = write!(out, "{reply}\r\n");
                }
            });
        }
        "nats" => {
            let conf = std::fs::read_to_string(&args[1]).expect("stub: config");
            let name = field(&conf, "server_name:").trim_matches('"').to_string();
            listen(&field(&conf, "listen:"), move |mut c| {
                let _ = write!(c, "INFO {{\"server_name\":\"{name}\"}}\r\n");
            });
        }
        other => panic!("stub: unknown engine {other}"),
    }
}
