//! Go's `wireserver/server_test.go`, test for test where the test can be written here. A client is one end of a
//! pair of connected unix sockets whose other end the server is handed, as Go's test hands it one end of a pipe;
//! the tests at the end go through a listener.

use crate::conn::REUSE_GRACE;
use crate::server::{Config, Error, Server, Store, MAX_FRAME};
use crate::sock::tests::not_listening;
use crate::sock::{Listener, Sock};
use dostoevsky_core::errors::Result as StoreResult;
use dostoevsky_core::node::{self, Context, Message, Node, Partition, Position, Record};
use dostoevsky_core::publish_batch::Publication;
use dostoevsky_core::stream::{Checkpointer, Publisher, Reader};
use dostoevsky_wire::wire::{self, Code, Hello, Request, Type, Welcome};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, Once};
use std::time::{Duration, Instant};

const TOKEN: &[u8] = b"0123456789abcdef0123456789abcdef";

/// Makes a directory that was not there, so that what is removed at the end is this test's own.
fn own_scratch(stem: &str) -> PathBuf {
    for number in 0.. {
        let dir = std::env::temp_dir().join(format!("dostoevsky-server-{stem}-{}-{number}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", dir.display()),
        }
    }
    unreachable!()
}

/// A node in a directory of its own, both gone when this is dropped.
struct Opened {
    node: Arc<Node>,
    dir: PathBuf,
}

fn open_node(stem: &str) -> Opened {
    let dir = own_scratch(stem);
    let config = node::config_from_json(br#"{"Node":"local","Nodes":["local"],"Topics":{"*":1}}"#).unwrap();
    let node = Node::open(&dir.join("store"), &config).unwrap();
    Opened { node, dir }
}

impl Drop for Opened {
    fn drop(&mut self) {
        let _ = self.node.close();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A server that is closed when this is dropped, before the node it serves.
struct Running {
    srv: Arc<Server>,
    opened: Option<Opened>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.srv.close();
    }
}

fn start_with(store: Arc<dyn Store>, opened: Option<Opened>, set: impl FnOnce(&mut Config)) -> Running {
    let mut cfg = Config {
        token: TOKEN.to_vec(),
        ..Default::default()
    };
    set(&mut cfg);
    Running {
        srv: Server::new(store, cfg).unwrap(),
        opened,
    }
}

fn start(stem: &str, set: impl FnOnce(&mut Config)) -> Running {
    let opened = open_node(stem);
    start_with(Arc::new(opened.node.clone()), Some(opened), set)
}

/// A reply with its bytes as its own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Got {
    typ: Type,
    request_id: u32,
    offset: u64,
    found: bool,
    time: i64,
    value: Vec<u8>,
    code: Code,
}

struct Client {
    nc: UnixStream,
}

impl Running {
    /// Go's `connect`: a connection the server has accepted, before its handshake.
    fn connect(&self) -> Client {
        let (near, far) = UnixStream::pair().unwrap();
        near.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        near.set_write_timeout(Some(Duration::from_secs(20))).unwrap();
        self.srv.accept(Sock::Unix(far));
        Client { nc: near }
    }

    /// Go's `dial`: a connection that has authenticated.
    fn dial(&self) -> Client {
        let c = self.connect();
        let w = c.hello(1, TOKEN).unwrap();
        w.accept(1).unwrap();
        c
    }
}

fn hello_over(nc: &mut (impl Read + Write), version: u16, token: &[u8]) -> std::io::Result<Welcome> {
    let mut b = Vec::new();
    let hello = Hello {
        max_version: version,
        token: token.to_vec(),
    };
    wire::append_hello(&mut b, &hello).unwrap();
    nc.write_all(&b)?;
    let mut reply = [0u8; wire::WELCOME_SIZE];
    nc.read_exact(&mut reply)?;
    Ok(wire::parse_welcome(&reply).unwrap())
}

fn receive_over(nc: &mut impl Read) -> std::io::Result<Got> {
    let mut header = [0u8; wire::HEADER_SIZE];
    nc.read_exact(&mut header)?;
    let (h, verdict) = wire::parse_header(&header);
    verdict.unwrap();
    let mut body = vec![0u8; h.length as usize];
    nc.read_exact(&mut body)?;
    let (p, verdict) = wire::decode_reply(h, &body);
    verdict.unwrap();
    Ok(Got {
        typ: p.typ,
        request_id: p.request_id,
        offset: p.offset,
        found: p.found,
        time: p.time,
        value: p.value.to_vec(),
        code: p.code,
    })
}

fn frame_of(q: &Request) -> Vec<u8> {
    let mut b = Vec::new();
    wire::append_request(&mut b, q).unwrap();
    b
}

impl Client {
    fn hello(&self, version: u16, token: &[u8]) -> std::io::Result<Welcome> {
        hello_over(&mut &self.nc, version, token)
    }

    fn write(&self, b: &[u8]) {
        (&self.nc).write_all(b).unwrap();
    }

    fn send(&self, q: &Request) {
        self.write(&frame_of(q));
    }

    fn receive(&self) -> std::io::Result<Got> {
        receive_over(&mut &self.nc)
    }

    fn reply(&self) -> Got {
        self.receive().unwrap()
    }

    fn call(&self, q: &Request) -> Got {
        self.send(q);
        let p = self.reply();
        assert_eq!(p.request_id, q.request_id, "{p:?}");
        p
    }

    /// Requires that the server closes without sending anything more.
    fn ended(&self) {
        match (&self.nc).read(&mut [0u8; 1]) {
            Ok(0) => {}
            Ok(n) => panic!("connection not closed: {n} bytes"),
            Err(e) => assert!(!crate::sock::timed_out(&e), "connection not closed: {e}"),
        }
    }
}

fn publish<'a>(id: u32, topic: &'a str, message_id: &'a str, value: &'a [u8]) -> Request<'a> {
    Request {
        typ: Type::PUBLISH,
        request_id: id,
        topic: topic.as_bytes(),
        message_id: message_id.as_bytes(),
        value,
        ..Default::default()
    }
}

fn read(id: u32, topic: &str, offset: u64, wait_ms: u16) -> Request<'_> {
    Request {
        typ: Type::READ,
        request_id: id,
        topic: topic.as_bytes(),
        offset,
        wait_ms,
        ..Default::default()
    }
}

fn ping(id: u32) -> Request<'static> {
    Request {
        typ: Type::PING,
        request_id: id,
        ..Default::default()
    }
}

fn frame(typ: u8, flags: u8, id: u32, body: &[u8]) -> Vec<u8> {
    let mut b = (body.len() as u32).to_le_bytes().to_vec();
    b.extend_from_slice(&[typ, flags]);
    b.extend_from_slice(&id.to_le_bytes());
    b.extend_from_slice(body);
    b
}

/// Go's `TestTLS`, over a pair of sockets where Go's dials a listener.
#[test]
fn tls() {
    crate::testing::limit();
    let made = crate::tls::tests::made();
    let run = start("tls", |c| c.tls = Some(made.tls()));
    let (near, far) = UnixStream::pair().unwrap();
    near.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    near.set_write_timeout(Some(Duration::from_secs(20))).unwrap();
    run.srv.accept(Sock::Unix(far));
    let mut nc = made.client(near);
    let w = hello_over(&mut nc, 1, TOKEN).unwrap();
    assert_eq!(w.status, Code::OK);
    nc.write_all(&frame_of(&publish(1, "jobs", "", b"v"))).unwrap();
    assert_eq!(receive_over(&mut nc).unwrap().typ, Type::PUBLISH_OK);
    // A read that waits, and the session's end from this side: the server ends the connection.
    nc.write_all(&frame_of(&read(2, "jobs", 0, 0))).unwrap();
    let p = receive_over(&mut nc).unwrap();
    assert!(p.typ == Type::READ_OK && p.found && p.value == b"v", "{p:?}");
    nc.conn.send_close_notify();
    nc.flush().unwrap();
    // The server ends the connection. It closes the session too, unless its writer still has its turn from the
    // reply before: Go's `Close` sends no alert while a `Write` is under way, and neither does this. Both are
    // the end.
    match nc.read(&mut [0u8; 1]) {
        Ok(0) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {}
        other => panic!("{other:?}"),
    }
    // A plaintext client gets no WELCOME.
    assert!(run.connect().hello(1, TOKEN).is_err());
}

/// Over TLS a session is agreed beside the loop, by the thread `dostoevsky-agree`, and the loop meets the
/// connection when it is. Clients that connect and say nothing, or stop in the middle of their first message,
/// hold no thread and nobody's turn: with forty of them a client that comes after is served, in both versions;
/// what is no TLS at all ends its connection at once; and each silent one is closed at the instant it had to
/// authenticate by, as a silent connection without TLS is.
#[test]
fn tls_sessions_are_agreed_beside_the_loop() {
    crate::testing::limit();
    let made = crate::tls::tests::made();
    let limit = Duration::from_secs(3);
    let run = start("tls-agree", |c| {
        c.tls = Some(made.tls());
        c.auth_timeout = limit;
    });
    let connect = || {
        let (near, far) = UnixStream::pair().unwrap();
        near.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        near.set_write_timeout(Some(Duration::from_secs(20))).unwrap();
        run.srv.accept(Sock::Unix(far));
        near
    };
    assert!(run.srv.agrees_beside());
    // Without TLS nothing is agreed and nothing changes: no such thread, and the acceptor tells the loop of a
    // connection itself, as it always did.
    let plain = start("tls-agree-plain", |_| {});
    assert!(!plain.srv.agrees_beside());
    let p = plain.dial().call(&publish(1, "jobs", "", b"v"));
    assert!(p.typ == Type::PUBLISH_OK, "{p:?}");
    drop(plain);
    let began = Instant::now();
    let mut silent: Vec<UnixStream> = (0..40).map(|_| connect()).collect();
    // The head of a record of 512 bytes of the agreement, and none of them.
    let mut half = connect();
    half.write_all(&[0x16, 0x03, 0x01, 0x02, 0x00]).unwrap();
    silent.push(half);

    for versions in [&[&rustls::version::TLS13][..], &[&rustls::version::TLS12][..]] {
        let mut nc = made.client_for(connect(), versions, &[]);
        assert_eq!(hello_over(&mut nc, 1, TOKEN).unwrap().status, Code::OK);
        nc.write_all(&frame_of(&publish(1, "jobs", "", b"v"))).unwrap();
        assert_eq!(receive_over(&mut nc).unwrap().typ, Type::PUBLISH_OK);
    }
    assert!(
        began.elapsed() < limit,
        "the clients were served only after the silent ones had been closed"
    );
    assert!(
        !crate::tls::tests::agreed_on("dostoevsky-loop"),
        "a session was agreed in a turn of the loop"
    );
    assert!(crate::tls::tests::agreed_on("dostoevsky-agree"));

    // No TLS: the session says so, as far as it does, and the connection ends, long before the limit.
    let mut plain = connect();
    let asked = Instant::now();
    plain.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
    let mut said = Vec::new();
    let _ = plain.read_to_end(&mut said);
    assert!(asked.elapsed() < limit, "what is no TLS was kept until the limit");

    // The silent ones end at their limit and not before.
    for mut nc in silent {
        let mut some = [0u8; 16];
        assert!(matches!(nc.read(&mut some), Ok(0)), "a silent client was not closed");
    }
    assert!(began.elapsed() >= limit, "a silent client was closed before its limit");
    assert!(began.elapsed() < Duration::from_secs(15));

    // And the server serves on.
    let mut nc = made.client(connect());
    assert_eq!(hello_over(&mut nc, 1, TOKEN).unwrap().status, Code::OK);
}

/// A reply over TLS that the connection has no room for at once. The client asks for a megabyte and reads
/// none of it for a while: the loop gives the session what it takes and writes the rest as room comes, and the
/// reply arrives whole. The request after it is answered, so the reply left the window when it was written.
#[test]
fn tls_reply_larger_than_the_connection_takes_at_once() {
    crate::testing::limit();
    let made = crate::tls::tests::made();
    let run = start("tls-large", |c| c.tls = Some(made.tls()));
    let (near, far) = UnixStream::pair().unwrap();
    near.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    near.set_write_timeout(Some(Duration::from_secs(20))).unwrap();
    run.srv.accept(Sock::Unix(far));
    let mut nc = made.client(near);
    assert_eq!(hello_over(&mut nc, 1, TOKEN).unwrap().status, Code::OK);
    let value = vec![b'x'; 1 << 20];
    nc.write_all(&frame_of(&publish(1, "jobs", "", &value))).unwrap();
    assert_eq!(receive_over(&mut nc).unwrap().typ, Type::PUBLISH_OK);
    nc.write_all(&frame_of(&read(2, "jobs", 0, 0))).unwrap();
    nc.flush().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let p = receive_over(&mut nc).unwrap();
    assert!(
        p.typ == Type::READ_OK && p.found && p.value == value,
        "{:?} {}",
        p.typ,
        p.value.len()
    );
    nc.write_all(&frame_of(&ping(3))).unwrap();
    let p = receive_over(&mut nc).unwrap();
    assert!(p.typ == Type::PING_OK && p.request_id == 3, "{:?}", p.typ);
}

/// A publish over TLS whose frame leaves as one full record of the session and small ones after it, in one
/// write: more than a session keeps deciphered has arrived before the loop reads the frame. The loop takes it
/// whole, twice over one session, and the value read back is the one sent.
#[test]
fn tls_frame_of_more_records_than_a_session_keeps() {
    crate::testing::limit();
    let made = crate::tls::tests::made();
    let run = start("tls-records", |c| c.tls = Some(made.tls()));
    for (topic, versions) in [("jobs", rustls::ALL_VERSIONS), ("more", &[&rustls::version::TLS12][..])] {
        let (near, far) = UnixStream::pair().unwrap();
        near.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        near.set_write_timeout(Some(Duration::from_secs(20))).unwrap();
        run.srv.accept(Sock::Unix(far));
        let mut nc = made.client_for(near, versions, &[]);
        assert_eq!(hello_over(&mut nc, 1, TOKEN).unwrap().status, Code::OK);
        // The frame is 16384 bytes and sixty times 200, whatever its head takes of them.
        let head = frame_of(&publish(1, topic, "", b"")).len();
        let value: Vec<u8> = (0..16384 + 60 * 200 - head).map(|i| (i % 251) as u8).collect();
        for id in [1, 2] {
            crate::tls::tests::write_in_records(&mut nc, &frame_of(&publish(id, topic, "", &value)));
            let p = receive_over(&mut nc).unwrap();
            assert!(p.typ == Type::PUBLISH_OK && p.request_id == id, "{p:?}");
        }
        for offset in [0, 1] {
            nc.write_all(&frame_of(&read(3, topic, offset, 0))).unwrap();
            let p = receive_over(&mut nc).unwrap();
            assert!(
                p.typ == Type::READ_OK && p.found && p.value == value,
                "{:?} {}",
                p.typ,
                p.value.len()
            );
        }
    }
}

#[test]
fn round_trip() {
    crate::testing::limit();
    let run = start("round", |_| {});
    let c = run.dial();
    assert_eq!(c.call(&ping(1)).typ, Type::PING_OK);
    let p = c.call(&publish(2, "jobs", "", b"one"));
    assert_eq!((p.typ, p.offset), (Type::PUBLISH_OK, 0));
    let p = c.call(&read(3, "jobs", 0, 0));
    assert!(
        p.typ == Type::READ_OK && p.found && p.value == b"one" && p.time != 0,
        "{p:?}"
    );
    let position = Request {
        typ: Type::POSITION,
        request_id: 4,
        topic: b"jobs",
        group: b"g",
        ..Default::default()
    };
    let p = c.call(&position);
    assert!(
        p.typ == Type::POSITION_OK && p.offset == 0 && p.value.is_empty(),
        "{p:?}"
    );
    let commit = Request {
        typ: Type::COMMIT,
        request_id: 5,
        topic: b"jobs",
        group: b"g",
        value: b"state",
        ..Default::default()
    };
    assert_eq!(c.call(&commit).typ, Type::COMMIT_OK);
    let p = c.call(&commit);
    assert_eq!((p.typ, p.code), (Type::ERROR, Code::CONFLICT));
    let p = c.call(&position);
    assert!(p.offset == 1 && p.value == b"state", "{p:?}");
    let p = c.call(&read(6, "jobs", 1, 0));
    assert!(p.typ == Type::READ_OK && !p.found, "{p:?}");
}

/// Something that happens once and can be waited for. Go's channel that is closed.
#[derive(Default)]
struct Flag {
    set: Mutex<bool>,
    changed: Condvar,
}

impl Flag {
    fn set(&self) {
        *self.set.lock().unwrap() = true;
        self.changed.notify_all();
    }

    fn wait(&self) {
        let mut set = self.set.lock().unwrap();
        while !*set {
            set = self.changed.wait(set).unwrap();
        }
    }
}

/// A node with something done before a publish, at a batch, or before a wait. Go's `gated` and `awaiting`.
struct Hooked {
    node: Arc<Node>,
    before_publish: Box<dyn Fn() + Send + Sync>,
    at_batch: Box<dyn Fn(usize) + Send + Sync>,
    before_wait: Box<dyn Fn() + Send + Sync>,
}

fn hooked(node: &Arc<Node>) -> Hooked {
    Hooked {
        node: node.clone(),
        before_publish: Box::new(|| {}),
        at_batch: Box::new(|_| {}),
        before_wait: Box::new(|| {}),
    }
}

impl Publisher for Hooked {
    fn publish(&self, ctx: &Context, topic: &str, m: Message) -> StoreResult<Record> {
        (self.before_publish)();
        self.node.publish(ctx, topic, m)
    }
}

impl Reader for Hooked {
    fn read(&self, ctx: &Context, p: &Partition, offset: i64, wait: bool) -> StoreResult<Record> {
        self.node.read(ctx, p, offset, wait)
    }
}

impl Checkpointer for Hooked {
    fn position(&self, ctx: &Context, p: &Partition, group: &str) -> StoreResult<Position> {
        self.node.position(ctx, p, group)
    }
    fn commit(&self, ctx: &Context, p: &Partition, group: &str, offset: i64, state: Option<&[u8]>) -> StoreResult<()> {
        self.node.commit(ctx, p, group, offset, state)
    }
}

impl Store for Hooked {
    fn publish_batch(&self, ctx: &Context, items: &[Publication]) -> StoreResult<Vec<Record>> {
        (self.at_batch)(items.len());
        self.node.publish_batch(ctx, items)
    }
    fn at_end(&self, p: &Partition, offset: i64) -> StoreResult<bool> {
        (self.before_wait)();
        self.node.at_end(p, offset)
    }
    fn on_change(&self, tell: Arc<dyn Fn() + Send + Sync>) -> Box<dyn std::any::Any + Send + Sync> {
        Box::new(self.node.on_change(tell))
    }
}

/// Holds the first publish until released, and records the size of each batch. Go's `gate`.
struct Gate {
    entered: Arc<Flag>,
    release: Arc<Flag>,
    batches: Arc<Mutex<Vec<usize>>>,
}

fn gated(stem: &str) -> (Running, Gate) {
    let opened = open_node(stem);
    let gate = Gate {
        entered: Arc::default(),
        release: Arc::default(),
        batches: Arc::default(),
    };
    let mut store = hooked(&opened.node);
    let (once, entered, release) = (Once::new(), gate.entered.clone(), gate.release.clone());
    store.before_publish = Box::new(move || {
        once.call_once(|| {
            entered.set();
            release.wait();
        })
    });
    let batches = gate.batches.clone();
    store.at_batch = Box::new(move |n| batches.lock().unwrap().push(n));
    (start_with(Arc::new(store), Some(opened), |_| {}), gate)
}

#[test]
fn queued_publishes_share_a_batch_in_order_and_one_conflict_fails_alone() {
    crate::testing::limit();
    let (run, gate) = gated("batch");
    let c = run.dial();
    c.send(&publish(1, "jobs", "x", b"first"));
    gate.entered.wait();
    c.send(&publish(2, "jobs", "y", b"second"));
    c.send(&publish(3, "jobs", "x", b"different"));
    c.send(&publish(4, "jobs", "z", b"third"));
    // A ping is answered by the reader, so its reply shows the frames before it were admitted.
    c.send(&ping(5));
    assert_eq!(c.reply().typ, Type::PING_OK);
    gate.release.set();
    let mut got = std::collections::HashMap::new();
    for _ in 0..4 {
        let p = c.reply();
        got.insert(p.request_id, p);
    }
    for (id, offset) in [(1, 0), (2, 1), (4, 2)] {
        let p = &got[&id];
        assert!(p.typ == Type::PUBLISH_OK && p.offset == offset, "request {id}: {p:?}");
    }
    assert_eq!((got[&3].typ, got[&3].code), (Type::ERROR, Code::CONFLICT));
    assert_eq!(*gate.batches.lock().unwrap(), [3]);
}

#[test]
fn pipelined_writes_take_effect_in_order_beyond_the_window() {
    crate::testing::limit();
    for window in [1, 256] {
        let run = start("pipelined", |c| c.window = window);
        let c = run.dial();
        const N: u32 = 100;
        let mut b = Vec::new();
        for i in 0..N {
            wire::append_request(&mut b, &publish(2 * i + 1, "jobs", "", b"v")).unwrap();
            let commit = Request {
                typ: Type::COMMIT,
                request_id: 2 * i + 2,
                topic: b"jobs",
                group: b"g",
                offset: u64::from(i),
                ..Default::default()
            };
            wire::append_request(&mut b, &commit).unwrap();
        }
        // Written from another thread: with a window of one the server stops reading until this reads.
        let writer = {
            let nc = c.nc.try_clone().unwrap();
            std::thread::spawn(move || (&nc).write_all(&b).unwrap())
        };
        for _ in 0..2 * N {
            let p = c.reply();
            let in_order = p.typ != Type::PUBLISH_OK || p.offset == u64::from(p.request_id / 2);
            assert!(p.typ != Type::ERROR && in_order, "window {window}: {p:?}");
        }
        writer.join().unwrap();
    }
}

#[test]
fn a_disconnect_does_not_stop_an_admitted_publish() {
    crate::testing::limit();
    let (run, gate) = gated("disconnect");
    let c = run.dial();
    c.send(&publish(1, "jobs", "", b"kept"));
    gate.entered.wait();
    drop(c);
    gate.release.set();
    let node = run.opened.as_ref().unwrap().node.clone();
    let ctx = Context::with_timeout(Duration::from_secs(10));
    let r = node.read(&ctx, &Partition::new("jobs", 0), 0, true).unwrap();
    assert_eq!(r.value.get(), Some(&b"kept"[..]));
}

#[test]
fn handshake_refusals() {
    crate::testing::limit();
    let run = start("handshake", |_| {});
    for (version, token, status) in [
        (1, &b"wrong-token-wrong-token"[..], Code::UNAUTHORIZED),
        (1, &b"short"[..], Code::UNAUTHORIZED),
        (0, TOKEN, Code::UNSUPPORTED_VERSION),
        (0, &b"wrong-token-wrong-token"[..], Code::UNAUTHORIZED),
    ] {
        let c = run.connect();
        let w = c.hello(version, token).unwrap();
        let want = Welcome {
            status,
            ..Default::default()
        };
        assert_eq!(w, want, "{version} {token:?}");
        c.ended();
    }
    let c = run.connect();
    c.write(b"GET / HTTP");
    c.ended();
    // A newer client is answered with version 1.
    let w = run.connect().hello(9, TOKEN).unwrap();
    assert!(w.status == Code::OK && w.version == 1, "{w:?}");
}

#[test]
fn request_errors_keep_the_connection() {
    crate::testing::limit();
    let run = start("request-errors", |_| {});
    let c = run.dial();
    // POSITION of the topic "a b", group "g".
    c.write(&frame(Type::POSITION.0, 0, 7, b"\x03a b\x00\x00\x01g"));
    let p = c.reply();
    assert!(
        p.typ == Type::ERROR && p.request_id == 7 && p.code == Code::INVALID,
        "{p:?}"
    );
    assert_eq!(c.call(&read(8, "jobs", 0, 0)).typ, Type::READ_OK);
    let mut wrong = read(9, "jobs", 0, 0);
    wrong.partition = 5;
    let p = c.call(&wrong);
    assert_eq!((p.typ, p.code), (Type::ERROR, Code::INVALID));
    assert_eq!(c.call(&ping(9)).typ, Type::PING_OK, "an answered id may be used again");
}

#[test]
fn connection_errors() {
    crate::testing::limit();
    let run = start("connection-errors", |_| {});
    let mut waiting = frame_of(&read(1, "jobs", 0, 30000));
    waiting.extend_from_slice(&frame(Type::PING.0, 0, 1, b""));
    let mut too_long = (wire::MAX_BODY as u32 + 1).to_le_bytes().to_vec();
    too_long.extend_from_slice(&[Type::PUBLISH.0, 0, 1, 0, 0, 0]);
    for (name, bytes, code) in [
        ("flags", frame(Type::PING.0, 1, 1, b""), Code::PROTOCOL),
        ("zero id", frame(Type::PING.0, 0, 0, b""), Code::PROTOCOL),
        ("unknown type", frame(6, 0, 1, b""), Code::PROTOCOL),
        ("reply type", frame(Type::PING_OK.0, 0, 1, b""), Code::PROTOCOL),
        ("bytes left", frame(Type::PING.0, 0, 1, &[0]), Code::PROTOCOL),
        ("overrun", frame(Type::POSITION.0, 0, 1, &[9, b'a']), Code::PROTOCOL),
        ("too long", too_long, Code::LIMIT),
        ("unanswered id", waiting, Code::PROTOCOL),
    ] {
        let c = run.dial();
        c.write(&bytes);
        let p = c.receive().unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(
            p.typ == Type::ERROR && p.request_id == 0 && p.code == code,
            "{name}: {p:?}"
        );
        c.ended();
    }
}

/// Go's test uses a pipe, which has no buffer, so that the server's write of a reply stays in progress until the
/// whole reply is read. A socket has a buffer, so the reply here is a record larger than a unix socket holds.
#[test]
fn an_id_is_taken_until_its_reply_is_written() {
    crate::testing::limit();
    let run = start("id-taken", |_| {});
    let c = run.dial();
    let large = vec![b'x'; 1 << 20];
    assert_eq!(c.call(&publish(1, "jobs", "", &large)).typ, Type::PUBLISH_OK);
    let again = read(2, "jobs", 0, 0);
    c.send(&again);
    let mut first = [0u8; wire::HEADER_SIZE];
    (&c.nc).read_exact(&mut first[..1]).unwrap();
    c.send(&again);
    std::thread::sleep(REUSE_GRACE + Duration::from_millis(500));
    (&c.nc).read_exact(&mut first[1..]).unwrap();
    let (h, verdict) = wire::parse_header(&first);
    verdict.unwrap();
    let mut body = vec![0u8; h.length as usize];
    (&c.nc).read_exact(&mut body).unwrap();
    assert_eq!((h.typ, h.request_id), (Type::READ_OK, 2));
    let p = c.reply();
    assert!(
        p.typ == Type::ERROR && p.request_id == 0 && p.code == Code::PROTOCOL,
        "{p:?}"
    );
}

#[test]
fn an_answered_id_may_be_reused_at_once() {
    crate::testing::limit();
    let run = start("id-reused", |_| {});
    let c = run.dial();
    for _ in 0..2000 {
        assert_eq!(c.call(&ping(1)).typ, Type::PING_OK);
    }
}

#[test]
fn long_poll() {
    crate::testing::limit();
    let run = start("long-poll", |_| {});
    let (reader, writer) = (run.dial(), run.dial());
    let p = reader.call(&read(1, "jobs", 0, 50));
    assert!(p.typ == Type::READ_OK && !p.found, "{p:?}");
    reader.send(&read(2, "jobs", 0, 30000));
    writer.call(&publish(1, "jobs", "", b"late"));
    let p = reader.reply();
    assert!(p.found && p.value == b"late", "{p:?}");
}

#[test]
fn a_waiting_read_holds_no_reply_budget() {
    crate::testing::limit();
    let run = start("no-budget", |c| {
        (c.reply_pool, c.connection_replies) = (MAX_FRAME, MAX_FRAME)
    });
    let (waiter, other) = (run.dial(), run.dial());
    waiter.send(&read(1, "quiet", 0, 30000));
    other.call(&publish(1, "jobs", "", b"v"));
    assert!(other.call(&read(2, "jobs", 0, 0)).found);
    assert_eq!(waiter.call(&ping(2)).typ, Type::PING_OK);
}

/// A server whose store reports each time it is asked whether a read must wait, the first of which is when
/// the read has taken its wait. Go's `awaiting`. It is asked again at each change, and after the test has ended.
fn awaiting(stem: &str, set: impl FnOnce(&mut Config)) -> (Running, mpsc::Receiver<()>) {
    let opened = open_node(stem);
    let (entered, waits) = mpsc::channel();
    let entered = Mutex::new(entered);
    let mut store = hooked(&opened.node);
    store.before_wait = Box::new(move || {
        let _ = entered.lock().unwrap().send(());
    });
    (start_with(Arc::new(store), Some(opened), set), waits)
}

#[test]
fn read_admission_recovers_after_saturation() {
    crate::testing::limit();
    let (run, waits) = awaiting("saturation", |c| c.max_read_tasks = 1);
    let (waiting, active) = (run.dial(), run.dial());
    waiting.send(&read(1, "jobs", 0, 30000));
    waits.recv().unwrap();
    let pos = Request {
        typ: Type::POSITION,
        request_id: 2,
        topic: b"jobs",
        group: b"group",
        ..Default::default()
    };
    let r = active.call(&pos);
    assert_eq!((r.typ, r.code), (Type::ERROR, Code::LIMIT));
    assert_eq!(active.call(&publish(3, "jobs", "", b"item")).typ, Type::PUBLISH_OK);
    assert!(waiting.reply().found);
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let r = active.call(&pos);
        if r.typ == Type::POSITION_OK {
            break;
        }
        assert!(r.code == Code::LIMIT && Instant::now() < deadline, "{r:?}");
    }
}

#[test]
fn journal_cap_produces_limit() {
    crate::testing::limit();
    let run = start("cap", |_| {});
    run.opened.as_ref().unwrap().node.set_journal_cap(1).unwrap();
    let r = run.dial().call(&publish(1, "jobs", "", b"value"));
    assert_eq!((r.typ, r.code), (Type::ERROR, Code::LIMIT));
}

#[test]
fn waiting_reads_are_bounded() {
    crate::testing::limit();
    let (run, waits) = awaiting("bounded", |c| c.max_waits = 1);
    let (first, second) = (run.dial(), run.dial());
    second.call(&publish(1, "jobs", "", b"v"));
    first.send(&read(1, "quiet", 0, 30000));
    waits.recv().unwrap();
    let p = second.call(&read(2, "quiet", 0, 30000));
    assert_eq!((p.typ, p.code), (Type::ERROR, Code::LIMIT));
    let p = second.call(&read(3, "jobs", 0, 30000));
    assert!(p.found, "a stored record is served when no wait is free: {p:?}");
    let p = second.call(&read(4, "quiet", 0, 0));
    assert!(p.typ == Type::READ_OK && !p.found, "{p:?}");
    second.call(&publish(5, "quiet", "", b"w"));
    assert!(first.reply().found);
    // The slot is free again.
    let p = second.call(&read(6, "quiet", 1, 50));
    assert!(p.typ == Type::READ_OK && !p.found, "{p:?}");
}

/// Many reads wait at once, on two partitions and at several offsets, with no thread each. A change ends those
/// whose record it brought and no other; the rest end at their own times, with nothing found.
#[test]
fn many_waiting_reads_end_by_their_record_or_their_time() {
    crate::testing::limit();
    let run = start("many-waits", |_| {});
    let writer = run.dial();
    let readers: Vec<Client> = (0..3).map(|_| run.dial()).collect();
    const EACH: u32 = 40;
    // Long enough that a slow run has both records read before the first wait ends.
    const WAIT_MS: u16 = 5000;
    let early = Duration::from_millis(u64::from(WAIT_MS) - 1000);
    for c in &readers {
        for id in 1..=EACH {
            // Offsets 0 and 1 of the topic that is written to, and offset 0 of one that is not.
            c.send(&read(id, "busy", u64::from(id % 2), WAIT_MS));
            c.send(&read(EACH + id, "quiet", 0, WAIT_MS));
        }
        // Answered by the loop: every read before it has been taken from the connection.
        c.send(&ping(9000));
        assert_eq!(c.reply().typ, Type::PING_OK);
    }
    let begun = Instant::now();
    assert_eq!(writer.call(&publish(1, "busy", "", b"first")).offset, 0);
    for c in &readers {
        for _ in 0..EACH / 2 {
            let p = c.reply();
            let first = p.typ == Type::READ_OK && p.found && p.offset == 0 && p.request_id % 2 == 0;
            assert!(first && p.request_id <= EACH, "{p:?}");
        }
    }
    assert!(begun.elapsed() < early, "{:?}", begun.elapsed());
    assert_eq!(writer.call(&publish(2, "busy", "", b"second")).offset, 1);
    for c in &readers {
        for _ in 0..EACH / 2 {
            let p = c.reply();
            let second = p.typ == Type::READ_OK && p.found && p.offset == 1 && p.request_id % 2 == 1;
            assert!(second && p.request_id <= EACH, "{p:?}");
        }
    }
    assert!(begun.elapsed() < early, "{:?}", begun.elapsed());
    for c in &readers {
        for _ in 0..EACH {
            let p = c.reply();
            assert!(p.typ == Type::READ_OK && !p.found && p.request_id > EACH, "{p:?}");
        }
    }
    // Their waits began before the clock here did, by no more than the time the sends above took.
    assert!(begun.elapsed() >= Duration::from_millis(2000), "{:?}", begun.elapsed());
}

/// A connection that goes takes its waiting reads with it: their waits are free for others at once, long before
/// the reads' own time.
#[test]
fn a_connection_that_goes_gives_its_waits_back() {
    crate::testing::limit();
    let run = start("waits-back", |c| c.max_waits = 2);
    let (gone, other) = (run.dial(), run.dial());
    gone.send(&read(1, "quiet", 0, 30000));
    gone.send(&read(2, "quiet", 0, 30000));
    gone.send(&ping(3));
    assert_eq!(gone.reply().typ, Type::PING_OK);
    // A read is given to a thread when it is taken from the connection, and takes its wait there.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let p = other.call(&read(1, "quiet", 0, 1));
        if p.typ == Type::ERROR {
            assert_eq!(p.code, Code::LIMIT);
            break;
        }
        assert!(p.typ == Type::READ_OK && !p.found && Instant::now() < deadline, "{p:?}");
    }
    drop(gone);
    loop {
        let p = other.call(&read(2, "quiet", 0, 1));
        if p.typ == Type::READ_OK {
            assert!(!p.found, "{p:?}");
            break;
        }
        assert!(p.code == Code::LIMIT && Instant::now() < deadline, "{p:?}");
    }
    // Both are free: two more wait at once.
    other.send(&read(3, "quiet", 0, 300));
    other.send(&read(4, "quiet", 0, 300));
    for _ in 0..2 {
        let p = other.reply();
        assert!(p.typ == Type::READ_OK && !p.found, "{p:?}");
    }
}

/// The server's threads do not depend on its connections. With a store in which nothing ever comes, 200
/// connections have 8 reads each that wait, and a ping on each is answered while all 1,600 wait. Where the
/// system says how many threads the process has, they are counted before and after: a thread for each
/// connection or each waiting read would be 200 or 1,600 more. Other tests run beside this one and start
/// servers and threads of their own, a few each, so the bound is not the server's own number.
#[test]
fn connections_and_waiting_reads_take_no_thread_each() {
    crate::testing::limit();
    let run = start_with(Arc::new(Memory), None, |_| {});
    let before = threads();
    let clients: Vec<Client> = (0..200).map(|_| run.dial()).collect();
    for c in &clients {
        for id in 1..=8 {
            c.send(&read(id, "jobs", 0, 30000));
        }
    }
    for c in &clients {
        assert_eq!(c.call(&ping(100)).typ, Type::PING_OK);
    }
    match (before, threads()) {
        (Some(before), Some(after)) => assert!(after < before + 150, "{before} threads, then {after}"),
        _ => eprintln!("the threads of the process cannot be counted here"),
    }
}

/// How many threads this process has; `None` where the system does not say (it does on Linux).
fn threads() -> Option<usize> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("Threads:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

#[test]
fn smallest_pools_still_make_progress() {
    crate::testing::limit();
    let run = start("smallest", |c| {
        (c.request_pool, c.reply_pool, c.connection_replies, c.window_bytes) =
            (MAX_FRAME, MAX_FRAME, MAX_FRAME, MAX_FRAME);
    });
    let value = Arc::new(vec![b'x'; 600 << 10]);
    let workers: Vec<_> = (0..4)
        .map(|i| {
            let (c, value) = (run.dial(), value.clone());
            std::thread::spawn(move || {
                let topic = format!("t{i}");
                for j in 0..3u32 {
                    c.send(&publish(j + 1, &topic, "", &value));
                    let p = c.reply();
                    assert_eq!(p.typ, Type::PUBLISH_OK, "{topic} {j}: {:?}", p.code);
                    c.send(&read(j + 1, &topic, u64::from(j), 0));
                    let p = c.reply();
                    assert!(p.found && p.value.len() == value.len(), "{topic} {j}: {:?}", p.typ);
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
}

#[test]
fn deadlines() {
    crate::testing::limit();
    let run = start("auth-deadline", |c| c.auth_timeout = Duration::from_millis(200));
    run.connect().ended();

    let run = start("idle-deadline", |c| c.idle_timeout = Duration::from_millis(200));
    let c = run.dial();
    // Not idle while a request is unanswered.
    let p = c.call(&read(1, "jobs", 0, 600));
    assert!(p.typ == Type::READ_OK && !p.found, "{p:?}");
    let answered = Instant::now();
    c.ended();
    // The time is counted from the reply, though the reader had begun to wait without an end before it.
    assert!(answered.elapsed() < Duration::from_secs(5));

    // A publish that comes alone is answered by the thread that applied it, and the loop is not told of the
    // reply: the wait between frames that the reply starts still ends the connection.
    let run = start("idle-after-publish", |c| c.idle_timeout = Duration::from_millis(200));
    let c = run.dial();
    let p = c.call(&publish(1, "jobs", "", b"value"));
    assert!(p.typ == Type::PUBLISH_OK, "{p:?}");
    let answered = Instant::now();
    c.ended();
    assert!(answered.elapsed() < Duration::from_secs(5));

    let run = start("frame-deadline", |c| c.frame_timeout = Duration::from_millis(200));
    let c = run.dial();
    c.write(&[1, 0, 0]);
    c.ended();
}

#[test]
fn connection_slots() {
    crate::testing::limit();
    let run = start("unauthenticated-slots", |c| c.max_unauthenticated = 1);
    let first = run.connect();
    run.connect().ended();
    assert_eq!(first.hello(1, TOKEN).unwrap().status, Code::OK);

    let run = start("connection-slots", |c| c.max_connections = 1);
    let _held = run.dial();
    run.connect().ended();
}

#[test]
fn close_returns_with_waiting_reads_and_part_frames() {
    crate::testing::limit();
    let run = start("close", |_| {});
    let (waiting, part, unauthenticated) = (run.dial(), run.dial(), run.connect());
    waiting.send(&read(1, "jobs", 0, 30000));
    part.write(&[1, 0, 0]);
    let (closed, done) = mpsc::channel();
    let srv = run.srv.clone();
    std::thread::spawn(move || {
        srv.close();
        closed.send(()).unwrap();
    });
    done.recv_timeout(Duration::from_secs(10))
        .expect("close did not return");
    unauthenticated.ended();
    // A connection that comes after the close is closed at once.
    run.connect().ended();
}

/// A frame that waits for the window, with no reply to free it coming, is ended by the close and not by its own
/// deadline of 40 seconds.
#[test]
fn close_ends_a_frame_that_waits_for_the_window() {
    crate::testing::limit();
    let (run, gate) = gated("close-window");
    let c = run.dial();
    c.send(&publish(1, "jobs", "", b"held"));
    gate.entered.wait();
    // The request pool holds 16 MiB: each of these waits in it or in the window behind the held publish.
    let value = vec![b'x'; 1 << 20];
    let writer = {
        let nc = c.nc.try_clone().unwrap();
        std::thread::spawn(move || {
            for id in 2..40 {
                if (&nc).write_all(&frame_of(&publish(id, "jobs", "", &value))).is_err() {
                    return;
                }
            }
        })
    };
    std::thread::sleep(Duration::from_millis(300));
    let (closed, done) = mpsc::channel();
    let srv = run.srv.clone();
    std::thread::spawn(move || {
        srv.close();
        closed.send(()).unwrap();
    });
    // The close waits for the connection, which has ended, and then for the writes, which the gate holds.
    assert!(done.recv_timeout(Duration::from_millis(500)).is_err());
    gate.release.set();
    done.recv_timeout(Duration::from_secs(10))
        .expect("close did not return");
    writer.join().unwrap();
}

/// A client that sends its requests and goes at once: what it sent is read and takes effect, though the
/// connection had ended before the server came to read it.
#[test]
fn what_a_client_sent_before_it_went_is_read() {
    crate::testing::limit();
    let run = start("sent-and-gone", |_| {});
    let c = run.dial();
    let mut b = Vec::new();
    for id in 1..=20 {
        wire::append_request(&mut b, &publish(id, "jobs", "", b"v")).unwrap();
    }
    c.write(&b);
    drop(c);
    let node = run.opened.as_ref().unwrap().node.clone();
    let ctx = Context::with_timeout(Duration::from_secs(10));
    let r = node.read(&ctx, &Partition::new("jobs", 0), 19, true).unwrap();
    assert_eq!(r.offset, 19);
}

/// A store without a disk. Go's `memory`.
struct Memory;

impl Publisher for Memory {
    fn publish(&self, _: &Context, topic: &str, m: Message) -> StoreResult<Record> {
        Ok(Record {
            topic: topic.into(),
            key: m.key,
            id: m.id,
            ..Default::default()
        })
    }
}

impl Reader for Memory {
    fn read(&self, _: &Context, _: &Partition, _: i64, _: bool) -> StoreResult<Record> {
        Err(node::empty())
    }
}

impl Checkpointer for Memory {
    fn position(&self, _: &Context, _: &Partition, _: &str) -> StoreResult<Position> {
        Ok(Position::default())
    }
    fn commit(&self, _: &Context, _: &Partition, _: &str, _: i64, _: Option<&[u8]>) -> StoreResult<()> {
        Ok(())
    }
}

impl Store for Memory {
    fn publish_batch(&self, _: &Context, items: &[Publication]) -> StoreResult<Vec<Record>> {
        Ok(vec![Record::default(); items.len()])
    }
    /// Nothing is ever there, and nothing changes.
    fn at_end(&self, _: &Partition, _: i64) -> StoreResult<bool> {
        Ok(true)
    }
    fn on_change(&self, _: Arc<dyn Fn() + Send + Sync>) -> Box<dyn std::any::Any + Send + Sync> {
        Box::new(())
    }
}

/// A store that panics when the position of the group `boom` is asked for or the topic `boom` is published
/// to, and is `Memory` otherwise.
struct Panics;

impl Publisher for Panics {
    fn publish(&self, ctx: &Context, topic: &str, m: Message) -> StoreResult<Record> {
        assert!(topic != "boom", "the store of this test panics here");
        Memory.publish(ctx, topic, m)
    }
}

impl Reader for Panics {
    fn read(&self, ctx: &Context, p: &Partition, offset: i64, wait: bool) -> StoreResult<Record> {
        Memory.read(ctx, p, offset, wait)
    }
}

impl Checkpointer for Panics {
    fn position(&self, ctx: &Context, p: &Partition, group: &str) -> StoreResult<Position> {
        assert!(group != "boom", "the store of this test panics here");
        Memory.position(ctx, p, group)
    }
    fn commit(&self, ctx: &Context, p: &Partition, group: &str, next: i64, state: Option<&[u8]>) -> StoreResult<()> {
        Memory.commit(ctx, p, group, next, state)
    }
}

impl Store for Panics {
    fn publish_batch(&self, ctx: &Context, items: &[Publication]) -> StoreResult<Vec<Record>> {
        Memory.publish_batch(ctx, items)
    }
    fn at_end(&self, p: &Partition, offset: i64) -> StoreResult<bool> {
        Memory.at_end(p, offset)
    }
    fn on_change(&self, tell: Arc<dyn Fn() + Send + Sync>) -> Box<dyn std::any::Any + Send + Sync> {
        Memory.on_change(tell)
    }
}

fn position_of<'a>(id: u32, group: &'a str) -> Request<'a> {
    Request {
        typ: Type::POSITION,
        request_id: id,
        topic: b"jobs",
        group: group.as_bytes(),
        ..Default::default()
    }
}

/// A store that panics under a task ends that task's connection and nothing else. It panics more often than
/// there are threads for the tasks: each of those connections ends, the next request of another connection is
/// answered each time, so no thread was lost, and the server's close returns, so every task that panicked gave
/// back its place among what a close waits for.
#[test]
fn a_store_that_panics_under_a_task_costs_its_connection_and_no_thread() {
    crate::testing::limit();
    let run = start_with(Arc::new(Panics), None, |_| {});
    let steady = run.dial();
    for round in 0..(crate::reads::READERS as u32 + 2) {
        let c = run.dial();
        c.send(&position_of(1, "boom"));
        c.ended();
        let p = steady.call(&position_of(round + 1, "g"));
        assert!(p.typ == Type::POSITION_OK, "{p:?}");
    }
    run.srv.close();
}

/// A store that panics under a publish ends that publish's connection and nothing else, whichever thread was
/// applying it: the loop's own, for a write that came alone, or the one that takes the groups. The next publish
/// of another connection is answered each time, so no thread was lost and no later write waits for the one
/// that never ended, and the server's close returns.
///
/// The store of this test panics by topic and holds no lock when it does. A real store that panics under its
/// own lock has usually poisoned it: then every later write panics too and costs its connection in turn, and
/// the server stays up for reads. This test does not say that writes go on after such a panic.
#[test]
fn a_store_that_panics_under_a_publish_costs_its_connection_and_no_thread() {
    crate::testing::limit();
    let run = start_with(Arc::new(Panics), None, |_| {});
    let steady = run.dial();
    for round in 0..4u32 {
        let c = run.dial();
        c.send(&publish(1, "boom", "", b"v"));
        c.ended();
        let p = steady.call(&publish(round + 1, "jobs", "", b"v"));
        assert!(p.typ == Type::PUBLISH_OK, "{p:?}");
    }
    run.srv.close();
}

/// A write the store panicked under gives its frame's bytes back to the request pool. The pool of this test
/// holds exactly two of the frames that panic, so with their bytes kept out it would be empty after two of
/// them, and the read that follows, which takes from that pool as every request does, would wait and never be
/// answered. It is answered after each of four.
#[test]
fn a_write_the_store_panicked_under_gives_its_bytes_back_to_the_request_pool() {
    crate::testing::limit();
    let value = vec![b'x'; 600 << 10];
    let size = frame_of(&publish(1, "boom", "", &value)).len();
    assert!(2 * size >= MAX_FRAME, "{size}");
    let run = start_with(Arc::new(Panics), None, |c| c.request_pool = 2 * size);
    let steady = run.dial();
    for round in 0..4u32 {
        let c = run.dial();
        c.send(&publish(1, "boom", "", &value));
        c.ended();
        let p = steady.call(&read(round + 1, "jobs", 0, 0));
        assert!(p.typ == Type::READ_OK && !p.found, "{p:?}");
    }
    run.srv.close();
}

/// Whether this process may listen at all: a sandbox may refuse it, and then the tests through a listener have
/// nothing to say.
fn loopback() -> Option<TcpListener> {
    match TcpListener::bind("127.0.0.1:0") {
        Ok(listener) => Some(listener),
        Err(e) => {
            not_listening(&e);
            None
        }
    }
}

#[test]
fn a_listener_is_served_until_the_close() {
    crate::testing::limit();
    let Some(listener) = loopback() else { return };
    let addr = listener.local_addr().unwrap();
    let run = start_with(Arc::new(Memory), None, |_| {});
    let serving = {
        let srv = run.srv.clone();
        std::thread::spawn(move || srv.serve(Listener::Tcp(listener)))
    };
    for _ in 0..3 {
        let mut nc = TcpStream::connect(addr).unwrap();
        nc.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        assert_eq!(hello_over(&mut nc, 1, TOKEN).unwrap().status, Code::OK);
        nc.write_all(&frame_of(&ping(1))).unwrap();
        assert_eq!(receive_over(&mut nc).unwrap().typ, Type::PING_OK);
        nc.write_all(&frame_of(&publish(2, "jobs", "", b"v"))).unwrap();
        assert_eq!(receive_over(&mut nc).unwrap().typ, Type::PUBLISH_OK);
    }
    run.srv.close();
    assert!(matches!(serving.join().unwrap(), Error::Closed));
    // After the close a listener is not served.
    if let Some(listener) = loopback() {
        assert!(matches!(run.srv.serve(Listener::Tcp(listener)), Error::Closed));
    }
}

#[test]
fn a_unix_socket_is_served() {
    crate::testing::limit();
    let dir = own_scratch("unix");
    let path = dir.join("s");
    match UnixListener::bind(&path) {
        Err(e) => not_listening(&e),
        Ok(listener) => {
            let run = start_with(Arc::new(Memory), None, |_| {});
            let serving = {
                let srv = run.srv.clone();
                std::thread::spawn(move || srv.serve(Listener::Unix(listener)))
            };
            let mut nc = UnixStream::connect(&path).unwrap();
            nc.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
            assert_eq!(hello_over(&mut nc, 1, TOKEN).unwrap().status, Code::OK);
            nc.write_all(&frame_of(&ping(1))).unwrap();
            assert_eq!(receive_over(&mut nc).unwrap().typ, Type::PING_OK);
            run.srv.close();
            assert!(matches!(serving.join().unwrap(), Error::Closed));
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Go's `TestPlaintextIsRefusedOffThisMachine`, with listeners that are bound where Go's test names an address.
#[test]
fn plaintext_is_refused_off_this_machine() {
    crate::testing::limit();
    let run = start_with(Arc::new(Memory), None, |_| {});
    for address in ["0.0.0.0:0", "[::]:0"] {
        match TcpListener::bind(address) {
            Err(e) => eprintln!("no listener at {address}, not tested: {e}"),
            Ok(listener) => {
                let refused = run.srv.serve(Listener::Tcp(listener));
                assert!(matches!(refused, Error::Plaintext), "{address}: {refused}");
            }
        }
    }
}

/// Go's `FuzzFrames` and `FuzzHandshake`, for their seeds and for bytes made here: whatever is sent, the server
/// answers or closes, and a close of the server returns.
#[test]
fn arbitrary_bytes_end_in_a_reply_or_a_close() {
    crate::testing::limit();
    let run = start_with(Arc::new(Memory), None, |c| {
        c.frame_timeout = Duration::from_millis(100);
        c.auth_timeout = Duration::from_millis(100);
        c.idle_timeout = Duration::from_millis(100);
    });
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut inputs: Vec<Vec<u8>> = vec![
        frame_of(&publish(1, "jobs", "id", b"value")),
        frame_of(&read(2, "jobs", 1, 5)),
        frame(Type::PING.0, 1, 1, b""),
        vec![0xff; 64],
        Vec::new(),
    ];
    for _ in 0..200 {
        let mut bytes = frame_of(&publish(1 + (next() % 4) as u32, "jobs", "", b"v"));
        for _ in 0..1 + next() % 3 {
            let at = (next() % bytes.len() as u64) as usize;
            bytes[at] = next() as u8;
        }
        bytes.truncate(1 + (next() % bytes.len() as u64) as usize);
        inputs.push(bytes);
    }
    for (number, bytes) in inputs.iter().enumerate() {
        // After a handshake, and in place of one.
        for authenticated in [true, false] {
            let c = if authenticated { run.dial() } else { run.connect() };
            c.write(bytes);
            let _ = c.nc.shutdown(std::net::Shutdown::Write);
            // The end may come as a reset where the server closed with bytes of this input unread.
            let mut rest = Vec::new();
            if let Err(e) = (&c.nc).read_to_end(&mut rest) {
                assert!(
                    !crate::sock::timed_out(&e),
                    "input {number}, authenticated {authenticated}: {e}"
                );
            }
        }
    }
}
