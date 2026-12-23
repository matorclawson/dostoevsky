//! The HTTP server and client over pairs of connected sockets, which need no listener.

use super::*;
use crate::clienthttp;
use dostoevsky_core::node::{Config, Message, Node, Partition};
use dostoevsky_core::peers::{Mesh, PEER_PATH};
use dostoevsky_format::gobind::Slice;
use std::io::{Read, Write};
use std::path::PathBuf;

const TIMES: Times = Times {
    read_header: Duration::from_secs(5),
    read: Duration::from_secs(40),
    write: Duration::from_secs(45),
    idle: Duration::from_secs(60),
};

/// Answers with what it was asked: the method, the path, the query and the body's length, or how the body
/// failed. It reads at most 1000 bytes of a body, and none where the path says not to.
struct Echo;

impl Handler for Echo {
    fn serve(&self, r: &mut dyn Request) -> Response {
        let mut w = Response::new(200);
        w.set("X-Echo", "yes");
        if r.path() == "/empty" {
            w.status = 204;
            return w;
        }
        if r.path() == "/long" {
            w.body = vec![b'x'; 3000];
            return w;
        }
        let body = if r.path() == "/unread" {
            "unread".to_string()
        } else {
            match r.body(1000) {
                Ok(b) => format!("{} {:?}", b.len(), String::from_utf8_lossy(&b[..b.len().min(20)])),
                Err(e) => format!("{e:?}"),
            }
        };
        let agent = String::from_utf8_lossy(r.header("user-agent").unwrap_or_default()).into_owned();
        w.set("Content-Type", "text/plain");
        w.body = format!("{} {}?{} [{agent}] {body}", r.method(), r.path(), r.raw_query()).into_bytes();
        w
    }
}

fn server(handler: Arc<dyn Handler>, times: Times) -> Arc<HttpServer> {
    HttpServer::new(handler, times, Context::background())
}

/// A connection to the server: this end of a pair whose other end the server serves.
fn connect(srv: &Arc<HttpServer>) -> UnixStream {
    let (ours, theirs) = UnixStream::pair().unwrap();
    ours.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    srv.accept(Sock::Unix(theirs));
    ours
}

/// One response as it came: the status line, the headers by lower-case name, the body.
#[derive(Debug)]
struct Got {
    status: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

/// Reads one response whose body, if any, has a length.
fn response(c: &mut impl Read) -> Got {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0u8];
        assert_eq!(
            c.read(&mut byte).unwrap(),
            1,
            "the connection ended inside a head: {:?}",
            String::from_utf8_lossy(&head)
        );
        head.push(byte[0]);
    }
    let text = String::from_utf8(head).unwrap();
    let mut lines = text.trim_end().split("\r\n");
    let status = lines.next().unwrap().to_string();
    let headers: BTreeMap<String, String> = lines
        .map(|l| l.split_once(": ").unwrap())
        .map(|(n, v)| (n.to_ascii_lowercase(), v.to_string()))
        .collect();
    let mut body = vec![0u8; headers.get("content-length").map_or(0, |l| l.parse().unwrap())];
    c.read_exact(&mut body).unwrap();
    Got { status, headers, body }
}

/// Everything the server sends until it closes the connection. A server that closes with bytes of ours unread
/// may end the connection with a reset in place of an end; both are the end.
fn to_the_end(c: &mut impl Read) -> String {
    let mut all = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match c.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => all.extend_from_slice(&chunk[..n]),
            Err(e) if matches!(e.kind(), io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe) => break,
            Err(e) => panic!("{e}"),
        }
    }
    String::from_utf8(all).unwrap()
}

fn text(got: &Got) -> &str {
    std::str::from_utf8(&got.body).unwrap()
}

#[test]
fn unique_header_rejects_repeated_fields_case_insensitively() {
    crate::testing::limit();
    struct Check;
    impl Handler for Check {
        fn serve(&self, r: &mut dyn Request) -> Response {
            let mut w = Response::new(200);
            let name = if r.path() == "/cookie" { "COOKIE" } else { "ORIGIN" };
            w.body = r.unique_header(name).unwrap_or(b"refused").to_vec();
            w
        }
    }
    crate::testing::limit();
    let srv = server(Arc::new(Check), TIMES);
    let mut c = connect(&srv);
    c.write_all(b"GET / HTTP/1.1\r\nHost: h\r\nOrigin: https://owner.example\r\n\r\n")
        .unwrap();
    assert_eq!(text(&response(&mut c)), "https://owner.example");
    c.write_all(b"GET / HTTP/1.1\r\nHost: h\r\nOrigin: https://owner.example\r\noRiGiN: https://evil.example\r\n\r\n")
        .unwrap();
    assert_eq!(text(&response(&mut c)), "refused");
    c.write_all(b"GET / HTTP/1.1\r\nHost: h\r\nOrigin: https://owner.example\r\n \t\r\n\r\n")
        .unwrap();
    assert_eq!(text(&response(&mut c)), "refused");
    c.write_all(b"GET /cookie HTTP/1.1\r\nHost: h\r\nCookie: owner=value\r\n \t\r\n\r\n")
        .unwrap();
    assert_eq!(text(&response(&mut c)), "refused");
    c.write_all(b"GET / HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n")
        .unwrap();
    assert_eq!(text(&response(&mut c)), "refused");
    assert!(srv.shutdown(Duration::from_secs(5)));
}

#[test]
fn a_connection_is_kept_and_a_response_is_as_go_writes_it() {
    crate::testing::limit();
    let srv = server(Arc::new(Echo), TIMES);
    let mut c = connect(&srv);
    c.write_all(b"GET /a%20b?x=1&y=%2F HTTP/1.1\r\nHost: h\r\nUser-Agent: one\r\n\r\n")
        .unwrap();
    let got = response(&mut c);
    assert_eq!(got.status, "HTTP/1.1 200 OK");
    assert_eq!(text(&got), "GET /a b?x=1&y=%2F [one] 0 \"\"");
    assert_eq!(got.headers["content-type"], "text/plain");
    assert_eq!(got.headers["x-echo"], "yes");
    assert_eq!(got.headers["date"].len(), 29);
    assert!(got.headers["date"].ends_with(" GMT"));
    assert!(!got.headers.contains_key("connection"));

    // The same connection again, with a body, two requests in one write, and a header folded over two lines.
    c.write_all(
        b"POST /p HTTP/1.1\r\nhost: h\r\nContent-Length: 5\r\nUser-Agent: two\r\n  lines\r\n\r\nhelloGET /q HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n",
    )
    .unwrap();
    assert_eq!(text(&response(&mut c)), "POST /p? [two lines] 5 \"hello\"");
    let last = response(&mut c);
    assert_eq!(text(&last), "GET /q? [] 0 \"\"");
    assert_eq!(last.headers["connection"], "close");
    assert_eq!(to_the_end(&mut c), "");
    assert!(srv.shutdown(Duration::from_secs(5)));
}

/// With a certificate every connection is a session, the answers are the same bytes, and the server closes the
/// session before it closes the connection.
#[test]
fn a_server_with_a_certificate_serves_sessions() {
    crate::testing::limit();
    let made = crate::tls::tests::made();
    let srv = HttpServer::new_tls(Arc::new(Echo), TIMES, Context::background(), &made.tls());
    let (ours, theirs) = UnixStream::pair().unwrap();
    ours.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    srv.accept(Sock::Unix(theirs));
    let mut c = made.client_for(ours, rustls::ALL_VERSIONS, &[&b"h2"[..], &b"http/1.1"[..]]);
    c.write_all(b"GET /a%20b?x=1 HTTP/1.1\r\nHost: h\r\nUser-Agent: one\r\n\r\n")
        .unwrap();
    let got = response(&mut c);
    assert_eq!(got.status, "HTTP/1.1 200 OK");
    assert_eq!(text(&got), "GET /a b?x=1 [one] 0 \"\"");
    assert_eq!(c.conn.alpn_protocol(), Some(&b"http/1.1"[..]));
    c.write_all(b"POST /p HTTP/1.1\r\nHost: h\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello")
        .unwrap();
    let last = response(&mut c);
    assert_eq!(text(&last), "POST /p? [] 5 \"hello\"");
    assert_eq!(last.headers["connection"], "close");
    // The end of the session, not only of the connection: a session that is cut off is an error to the client.
    assert_eq!(to_the_end(&mut c), "");

    // A client that speaks no TLS gets no answer from the handler.
    let mut plain = connect(&srv);
    plain.write_all(b"GET /a HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
    let mut all = Vec::new();
    let _ = plain.read_to_end(&mut all);
    assert!(!all.starts_with(b"HTTP/"), "{:?}", String::from_utf8_lossy(&all));
    assert!(srv.shutdown(Duration::from_secs(5)));
}

/// A caller of a session is seen to go when it closes the session, and when it only closes the connection.
#[test]
fn a_request_over_a_session_ends_when_its_caller_goes() {
    crate::testing::limit();
    let made = crate::tls::tests::made();
    let (ends, ended) = std::sync::mpsc::channel();
    let handler = Arc::new(UntilGone(Mutex::new(ends)));
    let srv = HttpServer::new_tls(handler, TIMES, Context::background(), &made.tls());
    for (closes_the_session, versions) in [
        (true, rustls::ALL_VERSIONS),
        (false, rustls::ALL_VERSIONS),
        (true, &[&rustls::version::TLS12][..]),
    ] {
        let (ours, theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        srv.accept(Sock::Unix(theirs));
        let mut c = made.client_for(ours, versions, &[]);
        c.write_all(b"GET /wait HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
        // It is in its handler, and what the session itself sends does not end it.
        assert!(ended.recv_timeout(Duration::from_millis(300)).is_err());
        if closes_the_session {
            c.conn.send_close_notify();
            c.conn.write_tls(&mut c.sock).unwrap();
            assert_eq!(ended.recv_timeout(Duration::from_secs(10)).unwrap(), "context canceled");
            drop(c);
        } else {
            drop(c);
            assert_eq!(ended.recv_timeout(Duration::from_secs(10)).unwrap(), "context canceled");
        }
        serves(&srv, 0);
    }
    assert!(srv.shutdown(Duration::from_secs(5)));
}

/// Answers `/now` at once. Anything else says that it has been entered, waits until it is let go, and then
/// sends whether its request's context was still alive.
struct Kept {
    entered: Mutex<std::sync::mpsc::Sender<()>>,
    let_go: Mutex<std::sync::mpsc::Receiver<()>>,
    ends: Mutex<std::sync::mpsc::Sender<String>>,
}

impl Handler for Kept {
    fn serve(&self, r: &mut dyn Request) -> Response {
        if r.path() == "/now" {
            return Response::new(204);
        }
        let _ = self.entered.lock().unwrap().send(());
        let _ = self.let_go.lock().unwrap().recv_timeout(Duration::from_secs(20));
        let how = match r.context().err() {
            Ok(()) => "alive".to_string(),
            Err(e) => e.message().to_string(),
        };
        let _ = self.ends.lock().unwrap().send(how);
        Response::new(204)
    }
}

/// Waits until the server watches `count` connections.
fn watches(srv: &HttpServer, count: usize) {
    let begun = Instant::now();
    while srv.watched() != count {
        assert!(
            begun.elapsed() < Duration::from_secs(10),
            "{} connections under watch, not {count}",
            srv.watched()
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A caller that writes its next request while the first is in its handler, and then closes its side of the
/// session, has not gone: the first request is not ended, and both are answered.
#[test]
fn a_caller_that_writes_its_next_request_and_closes_its_side_is_answered_both() {
    crate::testing::limit();
    let made = crate::tls::tests::made();
    let (entered, is_entered) = std::sync::mpsc::channel();
    let (let_go, is_let_go) = std::sync::mpsc::channel();
    let (ends, ended) = std::sync::mpsc::channel();
    let srv = HttpServer::new_tls(
        Arc::new(Kept {
            entered: Mutex::new(entered),
            let_go: Mutex::new(is_let_go),
            ends: Mutex::new(ends),
        }),
        TIMES,
        Context::background(),
        &made.tls(),
    );
    for versions in [rustls::ALL_VERSIONS, &[&rustls::version::TLS12][..]] {
        let (ours, theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        srv.accept(Sock::Unix(theirs));
        let mut c = made.client_for(ours, versions, &[]);
        c.write_all(b"GET /kept HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
        c.flush().unwrap();
        // The first request is in its handler, and its caller is under watch.
        is_entered.recv_timeout(Duration::from_secs(10)).unwrap();
        watches(&srv, 1);
        c.write_all(b"GET /now HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n")
            .unwrap();
        c.conn.send_close_notify();
        c.flush().unwrap();
        // The watch has seen what came, the request before the closing, and has let the connection be. Only
        // then is the handler let go: its request was not ended.
        watches(&srv, 0);
        let_go.send(()).unwrap();
        assert_eq!(ended.recv_timeout(Duration::from_secs(10)).unwrap(), "alive");
        assert_eq!(response(&mut c).status, "HTTP/1.1 204 No Content");
        assert_eq!(response(&mut c).status, "HTTP/1.1 204 No Content");
        serves(&srv, 0);
    }
    assert!(srv.shutdown(Duration::from_secs(5)));
}

/// A caller whose closing of the session came with its request, in one piece, and who keeps the connection
/// open for the answer: the session holds the closing before the watch begins, and nothing more arrives. The
/// request is ended all the same, and answered.
#[test]
fn a_closing_that_came_with_the_request_ends_it() {
    crate::testing::limit();
    let made = crate::tls::tests::made();
    let (ends, ended) = std::sync::mpsc::channel();
    let handler = Arc::new(UntilGone(Mutex::new(ends)));
    let srv = HttpServer::new_tls(handler, TIMES, Context::background(), &made.tls());
    for versions in [rustls::ALL_VERSIONS, &[&rustls::version::TLS12][..]] {
        let (ours, theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        srv.accept(Sock::Unix(theirs));
        let mut c = made.client_for(ours, versions, &[]);
        // The session is made, and the server has read all of it that is the session's own.
        c.write_all(b"GET /now HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
        assert_eq!(response(&mut c).status, "HTTP/1.1 204 No Content");
        // The request and the closing leave in one write.
        c.conn
            .writer()
            .write_all(b"GET /wait HTTP/1.1\r\nHost: h\r\n\r\n")
            .unwrap();
        c.conn.send_close_notify();
        let mut both = Vec::new();
        while c.conn.wants_write() {
            c.conn.write_tls(&mut both).unwrap();
        }
        c.sock.write_all(&both).unwrap();
        assert_eq!(ended.recv_timeout(Duration::from_secs(10)).unwrap(), "context canceled");
        // The connection was open all the while, and the answer comes over it.
        assert_eq!(response(&mut c).status, "HTTP/1.1 204 No Content");
        assert_eq!(srv.watched(), 0);
        serves(&srv, 0);
    }
    assert!(srv.shutdown(Duration::from_secs(5)));
}

/// Reads all of a body and answers with its length and a sum that depends on the order of its bytes.
struct Whole;

fn sum_in_order(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0, |sum: u64, b| sum.wrapping_mul(31).wrapping_add(u64::from(*b)))
}

impl Handler for Whole {
    fn serve(&self, r: &mut dyn Request) -> Response {
        let mut w = Response::new(200);
        w.body = match r.body(1 << 20) {
            Ok(b) => format!("{} {}", b.len(), sum_in_order(&b)).into_bytes(),
            Err(e) => format!("{e:?}").into_bytes(),
        };
        w
    }
}

/// A request that arrives as one full record of the session and sixty small ones, in one write: more than a
/// session keeps deciphered is there before the server has read the body. It is answered as it is without TLS.
#[test]
fn a_request_of_more_records_than_a_session_keeps_is_read_whole() {
    crate::testing::limit();
    let made = crate::tls::tests::made();
    let srv = HttpServer::new_tls(Arc::new(Whole), TIMES, Context::background(), &made.tls());
    let start = "POST /all HTTP/1.1\r\nHost: h\r\nContent-Length: ";
    let len = 16384 + 60 * 200 - start.len() - 5 - 4;
    let mut request = format!("{start}{len}\r\n\r\n").into_bytes();
    let body: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
    request.extend_from_slice(&body);
    assert_eq!(request.len(), 16384 + 60 * 200);
    let answer = format!("{len} {}", sum_in_order(&body));
    for versions in [rustls::ALL_VERSIONS, &[&rustls::version::TLS12][..]] {
        let (ours, theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        ours.set_write_timeout(Some(Duration::from_secs(20))).unwrap();
        srv.accept(Sock::Unix(theirs));
        let mut c = made.client_for(ours, versions, &[]);
        // The session is made first, so that the records are cut as they are written here.
        c.write_all(b"POST /first HTTP/1.1\r\nHost: h\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
        assert_eq!(text(&response(&mut c)), format!("0 {}", sum_in_order(b"")));
        // Twice: the second finds the session as the first left it.
        for _ in 0..2 {
            crate::tls::tests::write_in_records(&mut c, &request);
            let got = response(&mut c);
            assert_eq!(got.status, "HTTP/1.1 200 OK");
            assert_eq!(text(&got), answer);
        }
    }
    // Without TLS the same bytes have the same answer.
    let plain = server(Arc::new(Whole), TIMES);
    let mut c = connect(&plain);
    c.write_all(&request).unwrap();
    assert_eq!(text(&response(&mut c)), answer);
    assert!(srv.shutdown(Duration::from_secs(5)));
    assert!(plain.shutdown(Duration::from_secs(5)));
}

#[test]
fn the_order_of_a_response_s_lines_is_go_s() {
    crate::testing::limit();
    let srv = server(Arc::new(Echo), TIMES);
    let mut c = connect(&srv);
    c.write_all(b"GET / HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n")
        .unwrap();
    let all = to_the_end(&mut c);
    let names: Vec<&str> = all
        .split("\r\n")
        .skip(1)
        .take_while(|l| !l.is_empty())
        .map(|l| l.split_once(':').unwrap().0)
        .collect();
    assert_eq!(
        names,
        ["Content-Type", "X-Echo", "Date", "Content-Length", "Connection"]
    );
}

#[test]
fn http_1_0_ends_the_connection_unless_it_asks_to_keep_it() {
    crate::testing::limit();
    let srv = server(Arc::new(Echo), TIMES);
    let mut c = connect(&srv);
    c.write_all(b"GET /old HTTP/1.0\r\n\r\n").unwrap();
    let all = to_the_end(&mut c);
    assert!(all.starts_with("HTTP/1.0 200 OK\r\n"), "{all}");
    assert!(!all.contains("Connection:"), "{all}");
    assert!(all.ends_with("GET /old? [] 0 \"\""), "{all}");

    let mut c = connect(&srv);
    c.write_all(b"GET /kept HTTP/1.0\r\nConnection: keep-alive\r\n\r\n")
        .unwrap();
    let got = response(&mut c);
    assert_eq!(
        (got.status.as_str(), got.headers["connection"].as_str()),
        ("HTTP/1.0 200 OK", "keep-alive")
    );
    c.write_all(b"GET /again HTTP/1.0\r\n\r\n").unwrap();
    assert!(to_the_end(&mut c).ends_with("GET /again? [] 0 \"\""));
}

#[test]
fn a_head_and_an_empty_answer_have_no_body() {
    crate::testing::limit();
    let srv = server(Arc::new(Echo), TIMES);
    let mut c = connect(&srv);
    c.write_all(b"HEAD /h HTTP/1.1\r\nHost: h\r\n\r\nGET /empty HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n")
        .unwrap();
    let all = to_the_end(&mut c);
    let (head, empty) = all.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{all}");
    // The length of the body the handler wrote, and no body: Go's writer still holds it when the handler returns.
    assert!(head.contains("\r\nContent-Length: 16"), "{all}");
    assert!(empty.starts_with("HTTP/1.1 204 No Content\r\n"), "{all}");
    assert!(
        !empty.contains("Content-Length") && empty.ends_with("Connection: close\r\n\r\n"),
        "{all}"
    );
}

#[test]
fn a_request_that_is_not_one_is_answered_as_go_answers_it() {
    crate::testing::limit();
    let srv = server(Arc::new(Echo), TIMES);
    let plain = "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\n\r\n400 Bad Request";
    let named = |code: &str, text: &str| {
        format!("HTTP/1.1 {code}: {text}\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\n\r\n{code}: {text}")
    };
    let cases: Vec<(&[u8], String)> = vec![
        (b"GET\r\n\r\n", plain.into()),
        (b"GET /\r\n\r\n", plain.into()),
        (b"G(T / HTTP/1.1\r\nHost: h\r\n\r\n", plain.into()),
        (b"GET / HTTP/1.1 \r\nHost: h\r\n\r\n", plain.into()),
        (b"GET /%zz HTTP/1.1\r\nHost: h\r\n\r\n", plain.into()),
        (b"GET nowhere HTTP/1.1\r\nHost: h\r\n\r\n", plain.into()),
        (b"GET / HTTP/1.1\r\nHost: h\r\nno colon here\r\n\r\n", plain.into()),
        (b"POST / HTTP/1.1\r\nHost: h\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n", plain.into()),
        (b"POST / HTTP/1.1\r\nHost: h\r\nContent-Length: +1\r\n\r\n", plain.into()),
        (b"GET / HTTP/1.1\r\n\r\n", named("400 Bad Request", "missing required Host header")),
        (b"GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n", plain.into()),
        (b"GET / HTTP/1.1\r\nHost: h\r\nBad Name: x\r\n\r\n", named("400 Bad Request", "invalid header name")),
        // Go's reader of lines refuses these three itself, with no words.
        (b"GET / HTTP/1.1\r\nHost: h\r\nX: a\x01b\r\n\r\n", plain.into()),
        (b"GET / HTTP/1.1\r\nHost: h\r\nB(d: x\r\n\r\n", plain.into()),
        (b"GET / HTTP/1.1\r\nHost: h\r\n: x\r\n\r\n", plain.into()),
        (b"GET / HTTP/1.1\r\nHost: a b\r\n\r\n", named("400 Bad Request", "malformed Host header")),
        // Of two faults Go names the one it looks for first: the version, the host, and a name last.
        (
            b"GET / HTTP/1.1\r\nBad Name: x\r\n\r\n",
            named("400 Bad Request", "missing required Host header"),
        ),
        (
            b"GET / HTTP/1.1\r\nHost: a b\r\nBad Name: x\r\n\r\n",
            named("400 Bad Request", "malformed Host header"),
        ),
        (
            b"GET / HTTP/2.0\r\nBad Name: x\r\n\r\n",
            named("505 HTTP Version Not Supported", "unsupported protocol version"),
        ),
        // The version is refused only when the whole head has been read and found to be one.
        (b"GET / HTTP/2.0\r\nHost: h\r\nno colon here\r\n\r\n", plain.into()),
        (b"GET / HTTP/2.0\r\nHost: a\r\nHost: b\r\n\r\n", plain.into()),
        (
            b"GET / HTTP/2.0\r\nHost: h\r\n\r\n",
            named("505 HTTP Version Not Supported", "unsupported protocol version"),
        ),
        (
            b"POST / HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: gzip\r\n\r\n",
            "HTTP/1.1 501 Not Implemented\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\n\r\nUnsupported transfer encoding".into(),
        ),
    ];
    for (sent, want) in cases {
        let mut c = connect(&srv);
        c.write_all(sent).unwrap();
        assert_eq!(to_the_end(&mut c), want, "{:?}", String::from_utf8_lossy(sent));
    }

    // A head that is too long.
    let mut c = connect(&srv);
    let writer = {
        let mut c = c.try_clone().unwrap();
        std::thread::spawn(move || {
            let _ = c.write_all(b"GET / HTTP/1.1\r\nHost: h\r\nX-Long: ");
            let _ = c.write_all(&vec![b'a'; MAX_HEAD + 1]);
        })
    };
    assert!(to_the_end(&mut c).starts_with("HTTP/1.1 431 Request Header Fields Too Large\r\n"));
    writer.join().unwrap();
}

/// The lines of a head after the first, without the date.
fn lines(head: &str) -> Vec<&str> {
    head.split("\r\n")
        .skip(1)
        .filter(|l| !l.starts_with("Date: "))
        .collect()
}

#[test]
fn what_go_s_server_answers_itself_is_answered_the_same() {
    crate::testing::limit();
    let srv = server(Arc::new(Echo), TIMES);

    // An expectation that is not known: 417, and the connection ends.
    let mut c = connect(&srv);
    c.write_all(b"POST / HTTP/1.1\r\nHost: h\r\nExpect: nothing\r\nContent-Length: 1\r\n\r\nv")
        .unwrap();
    let all = to_the_end(&mut c);
    let (head, body) = all.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 417 Expectation Failed\r\n"), "{all}");
    assert_eq!(lines(head), ["Connection: close", "Content-Length: 0"], "{all}");
    assert_eq!(body, "");

    // The star asked for its options: nothing, and the handler is not asked.
    let mut c = connect(&srv);
    c.write_all(b"OPTIONS * HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n")
        .unwrap();
    let all = to_the_end(&mut c);
    let (head, body) = all.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{all}");
    assert_eq!(lines(head), ["Content-Length: 0", "Connection: close"], "{all}");
    assert_eq!(body, "");

    // CONNECT names a host and no path: the handler is asked for the empty path, and needs no Host header.
    let mut c = connect(&srv);
    c.write_all(b"CONNECT h:80 HTTP/1.1\r\nConnection: close\r\n\r\n")
        .unwrap();
    let all = to_the_end(&mut c);
    assert!(all.starts_with("HTTP/1.1 200 OK\r\n"), "{all}");
    assert!(all.ends_with("\r\n\r\nCONNECT ? [] 0 \"\""), "{all}");
    let mut c = connect(&srv);
    c.write_all(b"CONNECT h:port HTTP/1.1\r\n\r\n").unwrap();
    assert!(to_the_end(&mut c).starts_with("HTTP/1.1 400 Bad Request\r\n"));

    // The line HTTP/2 begins with goes to the handler, and the connection ends with the answer.
    let mut c = connect(&srv);
    c.write_all(b"PRI * HTTP/2.0\r\n\r\n").unwrap();
    let all = to_the_end(&mut c);
    assert!(all.starts_with("HTTP/1.1 200 OK\r\n"), "{all}");
    assert!(all.contains("\r\nConnection: close\r\n"), "{all}");
    assert!(all.ends_with("\r\n\r\nPRI *? [] 0 \"\""), "{all}");
}

#[test]
fn a_body_longer_than_go_s_writer_holds_has_no_length() {
    crate::testing::limit();
    let srv = server(Arc::new(Echo), TIMES);
    let long = "x".repeat(3000);

    // HTTP/1.1: one chunk, and the connection is kept.
    let mut c = connect(&srv);
    c.write_all(b"GET /long HTTP/1.1\r\nHost: h\r\n\r\nGET /empty HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n")
        .unwrap();
    let all = to_the_end(&mut c);
    let (head, rest) = all.split_once("\r\n\r\n").unwrap();
    assert_eq!(
        lines(head),
        [
            "X-Echo: yes",
            "Content-Type: text/plain; charset=utf-8",
            "Transfer-Encoding: chunked"
        ],
        "{head}"
    );
    let after = rest.strip_prefix(&format!("bb8\r\n{long}\r\n0\r\n\r\n")).unwrap();
    assert!(after.starts_with("HTTP/1.1 204 No Content\r\n"), "{after}");

    // HTTP/1.0 has no chunks: the body as it is, and the connection's end after it, though it was to be kept.
    let mut c = connect(&srv);
    c.write_all(b"GET /long HTTP/1.0\r\nConnection: keep-alive\r\n\r\n")
        .unwrap();
    let all = to_the_end(&mut c);
    let (head, body) = all.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.0 200 OK\r\n"), "{head}");
    assert_eq!(
        lines(head),
        ["X-Echo: yes", "Content-Type: text/plain; charset=utf-8"],
        "{head}"
    );
    assert_eq!(body, long);

    // A HEAD has neither the body nor a length for it, and keeps the connection.
    let mut c = connect(&srv);
    c.write_all(b"HEAD /long HTTP/1.1\r\nHost: h\r\n\r\nGET /empty HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n")
        .unwrap();
    let all = to_the_end(&mut c);
    let (head, after) = all.split_once("\r\n\r\n").unwrap();
    assert_eq!(
        lines(head),
        ["X-Echo: yes", "Content-Type: text/plain; charset=utf-8"],
        "{head}"
    );
    assert!(after.starts_with("HTTP/1.1 204 No Content\r\n"), "{after}");
}

#[test]
fn a_header_s_name_is_written_as_go_writes_it() {
    crate::testing::limit();
    use dostoevsky_core::gohttp::canonical;
    assert_eq!(canonical("Dostoevsky-ID"), "Dostoevsky-Id");
    assert_eq!(canonical("content-type"), "Content-Type");
    assert_eq!(canonical("X--a1b-C"), "X--A1b-C");
    assert_eq!(canonical("a name"), "a name");
    let mut w = Response::new(200);
    w.set("dostoevsky-ID", "1");
    w.set("Dostoevsky-Id", "2");
    assert_eq!(w.headers, [("Dostoevsky-Id".to_string(), "2".to_string())]);
}

#[test]
fn a_body_in_chunks_is_read_and_one_too_long_ends_the_connection() {
    crate::testing::limit();
    let srv = server(Arc::new(Echo), TIMES);
    let mut c = connect(&srv);
    c.write_all(
        b"POST /c HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;note=1\r\nde\r\n0\r\nTrailer: t\r\n\r\n",
    )
    .unwrap();
    assert_eq!(text(&response(&mut c)), "POST /c? [] 5 \"abcde\"");

    // More than the handler reads: it is told so, and the connection ends with the reply.
    let mut request = b"POST /big HTTP/1.1\r\nHost: h\r\nContent-Length: 1001\r\n\r\n".to_vec();
    request.extend_from_slice(&[b'x'; 1001]);
    c.write_all(&request).unwrap();
    let got = response(&mut c);
    assert_eq!(text(&got), "POST /big? [] TooLarge");
    assert_eq!(got.headers["connection"], "close");
    assert_eq!(to_the_end(&mut c), "");

    // The same in chunks; and a chunk whose size is no number.
    let mut c = connect(&srv);
    c.write_all(b"POST /big HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n3e9\r\n")
        .unwrap();
    c.write_all(&[b'x'; 1001]).unwrap();
    c.write_all(b"\r\n0\r\n\r\n").unwrap();
    assert_eq!(text(&response(&mut c)), "POST /big? [] TooLarge");
    let mut c = connect(&srv);
    c.write_all(b"POST /c HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n")
        .unwrap();
    assert_eq!(text(&response(&mut c)), "POST /c? [] Failed");
}

#[test]
fn a_line_of_chunks_ends_as_gos_reader_has_it_end() {
    crate::testing::limit();
    let srv = server(Arc::new(Echo), TIMES);
    // What the handler says of a body in chunks, each on a connection of its own.
    let said = |body: &[u8]| {
        let mut c = connect(&srv);
        c.write_all(b"POST /c HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n")
            .unwrap();
        c.write_all(body).unwrap();
        text(&response(&mut c)).to_string()
    };
    for refused in [
        // A size's line that ends with a line feed alone, on a chunk and on the last one.
        &b"1\nA\r\n0\r\n\r\n"[..],
        b"1\r\nA\r\n0\n\r\n",
        // A carriage return that is not the line's end.
        b"1;a\rb\r\nA\r\n0\r\n\r\n",
        b"1\r\r\nA\r\n0\r\n\r\n",
        // A chunk that does not end with the two bytes.
        b"1\r\nA\n0\r\n\r\n",
        b"1\r\nA\r0\r\n\r\n",
        // A space before the size, and one between the size and the semicolon.
        b" 1\r\nA\r\n0\r\n\r\n",
        b"1 ;x\r\nA\r\n0\r\n\r\n",
        // Trailers that are no headers.
        b"0\r\nnothing here\r\n\r\n",
        b"0\r\n T: t\r\n\r\n",
    ] {
        assert_eq!(
            said(refused),
            "POST /c? [] Failed",
            "{:?}",
            String::from_utf8_lossy(refused)
        );
    }
    // Spaces and tabs after the size are taken off, and a trailer may be continued.
    assert_eq!(said(b"1 \t\r\nA\r\n0\r\n\r\n"), "POST /c? [] 1 \"A\"");
    assert_eq!(
        said(b"1;x=\"y\"\r\nA\r\n0\r\nT: t\r\n u\r\n\r\n"),
        "POST /c? [] 1 \"A\""
    );

    // A size's line of 4096 bytes with its end is read, and one byte more is not.
    let line = |extension: usize| {
        let mut body = b"1;".to_vec();
        body.extend_from_slice(&vec![b'x'; extension]);
        body.extend_from_slice(b"\r\nA\r\n0\r\n\r\n");
        body
    };
    assert_eq!(said(&line(4092)), "POST /c? [] 1 \"A\"");
    assert_eq!(said(&line(4093)), "POST /c? [] Failed");

    // Trailers whose end is not within 4096 bytes are refused.
    let mut long = b"1\r\nA\r\n0\r\nT: ".to_vec();
    long.extend_from_slice(&[b'x'; 4096]);
    long.extend_from_slice(b"\r\n\r\n");
    assert_eq!(said(&long), "POST /c? [] Failed");

    // Lines that cost much more than their chunks hold: 2000 bytes too many a chunk, and at the ninth line the
    // sixteen kibibytes Go allows are spent. Eight such chunks are read.
    let mut wasteful = Vec::new();
    for _ in 0..8 {
        wasteful.extend_from_slice(&line(2014)[..2 + 2014 + 5]);
    }
    let mut read = wasteful.clone();
    read.extend_from_slice(b"0\r\n\r\n");
    assert_eq!(said(&read), "POST /c? [] 8 \"AAAAAAAA\"");
    wasteful.extend_from_slice(&line(2014)[..2 + 2014 + 2]);
    assert_eq!(said(&wasteful), "POST /c? [] Failed");

    // Trailers are read as headers are, and not as the lines of chunks: Go's reader of headers ends a line at a
    // line feed alone. So an empty line that ends so ends the body, when a request that ends as it must follows
    // within the 4096 bytes.
    let mut c = connect(&srv);
    c.write_all(
        b"POST /c HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n1\r\nA\r\n0\r\n\nGET /next HTTP/1.1\r\nHost: h\r\n\r\n",
    )
    .unwrap();
    assert_eq!(text(&response(&mut c)), "POST /c? [] 1 \"A\"");
    assert_eq!(text(&response(&mut c)), "GET /next? [] 0 \"\"");
}

#[test]
fn a_body_the_handler_left_is_read_if_it_is_little() {
    crate::testing::limit();
    let srv = server(Arc::new(Echo), TIMES);
    let mut c = connect(&srv);
    c.write_all(
        b"POST /unread HTTP/1.1\r\nHost: h\r\nContent-Length: 4\r\n\r\nbodyGET /next HTTP/1.1\r\nHost: h\r\n\r\n",
    )
    .unwrap();
    assert_eq!(text(&response(&mut c)), "POST /unread? [] unread");
    assert_eq!(text(&response(&mut c)), "GET /next? [] 0 \"\"");

    // Much of it: the connection ends instead.
    let mut c = connect(&srv);
    c.write_all(
        format!(
            "POST /unread HTTP/1.1\r\nHost: h\r\nContent-Length: {}\r\n\r\n",
            MAX_DRAIN + 1
        )
        .as_bytes(),
    )
    .unwrap();
    let writer = {
        let mut c = c.try_clone().unwrap();
        std::thread::spawn(move || {
            let _ = c.write_all(&vec![b'x'; MAX_DRAIN + 1]);
        })
    };
    let got = response(&mut c);
    assert_eq!(
        (text(&got), got.headers["connection"].as_str()),
        ("POST /unread? [] unread", "close")
    );
    writer.join().unwrap();
}

#[test]
fn a_client_that_waits_to_be_told_is_told_to_send_its_body() {
    crate::testing::limit();
    let srv = server(Arc::new(Echo), TIMES);
    let mut c = connect(&srv);
    c.write_all(b"POST /e HTTP/1.1\r\nHost: h\r\nContent-Length: 2\r\nExpect: 100-continue\r\n\r\n")
        .unwrap();
    let mut told = [0u8; 25];
    c.read_exact(&mut told).unwrap();
    assert_eq!(&told, b"HTTP/1.1 100 Continue\r\n\r\n");
    c.write_all(b"ok").unwrap();
    assert_eq!(text(&response(&mut c)), "POST /e? [] 2 \"ok\"");

    // The handler reads no body: nothing is asked for, and the connection ends with the reply.
    c.write_all(b"POST /unread HTTP/1.1\r\nHost: h\r\nContent-Length: 2\r\nExpect: 100-continue\r\n\r\n")
        .unwrap();
    let all = to_the_end(&mut c);
    assert!(
        all.starts_with("HTTP/1.1 200 OK\r\n") && all.contains("Connection: close\r\n"),
        "{all}"
    );
}

#[test]
fn a_head_must_come_in_its_time_and_an_idle_connection_ends() {
    crate::testing::limit();
    let quick = Times {
        read_header: Duration::from_millis(300),
        idle: Duration::from_millis(300),
        ..TIMES
    };
    let srv = server(Arc::new(Echo), quick);
    // Nothing is sent; then half a head is sent.
    let mut c = connect(&srv);
    let begun = Instant::now();
    assert_eq!(to_the_end(&mut c), "");
    assert!(begun.elapsed() >= Duration::from_millis(250), "{:?}", begun.elapsed());
    let mut c = connect(&srv);
    c.write_all(b"GET / HTTP/1.1\r\nHost:").unwrap();
    assert_eq!(to_the_end(&mut c), "");
    // After a request the connection is idle, and ends.
    let mut c = connect(&srv);
    c.write_all(b"GET / HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
    assert_eq!(response(&mut c).status, "HTTP/1.1 200 OK");
    let begun = Instant::now();
    assert_eq!(to_the_end(&mut c), "");
    assert!(begun.elapsed() >= Duration::from_millis(250), "{:?}", begun.elapsed());
}

/// Waits in its handler until it is told to go on.
struct Held(Mutex<std::sync::mpsc::Receiver<()>>);

impl Handler for Held {
    fn serve(&self, _: &mut dyn Request) -> Response {
        let _ = self.0.lock().unwrap().recv();
        Response::new(204)
    }
}

#[test]
fn a_shutdown_ends_idle_connections_and_waits_for_the_others() {
    crate::testing::limit();
    let (go_on, wait) = std::sync::mpsc::channel();
    let srv = server(Arc::new(Held(Mutex::new(wait))), TIMES);
    let mut idle = connect(&srv);
    let mut busy = connect(&srv);
    busy.write_all(b"GET / HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
    std::thread::sleep(Duration::from_millis(100));
    // The busy one outlasts a short wait.
    assert!(!srv.shutdown(Duration::from_millis(100)));
    assert_eq!(to_the_end(&mut idle), "");
    go_on.send(()).unwrap();
    let all = to_the_end(&mut busy);
    assert!(
        all.starts_with("HTTP/1.1 204 No Content\r\n") && all.contains("Connection: close\r\n"),
        "{all}"
    );
    assert!(srv.shutdown(Duration::from_secs(5)));
    // After the shutdown a connection is not served.
    let mut late = connect(&srv);
    assert_eq!(to_the_end(&mut late), "");
}

/// Waits in its handler until its request's context ends, for 20 s at most, and sends how it ended. A path of
/// `/now` is answered at once.
struct UntilGone(Mutex<std::sync::mpsc::Sender<String>>);

impl Handler for UntilGone {
    fn serve(&self, r: &mut dyn Request) -> Response {
        if r.path() == "/now" {
            return Response::new(204);
        }
        if r.method() == "POST" && r.body(1000).is_err() {
            return Response::new(400);
        }
        let ctx = r.context();
        let begun = Instant::now();
        let ended = loop {
            match ctx.err() {
                Err(e) => break e.message().to_string(),
                Ok(()) if begun.elapsed() > Duration::from_secs(20) => break "never".to_string(),
                Ok(()) => std::thread::sleep(Duration::from_millis(2)),
            }
        };
        let _ = self.0.lock().unwrap().send(ended);
        Response::new(204)
    }
}

/// Waits until the server serves `count` connections.
fn serves(srv: &HttpServer, count: usize) {
    let begun = Instant::now();
    while srv.connections() != count {
        assert!(
            begun.elapsed() < Duration::from_secs(10),
            "{} connections, not {count}",
            srv.connections()
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn the_host_of_a_url_is_dialed_and_named_as_go_does() {
    crate::testing::limit();
    let forms = |host: &str| called(host).map(|c| (c.name, c.port, c.host));
    let is = |name: &str, port: u16, host: &str| Ok((name.to_string(), port, host.to_string()));
    assert_eq!(forms("b"), is("b", 80, "b"));
    assert_eq!(forms("b:"), is("b", 80, "b"));
    assert_eq!(forms("Host:8080"), is("Host", 8080, "Host:8080"));
    assert_eq!(forms("[::1]"), is("::1", 80, "[::1]"));
    assert_eq!(forms("[::1]:"), is("::1", 80, "[::1]"));
    assert_eq!(forms("[::1]:8443"), is("::1", 8443, "[::1]:8443"));
    // A zone is for the dial and is not named to the other side.
    assert_eq!(forms("[fe80::1%25en0]:81"), is("fe80::1%en0", 81, "[fe80::1]:81"));
    assert_eq!(forms("[fe80::1%25en%200]"), is("fe80::1%en 0", 80, "[fe80::1]"));
    assert_eq!(forms("a%25b"), is("a%b", 80, "a%b"));
    assert!(forms("a%C3%A9").unwrap_err().contains("IDNA"));
    assert!(forms("b:99999").unwrap_err().contains("invalid port"));
    assert!(forms("[::1]x").is_err());
    assert!(forms(":80").is_err());
}

/// What work under a context made, which says when it is dropped.
struct Made(Arc<std::sync::atomic::AtomicBool>);

impl Drop for Made {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Work that lasts until it is let go, as a connect does that nobody answers: the sender lets it go.
fn held() -> (
    std::sync::mpsc::Sender<()>,
    Arc<std::sync::atomic::AtomicBool>,
    impl FnOnce() -> io::Result<Made> + Send + 'static,
) {
    let (lets_go, waits) = std::sync::mpsc::channel::<()>();
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let made = Made(dropped.clone());
    let work = move || {
        let _ = waits.recv();
        Ok(made)
    };
    (lets_go, dropped, work)
}

/// The longest a call may take to see that its context ended, in these tests: many looks, for a slow machine.
const SEEN_WITHIN: Duration = Duration::from_secs(10);

/// A dial that the system keeps is given up when the caller's context is cancelled, and the connection it
/// makes afterwards is closed.
#[test]
fn a_dial_ends_when_its_context_is_cancelled_and_what_it_makes_later_is_dropped() {
    crate::testing::limit();
    let (lets_go, dropped, work) = held();
    let (ctx, cancel) = Context::with_cancel();
    let cancelling = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        cancel.cancel();
    });
    let begun = Instant::now();
    let gave = under(&ctx, begun + Duration::from_secs(3600), work);
    let took = begun.elapsed();
    cancelling.join().unwrap();
    assert_eq!(gave.err().map(|e| e.to_string()).as_deref(), Some("context canceled"));
    assert!(took >= Duration::from_millis(100) && took < SEEN_WITHIN, "{took:?}");
    assert!(!dropped.load(std::sync::atomic::Ordering::SeqCst));
    // The work ends now, with nobody waiting for it.
    lets_go.send(()).unwrap();
    let begun = Instant::now();
    while !dropped.load(std::sync::atomic::Ordering::SeqCst) {
        assert!(begun.elapsed() < SEEN_WITHIN, "what the work made was not dropped");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A dial ends at its context's deadline with the context's words, and at its own limit with a time-out.
#[test]
fn a_dial_ends_at_its_context_s_deadline_and_at_its_own_limit() {
    crate::testing::limit();
    let (lets_go, _, work) = held();
    let begun = Instant::now();
    let ctx = Context::with_timeout(Duration::from_millis(300));
    let gave = under(&ctx, begun + Duration::from_secs(3600), work);
    let took = begun.elapsed();
    assert_eq!(
        gave.err().map(|e| e.to_string()).as_deref(),
        Some("context deadline exceeded")
    );
    assert!(took >= Duration::from_millis(300) && took < SEEN_WITHIN, "{took:?}");
    drop(lets_go);

    let (lets_go, _, work) = held();
    let begun = Instant::now();
    let gave = under(&Context::background(), begun + Duration::from_millis(300), work);
    let took = begun.elapsed();
    let Err(e) = gave else {
        panic!("a dial past its limit gave a connection");
    };
    assert!(timed_out(&e), "{e}");
    assert_eq!(e.to_string(), "i/o timeout");
    assert!(took >= Duration::from_millis(300) && took < SEEN_WITHIN, "{took:?}");
    drop(lets_go);

    // A context that has ended starts no work at all.
    let (ctx, cancel) = Context::with_cancel();
    cancel.cancel();
    let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = started.clone();
    let gave = under(&ctx, Instant::now() + Duration::from_secs(3600), move || {
        seen.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    });
    assert_eq!(gave.err().map(|e| e.to_string()).as_deref(), Some("context canceled"));
    assert!(!started.load(std::sync::atomic::Ordering::SeqCst));
}

/// A dial gives what its work gives, and says so when the work ended without giving anything.
#[test]
fn a_dial_gives_what_its_work_gives() {
    crate::testing::limit();
    let far = Instant::now() + Duration::from_secs(3600);
    let ctx = Context::background();
    assert_eq!(under(&ctx, far, || Ok(7)).unwrap(), 7);
    let refused = under(&ctx, far, || {
        Err::<(), _>(io::Error::from(io::ErrorKind::ConnectionRefused))
    });
    assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::ConnectionRefused);
    let gone = under(&ctx, far, || -> io::Result<()> {
        std::panic::resume_unwind(Box::new(()))
    });
    assert_eq!(gone.unwrap_err().to_string(), "the dial ended without an answer");
}

/// A request that the other side does not read is given up when the caller's context is cancelled or its
/// deadline comes, while the write still waits for room.
#[test]
fn a_write_nobody_reads_ends_when_its_context_does() {
    crate::testing::limit();
    // More than a pair of sockets holds, so the write waits; the other end is kept and never read.
    let body = vec![b'x'; 32 << 20];
    let (ours, theirs) = UnixStream::pair().unwrap();
    let (ctx, cancel) = Context::with_cancel();
    let cancelling = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        cancel.cancel();
    });
    let begun = Instant::now();
    let gave = exchange(&Sock::Unix(ours), &ctx, "h", "/", &[], &body, 100);
    let took = begun.elapsed();
    cancelling.join().unwrap();
    assert_eq!(gave.err().map(|e| e.to_string()).as_deref(), Some("context canceled"));
    assert!(took >= Duration::from_millis(100) && took < SEEN_WITHIN, "{took:?}");
    drop(theirs);

    let (ours, theirs) = UnixStream::pair().unwrap();
    let ctx = Context::with_timeout(Duration::from_millis(300));
    let begun = Instant::now();
    let gave = exchange(&Sock::Unix(ours), &ctx, "h", "/", &[], &body, 100);
    let took = begun.elapsed();
    let Err(e) = gave else {
        panic!("a write past its deadline was answered");
    };
    assert!(timed_out(&e) || e.to_string() == "context deadline exceeded", "{e}");
    assert!(ctx.err().is_err());
    assert!(took >= Duration::from_millis(300) && took < SEEN_WITHIN, "{took:?}");
    drop(theirs);
}

/// A call whose context ends while its dial waits says so as Go does, with the method and the URL before it;
/// and a port nobody listens on is refused at once, long before the dial's limit.
#[test]
fn the_client_s_call_names_a_context_that_ended_and_a_dial_that_was_refused() {
    crate::testing::limit();
    let (ctx, cancel) = Context::with_cancel();
    cancel.cancel();
    let gave = HttpClient::default().post(&ctx, "http://127.0.0.1:9/p", &[], b"", 100);
    assert_eq!(
        gave.unwrap_err().message(),
        "Post \"http://127.0.0.1:9/p\": context canceled"
    );

    // A port that was bound a moment ago and is closed again: nobody listens on it.
    let port = match std::net::TcpListener::bind("127.0.0.1:0") {
        Ok(listener) => listener.local_addr().unwrap().port(),
        Err(e) => return crate::sock::tests::not_listening(&e),
    };
    let url = format!("http://127.0.0.1:{port}/p");
    let begun = Instant::now();
    let gave = HttpClient::default().post(&Context::background(), &url, &[], b"", 100);
    let took = begun.elapsed();
    let said = gave.unwrap_err().message().to_string();
    assert!(
        said.starts_with(&format!("Post {url:?}: dial tcp 127.0.0.1:{port}: ")),
        "{said}"
    );
    assert!(took < SEEN_WITHIN, "{took:?}");
}

/// The hosts a mesh takes are reached by a dial, and named to the other side without what is the dial's alone.
#[test]
fn the_client_reaches_a_host_by_each_of_its_forms() {
    crate::testing::limit();
    use std::net::TcpListener;
    let serve = |listener: TcpListener| {
        std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            let mut seen = Vec::new();
            while !seen.ends_with(b"\r\n\r\n") {
                let mut byte = [0u8];
                if c.read(&mut byte).unwrap_or(0) == 0 {
                    break;
                }
                seen.push(byte[0]);
            }
            let _ = c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
            String::from_utf8(seen).unwrap()
        })
    };
    let ctx = Context::with_timeout(Duration::from_secs(20));
    let mut reached = 0;
    for (bind, url, named) in [
        ("127.0.0.1:0", "http://127.0.0.1:PORT/p", "Host: 127.0.0.1:PORT\r\n"),
        ("127.0.0.1:0", "http://localhost:PORT/p", "Host: localhost:PORT\r\n"),
        ("[::1]:0", "http://[::1]:PORT/p", "Host: [::1]:PORT\r\n"),
    ] {
        let listener = match TcpListener::bind(bind) {
            Ok(listener) => listener,
            // No listener here, or no IPv6: the last line of the test says whether anything ran.
            Err(_) => continue,
        };
        let port = listener.local_addr().unwrap().port().to_string();
        let serving = serve(listener);
        let got = HttpClient::default()
            .post(&ctx, &url.replace("PORT", &port), &[], b"", 100)
            .unwrap();
        assert_eq!(got.status, 200, "{url}");
        let seen = serving.join().unwrap();
        assert!(seen.contains(&named.replace("PORT", &port)), "{url}: {seen}");
        reached += 1;
    }
    if reached == 0 {
        crate::sock::tests::not_listening(&io::Error::other("no address could be bound"));
    }
}

/// A system that gives no pair of sockets or no thread for the watch: the requests of that time are served and
/// counted, and the first request after it is watched.
#[test]
fn a_watch_that_cannot_begin_is_counted_and_begun_again() {
    crate::testing::limit();
    let (ends, ended) = std::sync::mpsc::channel();
    let srv = server(Arc::new(UntilGone(Mutex::new(ends))), TIMES);
    srv.watch.failing.store(true, std::sync::atomic::Ordering::SeqCst);
    for served in 1..=2 {
        let mut c = connect(&srv);
        c.write_all(b"GET /now HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n")
            .unwrap();
        assert_eq!(response(&mut c).status, "HTTP/1.1 204 No Content");
        assert_eq!(srv.unwatched(), served);
    }
    srv.watch.failing.store(false, std::sync::atomic::Ordering::SeqCst);
    let mut gone = connect(&srv);
    gone.write_all(b"GET /wait HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
    assert!(ended.recv_timeout(Duration::from_millis(300)).is_err());
    drop(gone);
    assert_eq!(ended.recv_timeout(Duration::from_secs(10)).unwrap(), "context canceled");
    assert_eq!(srv.unwatched(), 2);
    serves(&srv, 0);
}

/// A system that gives the pair of sockets and then no thread: the pair is kept, the requests of that time are
/// served and counted, and the first request after it is watched through the pair that was made then.
#[test]
fn a_watch_whose_thread_cannot_begin_keeps_its_pair_and_begins_again() {
    crate::testing::limit();
    let (ends, ended) = std::sync::mpsc::channel();
    let srv = server(Arc::new(UntilGone(Mutex::new(ends))), TIMES);
    let failing = &srv.watch.failing_thread;
    failing.store(true, std::sync::atomic::Ordering::SeqCst);
    for served in 1..=2 {
        let mut c = connect(&srv);
        c.write_all(b"GET /now HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n")
            .unwrap();
        assert_eq!(response(&mut c).status, "HTTP/1.1 204 No Content");
        assert_eq!(srv.unwatched(), served);
        assert!(srv.watch.tell.lock().unwrap().is_some(), "no pair was kept");
    }
    failing.store(false, std::sync::atomic::Ordering::SeqCst);
    let mut gone = connect(&srv);
    gone.write_all(b"GET /wait HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
    assert!(ended.recv_timeout(Duration::from_millis(300)).is_err());
    drop(gone);
    assert_eq!(ended.recv_timeout(Duration::from_secs(10)).unwrap(), "context canceled");
    assert_eq!(srv.unwatched(), 2);
    serves(&srv, 0);
}

/// The watch's thread leaves when the system refuses its wait. The watch that comes after it finds no thread,
/// makes a pair and a thread again, and is watched.
#[test]
fn a_watch_whose_thread_has_left_begins_again() {
    crate::testing::limit();
    let (ends, ended) = std::sync::mpsc::channel();
    let srv = server(Arc::new(UntilGone(Mutex::new(ends))), TIMES);
    // One request, so that there is a thread.
    let mut c = connect(&srv);
    c.write_all(b"GET /now HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n")
        .unwrap();
    assert_eq!(response(&mut c).status, "HTTP/1.1 204 No Content");
    assert!(srv.watch.shared.lock().unwrap().started);
    srv.watch.shared.lock().unwrap().leave = true;
    if let Some(mut to) = srv.watch.tell.lock().unwrap().as_ref() {
        to.write_all(&[0]).unwrap();
    }
    let by = Instant::now() + Duration::from_secs(10);
    while srv.watch.shared.lock().unwrap().started {
        assert!(Instant::now() < by, "the thread has not left");
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut gone = connect(&srv);
    gone.write_all(b"GET /wait HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
    assert!(ended.recv_timeout(Duration::from_millis(300)).is_err());
    drop(gone);
    assert_eq!(ended.recv_timeout(Duration::from_secs(10)).unwrap(), "context canceled");
    assert_eq!(srv.unwatched(), 0);
    serves(&srv, 0);
}

#[test]
fn a_request_ends_when_its_caller_goes() {
    crate::testing::limit();
    let (ends, ended) = std::sync::mpsc::channel();
    let srv = server(Arc::new(UntilGone(Mutex::new(ends))), TIMES);
    let soon = Duration::from_secs(10);

    // A request without a body, one with a body, and one whose body came in chunks.
    for request in [
        "GET /wait HTTP/1.1\r\nHost: h\r\n\r\n",
        "POST /wait HTTP/1.1\r\nHost: h\r\nContent-Length: 4\r\n\r\nbody",
        "POST /wait HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nbody\r\n0\r\n\r\n",
    ] {
        let mut gone = connect(&srv);
        let mut stays = connect(&srv);
        gone.write_all(request.as_bytes()).unwrap();
        stays.write_all(request.as_bytes()).unwrap();
        // Both are in their handlers and neither has ended.
        assert!(ended.recv_timeout(Duration::from_millis(300)).is_err(), "{request}");
        drop(gone);
        assert_eq!(ended.recv_timeout(soon).unwrap(), "context canceled", "{request}");
        serves(&srv, 1);
        // The one that stays is served on, and so is a new one, while the other is cleared away.
        assert!(ended.recv_timeout(Duration::from_millis(300)).is_err(), "{request}");
        let mut new = connect(&srv);
        new.write_all(b"GET /now HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
        assert_eq!(response(&mut new).status, "HTTP/1.1 204 No Content");
        // A caller that ends only its sending is gone too, as in Go, and is still answered.
        stays.shutdown(Shutdown::Write).unwrap();
        assert_eq!(ended.recv_timeout(soon).unwrap(), "context canceled", "{request}");
        assert!(to_the_end(&mut stays).starts_with("HTTP/1.1 204 No Content\r\n"));
        drop(new);
        serves(&srv, 0);
    }

    // A caller whose next request is there already is not seen to go, as in Go; the server's end ends it.
    let (base, end_base) = Context::with_cancel();
    let (ends, ended) = std::sync::mpsc::channel();
    let srv = HttpServer::new(Arc::new(UntilGone(Mutex::new(ends))), TIMES, base);
    let mut two = connect(&srv);
    two.write_all(b"GET /wait HTTP/1.1\r\nHost: h\r\n\r\nGET /now HTTP/1.1\r\nHost: h\r\n\r\n")
        .unwrap();
    two.shutdown(Shutdown::Write).unwrap();
    assert!(ended.recv_timeout(Duration::from_millis(500)).is_err());
    end_base.cancel();
    assert_eq!(ended.recv_timeout(soon).unwrap(), "context canceled");
    let all = to_the_end(&mut two);
    assert_eq!(all.matches("HTTP/1.1 204 No Content\r\n").count(), 2, "{all}");
    serves(&srv, 0);
}

#[test]
fn a_full_server_takes_no_more_connections_until_one_ends() {
    crate::testing::limit();
    let (go_on, wait) = std::sync::mpsc::channel();
    let srv = HttpServer::with_room(Arc::new(Held(Mutex::new(wait))), TIMES, Context::background(), 2);
    let mut first = connect(&srv);
    let mut second = connect(&srv);
    first.write_all(b"GET / HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
    assert_eq!(srv.connections(), 2);
    // A third is closed unserved, whether the two are busy or idle.
    let mut third = connect(&srv);
    assert_eq!(to_the_end(&mut third), "");
    assert_eq!(srv.connections(), 2);
    // When one ends there is room for one more.
    drop(second);
    serves(&srv, 1);
    second = connect(&srv);
    second.write_all(b"GET / HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
    go_on.send(()).unwrap();
    go_on.send(()).unwrap();
    assert_eq!(response(&mut first).status, "HTTP/1.1 204 No Content");
    assert_eq!(response(&mut second).status, "HTTP/1.1 204 No Content");
    assert!(srv.shutdown(Duration::from_secs(5)));
}

#[test]
fn the_date_is_written_as_go_writes_it() {
    crate::testing::limit();
    let at = |secs: u64| http_date(UNIX_EPOCH + Duration::from_secs(secs));
    assert_eq!(at(0), "Thu, 01 Jan 1970 00:00:00 GMT");
    assert_eq!(at(951_782_400), "Tue, 29 Feb 2000 00:00:00 GMT");
    assert_eq!(at(1_000_000_000), "Sun, 09 Sep 2001 01:46:40 GMT");
    assert_eq!(at(1_796_083_199), "Mon, 30 Nov 2026 23:59:59 GMT");
}

/// A client whose connection is a pair, with the server at the other end.
struct Paired(Arc<HttpServer>);

impl Client for Paired {
    fn post(
        &self,
        ctx: &Context,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
        limit: usize,
    ) -> Result<Answered, StoreError> {
        let (host, target) = split_url(url).unwrap();
        let (ours, theirs) = UnixStream::pair().unwrap();
        self.0.accept(Sock::Unix(theirs));
        exchange(&Sock::Unix(ours), ctx, host, target, headers, body, limit)
            .map_err(|e| StoreError::other(format!("Post {url:?}: {e}")))
    }
}

/// No peer is called through this one.
struct Nowhere;

impl Client for Nowhere {
    fn post(&self, _: &Context, url: &str, _: &[(&str, &str)], _: &[u8], _: usize) -> Result<Answered, StoreError> {
        Err(StoreError::other(format!("Post {url:?}: no route")))
    }
}

#[test]
fn the_client_reads_what_the_server_writes() {
    crate::testing::limit();
    let srv = server(Arc::new(Echo), TIMES);
    let client = Paired(srv.clone());
    let ctx = Context::background();
    let got = client
        .post(
            &ctx,
            "http://peer:8080/p/q?x=1",
            &[("User-Agent-2", "x")],
            b"hello",
            1000,
        )
        .unwrap();
    assert_eq!(got.status, 200);
    assert_eq!(
        String::from_utf8(got.body).unwrap(),
        "POST /p/q?x=1 [Go-http-client/1.1] 5 \"hello\""
    );
    // No more of an answer is read than the limit and one byte.
    let cut = client.post(&ctx, "http://peer/", &[], b"", 10).unwrap();
    assert_eq!(cut.body.len(), 11);
    assert_eq!(
        client.post(&ctx, "http://peer/empty", &[], b"", 10).unwrap().status,
        204
    );
    assert_eq!(split_url("http://h"), Some(("h", "/")));
    assert_eq!(split_url("http://h:1/a/b"), Some(("h:1", "/a/b")));
    assert_eq!(split_url("https://h"), None);
    assert_eq!(split_url("http:///a"), None);
}

/// A server that answers by hand, to give the client what Go's server may write and this one does not.
fn by_hand(answer: &'static [u8]) -> io::Result<Answered> {
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    // The helper below must end whatever becomes of its other end: its read has a limit of time.
    theirs.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let serving = std::thread::spawn(move || {
        let mut seen = Vec::new();
        while !seen.ends_with(b"\r\n\r\n") {
            let mut byte = [0u8];
            if theirs.read(&mut byte).unwrap() == 0 {
                break;
            }
            seen.push(byte[0]);
        }
        theirs.write_all(answer).unwrap();
    });
    let ctx = Context::with_timeout(Duration::from_secs(20));
    let got = exchange(&Sock::Unix(ours), &ctx, "h", "/", &[], b"", 100);
    serving.join().unwrap();
    got
}

#[test]
fn the_client_reads_chunks_and_a_body_that_ends_with_the_connection() {
    crate::testing::limit();
    let chunked = by_hand(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nwiki\r\n5\r\npedia\r\n0\r\n\r\n");
    assert_eq!(chunked.unwrap().body, b"wikipedia");
    let to_end = by_hand(b"HTTP/1.0 200 OK\r\n\r\nto the end\n").unwrap();
    assert_eq!((to_end.status, to_end.body.as_slice()), (200, &b"to the end\n"[..]));
    assert!(by_hand(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nshort").is_err());
    // The lines of chunks end as they do for the server: a line feed alone is no end.
    for answer in [
        &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\nwiki\r\n0\r\n\r\n"[..],
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nwiki\n0\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nwiki\r\n0\n\r\n",
    ] {
        assert!(by_hand(answer).is_err(), "{:?}", String::from_utf8_lossy(answer));
    }
    // A status other than 200 is the answer, whatever its body is: unread, cut short, or not framed at all.
    for answer in [
        &b"HTTP/1.0 409 Conflict\r\n\r\npeer manifest mismatch\n"[..],
        b"HTTP/1.1 409 Conflict\r\nContent-Length: 9\r\n\r\nshort",
        b"HTTP/1.1 409 Conflict\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
    ] {
        let got = by_hand(answer).unwrap();
        assert_eq!((got.status, got.body.len()), (409, 0));
    }
    assert!(by_hand(b"not HTTP at all\r\n\r\n").is_err());
    // A context that has ended ends the wait for an answer.
    let (ours, _theirs) = UnixStream::pair().unwrap();
    let begun = Instant::now();
    let ctx = Context::with_timeout(Duration::from_millis(300));
    assert!(exchange(&Sock::Unix(ours), &ctx, "h", "/", &[], b"", 100).is_err());
    assert!(begun.elapsed() < Duration::from_secs(5));
}

/// What the client writes for a request, read at the other end of a pair, or why it wrote nothing.
fn written(host: &str, target: &str, headers: &[(&str, &str)]) -> Result<String, String> {
    let (ours, mut theirs) = UnixStream::pair().unwrap();
    // The helper below must end whatever becomes of its other end: its read has a limit of time.
    theirs.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let reading = std::thread::spawn(move || {
        let mut seen = Vec::new();
        while !seen.ends_with(b"\r\n\r\n") {
            let mut byte = [0u8];
            // The end of the connection must reach this read: a run once had one that was never told.
            if theirs.read(&mut byte).expect("the reader was not told of the end") == 0 {
                break;
            }
            seen.push(byte[0]);
        }
        let _ = theirs.write_all(b"HTTP/1.1 204 No Content\r\n\r\n");
        String::from_utf8(seen).unwrap()
    });
    let ctx = Context::with_timeout(Duration::from_secs(20));
    let sock = Sock::Unix(ours);
    let got = exchange(&sock, &ctx, host, target, headers, b"", 100);
    // The helper is ended by the closing of this end. It was a shutdown of both directions before, and in one
    // run the helper's read was never told of it; why is not known (`sock`'s test of 2,000 pairs asks).
    drop(sock);
    let seen = reading.join().unwrap();
    got.map(|_| seen).map_err(|e| e.to_string())
}

#[test]
fn the_client_writes_no_value_that_ends_its_line() {
    crate::testing::limit();
    let sent = written("b:", "/p", &[("Authorization", "Bearer a\tb")]).unwrap();
    // An empty port is not named, as Go names none.
    assert!(sent.starts_with("POST /p HTTP/1.1\r\nHost: b\r\n"), "{sent}");
    assert!(sent.contains("\r\nAuthorization: Bearer a\tb\r\n"), "{sent}");
    for value in ["a\r\nX-Other: 1", "a\nb", "a\rb", "a\0b", "a\u{7f}b"] {
        assert_eq!(
            written("b", "/p", &[("Authorization", value)]).unwrap_err(),
            "net/http: invalid header field value for \"Authorization\"",
            "{value:?}"
        );
    }
    assert!(written("b", "/p", &[("Bad Name", "v")]).is_err());
    assert!(written("b\r\nX: 1", "/p", &[]).is_err());
    assert!(written("b", "/p HTTP/1.1\r\nX: 1", &[]).is_err());
}

/// Makes a directory that was not there, so that what is removed at the end is this test's own.
fn own_scratch(stem: &str) -> PathBuf {
    for number in 0.. {
        let dir = std::env::temp_dir().join(format!("dostoevsky-http-{stem}-{}-{number}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", dir.display()),
        }
    }
    unreachable!()
}

fn open(stem: &str, node: &str, nodes: &[&str], partitions: i64) -> (Arc<Node>, PathBuf) {
    let mut names = Slice::default();
    names.set(nodes.iter().map(|n| n.to_string()).collect());
    let c = Config {
        node: node.into(),
        nodes: names,
        topics: Some(vec![("words".to_string(), partitions)]),
    };
    let dir = own_scratch(stem);
    (Node::open(&dir, &c).unwrap(), dir)
}

/// Go's `TestPeer`, with the two meshes joined by this crate's server and client.
#[test]
fn two_nodes_reach_each_other_over_http() {
    crate::testing::limit();
    const TOKEN: &str = "0123456789abcdef";
    let (a, dir_a) = open("mesh-a", "a", &["a", "b"], 2);
    let (b, dir_b) = open("mesh-b", "b", &["a", "b"], 2);
    let peers_of_b = BTreeMap::from([("a".to_string(), "http://localhost".to_string())]);
    let mb = Arc::new(Mesh::new(b.clone(), &peers_of_b, TOKEN, Arc::new(Nowhere)).unwrap());
    let srv = server(mb, TIMES);
    let peers_of_a = BTreeMap::from([("b".to_string(), "http://peer-b:1".to_string())]);
    let ma = Arc::new(Mesh::new(a.clone(), &peers_of_a, TOKEN, Arc::new(Paired(srv.clone()))).unwrap());

    let ctx = Context::background();
    let part = Partition::new("words", 1);
    // A key of the partition the other node owns: found by asking where each key goes.
    let key = (0..)
        .map(|i| i.to_string())
        .find(|key| {
            let m = Message {
                key: key.clone(),
                value: None,
                id: String::new(),
            };
            a.publish(&ctx, "words", m).is_err()
        })
        .unwrap();
    let msg = Message {
        key: key.clone(),
        value: Some(b"wire".to_vec()),
        id: "stable".into(),
    };
    let reading = {
        let (ma, part) = (ma.clone(), part.clone());
        std::thread::spawn(move || ma.read(&Context::with_timeout(Duration::from_secs(5)), &part, 0, true))
    };
    let published = ma.publish(&ctx, "words", msg.clone()).unwrap();
    assert_eq!((published.number, published.offset), (1, 0));
    let read = reading.join().unwrap().unwrap();
    assert_eq!(
        (read.key.as_str(), read.value.get()),
        (key.as_str(), Some(&b"wire"[..]))
    );
    assert_eq!(read, b.read(&ctx, &part, 0, false).unwrap());
    ma.commit(&ctx, &part, "group", 0, Some(b"s")).unwrap();
    let pos = ma.position(&ctx, &part, "group").unwrap();
    assert_eq!((pos.next, pos.state.as_deref()), (1, Some(&b"s"[..])));
    let conflict = ma.commit(&ctx, &part, "group", 0, None).unwrap_err();
    assert!(conflict.is(dostoevsky_core::errors::Kind::Conflict), "{conflict:?}");

    // Without the token; and what is not the peers' path.
    let mut c = connect(&srv);
    c.write_all(format!("POST {PEER_PATH} HTTP/1.1\r\nHost: b\r\nContent-Length: 2\r\n\r\n{{}}").as_bytes())
        .unwrap();
    let refused = response(&mut c);
    assert_eq!(refused.status, "HTTP/1.1 401 Unauthorized");
    assert_eq!(refused.headers["content-length"], "0");
    c.write_all(b"GET /other HTTP/1.1\r\nHost: b\r\n\r\n").unwrap();
    let lost = response(&mut c);
    assert_eq!(
        (lost.status.as_str(), text(&lost)),
        ("HTTP/1.1 404 Not Found", "404 page not found\n")
    );
    assert_eq!(lost.headers["x-content-type-options"], "nosniff");

    // The owner cannot be reached: the write is not acknowledged.
    assert!(srv.shutdown(Duration::from_secs(5)));
    assert!(ma.publish(&ctx, "words", msg).is_err());
    a.close().unwrap();
    b.close().unwrap();
    for dir in [dir_a, dir_b] {
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn the_client_api_is_served_over_http() {
    crate::testing::limit();
    const TOKEN: &str = "a-test-token-with-entropy";
    let (node, dir) = open("api", "n", &["n"], 1);
    let api = clienthttp::new(Box::new(node.clone()), TOKEN.as_bytes()).unwrap();
    let srv = server(Arc::new(api), TIMES);
    let mut c = connect(&srv);
    let auth = format!("Host: h\r\nAuthorization: Bearer {TOKEN}\r\n");

    let publish = format!(
        "POST /dostoevsky/client/v1/publish?topic=words&key=k HTTP/1.1\r\n{auth}Content-Length: 5\r\n\r\nhello"
    );
    c.write_all(publish.as_bytes()).unwrap();
    let got = response(&mut c);
    assert_eq!(got.status, "HTTP/1.1 200 OK");
    assert_eq!(
        (
            got.headers["dostoevsky-offset"].as_str(),
            got.headers["content-length"].as_str()
        ),
        ("0", "0")
    );
    assert_eq!(got.headers["cache-control"], "no-store");

    let read = format!("GET /dostoevsky/client/v1/read?topic=words&partition=0&offset=0 HTTP/1.1\r\n{auth}\r\n");
    c.write_all(read.as_bytes()).unwrap();
    let got = response(&mut c);
    assert_eq!((got.status.as_str(), text(&got)), ("HTTP/1.1 200 OK", "hello"));
    assert_eq!(got.headers["dostoevsky-key"], "k");
    assert_eq!(got.headers["content-type"], "application/octet-stream");

    let end = format!("GET /dostoevsky/client/v1/read?topic=words&partition=0&offset=1 HTTP/1.1\r\n{auth}\r\n");
    c.write_all(end.as_bytes()).unwrap();
    let got = response(&mut c);
    assert_eq!(got.status, "HTTP/1.1 204 No Content");
    assert!(!got.headers.contains_key("content-length"));

    let wrong = format!("DELETE /dostoevsky/client/v1/read HTTP/1.1\r\n{auth}\r\n");
    c.write_all(wrong.as_bytes()).unwrap();
    let got = response(&mut c);
    assert_eq!(
        (got.status.as_str(), text(&got)),
        ("HTTP/1.1 405 Method Not Allowed", "Method Not Allowed\n")
    );
    assert_eq!(got.headers["allow"], "GET, HEAD");

    // The star is the router's to refuse: no words, and a caller of HTTP/1.1 is told the connection ends.
    for (version, told) in [("1.1", true), ("1.0", false)] {
        let mut star = connect(&srv);
        star.write_all(format!("GET * HTTP/{version}\r\n{auth}\r\n").as_bytes())
            .unwrap();
        let all = to_the_end(&mut star);
        assert!(all.starts_with(&format!("HTTP/{version} 400 Bad Request\r\n")), "{all}");
        assert_eq!(all.contains("\r\nConnection: close\r\n"), told, "{all}");
        assert!(all.ends_with("\r\nContent-Length: 0\r\n\r\n") || told, "{all}");
    }

    let big =
        format!("POST /dostoevsky/client/v1/publish?topic=words HTTP/1.1\r\n{auth}Content-Length: 1048577\r\n\r\n");
    c.write_all(big.as_bytes()).unwrap();
    let writer = {
        let mut c = c.try_clone().unwrap();
        std::thread::spawn(move || {
            let _ = c.write_all(&vec![0u8; 1_048_577]);
        })
    };
    let got = response(&mut c);
    assert_eq!(
        (got.status.as_str(), text(&got)),
        ("HTTP/1.1 413 Request Entity Too Large", "limit\n")
    );
    assert_eq!(got.headers["connection"], "close");
    writer.join().unwrap();

    // A read that waits ends when its caller goes, long before its time, and gives up its thread.
    drop(c);
    serves(&srv, 0);
    let mut waiting = connect(&srv);
    let wait = "GET /dostoevsky/client/v1/read?topic=words&partition=0&offset=1&wait_ms=30000 HTTP/1.1";
    waiting.write_all(format!("{wait}\r\n{auth}\r\n").as_bytes()).unwrap();
    // It waits: nothing is answered.
    waiting.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    assert!(waiting.read(&mut [0u8]).is_err());
    assert_eq!(srv.connections(), 1);
    let begun = Instant::now();
    drop(waiting);
    serves(&srv, 0);
    assert!(begun.elapsed() < Duration::from_secs(10), "{:?}", begun.elapsed());

    assert!(srv.shutdown(Duration::from_secs(5)));
    node.close().unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}
