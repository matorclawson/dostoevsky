//! Drives the workflow store with the protocol of the workflow contract cases (`contracts/v1/workflows`): one JSON
//! object per line in, one per line out. Row A of dostoevsky-workflows. It speaks the operations the store has; any
//! other operation is answered with the error code `other` and the message `not implemented`, so a case that needs
//! one fails plainly and is not skipped.

use dostoevsky_core::errors::{Error, Kind};
use dostoevsky_format::base64;
use dostoevsky_format::gojson::{self, Value};
use dostoevsky_workflow::store::{Description, Step, Store};
use std::io::{BufRead, Write};
use std::path::PathBuf;

/// A failed request: the code the cases compare, and free text.
struct Failure {
    code: &'static str,
    message: String,
}

fn fail(code: &'static str, message: impl Into<String>) -> Failure {
    Failure {
        code,
        message: message.into(),
    }
}

fn not_implemented(op: &str) -> Failure {
    fail("other", format!("not implemented: {op}"))
}

fn code_of(e: &Error) -> &'static str {
    if e.is(Kind::Missing) {
        "missing"
    } else if e.is(Kind::StartConflict) {
        "start_conflict"
    } else if e.is(Kind::Exists) {
        "exists"
    } else if e.is(Kind::Stale) {
        "stale"
    } else if e.is(Kind::Invalid) || e.is(Kind::Limit) {
        "invalid"
    } else if e.is(Kind::Closed) {
        "not_open"
    } else if e.is(Kind::Conflict) {
        "signal_conflict"
    } else if e.to_string().contains("run closed") {
        "run_closed"
    } else {
        "other"
    }
}

impl From<Error> for Failure {
    fn from(e: Error) -> Failure {
        fail(code_of(&e), e.to_string())
    }
}

type Members = [(String, Value)];

fn field<'a>(o: &'a Members, key: &str) -> Option<&'a Value> {
    o.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn text<'a>(o: &'a Members, key: &str) -> &'a str {
    match field(o, key) {
        Some(Value::String(s)) => s,
        _ => "",
    }
}

fn number(o: &Members, key: &str) -> i64 {
    match field(o, key) {
        Some(Value::Number(n)) => n.parse().unwrap_or(0),
        _ => 0,
    }
}

fn numbers(o: &Members, key: &str) -> Vec<i64> {
    match field(o, key) {
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| match v {
                Value::Number(n) => n.parse().unwrap_or(0),
                _ => 0,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// A base64 field: `None` when it is missing or null.
fn bytes_of(o: &Members, key: &str) -> Result<Option<Vec<u8>>, Failure> {
    match field(o, key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => base64::decode(s)
            .map(Some)
            .ok_or_else(|| fail("other", format!("{key} is not base64"))),
        Some(_) => Err(fail("other", format!("{key} is not a string"))),
    }
}

fn attrs_of(o: &Members) -> Result<Vec<(String, String)>, Failure> {
    match field(o, "attrs") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Object(members)) => members
            .iter()
            .map(|(k, v)| match v {
                Value::String(s) => Ok((k.clone(), s.clone())),
                _ => Err(fail("other", "an attribute value is not a string")),
            })
            .collect(),
        Some(_) => Err(fail("other", "attrs is not an object")),
    }
}

/// The labels a switch step goes on to, by the value of its field; entries that are not strings are left out.
fn cases(m: &Members) -> std::collections::BTreeMap<String, String> {
    match field(m, "cases") {
        Some(Value::Object(items)) => items
            .iter()
            .filter_map(|(k, v)| match v {
                Value::String(s) => Some((k.clone(), s.clone())),
                _ => None,
            })
            .collect(),
        _ => Default::default(),
    }
}

fn steps_of(o: &Members) -> Result<Vec<Step>, Failure> {
    let Some(Value::Array(items)) = field(o, "steps") else {
        return Ok(Vec::new());
    };
    let mut steps = Vec::new();
    for item in items {
        let Value::Object(m) = item else {
            return Err(fail("other", "a step is not an object"));
        };
        // Only the fields the store has: anything else (children) is not implemented.
        if let Some((k, _)) = m.iter().find(|(k, _)| {
            !matches!(
                k.as_str(),
                "kind"
                    | "name"
                    | "attempts"
                    | "backoff_ms"
                    | "millis"
                    | "retry_delays_ms"
                    | "label"
                    | "next"
                    | "field"
                    | "cases"
                    | "default"
            )
        }) {
            return Err(not_implemented(&format!("step field {k}")));
        }
        steps.push(Step {
            kind: text(m, "kind").to_string(),
            name: text(m, "name").to_string(),
            attempts: number(m, "attempts"),
            backoff_millis: number(m, "backoff_ms"),
            millis: number(m, "millis"),
            retry_delays: numbers(m, "retry_delays_ms"),
            label: text(m, "label").to_string(),
            next: text(m, "next").to_string(),
            field: text(m, "field").to_string(),
            cases: cases(m),
            default_target: text(m, "default").to_string(),
        });
    }
    Ok(steps)
}

fn object(members: Vec<(&str, Value)>) -> Value {
    Value::map(members.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn describe_value(d: Description) -> Value {
    object(vec![
        ("id", Value::text(d.id)),
        ("name", Value::text(d.name)),
        ("queue", Value::text(d.queue)),
        ("state", Value::text(d.state)),
        ("version", Value::int(d.version)),
        ("step", Value::int(d.step)),
        ("attempt", Value::int(d.attempt)),
        ("due", Value::text(d.due_millis.to_string())),
        ("value", Value::bytes(Some(&d.value))),
        (
            "attrs",
            Value::map(d.attributes.into_iter().map(|(k, v)| (k, Value::text(v))).collect()),
        ),
    ])
}

#[derive(Default)]
struct Driver {
    store: Option<Store>,
}

impl Driver {
    fn store(&self) -> Result<&Store, Failure> {
        self.store.as_ref().ok_or_else(|| fail("not_open", "no store is open"))
    }

    /// The directory of a store: the path the runner gives, with a suffix, for the Go engine's SQLite file is a file.
    fn directory(db: &str) -> PathBuf {
        PathBuf::from(format!("{db}.workflow"))
    }

    fn run(&mut self, q: &Members) -> Result<Option<Value>, Failure> {
        let op = text(q, "op").to_string();
        match op.as_str() {
            "open" => {
                if self.store.is_some() || text(q, "db").is_empty() {
                    return Err(fail("other", "open needs db and no open store"));
                }
                let dir = Self::directory(text(q, "db"));
                std::fs::create_dir_all(&dir).map_err(|e| fail("other", e.to_string()))?;
                self.store = Some(Store::open(&dir)?);
                Ok(None)
            }
            "close" => {
                if let Some(s) = self.store.take() {
                    s.close()?;
                }
                Ok(None)
            }
            "register" => {
                self.store()?
                    .register(text(q, "name"), number(q, "version"), &steps_of(q)?)?;
                Ok(None)
            }
            "start" | "start_once" => {
                let input = bytes_of(q, "input")?.unwrap_or_default();
                let store = self.store()?;
                let (run, name, version, queue) =
                    (text(q, "run"), text(q, "name"), number(q, "version"), text(q, "queue"));
                let attrs = attrs_of(q)?;
                let started = if op == "start" {
                    store.start(run, name, version, queue, &input, &attrs).map(|()| true)
                } else {
                    store.start_once(run, name, version, queue, &input, &attrs)
                };
                // The store refuses an unregistered definition as invalid, like any bad argument; the cases tell them apart.
                let created = match started {
                    Ok(created) => created,
                    Err(e) => {
                        if e.is(Kind::Invalid) && !store.has_definition(name, version)? {
                            return Err(fail("unknown_definition", e.to_string()));
                        }
                        return Err(e.into());
                    }
                };
                if op == "start" {
                    Ok(None)
                } else {
                    Ok(Some(object(vec![("created", Value::Bool(created))])))
                }
            }
            "poll" => {
                let task = match self.store()?.poll(text(q, "queue"), number(q, "lease_ms"))? {
                    None => Value::Null,
                    Some(t) => object(vec![
                        ("run", Value::text(t.run)),
                        ("activity", Value::text(t.activity)),
                        ("token", Value::text(t.token)),
                        ("step", Value::int(t.step)),
                        ("attempt", Value::int(t.attempt)),
                        ("input", Value::bytes(Some(&t.input))),
                    ]),
                };
                Ok(Some(object(vec![("task", task)])))
            }
            "finish" => {
                let value = bytes_of(q, "value")?;
                let failure = bytes_of(q, "failure")?.unwrap_or_default();
                self.store()?
                    .finish(text(q, "run"), text(q, "token"), value.as_deref(), &failure)?;
                Ok(None)
            }
            "fail_permanent" => {
                let failure = bytes_of(q, "failure")?.unwrap_or_default();
                self.store()?
                    .fail_permanent(text(q, "run"), text(q, "token"), &failure)?;
                Ok(None)
            }
            "cancel" => {
                self.store()?.cancel(text(q, "run"))?;
                Ok(None)
            }
            "heartbeat" => {
                self.store()?
                    .heartbeat(text(q, "run"), text(q, "token"), number(q, "lease_ms"))?;
                Ok(None)
            }
            "signal" => {
                let value = bytes_of(q, "value")?.unwrap_or_default();
                self.store()?
                    .signal_key(text(q, "run"), text(q, "key"), text(q, "name"), &value)?;
                Ok(None)
            }
            "attributes" => {
                self.store()?.set_attributes(text(q, "run"), &attrs_of(q)?)?;
                Ok(None)
            }
            "describe" => Ok(Some(describe_value(self.store()?.describe(text(q, "run"))?))),
            "history" => {
                let events = self
                    .store()?
                    .history(text(q, "run"), number(q, "after"), number(q, "limit"))?;
                let list = events
                    .into_iter()
                    .map(|e| {
                        object(vec![
                            ("sequence", Value::int(e.sequence)),
                            ("time", Value::text(e.time_millis.to_string())),
                            ("kind", Value::text(e.kind)),
                            ("step", Value::int(e.step)),
                            ("data", Value::bytes(Some(&e.data))),
                        ])
                    })
                    .collect();
                Ok(Some(object(vec![("events", Value::Array(list))])))
            }
            "list" => {
                let runs = self
                    .store()?
                    .list(text(q, "state"), text(q, "after_id"), number(q, "limit"))?;
                Ok(Some(object(vec![(
                    "runs",
                    Value::Array(runs.into_iter().map(Value::text).collect()),
                )])))
            }
            "find" => {
                let runs = self.store()?.find_in_state(
                    Some((text(q, "key"), text(q, "equal"))),
                    text(q, "state"),
                    text(q, "after_id"),
                    number(q, "limit"),
                )?;
                Ok(Some(object(vec![(
                    "runs",
                    Value::Array(runs.into_iter().map(Value::text).collect()),
                )])))
            }
            "next_due" => {
                let due = match self.store()?.next_due(text(q, "queue"))? {
                    Some(d) => Value::text(d.to_string()),
                    None => Value::Null,
                };
                Ok(Some(object(vec![("due", due)])))
            }
            other => Err(not_implemented(other)),
        }
    }
}

fn reply(outcome: Result<Option<Value>, Failure>) -> Vec<u8> {
    let value = match outcome {
        Ok(result) => object(vec![
            ("ok", Value::Bool(true)),
            ("result", result.unwrap_or(Value::Null)),
        ]),
        Err(f) => object(vec![
            ("ok", Value::Bool(false)),
            ("error", Value::text(f.code)),
            ("message", Value::text(f.message)),
        ]),
    };
    gojson::encode_line(&value)
}

/// Serves requests until end of input, then closes what is open. A line that is not a JSON object ends the driver
/// with an error, as the contract's reference driver does.
pub fn serve(input: &mut impl BufRead, output: &mut impl Write) -> Result<(), String> {
    let mut driver = Driver::default();
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        let parsed = gojson::parse(line.as_bytes()).map_err(|e| e.to_string())?;
        let Value::Object(members) = &parsed else {
            return Err("a request is not an object".into());
        };
        let out = reply(driver.run(members));
        output
            .write_all(&out)
            .and_then(|_| output.flush())
            .map_err(|e| e.to_string())?;
    }
    if let Some(s) = driver.store.take() {
        s.close().map_err(|e| e.to_string())?;
    }
    Ok(())
}
