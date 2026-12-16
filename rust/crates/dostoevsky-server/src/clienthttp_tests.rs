//! Go's `clienthttp/handler_test.go`, and what the router answers.

use super::*;
use dostoevsky_core::node::{Config, Node};
use dostoevsky_format::gobind::Slice;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

const TOKEN: &str = "a-test-token-with-entropy";

/// Makes a directory that was not there, so that what is removed at the end is this test's own.
fn own_scratch(stem: &str) -> PathBuf {
    for number in 0.. {
        let dir = std::env::temp_dir().join(format!("dostoevsky-clienthttp-{stem}-{}-{number}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", dir.display()),
        }
    }
    unreachable!()
}

struct Opened {
    node: Arc<Node>,
    api: ClientApi,
    dir: PathBuf,
}

impl Drop for Opened {
    fn drop(&mut self) {
        let _ = self.node.close();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn open(stem: &str) -> Opened {
    let mut nodes = Slice::default();
    nodes.set(vec!["n".to_string()]);
    let c = Config {
        node: "n".into(),
        nodes,
        topics: Some(vec![("jobs".to_string(), 1)]),
    };
    let dir = own_scratch(stem);
    let node = Node::open(&dir, &c).unwrap();
    let api = new(Box::new(node.clone()), TOKEN.as_bytes()).unwrap();
    Opened { node, api, dir }
}

/// A request as a handler reads it, made of its parts.
struct Sent {
    method: String,
    path: String,
    query: String,
    authorization: Option<String>,
    body: Vec<u8>,
}

impl Request for Sent {
    fn method(&self) -> &str {
        &self.method
    }
    fn path(&self) -> &str {
        &self.path
    }
    fn raw_query(&self) -> &str {
        &self.query
    }
    fn header(&self, name: &str) -> Option<&[u8]> {
        match &self.authorization {
            Some(a) if name.eq_ignore_ascii_case("Authorization") => Some(a.as_bytes()),
            _ => None,
        }
    }
    fn context(&self) -> Context {
        Context::background()
    }
    fn body(&mut self, limit: usize) -> Result<Vec<u8>, BodyError> {
        if self.body.len() > limit {
            return Err(BodyError::TooLarge);
        }
        Ok(self.body.clone())
    }
}

/// Go's `call`: the target is what follows the prefix, a path and a query.
fn call(api: &ClientApi, method: &str, target: &str, bearer: Option<&str>, body: &[u8]) -> Response {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    api.serve(&mut Sent {
        method: method.into(),
        path: format!("{PREFIX}{path}"),
        query: query.into(),
        authorization: bearer.map(|b| format!("Bearer {b}")),
        body: body.to_vec(),
    })
}

fn check(api: &ClientApi, method: &str, target: &str, body: &[u8], status: u16) -> Response {
    let w = call(api, method, target, Some(TOKEN), body);
    assert_eq!(
        w.status,
        status,
        "{method} {target}: {:?}",
        String::from_utf8_lossy(&w.body)
    );
    w
}

/// Go's `TestProtocol`.
#[test]
fn protocol() {
    crate::testing::limit();
    let o = open("protocol");
    let api = &o.api;
    assert_eq!(call(api, "POST", "publish?topic=jobs", Some("wrong"), b"").status, 401);
    check(api, "POST", "publish?topic=jobs&id=%xx", b"", 400);
    check(api, "POST", "publish?topic=jobs&topic=other", b"", 400);
    check(api, "POST", "publish?topic=jobs", &vec![0; MAX_VALUE + 1], 413);
    let publish = "publish?topic=jobs&id=x&key=%2B%2F%CE%BB";
    for _ in 0..2 {
        let w = check(api, "POST", publish, b"", 200);
        assert_eq!(w.get("Dostoevsky-Offset"), Some("0"));
        assert_eq!(w.get("Dostoevsky-Partition"), Some("0"));
        assert_eq!(w.body, b"");
    }
    assert_eq!(check(api, "POST", publish, b"different", 409).body, b"conflict\n");
    let read = "read?topic=jobs&partition=0&offset=";
    let w = check(api, "GET", &format!("{read}0"), b"", 200);
    // The key is "+/λ": the slash and the bytes of the letter are escaped, the plus is not.
    assert_eq!(w.get("Dostoevsky-Key"), Some("+%2F%CE%BB"));
    assert_eq!(w.get("Dostoevsky-ID"), Some("x"));
    assert_eq!(w.get("Cache-Control"), Some("no-store"));
    assert_eq!(w.get("Content-Type"), Some("application/octet-stream"));
    assert!(w
        .get("Dostoevsky-Time")
        .is_some_and(|t| t.ends_with('Z') && t.len() >= 20));
    assert_eq!(w.body, b"");
    check(api, "GET", &format!("{read}9007199254740993"), b"", 204);
    check(api, "GET", &format!("{read}1&wait_ms=10"), b"", 204);
    check(api, "GET", &format!("{read}-1"), b"", 400);
    check(api, "GET", &format!("{read}1&wait_ms=30001"), b"", 400);
    let group = "topic=jobs&partition=0&group=worker";
    let state = [0u8, 255];
    check(api, "POST", &format!("commit?{group}&expected=0"), &state, 204);
    check(api, "POST", &format!("commit?{group}&expected=0"), b"", 409);
    let pos = check(api, "GET", &format!("position?{group}"), b"", 200);
    assert_eq!(pos.get("Dostoevsky-Next"), Some("1"));
    assert_eq!(pos.body, state);
    let floors = BTreeMap::from([(Partition::new("jobs", 0), 1)]);
    o.node.retain(&Context::background(), &floors).unwrap();
    assert_eq!(check(api, "GET", &format!("{read}0"), b"", 410).body, b"expired\n");
}

/// Go's `TestNewRefusesAWeakTokenOrNoStore`. A store that is nil cannot be given here.
#[test]
fn new_refuses_a_weak_token() {
    crate::testing::limit();
    let o = open("weak");
    assert!(new(Box::new(o.node.clone()), b"short").is_err_and(|e| e.is(Kind::Invalid)));
    assert!(new(Box::new(o.node.clone()), b"0123456789abcdef").is_ok());
}

/// Go's `TestMissingAuthorizationIsRejectedBeforeAnyWork`.
#[test]
fn missing_authorization_is_rejected_before_any_work() {
    crate::testing::limit();
    let o = open("unauthorized");
    for target in ["publish?topic=jobs", "read?topic=jobs&partition=0&offset=0", "nope"] {
        let w = call(&o.api, "POST", target, None, b"");
        assert_eq!((w.status, w.body.as_slice()), (401, &b"unauthorized\n"[..]), "{target}");
        assert_eq!(w.get("Content-Type"), Some("text/plain; charset=utf-8"));
        assert_eq!(w.get("Cache-Control"), Some("no-store"));
    }
    let read = o
        .node
        .read(&Context::background(), &Partition::new("jobs", 0), 0, false);
    assert!(read.is_err(), "an unauthenticated publish reached the log");
}

/// Go's `TestLongPollReturnsWhenARecordArrives`: the record is returned as soon as it is published, not at the
/// end of the wait.
#[test]
fn a_long_poll_returns_when_a_record_arrives() {
    crate::testing::limit();
    let o = Arc::new(open("long-poll"));
    let (got, result) = std::sync::mpsc::channel();
    let polling = {
        let o = o.clone();
        std::thread::spawn(move || {
            let target = "read?topic=jobs&partition=0&offset=0&wait_ms=20000";
            got.send(call(&o.api, "GET", target, Some(TOKEN), b"")).unwrap();
        })
    };
    std::thread::sleep(Duration::from_millis(200));
    let m = Message {
        key: String::new(),
        value: Some(b"hello".to_vec()),
        id: String::new(),
    };
    o.node.publish(&Context::background(), "jobs", m).unwrap();
    let w = result
        .recv_timeout(Duration::from_secs(5))
        .expect("the long poll did not return when a record was published");
    assert_eq!((w.status, w.body.as_slice()), (200, &b"hello"[..]));
    polling.join().unwrap();
}

/// Go's `TestAFullJournalIsNotAnOversizedRequest`.
#[test]
fn a_full_journal_is_not_an_oversized_request() {
    crate::testing::limit();
    let o = open("full");
    o.node.set_journal_cap(o.node.journal_size()).unwrap();
    let w = check(&o.api, "POST", "publish?topic=jobs", b"v", 507);
    assert_eq!(w.body, b"journal_full\n");
}

#[test]
fn the_router_answers_as_go_s() {
    crate::testing::limit();
    assert_eq!(route("POST", "/dostoevsky/client/v1/publish"), Routed::To(0));
    assert_eq!(route("GET", "/dostoevsky/client/v1/read"), Routed::To(1));
    assert_eq!(route("HEAD", "/dostoevsky/client/v1/position"), Routed::To(2));
    assert_eq!(route("POST", "/dostoevsky/client/v1/commit"), Routed::To(3));
    assert_eq!(
        route("GET", "/dostoevsky/client/v1/publish"),
        Routed::NotAllowed("POST")
    );
    assert_eq!(
        route("HEAD", "/dostoevsky/client/v1/commit"),
        Routed::NotAllowed("POST")
    );
    assert_eq!(
        route("POST", "/dostoevsky/client/v1/read"),
        Routed::NotAllowed("GET, HEAD")
    );
    assert_eq!(
        route("DELETE", "/dostoevsky/client/v1/position"),
        Routed::NotAllowed("GET, HEAD")
    );
    for lost in [
        "/",
        "/dostoevsky/client/v1/",
        "/dostoevsky/client/v1/nope",
        "/dostoevsky/client/v1/read/",
    ] {
        assert_eq!(route("GET", lost), Routed::NotFound, "{lost}");
    }
    assert_eq!(
        route("GET", "/dostoevsky//client/v1/./read"),
        Routed::Moved("/dostoevsky/client/v1/read".into())
    );
    assert_eq!(route("POST", "/a/../b/"), Routed::Moved("/b/".into()));
    assert_eq!(route("CONNECT", "/a/../b"), Routed::NotFound);
    assert_eq!(clean_path(""), "/");
    assert_eq!(clean_path("a/b"), "/a/b");
    assert_eq!(clean_path("/.."), "/");
    assert_eq!(clean_path("//"), "/");

    let o = open("router");
    let w = check(&o.api, "GET", "publish?topic=jobs", b"", 405);
    assert_eq!(
        (w.get("Allow"), w.body.as_slice()),
        (Some("POST"), &b"Method Not Allowed\n"[..])
    );
    assert_eq!(check(&o.api, "GET", "nope", b"", 404).body, b"404 page not found\n");
    let w = check(&o.api, "GET", "x/../read?topic=a%20b", b"", 307);
    assert_eq!(w.get("Location"), Some("/dostoevsky/client/v1/read?topic=a%20b"));
    assert_eq!(w.body, b"");
}

#[test]
fn a_query_is_read_as_go_reads_it() {
    crate::testing::limit();
    let q = Query::parse("a=1&b=%2B+x&&c&a=2&=empty").unwrap();
    assert_eq!(q.get("a"), b"1");
    assert_eq!(q.get("b"), b"+ x");
    assert_eq!(q.get("c"), b"");
    assert_eq!(q.get("none"), b"");
    assert!(q.has("c") && q.has("") && !q.has("none"));
    assert_eq!(q.0[0].1.len(), 2);
    for bad in ["a=%", "a=%4", "a=%zz", "%zz=1", "a=1;b=2", "a=1&b;"] {
        assert_eq!(Query::parse(bad), None, "{bad}");
    }
    assert_eq!(Query::parse("").unwrap(), Query::default());
    let n = |text: &str| Query::parse(&format!("n={text}")).unwrap().number("n").ok();
    assert_eq!(n("0"), Some(0));
    assert_eq!(n("%2B7"), Some(7));
    assert_eq!(n("9223372036854775807"), Some(i64::MAX));
    for bad in ["", "-1", "9223372036854775808", "1_0", "0x10", "1.0", "%201", "١"] {
        assert_eq!(n(bad), None, "{bad}");
    }
    // A value that is not UTF-8 is no name the store knows.
    let foreign = Query::parse("topic=%ff&partition=0").unwrap();
    assert!(foreign.partition().is_err_and(|e| e.is(Kind::Invalid)));
    assert!(Query::parse("topic=t&partition=65536").unwrap().partition().is_err());
    assert_eq!(
        Query::parse("topic=t&partition=65535")
            .unwrap()
            .partition()
            .unwrap()
            .number,
        65535
    );
}

#[test]
fn text_that_is_not_utf_8_is_refused_as_go_s_node_refuses_it() {
    crate::testing::limit();
    let o = open("foreign");
    assert_eq!(
        check(&o.api, "POST", "publish?topic=jobs&key=%ff", b"", 400).body,
        b"invalid\n"
    );
    assert_eq!(
        check(&o.api, "POST", "publish?topic=jobs&id=%ff", b"", 400).body,
        b"invalid\n"
    );
    let long = format!("publish?topic=jobs&key=%ff{}", "k".repeat(4096));
    assert_eq!(check(&o.api, "POST", &long, b"", 413).body, b"limit\n");
    assert_eq!(
        check(&o.api, "GET", "position?topic=jobs&partition=0&group=%ff", b"", 400).body,
        b"invalid\n"
    );
    assert_eq!(path_escape("a b/c;d,e?f$&+=:@~"), "a%20b%2Fc%3Bd%2Ce%3Ff$&+=:@~");
}

#[test]
fn version_requires_auth_and_reports_build_identity() {
    crate::testing::limit();
    let o = open("version");
    assert_eq!(call(&o.api, "GET", "version", Some("wrong"), b"").status, 401);
    assert_eq!(call(&o.api, "POST", "version", Some(TOKEN), b"").status, 405);
    let response = check(&o.api, "GET", "version", b"", 200);
    let commit = option_env!("DOST_RELEASE_COMMIT")
        .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        .unwrap_or("unknown");
    assert_eq!(
        String::from_utf8(response.body).unwrap(),
        format!(
            "{{\"version\":\"{}\",\"commit\":\"{}\"}}\n",
            env!("CARGO_PKG_VERSION"),
            commit
        )
    );
}
