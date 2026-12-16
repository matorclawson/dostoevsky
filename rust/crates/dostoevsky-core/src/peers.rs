//! Mirrors `peers.go`. Row 12 of the port.
//!
//! A `Mesh` routes a call to the local node or, over HTTP, to the node that owns the partition. Go is given an
//! `*http.Client` and is an `http.Handler`; here the client is a [`Client`] and the handler a [`Handler`], and
//! the sockets behind both are in `dostoevsky-server`. The bytes exchanged are Go's: the request and the reply
//! as `encoding/json` writes and reads them.

use crate::entry::{self, bind_position, bind_record, object, record_value};
use crate::errors::{Error, Kind, Result};
use crate::gohttp::{same_bytes, Client, Handler, Request, Response};
use crate::journal::MAX_FRAME;
use crate::node::{config_json, invalid, limit, Context, Message, Node, Partition, Position, Record, MAX_VALUE};
use crate::stream::{Checkpointer, Publisher, Reader};
use dostoevsky_format::gobind::{
    field_of, members_of_value, set_bool, set_bytes, set_int, set_int_of, set_string, Decoded, Slice,
};
use dostoevsky_format::gojson::{self, Value, WriteOptions};
use dostoevsky_format::sha256;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Go's `PeerPath`.
pub const PEER_PATH: &str = "/dostoevsky/v1";

/// How long the owner works on one call of a peer.
const PEER_TIME: Duration = Duration::from_secs(15);

/// Routes calls to local storage or to the application's HTTP handler at a peer. Go's `Mesh`.
pub struct Mesh {
    local: Arc<Node>,
    /// The local node's name, and the digest of the configuration all nodes share. Go reads both from the node.
    node: String,
    topology: String,
    peers: BTreeMap<String, String>,
    token: String,
    client: Arc<dyn Client>,
}

impl std::fmt::Debug for Mesh {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Mesh")
    }
}

/// Go's `request`. The embedded `Partition` and `Message` are written as their fields, in place.
#[derive(Debug, Default)]
struct Call {
    op: String,
    owner: String,
    topology: String,
    partition: Partition,
    key: String,
    value: Slice<u8>,
    id: String,
    offset: i64,
    group: String,
    state: Slice<u8>,
    wait: bool,
}

/// Go's `reply`.
#[derive(Debug, Default)]
struct Reply {
    record: Option<Record>,
    position: Option<entry::Position>,
    error: String,
}

/// Go's `protocolErrors`, in its order: the kind a caller tests for, where there is one, and the text. The last
/// two are a context's ends, which have a text only.
const PROTOCOL_ERRORS: [(Option<Kind>, &str); 9] = [
    (Some(Kind::Invalid), "invalid argument"),
    (Some(Kind::Owner), "partition belongs to another node"),
    (Some(Kind::Limit), "size limit exceeded"),
    (Some(Kind::Closed), "node closed"),
    (Some(Kind::Conflict), "checkpoint or message ID conflict"),
    (Some(Kind::Empty), "offset at end of log"),
    (Some(Kind::Expired), "offset expired by retention"),
    (None, "context deadline exceeded"),
    (None, "context canceled"),
];

/// Go's `errors.Is(e, v)` for one of the protocol's errors.
fn is(e: &Error, v: (Option<Kind>, &str)) -> bool {
    match v.0 {
        Some(kind) => e.is(kind),
        None => e.code() == "other" && e.message() == v.1,
    }
}

/// The protocol's error itself, as a peer's caller is given it.
fn sentinel(v: (Option<Kind>, &str)) -> Error {
    match v.0 {
        Some(kind) => Error::new(kind, v.1),
        None => Error::other(v.1),
    }
}

fn bytes_of(given: Option<&[u8]>) -> Slice<u8> {
    let mut s = Slice::default();
    if let Some(b) = given {
        s.set(b.to_vec());
    }
    s
}

impl Call {
    /// Go's `json.Marshal(q)`.
    fn to_json(&self) -> Vec<u8> {
        let v = object(vec![
            ("Op", Value::text(self.op.as_str())),
            ("Owner", Value::text(self.owner.as_str())),
            ("Topology", Value::text(self.topology.as_str())),
            ("Topic", Value::text(self.partition.topic.as_str())),
            ("Number", Value::int(self.partition.number)),
            ("Key", Value::text(self.key.as_str())),
            ("Value", Value::bytes(self.value.get())),
            ("ID", Value::text(self.id.as_str())),
            ("Offset", Value::int(self.offset)),
            ("Group", Value::text(self.group.as_str())),
            ("State", Value::bytes(self.state.get())),
            ("Wait", Value::Bool(self.wait)),
        ]);
        let mut out = Vec::new();
        gojson::write_value(&mut out, &v, WriteOptions::default());
        out
    }

    /// Go's `json.Unmarshal(b, &q)` into a zero `request`.
    fn from_json(raw: &[u8]) -> Decoded<Call> {
        let value = gojson::unmarshal(raw)?;
        let mut q = Call::default();
        for (key, v) in members_of_value(&value, "dostoevsky.request")?.unwrap_or_default() {
            let names = [
                "Op", "Owner", "Topology", "Topic", "Number", "Key", "Value", "ID", "Offset", "Group", "State", "Wait",
            ];
            let name = format!("request.{key}");
            match field_of(key, &names) {
                Some("Op") => set_string(&mut q.op, &name, v)?,
                Some("Owner") => set_string(&mut q.owner, &name, v)?,
                Some("Topology") => set_string(&mut q.topology, &name, v)?,
                Some("Topic") => set_string(&mut q.partition.topic, &name, v)?,
                Some("Number") => set_int(&mut q.partition.number, &name, v)?,
                Some("Key") => set_string(&mut q.key, &name, v)?,
                Some("Value") => set_bytes(&mut q.value, &name, v)?,
                Some("ID") => set_string(&mut q.id, &name, v)?,
                Some("Offset") => set_int_of(&mut q.offset, &name, "int64", v)?,
                Some("Group") => set_string(&mut q.group, &name, v)?,
                Some("State") => set_bytes(&mut q.state, &name, v)?,
                Some("Wait") => set_bool(&mut q.wait, &name, v)?,
                _ => {}
            }
        }
        Ok(q)
    }
}

impl Reply {
    /// The reply as Go's encoder writes it: a pointer that is nil and an empty text are left out. `None` when a
    /// record's time cannot be written, where Go's encoder writes nothing.
    fn to_json_line(&self) -> Option<Vec<u8>> {
        let mut members = Vec::new();
        if let Some(r) = &self.record {
            members.push(("Record", record_value(r).ok()?));
        }
        if let Some(p) = &self.position {
            members.push(("Position", entry::position_value(p)));
        }
        if !self.error.is_empty() {
            members.push(("Error", Value::text(self.error.as_str())));
        }
        Some(gojson::encode_line(&object(members)))
    }

    /// Go's `json.Unmarshal(b, &out)` into a zero `reply`.
    fn from_json(raw: &[u8]) -> Decoded<Reply> {
        let value = gojson::unmarshal(raw)?;
        let mut out = Reply::default();
        for (key, v) in members_of_value(&value, "dostoevsky.reply")?.unwrap_or_default() {
            let name = format!("reply.{key}");
            match field_of(key, &["Record", "Position", "Error"]) {
                Some("Record") if *v == Value::Null => out.record = None,
                Some("Record") => bind_record(out.record.get_or_insert_with(Record::default), v, &name)?,
                Some("Position") if *v == Value::Null => out.position = None,
                Some("Position") => bind_position(out.position.get_or_insert_with(Default::default), v, &name)?,
                Some("Error") => set_string(&mut out.error, &name, v)?,
                _ => {}
            }
        }
        Ok(out)
    }
}

/// Whether Go's `net/url` takes this byte in a host or in the zone of an address as it stands. Bytes that are
/// not ASCII are taken too.
fn host_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:[]<>\"".contains(&b) || b >= 0x80
}

/// Go's `unescape` as a check, for a host (`zone` false) or the zone of an address. A host may escape only
/// bytes that are not ASCII, and `%25`; a zone may also escape a space and what a host takes as it stands.
fn host_escapes(s: &[u8], zone: bool) -> bool {
    let mut i = 0;
    while i < s.len() {
        if s[i] != b'%' {
            if !host_byte(s[i]) {
                return false;
            }
            i += 1;
            continue;
        }
        let digit = |at: usize| s.get(at).and_then(|b| (*b as char).to_digit(16));
        let (Some(high), Some(low)) = (digit(i + 1), digit(i + 2)) else {
            return false;
        };
        let escaped = ((high << 4) | low) as u8;
        let allowed = if zone {
            escaped == b'%' || escaped == b' ' || (escaped < 0x80 && host_byte(escaped))
        } else {
            escaped == b'%' || escaped >= 0x80
        };
        if !allowed {
            return false;
        }
        i += 3;
    }
    true
}

/// The bytes of `s` with its escapes undone. The escapes have been checked.
fn unescaped(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let digits = (s[i] == b'%').then(|| s.get(i + 1..i + 3)).flatten();
        let byte = digits
            .and_then(|d| std::str::from_utf8(d).ok())
            .and_then(|d| u8::from_str_radix(d, 16).ok());
        match byte {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(s[i]);
                i += 1;
            }
        }
    }
    out
}

/// Go's `validOptionalPort`: nothing, or a colon and digits, of which there may be none.
fn optional_port(s: &[u8]) -> bool {
    match s.split_first() {
        None => true,
        Some((first, digits)) => *first == b':' && digits.iter().all(u8::is_ascii_digit),
    }
}

/// Go's `parseHost` for `http` and `https`, as a check: whether the part of a URL between `//` and the path is
/// a host that `net/url` takes.
fn host_is_go_s(host: &[u8]) -> bool {
    match host.iter().rposition(|b| *b == b'[') {
        Some(0) => {
            // An address in brackets: only one of IPv6 may stand there, with a zone after `%25` if it has one.
            let Some(close) = host.iter().rposition(|b| *b == b']') else {
                return false;
            };
            let (inside, after) = (&host[1..close], &host[close + 1..]);
            if !optional_port(after) {
                return false;
            }
            let zone_at = inside.windows(3).position(|w| w == b"%25");
            let checked = match zone_at {
                Some(at) => host_escapes(&inside[..at], false) && host_escapes(&inside[at..], true),
                None => host_escapes(inside, false),
            };
            if !checked {
                return false;
            }
            // Go's `netip.ParseAddr`, which takes a zone after a `%` and none that is empty.
            let plain = unescaped(inside);
            let (address, zone) = match plain.iter().position(|b| *b == b'%') {
                Some(at) => (&plain[..at], Some(&plain[at + 1..])),
                None => (&plain[..], None),
            };
            let is_v6 = std::str::from_utf8(address).is_ok_and(|a| a.parse::<std::net::Ipv6Addr>().is_ok());
            is_v6 && zone.is_none_or(|z| !z.is_empty())
        }
        Some(_) => false,
        None => {
            // One colon at most, with the port after it.
            let port_is = match host.iter().position(|b| *b == b':') {
                Some(at) => optional_port(&host[at..]),
                None => true,
            };
            port_is && host_escapes(host, false)
        }
    }
}

/// A peer's URL as Go keeps it, or `None` where Go refuses it: `http` or `https`, a host that Go's `net/url`
/// takes (its `parseHost`, ported above), no user, no query and no fragment, and in the path no `%` that does
/// not begin an escape; the slashes at its end are cut. Go writes the URL back from its parts, and so does
/// this for the host, whose bytes that are not ASCII are escaped. The path is kept as given, where Go writes
/// some paths anew; a space, which Go takes in a path and writes back as `%20`, is refused here.
fn peer_url(raw: &str) -> Option<String> {
    let (scheme, rest) = raw.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    if raw.bytes().any(|b| b <= b' ' || b == 0x7f || b == b'?' || b == b'#') {
        return None;
    }
    let (host, path) = match rest.find('/') {
        Some(at) => rest.split_at(at),
        None => (rest, ""),
    };
    if host.is_empty() || host.contains('@') || !host_is_go_s(host.as_bytes()) {
        return None;
    }
    // Go's `setPath`: an escape is a `%` and two hexadecimal digits.
    let path_bytes = path.as_bytes();
    let escapes_are = path_bytes.iter().enumerate().all(|(i, b)| {
        *b != b'%'
            || path_bytes
                .get(i + 1..i + 3)
                .is_some_and(|d| d.iter().all(u8::is_ascii_hexdigit))
    });
    if !escapes_are {
        return None;
    }
    // Go takes the host's escapes out and writes the host anew from its bytes (`escape` for a host): a byte it
    // takes as it stands is written so, also where the URL had it escaped in a zone, and every other byte is
    // escaped with digits in upper case.
    let mut kept = format!("{scheme}://");
    for b in unescaped(host.as_bytes()) {
        if b < 0x80 && host_byte(b) {
            kept.push(b as char);
        } else {
            kept.push_str(&format!("%{b:02X}"));
        }
    }
    kept.push_str(path);
    Some(kept.trim_end_matches('/').to_string())
}

impl Mesh {
    /// Go's `NewMesh`. Go takes an `*http.Client`, or none for its default one, and keeps it from following a
    /// redirect; here the caller gives the [`Client`], which must follow none.
    pub fn new(n: Arc<Node>, peers: &BTreeMap<String, String>, token: &str, client: Arc<dyn Client>) -> Result<Mesh> {
        if token.len() < 16 {
            return Err(invalid().with_message("invalid argument: node and a token of at least 16 bytes required"));
        }
        let (node, topology, nodes) = {
            let inner = n.read_lock();
            let mut manifest = inner.cfg.clone();
            manifest.node = String::new();
            let topology = sha256::hex(&sha256::digest(&config_json(&manifest)?));
            let nodes = inner.cfg.nodes.get().unwrap_or_default().to_vec();
            (inner.cfg.node.clone(), topology, nodes)
        };
        let mut kept = BTreeMap::new();
        for id in nodes {
            if id == node {
                continue;
            }
            let Some(url) = peer_url(peers.get(&id).map_or("", String::as_str)) else {
                return Err(invalid().with_message(format!("invalid argument: URL for {id}")));
            };
            kept.insert(id, url);
        }
        Ok(Mesh {
            local: n,
            node,
            topology,
            peers: kept,
            token: token.to_string(),
            client,
        })
    }

    /// Go's `execute`.
    fn execute(&self, ctx: &Context, q: Call) -> Result<Reply> {
        let mut out = Reply::default();
        match q.op.as_str() {
            "publish" => {
                let at = self.local.read_lock().partition(&q.partition.topic, &q.key);
                if at.ok().as_ref() != Some(&q.partition) {
                    return Err(invalid());
                }
                let m = Message {
                    key: q.key,
                    value: q.value.get().map(<[u8]>::to_vec),
                    id: q.id,
                };
                out.record = Some(self.local.publish(ctx, &q.partition.topic, m)?);
            }
            "read" => out.record = Some(self.local.read(ctx, &q.partition, q.offset, q.wait)?),
            "position" => {
                let p = self.local.position(ctx, &q.partition, &q.group)?;
                out.position = Some(entry::Position {
                    next: p.next,
                    state: bytes_of(p.state.as_deref()),
                });
            }
            "commit" => self
                .local
                .commit(ctx, &q.partition, &q.group, q.offset, q.state.get())?,
            _ => return Err(invalid()),
        }
        Ok(out)
    }

    /// Go's `call`.
    fn call(&self, ctx: &Context, mut q: Call) -> Result<Reply> {
        let owner = self.local.read_lock().owner(&q.partition)?.to_string();
        if owner == self.node {
            return self.execute(ctx, q);
        }
        q.owner = owner.clone();
        q.topology = self.topology.clone();
        let b = q.to_json();
        if b.len() > MAX_FRAME {
            return Err(limit());
        }
        let url = format!("{}{PEER_PATH}", self.peers.get(&owner).map_or("", String::as_str));
        let authorization = format!("Bearer {}", self.token);
        let headers = [
            ("Authorization", authorization.as_str()),
            ("Content-Type", "application/json"),
        ];
        let res = self.client.post(ctx, &url, &headers, &b, MAX_FRAME)?;
        if res.status != 200 {
            return Err(Error::other(format!("peer {owner}: HTTP {}", res.status)));
        }
        if res.body.len() > MAX_FRAME {
            return Err(limit());
        }
        let out = Reply::from_json(&res.body).map_err(Error::other)?;
        if !out.error.is_empty() {
            return Err(match PROTOCOL_ERRORS.iter().find(|v| out.error == v.1) {
                Some(v) => sentinel(*v),
                None => Error::other(format!("peer {owner}: {}", out.error)),
            });
        }
        Ok(out)
    }

    /// Go's `Mesh.Publish`.
    pub fn publish(&self, ctx: &Context, t: &str, msg: Message) -> Result<Record> {
        if msg.value.as_ref().map_or(0, Vec::len) > MAX_VALUE || msg.key.len() > 4096 || msg.id.len() > 256 {
            return Err(limit());
        }
        // Go refuses a key or an ID that is not valid UTF-8 here; a `String` cannot hold one.
        let p = self.local.read_lock().partition(t, &msg.key)?;
        let out = self.call(
            ctx,
            Call {
                op: "publish".into(),
                partition: p,
                key: msg.key,
                value: bytes_of(msg.value.as_deref()),
                id: msg.id,
                ..Default::default()
            },
        )?;
        out.record.ok_or_else(|| Error::other("missing peer record"))
    }

    /// Go's `Mesh.Read`. A read that waits is asked again when the owner's time for one call has run out and the
    /// caller's has not.
    pub fn read(&self, ctx: &Context, p: &Partition, offset: i64, wait: bool) -> Result<Record> {
        loop {
            let asked = self.call(
                ctx,
                Call {
                    op: "read".into(),
                    partition: p.clone(),
                    offset,
                    wait,
                    ..Default::default()
                },
            );
            match asked {
                Err(e) if wait && is(&e, PROTOCOL_ERRORS[7]) && ctx.err().is_ok() => continue,
                Err(e) => return Err(e),
                Ok(out) => return out.record.ok_or_else(|| Error::other("missing peer record")),
            }
        }
    }

    /// Go's `Mesh.Position`.
    pub fn position(&self, ctx: &Context, p: &Partition, g: &str) -> Result<Position> {
        let out = self.call(
            ctx,
            Call {
                op: "position".into(),
                partition: p.clone(),
                group: g.to_string(),
                ..Default::default()
            },
        )?;
        let at = out.position.ok_or_else(|| Error::other("missing peer position"))?;
        Ok(Position {
            next: at.next,
            state: at.state.get().map(<[u8]>::to_vec),
        })
    }

    /// Go's `Mesh.Commit`.
    pub fn commit(&self, ctx: &Context, p: &Partition, g: &str, offset: i64, state: Option<&[u8]>) -> Result<()> {
        if state.map_or(0, <[u8]>::len) > MAX_VALUE {
            return Err(limit());
        }
        self.call(
            ctx,
            Call {
                op: "commit".into(),
                partition: p.clone(),
                group: g.to_string(),
                offset,
                state: bytes_of(state),
                ..Default::default()
            },
        )?;
        Ok(())
    }
}

/// Go's `Mesh.ServeHTTP`.
impl Handler for Mesh {
    fn serve(&self, r: &mut dyn Request) -> Response {
        if r.path() != PEER_PATH {
            return Response::not_found();
        }
        if r.method() != "POST" {
            return Response::new(405);
        }
        let wanted = format!("Bearer {}", self.token);
        if !same_bytes(r.header("Authorization").unwrap_or_default(), wanted.as_bytes()) {
            return Response::new(401);
        }
        let Ok(b) = r.body(MAX_FRAME) else {
            return Response::new(400);
        };
        let Ok(q) = Call::from_json(&b) else {
            return Response::new(400);
        };
        if q.owner != self.node || q.topology != self.topology {
            return Response::new(200).error("peer manifest mismatch", 409);
        }
        let ctx = r.context().until(Instant::now() + PEER_TIME);
        let out = self.execute(&ctx, q).unwrap_or_else(|e| Reply {
            error: PROTOCOL_ERRORS
                .iter()
                .find(|v| is(&e, **v))
                .map_or("storage failure", |v| v.1)
                .to_string(),
            ..Default::default()
        });
        let mut w = Response::new(200);
        w.set("Content-Type", "application/json");
        w.body = out.to_json_line().unwrap_or_default();
        w
    }
}

impl Publisher for Mesh {
    fn publish(&self, ctx: &Context, topic: &str, m: Message) -> Result<Record> {
        Mesh::publish(self, ctx, topic, m)
    }
}

impl Reader for Mesh {
    fn read(&self, ctx: &Context, p: &Partition, offset: i64, wait: bool) -> Result<Record> {
        Mesh::read(self, ctx, p, offset, wait)
    }
}

impl Checkpointer for Mesh {
    fn position(&self, ctx: &Context, p: &Partition, group: &str) -> Result<Position> {
        Mesh::position(self, ctx, p, group)
    }
    fn commit(&self, ctx: &Context, p: &Partition, group: &str, offset: i64, state: Option<&[u8]>) -> Result<()> {
        Mesh::commit(self, ctx, p, group, offset, state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gohttp::{Answered, BodyError};
    use crate::node::Config;
    use std::path::PathBuf;
    use std::sync::Mutex;

    const TOKEN: &str = "0123456789abcdef";

    /// Makes a directory that was not there, so that what is removed at the end is this test's own.
    fn own_scratch(stem: &str) -> PathBuf {
        for number in 0.. {
            let dir = std::env::temp_dir().join(format!("dostoevsky-peers-{stem}-{}-{number}", std::process::id()));
            match std::fs::create_dir(&dir) {
                Ok(()) => return dir,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => panic!("{}: {e}", dir.display()),
            }
        }
        unreachable!()
    }

    fn open(stem: &str, node: &str) -> (Arc<Node>, PathBuf) {
        let mut nodes = Slice::default();
        nodes.set(vec!["a".to_string(), "b".to_string()]);
        let c = Config {
            node: node.into(),
            nodes,
            topics: Some(vec![("words".to_string(), 2)]),
        };
        let dir = own_scratch(stem);
        (Node::open(&dir, &c).unwrap(), dir)
    }

    /// A request as a handler reads it, made of its parts.
    struct Sent {
        method: String,
        path: String,
        headers: Vec<(String, Vec<u8>)>,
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
            ""
        }
        fn header(&self, name: &str) -> Option<&[u8]> {
            self.headers
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_slice())
        }
        fn context(&self) -> Context {
            Context::background()
        }
        fn body(&mut self, limit: usize) -> std::result::Result<Vec<u8>, BodyError> {
            if self.body.len() > limit {
                return Err(BodyError::TooLarge);
            }
            Ok(self.body.clone())
        }
    }

    fn post(to: &Mesh, path: &str, authorization: Option<&str>, body: &[u8]) -> Response {
        to.serve(&mut Sent {
            method: "POST".into(),
            path: path.into(),
            headers: authorization
                .iter()
                .map(|a| ("Authorization".to_string(), a.as_bytes().to_vec()))
                .collect(),
            body: body.to_vec(),
        })
    }

    /// Stands in for the network: a POST is handed to the handler of the mesh it holds, while it holds one.
    #[derive(Default)]
    struct Wire {
        to: Mutex<Option<Arc<Mesh>>>,
        base: String,
    }

    impl Client for Wire {
        fn post(&self, _: &Context, url: &str, headers: &[(&str, &str)], body: &[u8], _: usize) -> Result<Answered> {
            let Some(to) = self.to.lock().unwrap().clone() else {
                return Err(Error::other(format!("Post {url:?}: connection refused")));
            };
            let path = url.strip_prefix(self.base.as_str()).expect("the peer's URL");
            let mut sent = Sent {
                method: "POST".into(),
                path: path.into(),
                headers: headers
                    .iter()
                    .map(|(n, v)| (n.to_string(), v.as_bytes().to_vec()))
                    .collect(),
                body: body.to_vec(),
            };
            let got = to.serve(&mut sent);
            Ok(Answered {
                status: got.status,
                body: got.body,
            })
        }
    }

    /// Go's `TestPeer`.
    #[test]
    fn peer() {
        let (a, dir_a) = open("a", "a");
        let (b, dir_b) = open("b", "b");
        let nowhere: Arc<dyn Client> = Arc::new(Wire::default());
        let peers_of_b = BTreeMap::from([("a".to_string(), "http://localhost".to_string())]);
        let mb = Arc::new(Mesh::new(b.clone(), &peers_of_b, TOKEN, nowhere).unwrap());
        let wire = Arc::new(Wire {
            to: Mutex::new(Some(mb.clone())),
            base: "http://peer-b:1".into(),
        });
        // A slash at the end of a peer's URL is cut.
        let peers_of_a = BTreeMap::from([("b".to_string(), "http://peer-b:1/".to_string())]);
        let ma = Arc::new(Mesh::new(a.clone(), &peers_of_a, TOKEN, wire.clone()).unwrap());

        let key = (0..)
            .map(|i| i.to_string())
            .find(|key| a.read_lock().partition("words", key).unwrap().number == 1)
            .unwrap();
        let msg = Message {
            key: key.clone(),
            value: Some(b"wire".to_vec()),
            id: "stable".into(),
        };
        let part = Partition::new("words", 1);
        let ctx = Context::background();
        assert!(a.publish(&ctx, "words", msg.clone()).unwrap_err().is(Kind::Owner));

        let reading = {
            let (ma, part) = (ma.clone(), part.clone());
            std::thread::spawn(move || ma.read(&Context::with_timeout(Duration::from_secs(2)), &part, 0, true))
        };
        let published = ma.publish(&ctx, "words", msg.clone()).unwrap();
        assert_eq!((published.number, published.offset), (1, 0));
        let read = reading.join().unwrap().unwrap();
        assert_eq!(read.key, key);
        assert_eq!(read.value.get(), Some(&b"wire"[..]));
        assert_eq!(read, b.read(&ctx, &part, 0, false).unwrap());

        ma.commit(&ctx, &part, "group", 0, Some(b"s")).unwrap();
        let pos = ma.position(&ctx, &part, "group").unwrap();
        assert_eq!((pos.next, pos.state.as_deref()), (1, Some(&b"s"[..])));
        assert!(ma.commit(&ctx, &part, "group", 0, None).unwrap_err().is(Kind::Conflict));

        // No token; then another topology.
        assert_eq!(post(&mb, PEER_PATH, None, b"{}").status, 401);
        let other = Call {
            owner: "b".into(),
            topology: "different".into(),
            ..Default::default()
        };
        let refused = post(&mb, PEER_PATH, Some("Bearer 0123456789abcdef"), &other.to_json());
        assert_eq!(
            (refused.status, refused.body.as_slice()),
            (409, &b"peer manifest mismatch\n"[..])
        );

        // The owner cannot be reached: the write is not acknowledged.
        *wire.to.lock().unwrap() = None;
        assert!(ma.publish(&ctx, "words", msg).is_err());

        a.close().unwrap();
        b.close().unwrap();
        for dir in [dir_a, dir_b] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn the_handler_answers_as_go_s() {
        let (b, dir) = open("handler", "b");
        let nowhere: Arc<dyn Client> = Arc::new(Wire::default());
        let peers = BTreeMap::from([("a".to_string(), "http://localhost".to_string())]);
        let mb = Mesh::new(b.clone(), &peers, TOKEN, nowhere).unwrap();
        let bearer = Some("Bearer 0123456789abcdef");

        let lost = post(&mb, "/dostoevsky/v2", bearer, b"{}");
        assert_eq!((lost.status, lost.body.as_slice()), (404, &b"404 page not found\n"[..]));
        let mut get = Sent {
            method: "GET".into(),
            path: PEER_PATH.into(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        assert_eq!(mb.serve(&mut get).status, 405);
        assert_eq!(post(&mb, PEER_PATH, Some("Bearer 0123456789abcdeX"), b"{}").status, 401);
        assert_eq!(post(&mb, PEER_PATH, bearer, b"{").status, 400);
        assert_eq!(post(&mb, PEER_PATH, bearer, br#"{"Offset":"1"}"#).status, 400);
        assert_eq!(post(&mb, PEER_PATH, bearer, &vec![b' '; MAX_FRAME + 1]).status, 400);
        // `null` binds nothing, and no owner is named.
        assert_eq!(post(&mb, PEER_PATH, bearer, b"null").status, 409);

        let call = |q: &Call| {
            let got = post(&mb, PEER_PATH, bearer, &q.to_json());
            assert_eq!(got.status, 200);
            assert_eq!(got.get("Content-Type"), Some("application/json"));
            String::from_utf8(got.body).unwrap()
        };
        let mut q = Call {
            owner: "b".into(),
            topology: mb.topology.clone(),
            ..Default::default()
        };
        assert_eq!(call(&q), "{\"Error\":\"invalid argument\"}\n");
        q.op = "read".into();
        q.partition = Partition::new("words", 1);
        assert_eq!(call(&q), "{\"Error\":\"offset at end of log\"}\n");
        q.partition = Partition::new("words", 0);
        assert_eq!(call(&q), "{\"Error\":\"partition belongs to another node\"}\n");
        q.partition = Partition::new("words", 1);
        q.op = "position".into();
        q.group = "g".into();
        assert_eq!(call(&q), "{\"Position\":{\"Next\":0,\"State\":null}}\n");
        q.op = "commit".into();
        q.offset = 3;
        assert_eq!(call(&q), "{\"Error\":\"checkpoint or message ID conflict\"}\n");
        // A key of another partition than the one named.
        q.op = "publish".into();
        q.key = (0..)
            .map(|i| i.to_string())
            .find(|key| b.read_lock().partition("words", key).unwrap().number == 0)
            .unwrap();
        assert_eq!(call(&q), "{\"Error\":\"invalid argument\"}\n");

        b.close().unwrap();
        q.op = "read".into();
        assert_eq!(call(&q), "{\"Error\":\"node closed\"}\n");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_request_and_a_reply_are_go_s_bytes() {
        let q = Call {
            op: "publish".into(),
            owner: "b".into(),
            topology: "t".into(),
            partition: Partition::new("words", 1),
            key: "<k>".into(),
            value: bytes_of(Some(b"wire")),
            id: "stable".into(),
            ..Default::default()
        };
        let text = concat!(
            r#"{"Op":"publish","Owner":"b","Topology":"t","Topic":"words","Number":1,"Key":"\u003ck\u003e","#,
            r#""Value":"d2lyZQ==","ID":"stable","Offset":0,"Group":"","State":null,"Wait":false}"#
        );
        assert_eq!(String::from_utf8(q.to_json()).unwrap(), text);
        let back = Call::from_json(text.as_bytes()).unwrap();
        assert_eq!((back.key.as_str(), back.value.get()), ("<k>", Some(&b"wire"[..])));
        assert_eq!(back.state.get(), None);
        // A key in another case binds as in Go; one that is unknown is passed over.
        let folded = Call::from_json(br#"{"op":"read","WAIT":true,"offset":7,"more":[1]}"#).unwrap();
        assert_eq!((folded.op.as_str(), folded.wait, folded.offset), ("read", true, 7));
        assert!(Call::from_json(b"[]").is_err());

        assert_eq!(Reply::default().to_json_line().unwrap(), b"{}\n");
        let got = Reply::from_json(
            br#"{"Record":{"Topic":"words","Number":1,"Key":"k","Value":"d2lyZQ==","ID":"","Offset":4,"Time":"2026-12-05T10:00:00.5Z"}}"#,
        )
        .unwrap();
        let record = got.record.clone().unwrap();
        assert_eq!((record.offset, record.value.get()), (4, Some(&b"wire"[..])));
        assert_eq!(
            String::from_utf8(got.to_json_line().unwrap()).unwrap(),
            concat!(
                r#"{"Record":{"Topic":"words","Number":1,"Key":"k","Value":"d2lyZQ==","ID":"","Offset":4,"#,
                r#""Time":"2026-12-05T10:00:00.5Z"}}"#,
                "\n"
            )
        );
        assert!(Reply::from_json(br#"{"Record":null,"Error":"x"}"#)
            .unwrap()
            .record
            .is_none());
    }

    #[test]
    fn a_peer_s_url_is_kept_or_refused_as_in_go() {
        for (given, kept) in [
            ("http://localhost", Some("http://localhost")),
            ("HTTP://Host:8080/", Some("http://Host:8080")),
            ("https://[::1]:8443/base//", Some("https://[::1]:8443/base")),
            ("http://host:", Some("http://host:")),
            ("", None),
            ("localhost:8080", None),
            ("ftp://host", None),
            ("http:///path", None),
            ("http://user@host", None),
            ("http://host/?q=1", None),
            ("http://host/#part", None),
            ("http://host:80a", None),
            ("http://[::1", None),
            // What Go's `parseHost` refuses, and what it takes.
            ("http://a[b", None),
            ("http://[1.2.3.4]", None),
            ("http://[evil]", None),
            ("http://[::1]x", None),
            ("http://[fe80::1%en0]", None),
            ("http://[fe80::1%25]", None),
            ("http://[fe80::1%25en0]:80", Some("http://[fe80::1%25en0]:80")),
            ("http://[fe80::1%25en%200]", Some("http://[fe80::1%25en%200]")),
            // An escape in a zone of a byte that needs none is written without it, as Go writes it.
            ("http://[fe80::1%25%65n0]", Some("http://[fe80::1%25en0]")),
            ("http://[fe80::1%25en%2d0]:81", Some("http://[fe80::1%25en-0]:81")),
            ("http://a%c3%a9", Some("http://a%C3%A9")),
            ("http://[fe80::1%25en%7C0]", None),
            ("http://[::ffff:1.2.3.4]", Some("http://[::ffff:1.2.3.4]")),
            ("http://[::1]:", Some("http://[::1]:")),
            ("http://a:1:2", None),
            ("http://a|b", None),
            ("http://a{b", None),
            ("http://a\\b", None),
            ("http://a%41", None),
            ("http://a%zz", None),
            ("http://a%", None),
            ("http://a%25b", Some("http://a%25b")),
            ("http://a%C3%A9", Some("http://a%C3%A9")),
            ("http://h\u{e9}te", Some("http://h%C3%A9te")),
            ("http://[fe80::1%25%C3%A9]", None),
            ("http://a<b>'c\"", Some("http://a<b>'c\"")),
            ("http://host/a%2Fb", Some("http://host/a%2Fb")),
            ("http://host/a%2", None),
            ("http://host/a%zz", None),
            ("http://host/a%", None),
        ] {
            assert_eq!(peer_url(given).as_deref(), kept, "{given}");
        }
    }

    #[test]
    fn a_mesh_needs_a_token_and_a_url_for_every_other_node() {
        let (a, dir) = open("new", "a");
        let wire = || -> Arc<dyn Client> { Arc::new(Wire::default()) };
        let good = BTreeMap::from([("b".to_string(), "http://b".to_string())]);
        let short = Mesh::new(a.clone(), &good, "0123456789abcde", wire()).unwrap_err();
        assert!(short.is(Kind::Invalid));
        assert_eq!(
            short.message(),
            "invalid argument: node and a token of at least 16 bytes required"
        );
        let none = Mesh::new(a.clone(), &BTreeMap::new(), TOKEN, wire()).unwrap_err();
        assert_eq!(none.message(), "invalid argument: URL for b");
        // A URL for the node itself is not looked at.
        let mut own = good.clone();
        own.insert("a".to_string(), "not a URL".to_string());
        let mesh = Mesh::new(a.clone(), &own, TOKEN, wire()).unwrap();
        assert_eq!(mesh.topology.len(), 64);
        a.close().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
