//! Mirrors `clienthttp/handler.go`. Row 12 of the port.
//!
//! The public binary HTTP API for clients that are not written against the store: publish, read, position and
//! commit under `/dostoevsky/client/v1/`. Go builds it from `net/http`'s router; what that router answers for
//! this handler's four routes is written out here ([`route`]).

use dostoevsky_core::errors::{Error, Kind};
use dostoevsky_core::gohttp::{same_bytes, BodyError, Handler, Request, Response};
use dostoevsky_core::node::{invalid, limit, Context, Message, Partition, Record, MAX_VALUE};
use dostoevsky_core::stream::Store;
use dostoevsky_format::gotime;
use std::time::{Duration, Instant};

/// Go's `Prefix`.
pub const PREFIX: &str = "/dostoevsky/client/v1/";

/// The four routes: the path after the prefix and the method. A route for GET also serves HEAD.
const ROUTES: [(&str, &str); 4] = [
    ("publish", "POST"),
    ("read", "GET"),
    ("position", "GET"),
    ("commit", "POST"),
];

/// The handler for a node or a mesh. The token grants access to the whole store.
pub struct ClientApi {
    store: Box<dyn Store + Send + Sync>,
    /// What an `Authorization` header must be: `Bearer` and the token, which is bytes as Go's string is.
    wanted: Vec<u8>,
}

/// Go's `New`. Go also refuses a store that is nil.
pub fn new(store: Box<dyn Store + Send + Sync>, token: &[u8]) -> Result<ClientApi, Error> {
    if token.len() < 16 {
        return Err(invalid());
    }
    Ok(ClientApi {
        store,
        wanted: [b"Bearer ", token].concat(),
    })
}

/// A query as Go's `url.Values` holds it, each name with its values in the order given. A value is bytes: an
/// escape can make any.
#[derive(Debug, Default, PartialEq, Eq)]
struct Query(Vec<(Vec<u8>, Vec<Vec<u8>>)>);

/// Go's `url.QueryUnescape`.
fn unescape(s: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len());
    let mut at = 0;
    while at < s.len() {
        match s[at] {
            b'%' => {
                let hex = |b: u8| (b as char).to_digit(16);
                let (high, low) = (hex(*s.get(at + 1)?)?, hex(*s.get(at + 2)?)?);
                out.push((high * 16 + low) as u8);
                at += 3;
            }
            b'+' => {
                out.push(b' ');
                at += 1;
            }
            b => {
                out.push(b);
                at += 1;
            }
        }
    }
    Some(out)
}

impl Query {
    /// Go's `url.ParseQuery`, where any error is `None`.
    fn parse(raw: &str) -> Option<Query> {
        let mut q = Query::default();
        let mut failed = false;
        for part in raw.as_bytes().split(|b| *b == b'&') {
            if part.contains(&b';') {
                failed = true;
                continue;
            }
            if part.is_empty() {
                continue;
            }
            let cut = part.iter().position(|b| *b == b'=');
            let (key, value) = match cut {
                Some(at) => (&part[..at], &part[at + 1..]),
                None => (part, &part[part.len()..]),
            };
            let (Some(key), Some(value)) = (unescape(key), unescape(value)) else {
                failed = true;
                continue;
            };
            match q.0.iter_mut().find(|(k, _)| *k == key) {
                Some(held) => held.1.push(value),
                None => q.0.push((key, vec![value])),
            }
        }
        (!failed).then_some(q)
    }

    fn has(&self, k: &str) -> bool {
        self.0.iter().any(|(key, _)| key == k.as_bytes())
    }

    /// Go's `q.Get`: the first value, or nothing.
    fn get(&self, k: &str) -> &[u8] {
        self.0
            .iter()
            .find(|(key, _)| key == k.as_bytes())
            .map_or(&[][..], |(_, values)| values[0].as_slice())
    }

    /// A value the store takes as text. Go's store is given the bytes and refuses a name that is not one of its
    /// names, which text that is not UTF-8 never is.
    fn text(&self, k: &str) -> Result<String, Error> {
        String::from_utf8(self.get(k).to_vec()).map_err(|_| invalid())
    }

    /// Go's `number`: `strconv.ParseInt` in base 10, and not below zero.
    fn number(&self, k: &str) -> Result<i64, Error> {
        let text = self.get(k);
        let digits = text
            .strip_prefix(b"+")
            .or_else(|| text.strip_prefix(b"-"))
            .unwrap_or(text);
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
            return Err(invalid());
        }
        match std::str::from_utf8(text).ok().and_then(|t| t.parse::<i64>().ok()) {
            Some(n) if n >= 0 => Ok(n),
            _ => Err(invalid()),
        }
    }

    /// Go's `partition`.
    fn partition(&self) -> Result<Partition, Error> {
        match self.number("partition") {
            Ok(n) if n <= 65535 => Ok(Partition {
                topic: self.text("topic")?,
                number: n,
            }),
            _ => Err(invalid()),
        }
    }
}

/// Whether an error is a context's deadline, as the core makes it.
fn timed_out(e: &Error) -> bool {
    e.code() == "other" && e.message() == "context deadline exceeded"
}

/// Go's `fail`.
fn fail(w: Response, e: &Error) -> Response {
    let table = [
        (Kind::Invalid, 400, "invalid"),
        (Kind::Owner, 409, "wrong_owner"),
        (Kind::Conflict, 409, "conflict"),
        (Kind::Expired, 410, "expired"),
        // Before the limit, which it also is.
        (Kind::JournalFull, 507, "journal_full"),
        (Kind::Limit, 413, "limit"),
        (Kind::Closed, 503, "closed"),
    ];
    if let Some((_, code, name)) = table.iter().find(|(kind, _, _)| e.is(*kind)) {
        return w.error(name, *code);
    }
    if timed_out(e) {
        return w.error("timeout", 504);
    }
    if e.code() == "other" && e.message() == "context canceled" {
        return w.error("canceled", 408);
    }
    w.error("storage_failure", 500)
}

/// Go's `body`.
fn body(r: &mut dyn Request) -> Result<Vec<u8>, Error> {
    r.body(MAX_VALUE).map_err(|e| match e {
        BodyError::TooLarge => limit(),
        BodyError::Failed => invalid(),
    })
}

/// Go's `receipt`.
fn receipt(w: &mut Response, r: &Record) {
    w.set("Dostoevsky-Partition", r.number.to_string());
    w.set("Dostoevsky-Offset", r.offset.to_string());
}

/// Go's `url.PathEscape`.
fn path_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~$&+=:@".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A path as Go's router writes it into the `Location` of a redirect: `url.URL.EscapedPath` of a path.
fn location_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~$&+,/:;=@".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Go's `cleanPath` of `net/http`: `path.Clean`, with the slash at the end kept.
fn clean_path(p: &str) -> String {
    if p.is_empty() {
        return "/".to_string();
    }
    let rooted = if p.starts_with('/') {
        p.to_string()
    } else {
        format!("/{p}")
    };
    let mut kept: Vec<&str> = Vec::new();
    for part in rooted.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                kept.pop();
            }
            part => kept.push(part),
        }
    }
    let mut clean = format!("/{}", kept.join("/"));
    if rooted.ends_with('/') && clean != "/" {
        clean.push('/');
    }
    clean
}

/// What Go's router does with a request before a handler sees it.
#[derive(Debug, PartialEq, Eq)]
enum Routed {
    /// One of the four, by its place in [`ROUTES`].
    To(usize),
    /// The path is not as the router writes it: it answers with the clean one.
    Moved(String),
    /// The path is a route's and the method is not: the methods the route takes.
    NotAllowed(&'static str),
    NotFound,
}

fn route(method: &str, path: &str) -> Routed {
    let clean = clean_path(path);
    if method != "CONNECT" && clean != path {
        return Routed::Moved(clean);
    }
    let Some(at) = path
        .strip_prefix(PREFIX)
        .and_then(|name| ROUTES.iter().position(|(route, _)| *route == name))
    else {
        return Routed::NotFound;
    };
    match (ROUTES[at].1, method) {
        ("GET", "GET" | "HEAD") | ("POST", "POST") => Routed::To(at),
        ("GET", _) => Routed::NotAllowed("GET, HEAD"),
        _ => Routed::NotAllowed("POST"),
    }
}

impl ClientApi {
    fn publish(&self, mut w: Response, r: &mut dyn Request, q: &Query) -> Response {
        let b = match body(r) {
            Ok(b) => b,
            Err(e) => return fail(w, &e),
        };
        // Go's store is given the key and the ID as bytes. It finds the partition, then refuses what is too
        // long, then refuses text that is not UTF-8.
        let (key, id) = match (q.text("key"), q.text("id")) {
            (Ok(key), Ok(id)) => (key, id),
            _ if q.get("id").len() > 256 || q.get("key").len() > 4096 => return fail(w, &limit()),
            _ => return fail(w, &invalid()),
        };
        let topic = match q.text("topic") {
            Ok(topic) => topic,
            Err(e) => return fail(w, &e),
        };
        let m = Message {
            key,
            value: Some(b),
            id,
        };
        match self.store.publish(&r.context(), &topic, m) {
            Err(e) => fail(w, &e),
            Ok(rec) => {
                receipt(&mut w, &rec);
                w
            }
        }
    }

    fn read(&self, mut w: Response, r: &mut dyn Request, q: &Query) -> Response {
        let p = match q.partition() {
            Ok(p) => p,
            Err(e) => return fail(w, &e),
        };
        let off = match q.number("offset") {
            Ok(off) => off,
            Err(e) => return fail(w, &e),
        };
        let mut ms = 0;
        if q.has("wait_ms") {
            match q.number("wait_ms") {
                Ok(n) if n <= 30000 => ms = n,
                _ => return fail(w, &invalid()),
            }
        }
        let mut ctx: Context = r.context();
        if ms > 0 {
            ctx = ctx.until(Instant::now() + Duration::from_millis(ms as u64));
        }
        match self.store.read(&ctx, &p, off, ms > 0) {
            Err(e) if e.is(Kind::Empty) => {
                w.status = 204;
                w
            }
            Err(e) if ms > 0 && timed_out(&e) && ctx.err().is_err_and(|own| timed_out(&own)) => {
                w.status = 204;
                w
            }
            Err(e) => fail(w, &e),
            Ok(rec) => {
                receipt(&mut w, &rec);
                w.set("Dostoevsky-Key", path_escape(&rec.key));
                w.set("Dostoevsky-ID", path_escape(&rec.id));
                w.set(
                    "Dostoevsky-Time",
                    gotime::format_rfc3339_utc(rec.time).unwrap_or_default(),
                );
                w.body = rec.value.get().unwrap_or_default().to_vec();
                w
            }
        }
    }

    fn position(&self, mut w: Response, r: &mut dyn Request, q: &Query) -> Response {
        let asked = q
            .partition()
            .and_then(|p| Ok((p, q.text("group")?)))
            .and_then(|(p, group)| self.store.position(&r.context(), &p, &group));
        match asked {
            Err(e) => fail(w, &e),
            Ok(pos) => {
                w.set("Dostoevsky-Next", pos.next.to_string());
                w.body = pos.state.unwrap_or_default();
                w
            }
        }
    }

    fn commit(&self, mut w: Response, r: &mut dyn Request, q: &Query) -> Response {
        let p = match q.partition() {
            Ok(p) => p,
            Err(e) => return fail(w, &e),
        };
        let off = match q.number("expected") {
            Ok(off) => off,
            Err(e) => return fail(w, &e),
        };
        let done = body(r).and_then(|state| {
            let group = q.text("group")?;
            self.store.commit(&r.context(), &p, &group, off, Some(&state))
        });
        match done {
            Err(e) => fail(w, &e),
            Ok(()) => {
                w.status = 204;
                w
            }
        }
    }
}

impl Handler for ClientApi {
    fn serve(&self, r: &mut dyn Request) -> Response {
        let mut w = Response::new(200);
        w.set("Cache-Control", "no-store");
        w.set("Content-Type", "application/octet-stream");
        if !same_bytes(r.header("Authorization").unwrap_or_default(), &self.wanted) {
            return w.error("unauthorized", 401);
        }
        if r.path() == format!("{PREFIX}version") {
            if r.method() != "GET" {
                w.set("Allow", "GET");
                return w.error("Method Not Allowed", 405);
            }
            let commit = option_env!("DOST_RELEASE_COMMIT")
                .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
                .unwrap_or("unknown");
            w.set("Content-Type", "application/json");
            w.body = format!(
                "{{\"version\":\"{}\",\"commit\":\"{}\"}}\n",
                env!("CARGO_PKG_VERSION"),
                commit
            )
            .into_bytes();
            return w;
        }
        let Some(q) = Query::parse(r.raw_query()) else {
            return fail(w, &invalid());
        };
        if q.0.iter().any(|(_, values)| values.len() != 1) {
            return fail(w, &invalid());
        }
        // Go's router refuses the star itself, with no words, and tells a caller of HTTP/1.1 that the
        // connection ends.
        if r.path() == "*" {
            if r.at_least_1_1() {
                w.set("Connection", "close");
            }
            w.status = 400;
            return w;
        }
        match route(r.method(), r.path()) {
            Routed::To(0) => self.publish(w, r, &q),
            Routed::To(1) => self.read(w, r, &q),
            Routed::To(2) => self.position(w, r, &q),
            Routed::To(_) => self.commit(w, r, &q),
            Routed::Moved(to) => {
                // Go's redirect writes a body only where no content type is set, and here one is.
                let query = r.raw_query();
                let sep = if query.is_empty() { "" } else { "?" };
                w.set("Location", format!("{}{sep}{query}", location_escape(&to)));
                w.status = 307;
                w
            }
            Routed::NotAllowed(methods) => {
                w.set("Allow", methods);
                w.error("Method Not Allowed", 405)
            }
            Routed::NotFound => w.error("404 page not found", 404),
        }
    }
}

#[cfg(test)]
#[path = "clienthttp_tests.rs"]
mod tests;
