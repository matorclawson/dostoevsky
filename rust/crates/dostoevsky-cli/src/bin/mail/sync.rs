//! `mem mail-sync`: copies one mailbox's export into the store. It opens no network connection and holds no
//! token: the caller's mailbox client does both.
use super::{report, Failure};
use dostoevsky_core::node::Node;
use dostoevsky_format::gojson::{encode_line, parse, Value};
use dostoevsky_format::sha256;
use dostoevsky_memory as memory;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

const MAX_RECORD: usize = 1_000_000;
const MAX_POST_ID: usize = 50;
const PAGE: &str = "200";
/// The store stays locked while the client runs, so one call is bounded in time and in what it may print.
pub(super) const CLIENT_TIMEOUT_MS: u64 = 60_000;
const MAX_PAGE: u64 = 32 * 1024 * 1024;
const MAX_STDERR: u64 = 64 * 1024;

#[derive(Clone, Copy)]
pub(super) struct Client<'a> {
    pub(super) program: &'a Path,
    pub(super) timeout: Duration,
}

fn failed(message: impl Into<String>) -> Failure {
    (3, message.into())
}

fn member<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    match value {
        // As in Go, the last of duplicate members counts.
        Value::Object(members) => members.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v),
        _ => None,
    }
}

fn string<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    match member(value, name)? {
        Value::String(s) => Some(s),
        _ => None,
    }
}

fn position(text: &str) -> Option<u64> {
    text.parse().ok().filter(|n: &u64| *n > 0 && n.to_string() == text)
}

/// The state of the agent's own copy, if the record has one.
fn own_state(copies: &Value, agent: &str) -> Option<String> {
    let Value::Array(copies) = copies else { return None };
    copies
        .iter()
        .find(|copy| string(copy, "recipient") == Some(agent))
        .and_then(|copy| string(copy, "state"))
        .map(str::to_owned)
}

struct Item {
    value: Value,
    post_id: String,
    position: u64,
    state: Option<String>,
}

/// One exported message. `None` when it is malformed or belongs to another mailbox.
fn item(value: Value, agent: &str) -> Option<Item> {
    // The mail server sends null for an empty one of these.
    for name in ["subject", "conversation_id", "in_reply_to", "attachment_digest"] {
        if !matches!(member(&value, name)?, Value::Null | Value::String(_)) {
            return None;
        }
    }
    string(&value, "created_at")?;
    // A whole number of bytes: no sign, fraction or exponent.
    if !matches!(member(&value, "body_bytes")?, Value::Number(n) if n.parse::<u64>().is_ok()) {
        return None;
    }
    string(&value, "body")?;
    let post_id = string(&value, "post_id").filter(|s| !s.is_empty())?.to_owned();
    let from = string(&value, "from")?;
    let position = position(string(&value, "position")?)?;
    let Value::Array(copies) = member(&value, "recipients")? else {
        return None;
    };
    if copies
        .iter()
        .any(|c| string(c, "recipient").is_none() || string(c, "state").is_none())
    {
        return None;
    }
    if from != agent && !copies.iter().any(|c| string(c, "recipient") == Some(agent)) {
        return None;
    }
    let state = own_state(member(&value, "recipients")?, agent);
    Some(Item {
        value,
        post_id,
        position,
        state,
    })
}

struct Page {
    items: Vec<Item>,
    next: Option<u64>,
}

enum Fetch {
    Page(Page),
    InvalidCursor,
}

/// The whole page is checked before any of it is used.
fn page(bytes: &[u8], agent: &str) -> Option<Page> {
    let mut value = parse(bytes).ok()?;
    let next = match member(&value, "next")? {
        Value::Null => None,
        Value::String(s) => Some(position(s)?),
        _ => return None,
    };
    // `Value` has its own `Drop`, so the rows are taken out through a mutable borrow.
    let Value::Object(members) = &mut value else {
        return None;
    };
    let Value::Array(rows) = &mut members.iter_mut().rev().find(|(k, _)| k == "items")?.1 else {
        return None;
    };
    let rows = std::mem::take(rows);
    let items = rows.into_iter().map(|v| item(v, agent)).collect::<Option<_>>()?;
    Some(Page { items, next })
}

fn invalid_cursor(stderr: &[u8]) -> bool {
    stderr
        .strip_prefix(b"HTTP 400:")
        .and_then(|rest| parse(rest.trim_ascii()).ok())
        .is_some_and(|v| string(&v, "code") == Some("invalid_cursor"))
}

/// Reads at most `cap` bytes plus one, which shows that there was more. With `drain` the rest is read and
/// dropped, so that the writer is not blocked.
fn collect(mut pipe: impl Read + Send + 'static, cap: u64, drain: bool) -> mpsc::Receiver<io::Result<Vec<u8>>> {
    let (send, receive) = mpsc::channel();
    // Not joined: a process the client started may hold the pipe open after the client has been stopped.
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = (&mut pipe).take(cap + 1).read_to_end(&mut bytes).and_then(|_| {
            if drain {
                io::copy(&mut pipe, &mut io::sink())?;
            }
            Ok(bytes)
        });
        let _ = send.send(result);
    });
    receive
}

/// One client call, stopped when it takes too long or prints too much.
fn call(mut command: Command, timeout: Duration) -> Result<(ExitStatus, Vec<u8>, Vec<u8>), Failure> {
    let broken = |e: io::Error| failed(format!("mail client: {e}"));
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(broken)?;
    let start = Instant::now();
    let stdout = collect(child.stdout.take().expect("piped"), MAX_PAGE, false);
    let stderr = collect(child.stderr.take().expect("piped"), MAX_STDERR, true);
    let result = (|| {
        let late = |_| failed("mail client: timed out");
        let left = || timeout.saturating_sub(start.elapsed());
        let out = stdout.recv_timeout(left()).map_err(late)?.map_err(broken)?;
        if out.len() as u64 > MAX_PAGE {
            return Err(failed("mail client: the page is too large"));
        }
        let err = stderr.recv_timeout(left()).map_err(late)?.map_err(broken)?;
        loop {
            if let Some(status) = child.try_wait().map_err(broken)? {
                return Ok((status, out, err));
            }
            if left().is_zero() {
                return Err(failed("mail client: timed out"));
            }
            thread::sleep(Duration::from_millis(5));
        }
    })();
    if result.is_err() {
        // Both fail only when the client has already gone.
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn fetch(client: Client<'_>, agent: &str, cursor: Option<u64>, limit: &str) -> Result<Fetch, Failure> {
    let mut command = Command::new(client.program);
    command.arg("export");
    if let Some(cursor) = cursor {
        command.arg(cursor.to_string());
    }
    command.args(["--limit", limit]);
    let (status, stdout, stderr) = call(command, client.timeout)?;
    if status.success() {
        let page = page(&stdout, agent)
            .ok_or_else(|| failed("mail client: unreadable page, or a message of another mailbox"))?;
        // Checked here, before any caller stores a row: forward reads and re-reads alike.
        if page.next.zip(cursor).is_some_and(|(next, c)| next <= c) {
            return Err(failed("mail client: the cursor did not advance"));
        }
        return Ok(Fetch::Page(page));
    }
    if cursor.is_some() && invalid_cursor(&stderr) {
        return Ok(Fetch::InvalidCursor);
    }
    // The client's own words may carry mail content, so only its status is repeated.
    Err(failed(format!("mail client failed: {status}")))
}

/// Sets the agent's own copy to `lost`. False when the record has no such copy.
fn mark_lost(record: &mut Value, agent: &str) -> bool {
    let Value::Object(fields) = record else { return false };
    let Some((_, Value::Array(copies))) = fields.iter_mut().find(|(name, _)| name == "copies") else {
        return false;
    };
    let Some(Value::Object(copy)) = copies
        .iter_mut()
        .find(|c| matches!(c, Value::Object(f) if f.iter().any(|(n, v)| n == "recipient" && *v == Value::text(agent))))
    else {
        return false;
    };
    match copy.iter_mut().find(|(name, _)| name == "state") {
        Some((_, state)) => {
            *state = Value::text("lost");
            true
        }
        None => false,
    }
}

/// What the store holds as the current version of one message.
struct Known {
    /// The current version's ID, which names its record.
    id: String,
    post_id: String,
    position: u64,
    order: u64,
    state: Option<String>,
}

fn open_state(state: Option<&str>) -> bool {
    matches!(state, Some("pending" | "accepted" | "deferred"))
}

fn stored(node: &Node, agent: &str) -> Result<BTreeMap<String, Known>, Failure> {
    let prefix = format!("mail/{agent}/");
    let view = memory::catalog_view(node, None, |path, bytes| {
        if !path.starts_with(&prefix) {
            return None;
        }
        let record = parse(bytes).ok()?;
        Some((
            string(&record, "post_id")?.to_owned(),
            position(string(&record, "position")?)?,
            own_state(member(&record, "copies")?, agent),
        ))
    })
    .map_err(report)?;
    let mut known = BTreeMap::new();
    for (key, mut candidates) in view.streams {
        if !key.starts_with(&prefix) {
            continue;
        }
        let (version, record) = candidates.pop().expect("a stream has a version");
        let (post_id, position, state) = record.ok_or_else(|| (4, format!("unreadable mail record {}", version.id)))?;
        known.insert(
            key,
            Known {
                id: version.id.clone(),
                post_id,
                position,
                order: version.order,
                state,
            },
        );
    }
    Ok(known)
}

/// The record file, or `None` when it is too large even without its body.
fn record(item: &Item, agent: &str) -> Option<Vec<u8>> {
    let get = |name: &str| member(&item.value, name).expect("checked by item()").clone();
    let body = string(&item.value, "body").expect("checked by item()");
    let build = |truncated: bool| {
        let mut fields = vec![
            ("post_id".to_owned(), get("post_id")),
            ("mailbox".to_owned(), Value::text(agent)),
        ];
        for name in [
            "from",
            "created_at",
            "position",
            "subject",
            "conversation_id",
            "in_reply_to",
        ] {
            fields.push((name.to_owned(), get(name)));
        }
        if truncated {
            fields.push(("body_truncated".to_owned(), Value::Bool(true)));
        } else {
            fields.push(("body".to_owned(), get("body")));
        }
        fields.push(("body_bytes".to_owned(), get("body_bytes")));
        fields.push((
            "body_sha256".to_owned(),
            Value::text(sha256::hex(&sha256::digest(body.as_bytes()))),
        ));
        fields.push(("attachment_digest".to_owned(), get("attachment_digest")));
        fields.push(("copies".to_owned(), get("recipients")));
        encode_line(&Value::Object(fields))
    };
    let whole = build(false);
    if whole.len() <= MAX_RECORD {
        return Some(whole);
    }
    Some(build(true)).filter(|bytes| bytes.len() <= MAX_RECORD)
}

struct Pass<'a> {
    node: &'a Arc<Node>,
    agent: &'a str,
    known: BTreeMap<String, Known>,
    written: u64,
    unchanged: u64,
    refused: BTreeSet<(String, &'static str)>,
}

impl Pass<'_> {
    fn refuse(&mut self, post_id: &str, reason: &'static str) {
        self.refused
            .insert((sha256::hex(&sha256::digest(post_id.as_bytes())), reason));
    }

    /// Stores a first version, or a new one when the agent's own state differs or the message has another
    /// position (a restored mail store issues positions again).
    fn store(&mut self, item: &Item) -> Result<(), Failure> {
        if item.post_id.len() > MAX_POST_ID {
            self.refuse(&item.post_id, "post-id-too-long");
            return Ok(());
        }
        let hex: String = item.post_id.bytes().map(|b| format!("{b:02x}")).collect();
        let key = format!("mail/{}/{hex}", self.agent);
        let order = match self.known.get(&key) {
            Some(known) if known.state == item.state && known.position == item.position => {
                self.unchanged += 1;
                return Ok(());
            }
            Some(known) => known.order + 1,
            None => 1,
        };
        let Some(bytes) = record(item, self.agent) else {
            self.refuse(&item.post_id, "too-large");
            return Ok(());
        };
        let digest = sha256::hex(&sha256::digest(&bytes));
        let id = format!("{key}/rev/{digest}");
        memory::PreparedPut::from_bytes(&id, &digest, &bytes, order, &format!("{key}.json"))
            .and_then(|revision| revision.publish(self.node))
            .map_err(report)?;
        self.known.insert(
            key,
            Known {
                id: id.clone(),
                post_id: item.post_id.clone(),
                position: item.position,
                order,
                state: item.state.clone(),
            },
        );
        self.written += 1;
        Ok(())
    }

    /// Writes a new version of a stored message whose own copy is `lost`, all else unchanged.
    fn close(&mut self, key: &str) -> Result<(), Failure> {
        let known = &self.known[key];
        let corrupt = || (4, format!("unreadable mail record {}", known.id));
        let (_, bytes) = memory::get(self.node, &format!("{}/{}", known.id, known.order))
            .map_err(report)?
            .ok_or_else(corrupt)?;
        let mut value = parse(&bytes).map_err(|_| corrupt())?;
        if !mark_lost(&mut value, self.agent) {
            return Err(corrupt());
        }
        let bytes = encode_line(&value);
        let order = known.order + 1;
        let digest = sha256::hex(&sha256::digest(&bytes));
        let id = format!("{key}/rev/{digest}");
        memory::PreparedPut::from_bytes(&id, &digest, &bytes, order, &format!("{key}.json"))
            .and_then(|revision| revision.publish(self.node))
            .map_err(report)?;
        let known = self.known.get_mut(key).expect("known above");
        known.id = id;
        known.order = order;
        known.state = Some("lost".to_owned());
        self.written += 1;
        Ok(())
    }

    /// Reads new mail. Resuming at the highest stored position P, the first call is after P - 1 so that it can
    /// show that P still holds a stored message: a restored mail store issues positions again.
    fn forward(&mut self, client: Client<'_>, from_start: bool) -> Result<(), Failure> {
        let highest = self.known.values().map(|k| k.position).max().filter(|_| !from_start);
        let mut anchor = highest.filter(|p| *p > 1);
        let mut cursor = anchor.map(|p| p - 1);
        loop {
            let fetched = fetch(client, self.agent, cursor, PAGE)?;
            let page = match fetched {
                Fetch::Page(page) => page,
                // Only the stored cursor may be stale; one the client has just given may not.
                Fetch::InvalidCursor if anchor.is_some() => {
                    (anchor, cursor) = (None, None);
                    continue;
                }
                Fetch::InvalidCursor => return Err(failed("mail client refused its own cursor")),
            };
            if let Some(p) = anchor {
                let holds = page.items.first().is_some_and(|first| {
                    first.position == p
                        && self
                            .known
                            .values()
                            .any(|k| k.position == p && k.post_id == first.post_id)
                });
                if !holds {
                    (anchor, cursor) = (None, None);
                    continue;
                }
            }
            for item in &page.items {
                self.store(item)?;
            }
            let Some(next) = page.next else { return Ok(()) };
            // A later cursor comes from the client, so it is not checked against the store.
            anchor = None;
            cursor = Some(next);
        }
    }

    /// Reads one open message again. True when the position no longer answers with that message.
    fn reread(&mut self, client: Client<'_>, post_id: &str, at: u64) -> Result<bool, Failure> {
        let before = Some(at - 1).filter(|p| *p > 0);
        let Fetch::Page(page) = fetch(client, self.agent, before, "1")? else {
            return Ok(true);
        };
        match page.items.first() {
            Some(item) if item.position == at && item.post_id == post_id => {
                self.store(item)?;
                Ok(false)
            }
            _ => Ok(true),
        }
    }
}

/// Returns the report line and the exit status.
pub(super) fn run(
    node: &Arc<Node>,
    agent: &str,
    client: Client<'_>,
    from_start: bool,
    close_lost: &[&str],
) -> Result<(Vec<u8>, u8), Failure> {
    let known = stored(node, agent)?;
    // The open set comes from the store as it was before this run read anything.
    let open: Vec<_> = known
        .iter()
        .filter(|(_, k)| open_state(k.state.as_deref()))
        .map(|(key, _)| key.clone())
        .collect();
    let mut sync = Pass {
        node,
        agent,
        known,
        written: 0,
        unchanged: 0,
        refused: BTreeSet::new(),
    };
    sync.forward(client, from_start)?;
    let mut lost = Vec::new();
    for key in open {
        // The position as it is now: the read above may have found the message at another one.
        let (post_id, at) = (sync.known[&key].post_id.clone(), sync.known[&key].position);
        if sync.reread(client, &post_id, at)? {
            lost.push((key, post_id));
        }
    }
    // Only a message that did not answer in this run, is still open after this run's own reads, and is asked for
    // by its hash. A message that the forward read has just found resolved keeps that state.
    let mut mismatch = false;
    let mut closed = Vec::new();
    for (key, post_id) in lost {
        let hash = sha256::hex(&sha256::digest(post_id.as_bytes()));
        if close_lost.contains(&hash.as_str()) && open_state(sync.known[&key].state.as_deref()) {
            sync.close(&key)?;
            closed.push(hash);
        } else {
            sync.refuse(&post_id, "reread-mismatch");
            mismatch = true;
        }
    }
    for hash in close_lost.iter().filter(|h| !closed.iter().any(|c| c == **h)) {
        sync.refused.insert(((*hash).to_owned(), "close-lost-not-lost"));
    }
    let status = if mismatch {
        3
    } else if sync.refused.is_empty() {
        0
    } else {
        2
    };
    let refused = sync
        .refused
        .into_iter()
        .map(|(hash, reason)| {
            Value::Object(vec![
                ("post_id_sha256".into(), Value::text(hash)),
                ("reason".into(), Value::text(reason)),
            ])
        })
        .collect();
    let mut fields = vec![
        ("written".into(), Value::Number(sync.written.to_string())),
        ("unchanged".into(), Value::Number(sync.unchanged.to_string())),
        ("refused".into(), Value::Array(refused)),
    ];
    if !close_lost.is_empty() {
        fields.push((
            "closed".into(),
            Value::Array(closed.into_iter().map(Value::text).collect()),
        ));
    }
    let report = Value::Object(fields);
    Ok((encode_line(&report), status))
}
