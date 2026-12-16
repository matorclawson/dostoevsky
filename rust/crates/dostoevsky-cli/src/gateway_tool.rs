//! Mirrors `cmd/dostoevsky-gateway/main.go`: a single embedded node with the public client API. Row 12 of the
//! port.
//!
//! The bearer token grants access to the whole store, so the gateway listens on loopback by default and refuses
//! any other address unless it is given a certificate and its key with `-tls-cert` and `-tls-key`. A token is
//! made with `-gen-token`.

use crate::goflag::{FlagSet, Stopped};
use crate::server_tool::{listen_tcp, sys};
use dostoevsky_core::errors::go_io_text;
use dostoevsky_core::node::{config_from_json, Context, Node};
use dostoevsky_format::goquote::quote_bytes;
use dostoevsky_server::clienthttp;
use dostoevsky_server::http::{HttpServer, Served, Times};
use dostoevsky_server::sock::{Bound, Listener};
use dostoevsky_server::tls::Tls;
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{mpsc, Arc};
use std::time::Duration;

/// Go's `http.Server` fields in `run`.
const TIMES: Times = Times {
    read_header: Duration::from_secs(5),
    read: Duration::from_secs(40),
    write: Duration::from_secs(45),
    idle: Duration::from_secs(60),
};
/// How long requests in flight have to end once a signal has come.
const DRAIN: Duration = Duration::from_secs(5);
/// The largest `-max-journal-mib`.
const MAX_CAP_MIB: i64 = 1 << 40;

extern "C" {
    fn getentropy(buf: *mut std::ffi::c_void, len: usize) -> std::ffi::c_int;
}

/// 32 random bytes from the system as unpadded base64url, 43 characters. Go's `newToken`.
pub fn new_token() -> Result<String, String> {
    let mut raw = [0u8; 32];
    // SAFETY: the system writes `raw.len()` bytes, which is no more than 256, into `raw`.
    if unsafe { getentropy(raw.as_mut_ptr().cast(), raw.len()) } != 0 {
        return Err(go_io_text(&std::io::Error::last_os_error()));
    }
    // Go's `base64.RawURLEncoding`: the URL alphabet, and no padding.
    let text = dostoevsky_format::base64::encode(&raw);
    Ok(text
        .trim_end_matches('=')
        .chars()
        .map(|c| match c {
            '+' => '-',
            '/' => '_',
            c => c,
        })
        .collect())
}

/// Go's `net.SplitHostPort`: the host and the port, or what Go's `AddrError` says.
fn split_host_port(hostport: &[u8]) -> Result<(&[u8], &[u8]), String> {
    fn fails<'a>(hostport: &[u8], why: &str) -> Result<(&'a [u8], &'a [u8]), String> {
        if hostport.is_empty() {
            return Err(why.to_string());
        }
        Err(format!("address {}: {why}", String::from_utf8_lossy(hostport)))
    }
    const MISSING_PORT: &str = "missing port in address";
    const TOO_MANY_COLONS: &str = "too many colons in address";
    // The port starts after the last colon.
    let Some(colon) = hostport.iter().rposition(|&b| b == b':') else {
        return fails(hostport, MISSING_PORT);
    };
    let (host, from, after): (&[u8], usize, usize);
    if hostport[0] == b'[' {
        // The first `]` is expected just before the last colon.
        let Some(end) = hostport.iter().position(|&b| b == b']') else {
            return fails(hostport, "missing ']' in address");
        };
        if end + 1 == hostport.len() {
            return fails(hostport, MISSING_PORT);
        }
        if end + 1 != colon {
            if hostport[end + 1] == b':' {
                return fails(hostport, TOO_MANY_COLONS);
            }
            return fails(hostport, MISSING_PORT);
        }
        (host, from, after) = (&hostport[1..end], 1, end + 1);
    } else {
        host = &hostport[..colon];
        if host.contains(&b':') {
            return fails(hostport, TOO_MANY_COLONS);
        }
        (from, after) = (0, 0);
    }
    if hostport[from..].contains(&b'[') {
        return fails(hostport, "unexpected '[' in address");
    }
    if hostport[after..].contains(&b']') {
        return fails(hostport, "unexpected ']' in address");
    }
    Ok((host, &hostport[colon + 1..]))
}

/// Go's `IP.IsLoopback`, which takes an IPv4 address written as IPv6 for what it is.
fn is_loopback(ip: IpAddr) -> bool {
    Bound::Tcp(SocketAddr::new(ip, 0)).stays_here()
}

/// Refuses a listen address that is not loopback unless TLS is on. A host name other than `localhost` cannot be
/// shown to be loopback, so it counts as not loopback. Go's `checkListen`.
pub fn check_listen(addr: &[u8], use_tls: bool) -> Result<(), String> {
    let (host, _) = split_host_port(addr).map_err(|e| format!("listen address {}: {e}", quote_bytes(addr)))?;
    let loopback = match std::str::from_utf8(host).ok().and_then(|h| h.parse::<IpAddr>().ok()) {
        Some(ip) => is_loopback(ip),
        None => host == b"localhost",
    };
    if !loopback && !use_tls {
        return Err(format!(
            "refusing to serve the whole-store token in plaintext on {}: use a loopback address or set -tls-cert \
             and -tls-key",
            quote_bytes(addr)
        ));
    }
    Ok(())
}

/// Binds the address and then checks the address the system actually bound, not only the flag: without TLS it
/// must be loopback, or the listener is closed. Go's `listen`.
pub fn listen(addr: &str, use_tls: bool) -> Result<TcpListener, String> {
    let ln = listen_tcp(addr)?;
    let bound = ln.local_addr().map_err(|e| go_io_text(&e))?;
    check_bound(&Bound::Tcp(bound), use_tls)?;
    Ok(ln)
}

/// Go's `checkBound`.
pub fn check_bound(a: &Bound, use_tls: bool) -> Result<(), String> {
    if use_tls {
        return Ok(());
    }
    let (loopback, shown) = match a {
        Bound::Tcp(a) => (is_loopback(a.ip()), a.to_string()),
        Bound::Unix => (false, "unix".to_string()),
    };
    if !loopback {
        return Err(format!(
            "refusing to serve the whole-store token in plaintext: the listener is bound to {shown}, which is not \
             loopback"
        ));
    }
    Ok(())
}

/// Go's `main`: the exit status. An error is written as Go's `log.Fatal` writes it, after the time of day.
pub fn run(program: &OsStr, args: &[OsString], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut flags = FlagSet::new(program);
    flags.text(
        "listen",
        "127.0.0.1:8787",
        "HTTP listen address; non-loopback requires -tls-cert and -tls-key",
    );
    flags.text("data", ".dev/client-data", "journal directory");
    flags.int(
        "partitions",
        1,
        "partitions per dynamic topic; fixed for directory lifetime",
    );
    flags.text("tls-cert", "", "TLS certificate file (PEM)");
    flags.text("tls-key", "", "TLS private key file (PEM)");
    flags.int(
        "max-journal-mib",
        0,
        "cap the journal at this size; publishes are refused when it is reached (0: no cap)",
    );
    flags.bool("gen-token", "print a new random token (32 bytes, base64url) and exit");
    match flags.parse(args, err) {
        // Go's command-line flag set exits on an error: 0 when help was asked for, 2 otherwise.
        Err(Stopped::Help) => return 0,
        Err(Stopped::Failed) => return 2,
        Ok(()) => {}
    }
    match work(&flags, out, err) {
        Ok(()) => 0,
        Err(message) => {
            let _ = err.write_all(format!("{} {message}\n", sys::stamp()).as_bytes());
            1
        }
    }
}

/// Go's `run`.
fn work(flags: &FlagSet, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), String> {
    if flags.is_set("gen-token") {
        let token = new_token()?;
        let _ = out.write_all(format!("{token}\n").as_bytes());
        return Ok(());
    }
    let (cert, key) = (flags.get("tls-cert"), flags.get("tls-key"));
    if cert.is_empty() != key.is_empty() {
        return Err("set both -tls-cert and -tls-key, or neither".into());
    }
    let use_tls = !cert.is_empty();
    let addr = flags.get("listen");
    check_listen(addr.as_bytes(), use_tls)?;
    let token = std::env::var_os("DOSTOEVSKY_TOKEN").unwrap_or_default().into_vec();
    if token.len() < 16 {
        return Err("set DOSTOEVSKY_TOKEN to at least 16 bytes; make one with -gen-token".into());
    }
    // Checked before the node is opened, which may create or recover the journal.
    let cap_mib = flags.get_int("max-journal-mib");
    if !(0..=MAX_CAP_MIB).contains(&cap_mib) {
        return Err(format!("-max-journal-mib must be between 0 and {MAX_CAP_MIB}"));
    }
    let parts = flags.get_int("partitions");
    let config =
        config_from_json(format!(r#"{{"Node":"local","Nodes":["local"],"Topics":{{"*":{parts}}}}}"#).as_bytes())
            .map_err(|e| e.to_string())?;
    let node = Node::open(Path::new(flags.get("data")), &config).map_err(|e| e.to_string())?;
    // Go's deferred close: the node is closed however this returns.
    let served = serve(
        &String::from_utf8_lossy(addr.as_bytes()),
        use_tls.then_some((Path::new(cert), Path::new(key))),
        &token,
        cap_mib,
        &node,
        out,
        err,
    );
    let _ = node.close();
    served
}

/// The part of Go's `run` after the node is open.
fn serve(
    addr: &str,
    pair: Option<(&Path, &Path)>,
    token: &[u8],
    cap_mib: i64,
    node: &Arc<Node>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), String> {
    let cut = node.truncated();
    if cut.bytes > 0 {
        let _ = err.write_all(
            format!(
                "{} journal: removed an incomplete final frame, {} bytes at offset {}\n",
                sys::stamp(),
                cut.bytes,
                cut.at
            )
            .as_bytes(),
        );
    }
    node.set_journal_cap(cap_mib << 20).map_err(|e| e.to_string())?;
    let api = clienthttp::new(Box::new(node.clone()), token).map_err(|e| e.to_string())?;
    let ln = listen(addr, pair.is_some())?;
    let bound = ln.local_addr().map_or_else(|_| addr.to_string(), |a| a.to_string());

    // Go reads the pair after it listens, and a pair it cannot read ends the command with the address bound.
    let tls = match pair {
        Some((cert, key)) => Some(Tls::load(cert, key)?),
        None => None,
    };

    // Go's `signal.NotifyContext`: the context of every request ends when a signal comes.
    let (ctx, cancel) = Context::with_cancel();
    let (ended, wait) = mpsc::channel::<Option<Served>>();
    let told = UnixStream::pair().map_err(|e| go_io_text(&e))?;
    {
        use std::os::fd::IntoRawFd;
        // The end the handler writes to stays open for the life of the process.
        sys::tell(told.1.into_raw_fd());
        let (ended, mut told) = (ended.clone(), told.0);
        std::thread::spawn(move || {
            use std::io::Read;
            if matches!(told.read(&mut [0u8; 1]), Ok(1)) {
                cancel.cancel();
                let _ = ended.send(None);
            }
        });
    }
    let srv = match &tls {
        Some(tls) => HttpServer::new_tls(Arc::new(api), TIMES, ctx, tls),
        None => HttpServer::new(Arc::new(api), TIMES, ctx),
    };
    {
        let srv = srv.clone();
        std::thread::spawn(move || {
            let _ = ended.send(Some(srv.serve(Listener::Tcp(ln))));
        });
    }
    let _ = out.write_all(format!("listening {bound} (tls={})\n", tls.is_some()).as_bytes());
    let _ = out.flush();
    match wait.recv() {
        Ok(Some(Served::Io(e))) => Err(go_io_text(&e)),
        Ok(Some(Served::Closed)) | Err(_) => Ok(()),
        // A signal came. Go's `Shutdown` with five seconds: what has not ended by then is left, and said.
        Ok(None) => {
            if srv.shutdown(DRAIN) {
                Ok(())
            } else {
                Err("context deadline exceeded".into())
            }
        }
    }
}

#[cfg(test)]
#[path = "gateway_tool_tests.rs"]
mod tests;
