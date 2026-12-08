//! Mirrors `workflow/store.go`: durable, sequential activity workflows in a dedicated segmented directory. `open`
//! starts the owner and `close` releases it. Row 10 of the port.
//!
//! Every change is a transition: one JSON object appended to the workflow log. The state in memory is what the
//! transitions give when they are applied in order, at opening from the log and afterwards as they are made. One
//! thread owns the state. Callers hand it commands; it takes the commands that are already waiting as a group,
//! applies them, appends what they staged as one write, and only then answers them. A failed write stops the
//! store: every later command gets that failure, and what the log holds is decided when it is next opened.

use dostoevsky_core::batch::Limits;
use dostoevsky_core::entry::Record;
use dostoevsky_core::errors::{Error, Kind, Result};
use dostoevsky_core::node::{closed, conflict, invalid, limit, Context, Message, Partition};
use dostoevsky_core::publish_batch::Publication;
use dostoevsky_core::seam;
use dostoevsky_core::workflow_log::WorkflowLog;
use dostoevsky_format::gobind::{
    field_of, members_of_value, set_bytes, set_int, set_int_of, set_list_at, set_map_at, set_string, wrong, Decoded,
    Slice,
};
use dostoevsky_format::gojson::{self, Value, WriteOptions};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::Path;
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};

const TOPIC: &str = "transitions";
/// The most bytes a transition, an input, a result, a failure or a run's attributes may have.
const TRANSITION_LIMIT: usize = 256 << 10;
/// The longest lease, in milliseconds: what Go's `time.Duration`, a count of nanoseconds, can hold.
pub const MAX_LEASE_MILLIS: i64 = i64::MAX / 1_000_000;
/// How many commands may wait for the owner. Go's channel of 16.
const WAITING: usize = 16;
/// How many commands the owner takes as one group.
const GROUP: usize = 32;

/// Go's `ErrStartConflict`.
pub fn start_conflict() -> Error {
    Error::new(Kind::StartConflict, "run is bound to another start request")
}

/// Go's `ErrStale`.
pub fn stale() -> Error {
    Error::new(Kind::Stale, "stale activity lease")
}

/// Go's `ErrMissing`.
pub fn missing() -> Error {
    Error::new(Kind::Missing, "run does not exist")
}

/// One step of a definition: an activity a worker performs, or a signal the run waits for. Go's `Step`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Step {
    pub kind: String,
    pub name: String,
    pub attempts: i64,
    pub backoff_millis: i64,
    /// How long a timer step waits; 0 for the other kinds. Written to the log only when it is not 0.
    pub millis: i64,
    /// The delay before each retry of an activity step, one fewer than its attempts; empty for a fixed backoff.
    /// Written to the log only when it is not empty.
    pub retry_delays: Vec<i64>,
    /// A name a step can be gone on to by; empty for none. Written to the log only when set.
    pub label: String,
    /// The label an activity, signal or timer step goes on to; empty for the next step. Written only when set.
    pub next: String,
    /// The field of the run's value a switch step reads; empty for the other kinds. Written only when set.
    pub field: String,
    /// The label a switch goes on to for each value of its field. Written only when not empty.
    pub cases: BTreeMap<String, String>,
    /// The label a switch goes on to when no case matches. Written only when set.
    pub default_target: String,
}

/// Go's `destination`: the step a run goes on to from step `i` for a label: the next step for none, and the end for a
/// label no later step has (`$end` is one).
fn destination(steps: &[Step], i: usize, label: &str) -> usize {
    if label.is_empty() {
        return i + 1;
    }
    (i + 1..steps.len())
        .find(|&j| steps[j].label == label)
        .unwrap_or(steps.len())
}

/// Go's `validateGraph`: labels are not duplicated and are not `$end`, and every jump goes forward to a label.
fn graph_ok(steps: &[Step]) -> bool {
    let mut labels: HashMap<&str, usize> = HashMap::new();
    for (i, x) in steps.iter().enumerate() {
        if !x.label.is_empty() && (x.label == "$end" || labels.insert(x.label.as_str(), i).is_some()) {
            return false;
        }
    }
    steps.iter().enumerate().all(|(i, x)| {
        let targets = std::iter::once(&x.next)
            .filter(|n| !n.is_empty())
            .chain(if x.kind == "switch" {
                Some(&x.default_target)
            } else {
                None
            })
            .chain(x.cases.values());
        targets
            .into_iter()
            .all(|t| t == "$end" || labels.get(t.as_str()).is_some_and(|&j| j > i))
    })
}

impl Step {
    /// Whether the step uses what only row F's definitions have: a switch, a label or a jump.
    fn branching(&self) -> bool {
        self.kind == "switch"
            || !(self.label.is_empty()
                && self.next.is_empty()
                && self.field.is_empty()
                && self.cases.is_empty()
                && self.default_target.is_empty())
    }

    /// The label a switch goes on to for the run's value, as Go's `advanceRun` reads it: the last of equal keys of an
    /// object, and only a string that is a case matches; anything else, the default.
    fn choose(&self, value: &[u8]) -> String {
        let parsed = gojson::parse(value);
        if let Ok(Value::Object(members)) = &parsed {
            if let Some((_, Value::String(key))) = members.iter().rev().find(|m| m.0 == self.field) {
                if let Some(target) = self.cases.get(key) {
                    return target.clone();
                }
            }
        }
        self.default_target.clone()
    }

    /// When the retry after the failed attempt `attempt` (counted from 1) is due, given when it failed. The Go engine's
    /// sum, which wraps.
    fn retry_due(&self, attempt: i64, now: i64) -> i64 {
        match self.retry_delays.len() {
            0 => now.wrapping_add(self.backoff_millis),
            n => now.wrapping_add(self.retry_delays[(attempt.max(1) as usize - 1).min(n - 1)]),
        }
    }
}

/// An activity leased to a worker. Go's `Task`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Task {
    pub run: String,
    pub activity: String,
    pub token: String,
    pub step: i64,
    pub attempt: i64,
    /// The value the step before it left, or the run's input: JSON as it was given.
    pub input: Vec<u8>,
}

/// What `describe` shows of a run, with the fields of the contract: Ephemeral's `Description`. The state is one of
/// the contract's names, derived from what the store holds: `ready`, `leased`, `waiting`, `completed` or `failed`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Description {
    pub id: String,
    pub name: String,
    pub queue: String,
    pub state: String,
    pub version: i64,
    pub step: i64,
    pub attempt: i64,
    /// When the run is next due, as the engine counts it: 0 once it has ended.
    pub due_millis: i64,
    /// The value the next activity receives, or the last the run ended with: JSON as it was given.
    pub value: Vec<u8>,
    pub attributes: Vec<(String, String)>,
}

/// One entry of a run's history. Go's `Event`. The data is the bytes of Go's string: a failure need not be UTF-8.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Event {
    pub sequence: i64,
    pub time_millis: i64,
    pub kind: String,
    pub step: i64,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
struct Definition {
    name: String,
    version: i64,
}

/// Go's `transition`: what is written to the log. A nil slice or map is written `null`, as Go writes it, so each
/// keeps whether it is nil.
#[derive(Debug, Clone, Default, PartialEq)]
struct Transition {
    signal_name: String,
    signal_step: i64,
    format: i64,
    kind: String,
    at: i64,
    run: String,
    queue: String,
    token: String,
    definition: Definition,
    steps: Slice<Step>,
    /// base64 in JSON, preserving the exact bytes used by `start_once`.
    data: Slice<u8>,
    attrs: Option<Vec<(String, String)>>,
    due: i64,
    /// The label each switch the transition passes goes on to, in the order it passes them: chosen when the transition
    /// is made and read from the record, never from the value again. Written only when not empty.
    branches: Vec<String>,
    /// The key of a signal accepted by key; empty for the other kinds. Written only when set.
    key: String,
    /// The keys of the buffered signals the transition's waits consumed, in order: the record says, apply never chooses.
    /// Written only when not empty.
    consumed: Vec<String>,
}

fn object(members: Vec<(&str, Value)>) -> Value {
    Value::Object(members.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn marshal(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    gojson::write_value(&mut out, v, WriteOptions::default());
    out
}

fn attrs_value(attrs: &[(String, String)]) -> Value {
    Value::map(
        attrs
            .iter()
            .map(|(k, v)| (k.clone(), Value::text(v.as_str())))
            .collect(),
    )
}

impl Transition {
    /// Go's `formatVersion`: 2 for anything that has to do with a signal, which an older reader must refuse; 3 for a
    /// heartbeat, a permanent failure, a cancellation or a change of attributes, written only when one is used, so that a
    /// log without them is as it was.
    fn format_version(&self) -> i64 {
        if matches!(
            self.kind.as_str(),
            "heartbeat" | "permanent" | "cancel" | "attributes" | "plain" | "fire" | "signalkey"
        ) || !self.consumed.is_empty()
            || self
                .steps
                .get()
                .unwrap_or_default()
                .iter()
                .any(|s| s.kind == "timer" || !s.retry_delays.is_empty() || s.branching())
            || !self.branches.is_empty()
        {
            3
        } else if self.kind == "signal" || self.steps.get().unwrap_or_default().iter().any(|s| s.kind == "signal") {
            2
        } else {
            1
        }
    }

    /// Go's `json.Marshal(t)`: the fields in the order of the struct, the two signal fields left out when zero.
    fn marshal(&self) -> Vec<u8> {
        let mut fields = Vec::new();
        if !self.signal_name.is_empty() {
            fields.push(("SignalName", Value::text(self.signal_name.as_str())));
        }
        if self.signal_step != 0 {
            fields.push(("SignalStep", Value::int(self.signal_step)));
        }
        let steps = match self.steps.get() {
            None => Value::Null,
            Some(steps) => Value::Array(
                steps
                    .iter()
                    .map(|s| {
                        let mut step = vec![
                            ("Kind", Value::text(s.kind.as_str())),
                            ("Name", Value::text(s.name.as_str())),
                            ("Attempts", Value::int(s.attempts)),
                            ("BackoffMillis", Value::int(s.backoff_millis)),
                        ];
                        if s.millis != 0 {
                            step.push(("Millis", Value::int(s.millis)));
                        }
                        if !s.retry_delays.is_empty() {
                            step.push((
                                "RetryDelays",
                                Value::Array(s.retry_delays.iter().map(|d| Value::int(*d)).collect()),
                            ));
                        }
                        for (name, text) in [
                            ("Label", &s.label),
                            ("Next", &s.next),
                            ("Field", &s.field),
                            ("Default", &s.default_target),
                        ] {
                            if !text.is_empty() {
                                step.push((name, Value::text(text.as_str())));
                            }
                        }
                        if !s.cases.is_empty() {
                            step.push((
                                "Cases",
                                object(
                                    s.cases
                                        .iter()
                                        .map(|(k, v)| (k.as_str(), Value::text(v.as_str())))
                                        .collect(),
                                ),
                            ));
                        }
                        object(step)
                    })
                    .collect(),
            ),
        };
        fields.extend([
            ("Format", Value::int(self.format)),
            ("Kind", Value::text(self.kind.as_str())),
            ("At", Value::int(self.at)),
            ("Run", Value::text(self.run.as_str())),
            ("Queue", Value::text(self.queue.as_str())),
            ("Token", Value::text(self.token.as_str())),
            (
                "Definition",
                object(vec![
                    ("Name", Value::text(self.definition.name.as_str())),
                    ("Version", Value::int(self.definition.version)),
                ]),
            ),
            ("Steps", steps),
            ("Data", Value::bytes(self.data.get())),
            ("Attrs", self.attrs.as_deref().map_or(Value::Null, attrs_value)),
            ("Due", Value::int(self.due)),
        ]);
        if !self.branches.is_empty() {
            fields.push((
                "Branches",
                Value::Array(self.branches.iter().map(|b| Value::text(b.as_str())).collect()),
            ));
        }
        if !self.key.is_empty() {
            fields.push(("Key", Value::text(self.key.as_str())));
        }
        if !self.consumed.is_empty() {
            fields.push((
                "Consumed",
                Value::Array(self.consumed.iter().map(|k| Value::text(k.as_str())).collect()),
            ));
        }
        marshal(&object(fields))
    }

    /// Go's `json.Unmarshal(value, &t)` into a zero transition.
    fn unmarshal(value: &[u8]) -> Decoded<Transition> {
        let v = gojson::unmarshal(value)?;
        let mut t = Transition::default();
        const FIELDS: [&str; 16] = [
            "SignalName",
            "SignalStep",
            "Format",
            "Kind",
            "At",
            "Run",
            "Queue",
            "Token",
            "Definition",
            "Steps",
            "Data",
            "Attrs",
            "Due",
            "Branches",
            "Key",
            "Consumed",
        ];
        for (key, v) in members_of_value(&v, "workflow.transition")?.unwrap_or_default() {
            let name = format!("transition.{key}");
            match field_of(key, &FIELDS) {
                Some("SignalName") => set_string(&mut t.signal_name, &name, v)?,
                Some("SignalStep") => set_int(&mut t.signal_step, &name, v)?,
                Some("Format") => set_int(&mut t.format, &name, v)?,
                Some("Kind") => set_string(&mut t.kind, &name, v)?,
                Some("At") => set_int_of(&mut t.at, &name, "int64", v)?,
                Some("Run") => set_string(&mut t.run, &name, v)?,
                Some("Queue") => set_string(&mut t.queue, &name, v)?,
                Some("Token") => set_string(&mut t.token, &name, v)?,
                Some("Definition") => match v {
                    Value::Null => {}
                    Value::Object(members) => {
                        for (key, v) in members {
                            let name = format!("{name}.{key}");
                            match field_of(key, &["Name", "Version"]) {
                                Some("Name") => set_string(&mut t.definition.name, &name, v)?,
                                Some("Version") => set_int(&mut t.definition.version, &name, v)?,
                                _ => {}
                            }
                        }
                    }
                    _ => return wrong(&name, v, "workflow.definition"),
                },
                Some("Steps") => set_list_at(&mut t.steps, &name, "[]workflow.Step", v, |at, step, v| {
                    let name = format!("{name}.{at}");
                    let members = match v {
                        Value::Null => return Ok(()),
                        Value::Object(members) => members,
                        _ => {
                            return Err(format!(
                                "json: cannot unmarshal {} into {name} of type workflow.Step",
                                dostoevsky_format::gobind::kind(v)
                            ))
                        }
                    };
                    for (key, v) in members {
                        let name = format!("{name}.{key}");
                        match field_of(
                            key,
                            &[
                                "Kind",
                                "Name",
                                "Attempts",
                                "BackoffMillis",
                                "Millis",
                                "RetryDelays",
                                "Label",
                                "Next",
                                "Field",
                                "Cases",
                                "Default",
                            ],
                        ) {
                            Some("Label") => set_string(&mut step.label, &name, v)?,
                            Some("Next") => set_string(&mut step.next, &name, v)?,
                            Some("Field") => set_string(&mut step.field, &name, v)?,
                            Some("Default") => set_string(&mut step.default_target, &name, v)?,
                            Some("Cases") => match v {
                                Value::Null => {}
                                Value::Object(items) => {
                                    for (key, item) in items {
                                        let mut target = String::new();
                                        set_string(&mut target, &format!("{name}.{key}"), item)?;
                                        step.cases.insert(key.clone(), target);
                                    }
                                }
                                other => return dostoevsky_format::gobind::wrong(&name, other, "map[string]string"),
                            },
                            Some("Kind") => set_string(&mut step.kind, &name, v)?,
                            Some("Name") => set_string(&mut step.name, &name, v)?,
                            Some("Attempts") => set_int(&mut step.attempts, &name, v)?,
                            Some("BackoffMillis") => set_int_of(&mut step.backoff_millis, &name, "int64", v)?,
                            Some("Millis") => set_int_of(&mut step.millis, &name, "int64", v)?,
                            Some("RetryDelays") => match v {
                                Value::Null => {}
                                Value::Array(items) => {
                                    step.retry_delays = Vec::new();
                                    for (i, item) in items.iter().enumerate() {
                                        let mut d = 0;
                                        set_int_of(&mut d, &format!("{name}[{i}]"), "int64", item)?;
                                        step.retry_delays.push(d);
                                    }
                                }
                                other => return dostoevsky_format::gobind::wrong(&name, other, "[]int64"),
                            },
                            _ => {}
                        }
                    }
                    Ok(())
                })?,
                Some("Data") => set_bytes(&mut t.data, &name, v)?,
                Some("Attrs") => set_map_at(&mut t.attrs, &name, "map[string]string", v, |key, value, v| {
                    set_string(value, &format!("{name}.{key}"), v)
                })?,
                Some("Due") => set_int_of(&mut t.due, &name, "int64", v)?,
                Some("Key") => set_string(&mut t.key, &name, v)?,
                Some("Consumed") => match v {
                    Value::Null => {}
                    Value::Array(items) => {
                        for (i, item) in items.iter().enumerate() {
                            let mut k = String::new();
                            set_string(&mut k, &format!("{name}[{i}]"), item)?;
                            t.consumed.push(k);
                        }
                    }
                    other => return dostoevsky_format::gobind::wrong(&name, other, "[]string"),
                },
                Some("Branches") => match v {
                    Value::Null => {}
                    Value::Array(items) => {
                        for (i, item) in items.iter().enumerate() {
                            let mut b = String::new();
                            set_string(&mut b, &format!("{name}[{i}]"), item)?;
                            t.branches.push(b);
                        }
                    }
                    other => return dostoevsky_format::gobind::wrong(&name, other, "[]string"),
                },
                _ => {}
            }
        }
        Ok(t)
    }
}

/// Go's `run`.
struct Run {
    start: Transition,
    /// A run begun by `start`, which no start request is bound to: `start_once` of its id is a conflict.
    unbound: bool,
    /// The run's attributes now: those it started with, changed by later `attributes` records. Sorted by key.
    attrs: Vec<(String, String)>,
    /// The value the next activity receives. Go's `[]byte`, which may be nil.
    value: Slice<u8>,
    step: usize,
    attempt: i64,
    token: String,
    due: i64,
    /// Whether the run is in its queue. Go's `index >= 0`.
    queued: bool,
    /// The signals the run accepted by key, oldest first.
    inbox: Vec<Signal>,
    history: Vec<Event>,
}

impl Run {
    /// The history without the changes of attributes at its end, which a run takes also after it ended: its last
    /// event says how it ended, if it did.
    fn course(&self) -> &[Event] {
        let end = self.history.iter().rposition(|e| e.kind != "AttributesUpdated");
        &self.history[..end.map_or(0, |last| last + 1)]
    }

    /// The contract's name for how the run ended, or `None` while it goes on.
    fn ending(&self) -> Option<&'static str> {
        match self.course().last()?.kind.as_str() {
            "WorkflowCompleted" => Some("completed"),
            "WorkflowFailed" => Some("failed"),
            "WorkflowCancelled" => Some("cancelled"),
            _ => None,
        }
    }
}

fn bytes_of(data: &Slice<u8>) -> Vec<u8> {
    data.get().unwrap_or_default().to_vec()
}

/// Go's `json.Valid`.
fn valid_json(data: &[u8]) -> bool {
    gojson::parse(data).is_ok()
}

/// What Go's `json.Marshal` writes for a `json.RawMessage`: the text without white space outside strings, the escapes
/// inside strings as given, but `<`, `>`, `&` and U+2028, U+2029 escaped. The input is valid JSON.
fn compact_raw(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let (mut in_string, mut escaped) = (false, false);
    let mut i = 0;
    while i < raw.len() {
        let b = raw[i];
        if !in_string {
            match b {
                b' ' | b'\t' | b'\n' | b'\r' => {}
                b'"' => {
                    in_string = true;
                    out.push(b);
                }
                _ => out.push(b),
            }
            i += 1;
            continue;
        }
        if escaped {
            escaped = false;
            out.push(b);
        } else if b == b'\\' {
            escaped = true;
            out.push(b);
        } else if b == b'"' {
            in_string = false;
            out.push(b);
        } else if matches!(b, b'<' | b'>' | b'&') {
            out.extend_from_slice(format!("\\u00{:02x}", b).as_bytes());
        } else if b == 0xE2 && raw.get(i + 1) == Some(&0x80) && matches!(raw.get(i + 2), Some(0xA8) | Some(0xA9)) {
            out.extend_from_slice(if raw[i + 2] == 0xA8 { b"\\u2028" } else { b"\\u2029" });
            i += 2;
        } else {
            out.push(b);
        }
        i += 1;
    }
    out
}

/// A signal a run accepted by key. Go's `signals` table.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Signal {
    key: String,
    name: String,
    value: Vec<u8>,
    used: bool,
}

/// The switches and waits a run passes on the way from step `index` with `value`, for the signals in its inbox that are
/// not used: the targets the switches take and the keys the waits consume, oldest first. The record that makes the
/// move holds both, and apply reads them; it never chooses.
fn plan_chain(steps: &[Step], mut index: usize, value: &[u8], inbox: &[Signal]) -> (Vec<String>, Vec<String>) {
    let (mut targets, mut keys) = (Vec::new(), Vec::new());
    let mut used: Vec<bool> = inbox.iter().map(|s| s.used).collect();
    let mut value = value.to_vec();
    while index < steps.len() {
        match steps[index].kind.as_str() {
            "switch" => {
                let target = steps[index].choose(&value);
                index = destination(steps, index, &target);
                targets.push(target);
            }
            "signal" => {
                let Some(found) = (0..inbox.len()).find(|&i| !used[i] && inbox[i].name == steps[index].name) else {
                    break;
                };
                used[found] = true;
                keys.push(inbox[found].key.clone());
                value = inbox[found].value.clone();
                index = destination(steps, index, &steps[index].next);
            }
            _ => break,
        }
    }
    (targets, keys)
}

/// Go's `label`: a name of 1 to 256 bytes. A Rust string is always UTF-8, which Go checks.
fn label(v: &str) -> bool {
    !v.is_empty() && v.len() <= 256
}

/// Go's `time.UnixMilli` of the seam's clock.
fn now_millis() -> i64 {
    seam::now_nanos().div_euclid(1_000_000)
}

/// What the owner holds: Go's `Store` without its channels.
#[derive(Default)]
struct State {
    defs: HashMap<Definition, Vec<Step>>,
    runs: HashMap<String, Run>,
    /// Each queue's runs in the order they come due, and by name among those due together. Go keeps a heap with
    /// that order; only its least element is ever looked at.
    queues: HashMap<String, BTreeSet<(i64, String)>>,
    seq: i64,
    pending: Vec<Publication>,
}

impl State {
    /// Go's `replay`: applies every recorded transition. It runs before an older directory format is converted,
    /// so a log that does not replay is left as it was.
    fn replay(&mut self, n: &WorkflowLog) -> Result<()> {
        let ctx = Context::background();
        let p = Partition::new(TOPIC, 0);
        let mut off = 0;
        loop {
            let limits = Limits {
                records: 128,
                bytes: 1 << 20,
            };
            let page = match n.read_batch(&ctx, &p, off, limits, false) {
                Ok(page) => page,
                Err(e) if e.is(Kind::Empty) => return Ok(()),
                Err(e) => return Err(e),
            };
            for r in &page.records {
                let applied = match Transition::unmarshal(r.value.get().unwrap_or_default()) {
                    Ok(t) => self.apply(&t),
                    Err(text) => Err(Error::other(text)),
                };
                if let Err(e) = applied {
                    let text = format!("workflow transition {}: {e}", r.offset);
                    return Err(e.with_message(text));
                }
            }
            off = page.next;
        }
    }

    /// The attempt a run that completed ended with, which the Go engine keeps: the store counts it from zero again at
    /// every step, so it is read from the history. A run that ended on a signal has none.
    fn completed_attempt(r: &Run) -> i64 {
        let history = r.course();
        let mut last = history.len().saturating_sub(1);
        while last > 0 && history[last - 1].kind == "BranchSelected" {
            last -= 1;
        }
        if last >= 1 && history.len() >= 2 && history[last - 1].kind == "ActivityCompleted" {
            let started = history.iter().rev().find(|e| e.kind == "ActivityStarted");
            return started
                .and_then(|e| std::str::from_utf8(&e.data).ok()?.parse().ok())
                .unwrap_or(0);
        }
        0
    }

    /// The contract's name for where a run is, from what the store holds.
    fn state_name(&self, r: &Run) -> &'static str {
        let at_a_timer = self
            .defs
            .get(&r.start.definition)
            .and_then(|d| d.get(r.step))
            .is_some_and(|s| s.kind == "timer");
        match r.ending() {
            Some(ending) => ending,
            _ if !r.token.is_empty() => "leased",
            _ if r.queued && at_a_timer => "timer",
            _ if r.queued => "ready",
            _ => "waiting",
        }
    }

    /// Go's `emit`: applies the transition and stages it for the group's write.
    fn emit(&mut self, mut t: Transition) -> Result<()> {
        (t.branches, t.consumed) = self.plan(&t);
        t.format = t.format_version();
        let b = t.marshal();
        if b.len() > TRANSITION_LIMIT {
            return Err(limit());
        }
        self.apply(&t)?;
        self.pending.push(Publication {
            topic: TOPIC.into(),
            message: Message {
                key: String::new(),
                value: Some(b),
                id: String::new(),
            },
        });
        Ok(())
    }

    /// The switches a transition passes and the buffered signals its waits consume, on the way to the step it ends at:
    /// those after the step a start, a finish, a signal or a fired timer leaves, for the value it leaves with.
    fn plan(&self, t: &Transition) -> (Vec<String>, Vec<String>) {
        let none = (Vec::new(), Vec::new());
        match t.kind.as_str() {
            "start" | "plain" => match self.defs.get(&t.definition) {
                Some(steps) => plan_chain(steps, 0, t.data.get().unwrap_or_default(), &[]),
                None => none,
            },
            "finish" | "signal" | "fire" => match self.runs.get(&t.run) {
                Some(r) => {
                    let steps = &self.defs[&r.start.definition];
                    if r.step >= steps.len() {
                        return none;
                    }
                    let value = if t.kind == "fire" {
                        bytes_of(&r.value)
                    } else {
                        bytes_of(&t.data)
                    };
                    plan_chain(steps, destination(steps, r.step, &steps[r.step].next), &value, &r.inbox)
                }
                None => none,
            },
            "signalkey" => match self.runs.get(&t.run) {
                Some(r) if self.waits_for(r, &t.signal_name) => {
                    let steps = &self.defs[&r.start.definition];
                    let (targets, mut keys) = plan_chain(
                        steps,
                        destination(steps, r.step, &steps[r.step].next),
                        t.data.get().unwrap_or_default(),
                        &r.inbox,
                    );
                    keys.insert(0, t.key.clone());
                    (targets, keys)
                }
                _ => none,
            },
            _ => none,
        }
    }

    /// Whether the run is at a signal step for `name`, waiting for it.
    fn waits_for(&self, r: &Run, name: &str) -> bool {
        let steps = &self.defs[&r.start.definition];
        r.ending().is_none()
            && !r.queued
            && r.token.is_empty()
            && steps.get(r.step).is_some_and(|s| s.kind == "signal" && s.name == name)
    }

    /// Appends one event to a run's history. How a run ended is read from the history's tail (`Run::course`), which
    /// skips `AttributesUpdated` and nothing else: no other kind may be appended after an ending without being
    /// skipped there too, or an ended run reads as live.
    fn event(&mut self, run: &str, t: &Transition, kind: &str, data: Vec<u8>, step: i64) {
        self.seq += 1;
        let event = Event {
            sequence: self.seq,
            time_millis: t.at,
            kind: kind.into(),
            step,
            data,
        };
        self.runs.get_mut(run).expect("a run that exists").history.push(event);
    }

    /// Go's `schedule`: puts the run in its queue, or moves it there, to come due at `due`.
    fn schedule(&mut self, run: &str, due: i64) {
        let r = self.runs.get_mut(run).expect("a run that exists");
        let q = self.queues.entry(r.start.queue.clone()).or_default();
        if r.queued {
            q.remove(&(r.due, run.to_string()));
        }
        r.due = due;
        r.queued = true;
        q.insert((due, run.to_string()));
    }

    /// Go's `remove`.
    fn remove(&mut self, run: &str) {
        let r = self.runs.get_mut(run).expect("a run that exists");
        let q = self.queues.get_mut(&r.start.queue).expect("the queue of a queued run");
        q.remove(&(r.due, run.to_string()));
        r.queued = false;
        if q.is_empty() {
            self.queues.remove(&r.start.queue);
        }
    }

    /// Go's `advance`: the run goes on to its step, which is its end, a signal to wait for, or an activity.
    fn advance(&mut self, run: &str, t: &Transition, consumed: &mut std::slice::Iter<String>) -> Result<()> {
        let r = self.runs.get_mut(run).expect("a run that exists");
        r.token.clear();
        r.attempt = 0;
        let mut taken = t.branches.iter();
        loop {
            let r = &self.runs[run];
            let steps = &self.defs[&r.start.definition];
            if r.step >= steps.len() {
                break;
            }
            let at = r.step;
            match steps[at].kind.as_str() {
                "switch" => {
                    // The record says where the switch goes; a record that does not is not read.
                    let Some(target) = taken.next() else {
                        return Err(Error::other(
                            "workflow transition: a switch has no recorded branch".to_string(),
                        ));
                    };
                    let to = destination(steps, at, target);
                    self.event(run, t, "BranchSelected", target.clone().into_bytes(), at as i64);
                    self.runs.get_mut(run).expect("a run that exists").step = to;
                }
                "signal" => {
                    let (name, next, plain, queued) =
                        (steps[at].name.clone(), steps[at].next.clone(), r.unbound, r.queued);
                    if queued {
                        self.remove(run);
                    }
                    if plain {
                        let b = marshal(&object(vec![
                            ("due", Value::int(t.at)),
                            ("name", Value::text(name.as_str())),
                        ]));
                        self.event(run, t, "SignalWaitStarted", b, at as i64);
                    } else {
                        self.event(run, t, "SignalWaiting", name.clone().into_bytes(), at as i64);
                    }
                    let Some(key) = consumed.next() else {
                        return Ok(());
                    };
                    self.consume(run, t, key, &name, at)?;
                    let r = self.runs.get_mut(run).expect("a run that exists");
                    let steps = &self.defs[&r.start.definition];
                    r.step = destination(steps, at, &next);
                }
                _ => break,
            }
        }
        let r = &self.runs[run];
        let (step, queued, value) = (r.step, r.queued, bytes_of(&r.value));
        let steps = &self.defs[&r.start.definition];
        if step == steps.len() {
            self.event(run, t, "WorkflowCompleted", value, step as i64);
            if queued {
                self.remove(run);
            }
            return Ok(());
        }
        let (kind, name) = (steps[step].kind.clone(), steps[step].name.clone());
        if kind == "timer" {
            let due = t.at.saturating_add(steps[step].millis);
            let b = marshal(&object(vec![("due", Value::int(due)), ("name", Value::text(""))]));
            self.event(run, t, "TimerStarted", b, step as i64);
            self.schedule(run, due);
            return Ok(());
        }
        // Go's `json.Marshal` of a map: the keys in order.
        let b = marshal(&object(vec![("due", Value::int(t.at)), ("name", Value::text(name))]));
        self.event(run, t, "ActivityScheduled", b, step as i64);
        self.schedule(run, t.at);
        Ok(())
    }

    /// Marks the signal the record says a wait consumed: it must be in the run's inbox, unused and of the wait's name.
    fn consume(&mut self, run: &str, t: &Transition, key: &str, name: &str, step: usize) -> Result<()> {
        let r = self.runs.get_mut(run).expect("a run that exists");
        let Some(found) = r.inbox.iter_mut().find(|s| s.key == key && s.name == name && !s.used) else {
            return Err(Error::other(format!(
                "workflow transition: {key} is not a buffered signal of {name}"
            )));
        };
        found.used = true;
        r.value = Slice::default();
        r.value.set(found.value.clone());
        self.event(run, t, "SignalConsumed", key.as_bytes().to_vec(), step as i64);
        Ok(())
    }

    /// Where the run goes on to from the step it is at: the next step, or the label the step names.
    fn leave(&mut self, run: &str) {
        let r = &self.runs[run];
        let steps = &self.defs[&r.start.definition];
        let to = destination(steps, r.step, &steps[r.step].next);
        self.runs.get_mut(run).expect("a run that exists").step = to;
    }

    /// Go's `waiting`: whether the run is at `step` and that step waits for the signal `name`.
    fn waiting(&self, run: &str, name: &str, step: i64) -> bool {
        let Some(r) = self.runs.get(run) else {
            return false;
        };
        if r.ending().is_some() || step < 0 || r.step as i64 != step {
            return false;
        }
        let steps = &self.defs[&r.start.definition];
        r.step < steps.len() && steps[r.step].kind == "signal" && steps[r.step].name == name
    }

    /// Go's `apply`: what a transition does to the state, whether it was just made or is read from the log.
    fn apply(&mut self, t: &Transition) -> Result<()> {
        if t.format != t.format_version() {
            return Err(Error::other(format!("unknown workflow format {}", t.format)));
        }
        let run = t.run.as_str();
        match t.kind.as_str() {
            "register" => {
                let steps = t.steps.get().unwrap_or_default();
                if steps.is_empty() || self.defs.contains_key(&t.definition) {
                    return Err(invalid());
                }
                self.defs.insert(t.definition.clone(), steps.to_vec());
            }
            "start" | "plain" => {
                if self.runs.contains_key(run) || !self.defs.contains_key(&t.definition) {
                    return Err(invalid());
                }
                let r = Run {
                    start: t.clone(),
                    unbound: t.kind == "plain",
                    attrs: t.attrs.clone().unwrap_or_default(),
                    value: t.data.clone(),
                    step: 0,
                    attempt: 0,
                    token: String::new(),
                    due: 0,
                    queued: false,
                    inbox: Vec::new(),
                    history: Vec::new(),
                };
                self.runs.insert(run.to_string(), r);
                self.event(run, t, "WorkflowStarted", bytes_of(&t.data), 0);
                if let Some(attrs) = t.attrs.as_deref().filter(|attrs| !attrs.is_empty()) {
                    self.event(run, t, "AttributesUpdated", marshal(&attrs_value(attrs)), -1);
                }
                {
                    let mut consumed = t.consumed.iter();
                    self.advance(run, t, &mut consumed)?;
                }
            }
            "signal" => {
                if !self.waiting(run, &t.signal_name, t.signal_step) || !valid_json(t.data.get().unwrap_or_default()) {
                    return Err(invalid());
                }
                let step = self.runs[run].step;
                self.event(run, t, "SignalReceived", bytes_of(&t.data), step as i64);
                let r = self.runs.get_mut(run).expect("a run that waits");
                r.value = t.data.clone();
                self.leave(run);
                {
                    let mut consumed = t.consumed.iter();
                    self.advance(run, t, &mut consumed)?;
                }
            }
            "signalkey" => {
                let Some(r) = self.runs.get(run) else {
                    return Err(invalid());
                };
                let value = bytes_of(&t.data);
                if t.key.is_empty()
                    || t.signal_name.is_empty()
                    || !valid_json(&value)
                    || r.inbox.iter().any(|s| s.key == t.key)
                {
                    return Err(invalid());
                }
                let waiting = self.waits_for(r, &t.signal_name);
                let step = r.step;
                let mut taken = t.consumed.iter();
                let first = taken.next();
                if waiting != (first.is_some()) || first.is_some_and(|k| *k != t.key) {
                    return Err(Error::other(
                        "workflow transition: a signal's consumption is not recorded".to_string(),
                    ));
                }
                let mut data = Vec::new();
                data.extend_from_slice(b"{\"id\":");
                dostoevsky_format::gojson::write_string(&mut data, t.key.as_bytes(), WriteOptions::default());
                data.extend_from_slice(b",\"name\":");
                dostoevsky_format::gojson::write_string(&mut data, t.signal_name.as_bytes(), WriteOptions::default());
                data.extend_from_slice(b",\"value\":");
                data.extend_from_slice(&compact_raw(&value));
                data.push(b'}');
                self.event(run, t, "SignalReceived", data, step as i64);
                self.runs.get_mut(run).expect("a run that exists").inbox.push(Signal {
                    key: t.key.clone(),
                    name: t.signal_name.clone(),
                    value,
                    used: false,
                });
                if waiting {
                    let name = t.signal_name.clone();
                    self.consume(run, t, &t.key, &name, step)?;
                    self.leave(run);
                    self.advance(run, t, &mut taken)?;
                }
            }
            "lease" => {
                let Some(r) = self.runs.get_mut(run) else {
                    return Err(invalid());
                };
                if !r.queued || !r.token.is_empty() || t.token.is_empty() {
                    return Err(invalid());
                }
                r.attempt += 1;
                r.token = t.token.clone();
                let (attempt, step) = (r.attempt, r.step);
                self.schedule(run, t.due);
                self.event(run, t, "ActivityStarted", attempt.to_string().into_bytes(), step as i64);
            }
            "fire" => {
                let Some(r) = self.runs.get_mut(run) else {
                    return Err(invalid());
                };
                let at_a_timer = self.defs[&r.start.definition]
                    .get(r.step)
                    .is_some_and(|s| s.kind == "timer");
                if !r.queued || !r.token.is_empty() || !at_a_timer {
                    return Err(invalid());
                }
                let step = r.step;
                self.event(run, t, "TimerFired", Vec::new(), step as i64);
                self.leave(run);
                {
                    let mut consumed = t.consumed.iter();
                    self.advance(run, t, &mut consumed)?;
                }
            }
            "attributes" => {
                let Some(r) = self.runs.get_mut(run) else {
                    return Err(invalid());
                };
                let given = t.attrs.clone().unwrap_or_default();
                for (k, v) in &given {
                    match r.attrs.iter_mut().find(|(old, _)| old == k) {
                        Some(slot) => slot.1 = v.clone(),
                        None => r.attrs.push((k.clone(), v.clone())),
                    }
                }
                r.attrs.sort();
                self.event(run, t, "AttributesUpdated", marshal(&attrs_value(&given)), -1);
            }
            "heartbeat" => {
                let Some(r) = self.runs.get(run) else {
                    return Err(invalid());
                };
                if !r.queued || r.token.is_empty() || t.token != r.token {
                    return Err(invalid());
                }
                // Moves when the lease ends and writes no event, as the Go reference does.
                self.schedule(run, t.due);
            }
            "cancel" => {
                let Some(r) = self.runs.get_mut(run) else {
                    return Err(invalid());
                };
                if r.ending().is_some() {
                    return Err(invalid());
                }
                r.token.clear();
                let (step, queued) = (r.step, r.queued);
                self.event(run, t, "WorkflowCancelled", Vec::new(), step as i64);
                if queued {
                    self.remove(run);
                }
            }
            "finish" | "failure" | "timeout" | "permanent" => {
                let Some(r) = self.runs.get_mut(run) else {
                    return Err(invalid());
                };
                if !r.queued || r.token.is_empty() || t.token != r.token {
                    return Err(invalid());
                }
                let step = r.step;
                if t.kind == "finish" {
                    self.event(run, t, "ActivityCompleted", bytes_of(&t.data), step as i64);
                    let r = self.runs.get_mut(run).expect("a run that exists");
                    r.value = t.data.clone();
                    self.leave(run);
                    {
                        let mut consumed = t.consumed.iter();
                        self.advance(run, t, &mut consumed)?;
                    }
                    return Ok(());
                }
                let mut reason = bytes_of(&t.data);
                if t.kind == "timeout" {
                    self.event(run, t, "ActivityTimedOut", Vec::new(), step as i64);
                    reason = b"lease expired".to_vec();
                } else {
                    self.event(run, t, "ActivityFailed", reason.clone(), step as i64);
                }
                let r = self.runs.get_mut(run).expect("a run that exists");
                r.token.clear();
                let attempts = self.defs[&r.start.definition][step].attempts.max(1);
                if r.attempt >= attempts || t.kind == "permanent" {
                    self.event(run, t, "WorkflowFailed", reason, step as i64);
                    self.remove(run);
                } else {
                    self.event(run, t, "RetryScheduled", reason, step as i64);
                    self.schedule(run, t.due);
                }
            }
            _ => return Err(invalid()),
        }
        Ok(())
    }
}

/// What a caller asks of the owner. `None` asks it to stop. Go's `command`.
struct Command {
    act: Option<Act>,
    done: mpsc::Sender<Result<()>>,
}
type Act = Box<dyn FnOnce(&mut State) -> Result<()> + Send>;

/// How a group is appended, in place of the log's own `publish_batch`: Go's `appendGroup`, which its tests
/// replace. It is given the log, so that it can append after all.
type AppendGroup = Box<dyn FnMut(&WorkflowLog, &Context, &[Publication]) -> Result<Vec<Record>> + Send>;

/// The commands that wait for the owner, and whether it has stopped. Go's `calls` and `stopped` channels.
#[derive(Default)]
struct Waiting {
    calls: VecDeque<Command>,
    stopped: bool,
}

struct Shared {
    node: WorkflowLog,
    waiting: Mutex<Waiting>,
    /// Signalled when a command arrives, when room is made for one, and when the owner stops.
    changed: Condvar,
    append_group: Mutex<Option<AppendGroup>>,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Takes the next command, waiting for one. Go's receive from `calls`.
    fn take(&self) -> Command {
        let mut w = self.lock();
        loop {
            if let Some(c) = w.calls.pop_front() {
                self.changed.notify_all();
                return c;
            }
            w = self.changed.wait(w).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Go's `serve`: the owner's loop.
    ///
    /// A panic in Go's owner ends the process, with status 2, and no caller receives anything. The two pieces of
    /// work that are not this loop's own, a command and the append of a group, run under [`or_end_the_process`],
    /// while this frame still holds the sender of every caller it has taken: the command's in `c`, the group's
    /// in `group`. Nothing a caller waits on is dropped before the process has ended.
    fn serve(&self, mut state: State) {
        let ctx = Context::background();
        let mut fenced: Option<Error> = None;
        loop {
            // For the test of a panic of this loop's own. Declared before the senders the loop takes, it is
            // dropped after them when the loop unwinds.
            #[cfg(test)]
            let _lingers = tests::Lingers;
            // Drain only commands already waiting. Reserve one maximum-sized command before admitting it. A poll
            // can emit at most 32 small expiry or lease records, every other command emits at most one.
            let first = self.take();
            let available = GROUP.min(1 + self.lock().calls.len());
            let mut group: Vec<(mpsc::Sender<Result<()>>, Result<()>)> = Vec::with_capacity(available);
            let mut next = Some(first);
            let (mut closing, mut encoded) = (false, 0);
            while group.len() < available && encoded < 3 << 20 && state.pending.len() <= 1024 - GROUP {
                let c = next.take().unwrap_or_else(|| self.take());
                let Some(act) = c.act else {
                    group.push((c.done, Ok(())));
                    closing = true;
                    break;
                };
                let mut result = Ok(());
                if fenced.is_none() {
                    let before = state.pending.len();
                    result = or_end_the_process(|| act(&mut state));
                    for item in &state.pending[before..] {
                        encoded += item.message.value.as_ref().map_or(0, Vec::len) + 128;
                    }
                }
                group.push((c.done, result));
            }
            if fenced.is_none() && !state.pending.is_empty() {
                let mut hook = self.append_group.lock().unwrap_or_else(|e| e.into_inner());
                let appended = or_end_the_process(|| match hook.as_mut() {
                    Some(append) => append(&self.node, &ctx, &state.pending),
                    None => self.node.publish_batch(&ctx, &state.pending),
                });
                fenced = appended.err();
            }
            // The same test's panic: the loop's own, with the sender of every caller of the group in `group`.
            #[cfg(test)]
            tests::the_loop_may_panic();
            state.pending.clear();
            for (done, result) in group {
                // A caller that no longer waits is no one's concern.
                let _ = done.send(match &fenced {
                    Some(e) => Err(e.clone()),
                    None => result,
                });
            }
            if closing {
                let mut w = self.lock();
                w.stopped = true;
                // Commands that were not taken are never answered: their callers see the store closed.
                w.calls.clear();
                self.changed.notify_all();
                return;
            }
        }
    }

    /// Go's `call`: hands the owner a command and waits for its answer, or for the owner to stop.
    fn call(&self, act: Option<Act>) -> Result<()> {
        let (done, answer) = mpsc::channel();
        let mut w = self.lock();
        loop {
            if w.stopped {
                return Err(closed());
            }
            if w.calls.len() < WAITING {
                break;
            }
            w = self.changed.wait(w).unwrap_or_else(|e| e.into_inner());
        }
        w.calls.push_back(Command { act, done });
        self.changed.notify_all();
        drop(w);
        match answer.recv() {
            Ok(answered) => answered,
            Err(_) => {
                // The sender went without an answer. When the owner stopped, it had set `stopped` before it
                // dropped any: the store is closed. Otherwise the owner is going down in a panic of its loop's
                // own, and the process ends with it: this caller receives nothing, as in Go.
                let mut w = self.lock();
                while !w.stopped {
                    w = self.changed.wait(w).unwrap_or_else(|e| e.into_inner());
                }
                Err(closed())
            }
        }
    }
}

/// Runs a piece of the owner's work. If it panics, the process ends at once with status 2, Go's status for a
/// panic, after the panic has been reported and before the caller of this function regains control: whatever
/// that caller holds is never dropped.
fn or_end_the_process<R>(work: impl FnOnce() -> R) -> R {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
        Ok(done) => done,
        Err(_) => std::process::exit(2),
    }
}

/// A workflow store. Go's `Store`.
pub struct Store {
    shared: Arc<Shared>,
    /// Go's `once` and `closeErr`.
    closing: Mutex<Closing>,
}

/// The owner's thread until the store is closed, and what closing gave once it is.
struct Closing {
    owner: Option<std::thread::JoinHandle<()>>,
    gave: Option<Result<()>>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Store")
    }
}

impl Store {
    /// Opens the store in `dir`, replaying what its log holds. Go's `Open`.
    pub fn open(dir: &Path) -> Result<Store> {
        let mut state = State::default();
        let node = WorkflowLog::open_replaying(dir, Some(&mut |n: &WorkflowLog| state.replay(n)))?;
        let shared = Arc::new(Shared {
            node,
            waiting: Mutex::new(Waiting::default()),
            changed: Condvar::new(),
            append_group: Mutex::new(None),
        });
        let owner = shared.clone();
        // A panic of the loop's own, outside a command and an append, ends the process too. A caller whose
        // sender that unwinding drops waits in `call` for an owner that stopped, and this one did not.
        let thread = std::thread::spawn(move || or_end_the_process(|| owner.serve(state)));
        Ok(Store {
            shared,
            closing: Mutex::new(Closing {
                owner: Some(thread),
                gave: None,
            }),
        })
    }

    /// Stops the owner after the commands it has taken, and closes the log. Go's `Close`.
    pub fn close(&self) -> Result<()> {
        let mut closing = self.closing.lock().unwrap_or_else(|e| e.into_inner());
        if closing.gave.is_none() {
            let _ = self.shared.call(None);
            if let Some(owner) = closing.owner.take() {
                let _ = owner.join();
            }
            closing.gave = Some(self.shared.node.close());
        }
        closing.gave.clone().expect("set above")
    }

    /// Runs `act` on the owner's thread and gives what it gave, once what it staged is durable.
    fn call<T: Send + 'static>(&self, act: impl FnOnce(&mut State) -> Result<T> + Send + 'static) -> Result<Option<T>> {
        let out = Arc::new(Mutex::new(None));
        let put = out.clone();
        self.shared.call(Some(Box::new(move |state| {
            let value = act(state)?;
            *put.lock().unwrap_or_else(|e| e.into_inner()) = Some(value);
            Ok(())
        })))?;
        let value = out.lock().unwrap_or_else(|e| e.into_inner()).take();
        Ok(value)
    }

    /// Records a definition: a name, a version, and its steps. The same definition again changes nothing; other
    /// steps under the same name and version are a conflict. Go's `Register`.
    pub fn register(&self, name: &str, version: i64, steps: &[Step]) -> Result<()> {
        if !label(name) || version < 1 || steps.is_empty() || steps.len() > 256 {
            return Err(invalid());
        }
        for v in steps {
            let timer = v.kind == "timer";
            let switch = v.kind == "switch";
            if (v.kind != "activity" && v.kind != "signal" && !timer && !switch)
                || (v.kind == "signal" && (v.attempts != 0 || v.backoff_millis != 0))
                || (!timer && !switch && !label(&v.name))
                || (timer && !v.name.is_empty())
                || (switch && !v.next.is_empty())
                || (!switch && (!v.field.is_empty() || !v.cases.is_empty() || !v.default_target.is_empty()))
                || (switch && (v.field.is_empty() || v.default_target.is_empty() || v.cases.is_empty()))
                || v.attempts < 0
                || v.backoff_millis < 0
                || v.backoff_millis > 1 << 45
                || v.millis < 0
                || v.millis > 315_360_000_000
                || (!timer && v.millis != 0)
                || (!v.retry_delays.is_empty()
                    && (v.kind != "activity"
                        || v.retry_delays.len() as i64 != v.attempts - 1
                        || v.backoff_millis != 0
                        || v.retry_delays.iter().any(|d| !(0..=315_360_000_000).contains(d))))
            {
                return Err(invalid());
            }
        }
        if !graph_ok(steps) {
            return Err(invalid());
        }
        let key = Definition {
            name: name.into(),
            version,
        };
        let steps = steps.to_vec();
        self.call(move |s| {
            if let Some(prev) = s.defs.get(&key) {
                if *prev != steps {
                    return Err(conflict());
                }
                return Ok(());
            }
            let mut listed = Slice::default();
            listed.set(steps);
            s.emit(Transition {
                kind: "register".into(),
                at: now_millis(),
                definition: key,
                steps: listed,
                ..Transition::default()
            })
        })?;
        Ok(())
    }

    /// Starts the run `id`, which no start request is bound to: a run that exists is refused as `Exists`, and
    /// `start_once` of the same id is then a start conflict. Go's `Start`.
    pub fn start(
        &self,
        id: &str,
        name: &str,
        version: i64,
        queue: &str,
        input: &[u8],
        attrs: &[(String, String)],
    ) -> Result<()> {
        self.begin(true, id, name, version, queue, input, attrs)?;
        Ok(())
    }

    /// Starts the run `id` unless it exists. Whether it was made now; the same request again is not an error,
    /// and another request under the same name is a start conflict. Go's `StartOnce`, whose attributes are a map:
    /// of pairs that repeat a key the last is the key's value, as it would be in the map, and it is that map
    /// which is checked, compared with an earlier start, and written.
    #[allow(clippy::too_many_arguments)]
    fn begin(
        &self,
        plain: bool,
        id: &str,
        name: &str,
        version: i64,
        queue: &str,
        input: &[u8],
        attrs: &[(String, String)],
    ) -> Result<bool> {
        if !label(id)
            || !label(name)
            || !label(queue)
            || version < 1
            || input.len() > TRANSITION_LIMIT
            || !valid_json(input)
        {
            return Err(invalid());
        }
        let attrs: Vec<(String, String)> = attrs
            .iter()
            .cloned()
            .collect::<std::collections::BTreeMap<_, _>>()
            .into_iter()
            .collect();
        let mut size = 0;
        for (k, v) in &attrs {
            if !label(k) {
                return Err(invalid());
            }
            size += k.len() + v.len();
            if size > TRANSITION_LIMIT {
                return Err(limit());
            }
        }
        let def = Definition {
            name: name.into(),
            version,
        };
        let (id, queue, input) = (id.to_string(), queue.to_string(), input.to_vec());
        let created = self.call(move |s| {
            if let Some(r) = s.runs.get(&id) {
                if plain {
                    return Err(Error::new(Kind::Exists, "run exists"));
                }
                if r.unbound {
                    return Err(start_conflict());
                }
                let a = &r.start;
                let had = a.attrs.as_deref().unwrap_or_default();
                if a.definition != def
                    || a.queue != queue
                    || a.data.get().unwrap_or_default() != input
                    || had.len() != attrs.len()
                    || attrs
                        .iter()
                        .any(|(k, v)| !had.iter().any(|(old, was)| old == k && was == v))
                {
                    return Err(start_conflict());
                }
                return Ok(false);
            }
            if !s.defs.contains_key(&def) {
                return Err(invalid());
            }
            let mut data = Slice::default();
            data.set(input);
            s.emit(Transition {
                kind: if plain { "plain" } else { "start" }.into(),
                at: now_millis(),
                run: id,
                definition: def,
                queue,
                data,
                attrs: Some(attrs),
                ..Transition::default()
            })?;
            Ok(true)
        })?;
        Ok(created.unwrap_or(false))
    }

    /// Starts the run `id` unless it exists, bound to the start request. Go's `StartOnce`.
    pub fn start_once(
        &self,
        id: &str,
        name: &str,
        version: i64,
        queue: &str,
        input: &[u8],
        attrs: &[(String, String)],
    ) -> Result<bool> {
        self.begin(false, id, name, version, queue, input, attrs)
    }

    /// Leases the activity that has been due longest in `queue`, for `lease_millis`, after expiring the leases
    /// that ran out before it. `None` when nothing is due. Go's `Poll`, which takes a `time.Duration` and uses its
    /// whole milliseconds.
    ///
    /// Go's lease is a `time.Duration`, which holds no more than [`MAX_LEASE_MILLIS`]: a longer one is refused,
    /// and so is one whose deadline is past the last instant a transition can carry. Both are refused before
    /// the poll writes anything.
    pub fn poll(&self, queue: &str, lease_millis: i64) -> Result<Option<Task>> {
        if !label(queue) || !(1..=MAX_LEASE_MILLIS).contains(&lease_millis) {
            return Err(invalid());
        }
        let queue = queue.to_string();
        let task = self.call(move |s| {
            let mut token = String::new();
            for _ in 0..32 {
                let now = now_millis();
                let Some(leased_until) = now.checked_add(lease_millis) else {
                    return Err(invalid());
                };
                let Some((due, run)) = s.queues.get(&queue).and_then(|q| q.first().cloned()) else {
                    return Ok(None);
                };
                if due > now {
                    return Ok(None);
                }
                // Acquire entropy before staging any expirations in this poll.
                if token.is_empty() {
                    let mut b = [0u8; 16];
                    seam::random_bytes(&mut b).map_err(dostoevsky_core::node::from_io)?;
                    token = dostoevsky_format::sha256::hex(&b);
                }
                let r = &s.runs[&run];
                let step = s.defs[&r.start.definition][r.step].clone();
                if !r.token.is_empty() {
                    let expired = r.token.clone();
                    let due = step.retry_due(r.attempt, now);
                    s.emit(Transition {
                        kind: "timeout".into(),
                        run,
                        at: now,
                        due,
                        token: expired,
                        ..Transition::default()
                    })?;
                    continue;
                }
                if step.kind == "timer" {
                    // The timer is due: one record fires it and enters the next step, so a kill leaves all of it or none.
                    s.emit(Transition {
                        kind: "fire".into(),
                        run,
                        at: now,
                        ..Transition::default()
                    })?;
                    continue;
                }
                s.emit(Transition {
                    kind: "lease".into(),
                    run: run.clone(),
                    at: now,
                    due: leased_until,
                    token: token.clone(),
                    ..Transition::default()
                })?;
                let r = &s.runs[&run];
                return Ok(Some(Task {
                    run,
                    activity: step.name,
                    token,
                    step: r.step as i64,
                    attempt: r.attempt,
                    input: bytes_of(&r.value),
                }));
            }
            Ok(None)
        })?;
        Ok(task.flatten())
    }

    /// Ends a leased activity with its value, or with a failure when `failure` is not empty. A token that is not
    /// the run's, or whose lease ran out, is stale. Go's `Finish`.
    pub fn finish(&self, id: &str, token: &str, value: Option<&[u8]>, failure: &[u8]) -> Result<()> {
        if value.map_or(0, <[u8]>::len) > TRANSITION_LIMIT || failure.len() > TRANSITION_LIMIT {
            return Err(limit());
        }
        let (id, token, failure) = (id.to_string(), token.to_string(), failure.to_vec());
        let value = value.map(<[u8]>::to_vec);
        self.call(move |s| {
            let Some(r) = s.runs.get(&id) else {
                return Err(missing());
            };
            let now = now_millis();
            if token.is_empty() || r.token != token || r.due <= now {
                return Err(stale());
            }
            let mut t = Transition {
                kind: "finish".into(),
                at: now,
                run: id,
                token,
                ..Transition::default()
            };
            if !failure.is_empty() {
                t.kind = "failure".into();
                t.data.set(failure);
                // Go's sum, which wraps.
                t.due = s.defs[&r.start.definition][r.step].retry_due(r.attempt, now);
            } else {
                // Go's `bytes.Clone` keeps a nil value nil; it is not JSON either way.
                if !valid_json(value.as_deref().unwrap_or_default()) {
                    return Err(invalid());
                }
                if let Some(value) = value {
                    t.data.set(value);
                }
            }
            s.emit(t)
        })?;
        Ok(())
    }

    /// Extends the lease of the current attempt to `lease_millis` from now. A token that is not the run's, or
    /// whose lease ran out, is stale. Written to the log, though it adds no history event. Go's `Heartbeat`.
    pub fn heartbeat(&self, id: &str, token: &str, lease_millis: i64) -> Result<()> {
        if !(1..=MAX_LEASE_MILLIS).contains(&lease_millis) {
            return Err(invalid());
        }
        let (id, token) = (id.to_string(), token.to_string());
        self.call(move |s| {
            let Some(r) = s.runs.get(&id) else {
                return Err(missing());
            };
            let now = now_millis();
            if token.is_empty() || r.token != token || r.due <= now {
                return Err(stale());
            }
            let Some(due) = now.checked_add(lease_millis) else {
                return Err(invalid());
            };
            s.emit(Transition {
                kind: "heartbeat".into(),
                at: now,
                run: id,
                token,
                due,
                ..Transition::default()
            })
        })?;
        Ok(())
    }

    /// Ends a leased activity with a failure that is not retried, whatever attempts are left: ActivityFailed, then
    /// WorkflowFailed. An empty reason is invalid; a token that is not the run's, or whose lease ran out, is stale.
    /// Go's `FailPermanent`.
    pub fn fail_permanent(&self, id: &str, token: &str, reason: &[u8]) -> Result<()> {
        if reason.is_empty() {
            return Err(invalid());
        }
        if reason.len() > TRANSITION_LIMIT {
            return Err(limit());
        }
        let (id, token, reason) = (id.to_string(), token.to_string(), reason.to_vec());
        self.call(move |s| {
            let Some(r) = s.runs.get(&id) else {
                return Err(missing());
            };
            let now = now_millis();
            if token.is_empty() || r.token != token || r.due <= now {
                return Err(stale());
            }
            let mut t = Transition {
                kind: "permanent".into(),
                at: now,
                run: id,
                token,
                ..Transition::default()
            };
            t.data.set(reason);
            s.emit(t)
        })?;
        Ok(())
    }

    /// Cancels a run that has not ended, whether it is ready, leased or waiting: WorkflowCancelled, after which its
    /// lease token is stale and its queue no longer holds it. A run that ended is left as it is; a run that does not
    /// exist is missing. Go's `Cancel`, for a run without children, which this store does not have.
    pub fn cancel(&self, id: &str) -> Result<()> {
        let id = id.to_string();
        self.call(move |s| {
            let Some(r) = s.runs.get(&id) else {
                return Err(missing());
            };
            if r.ending().is_some() {
                return Ok(());
            }
            s.emit(Transition {
                kind: "cancel".into(),
                at: now_millis(),
                run: id,
                ..Transition::default()
            })
        })?;
        Ok(())
    }

    /// The run's events after the sequence number `after`, at most `limit` of them. A run that does not exist
    /// has none. Go's `History`.
    pub fn history(&self, id: &str, after: i64, limit: i64) -> Result<Vec<Event>> {
        if !(1..=1000).contains(&limit) {
            return Err(invalid());
        }
        let id = id.to_string();
        let events = self.call(move |s| {
            let Some(r) = s.runs.get(&id) else {
                return Ok(Vec::new());
            };
            let from = r.history.partition_point(|e| e.sequence <= after);
            let to = from + (limit as usize).min(r.history.len() - from);
            Ok(r.history[from..to].to_vec())
        })?;
        Ok(events.unwrap_or_default())
    }

    /// What the run is, or `missing`. Describes only what the store holds: a run's attributes are those it started
    /// with, until the store can change them. The contract's `describe`.
    pub fn describe(&self, id: &str) -> Result<Description> {
        let id = id.to_string();
        let found = self.call(move |s| {
            let Some(r) = s.runs.get(&id) else {
                return Err(missing());
            };
            let state = s.state_name(r);
            let ended = r.ending().is_some();
            Ok(Description {
                id: id.clone(),
                name: r.start.definition.name.clone(),
                queue: r.start.queue.clone(),
                state: state.to_string(),
                version: r.start.definition.version,
                step: r.step as i64,
                attempt: if state == "completed" {
                    State::completed_attempt(r)
                } else {
                    r.attempt
                },
                due_millis: if ended { 0 } else { r.due },
                value: bytes_of(&r.value),
                attributes: r.attrs.clone(),
            })
        })?;
        found.ok_or_else(missing)
    }

    /// Changes the attributes of a run: each given key is set, the others stay, and one `AttributesUpdated` event
    /// records what was given. A run that does not exist is missing; nothing given changes nothing; an empty key is
    /// invalid. Go's `SetAttributes`.
    pub fn set_attributes(&self, id: &str, attrs: &[(String, String)]) -> Result<()> {
        let attrs: Vec<(String, String)> = attrs
            .iter()
            .cloned()
            .collect::<std::collections::BTreeMap<_, _>>()
            .into_iter()
            .collect();
        let mut size = 0;
        for (k, v) in &attrs {
            size += k.len() + v.len();
        }
        if size > TRANSITION_LIMIT {
            return Err(limit());
        }
        let id = id.to_string();
        self.call(move |s| {
            if !s.runs.contains_key(&id) {
                return Err(missing());
            }
            if attrs.is_empty() {
                return Ok(());
            }
            if attrs.iter().any(|(k, _)| !label(k)) {
                return Err(invalid());
            }
            s.emit(Transition {
                kind: "attributes".into(),
                at: now_millis(),
                run: id,
                attrs: Some(attrs),
                ..Transition::default()
            })
        })?;
        Ok(())
    }

    /// Whether a definition of this name and version is registered.
    pub fn has_definition(&self, name: &str, version: i64) -> Result<bool> {
        let key = Definition {
            name: name.into(),
            version,
        };
        let found = self.call(move |s| Ok(s.defs.contains_key(&key)))?;
        Ok(found.unwrap_or(false))
    }

    /// The ids of the runs in `state` (any state when it is empty), in order, after `after`, at most `limit`. The
    /// contract's `list`.
    pub fn list(&self, state: &str, after: &str, limit: i64) -> Result<Vec<String>> {
        self.find_in_state(None, state, after, limit)
    }

    /// The runs that have the attribute `key` equal to `value`, filtered like `list`. The contract's `find`.
    pub fn find_in_state(
        &self,
        attribute: Option<(&str, &str)>,
        state: &str,
        after: &str,
        limit: i64,
    ) -> Result<Vec<String>> {
        if !(1..=1000).contains(&limit) {
            return Err(invalid());
        }
        let (state, after) = (state.to_string(), after.to_string());
        let attribute = attribute.map(|(k, v)| (k.to_string(), v.to_string()));
        let ids = self.call(move |s| {
            let mut ids: Vec<&String> = s
                .runs
                .iter()
                .filter(|(id, r)| {
                    id.as_str() > after.as_str()
                        && (state.is_empty() || s.state_name(r) == state)
                        && attribute
                            .as_ref()
                            .is_none_or(|(k, v)| r.attrs.iter().any(|(ak, av)| ak == k && av == v))
                })
                .map(|(id, _)| id)
                .collect();
            ids.sort();
            Ok(ids.into_iter().take(limit as usize).cloned().collect::<Vec<String>>())
        })?;
        Ok(ids.unwrap_or_default())
    }

    /// When the first run of the queue comes due, or `None` when none is waiting for a worker. The contract's
    /// `next_due`.
    pub fn next_due(&self, queue: &str) -> Result<Option<i64>> {
        if !label(queue) {
            return Err(invalid());
        }
        let queue = queue.to_string();
        let due = self.call(move |s| Ok(s.queues.get(&queue).and_then(|q| q.first()).map(|(due, _)| *due)))?;
        Ok(due.flatten())
    }

    /// Accepts a signal by key, as Go's `Signal`: a key names one signal for good. The same key with the same name and
    /// bytes again is accepted and writes nothing; with others it is a conflict; a run that has ended is closed. A signal
    /// of the name a run is waiting for is consumed at once; else it is kept, and the run's waits consume it, oldest
    /// first, as it reaches them.
    pub fn signal_key(&self, id: &str, key: &str, name: &str, value: &[u8]) -> Result<()> {
        if value.len() > TRANSITION_LIMIT {
            return Err(limit());
        }
        if key.is_empty() || name.is_empty() || !valid_json(value) {
            return Err(invalid());
        }
        let (id, key, name, value) = (id.to_string(), key.to_string(), name.to_string(), value.to_vec());
        self.call(move |s| {
            let Some(r) = s.runs.get(&id) else {
                return Err(missing());
            };
            if let Some(old) = r.inbox.iter().find(|x| x.key == key) {
                if old.name == name && old.value == value {
                    return Ok(());
                }
                return Err(Error::new(Kind::Conflict, "signal ID conflict"));
            }
            if r.ending().is_some() {
                return Err(Error::other("run closed".to_string()));
            }
            let mut data = Slice::default();
            data.set(value);
            s.emit(Transition {
                kind: "signalkey".into(),
                run: id,
                key,
                signal_name: name,
                at: now_millis(),
                data,
                ..Transition::default()
            })
        })?;
        Ok(())
    }

    /// Delivers a JSON value to the named wait at the expected zero-based step. Early, repeated and stale signals
    /// are a conflict. The next activity receives the value. A signal is acknowledged after it is durable. Go's
    /// `Signal`.
    pub fn signal(&self, id: &str, step: i64, name: &str, value: &[u8]) -> Result<()> {
        if value.len() > TRANSITION_LIMIT {
            return Err(limit());
        }
        if !label(id) || !label(name) || step < 0 || !valid_json(value) {
            return Err(invalid());
        }
        let (id, name, value) = (id.to_string(), name.to_string(), value.to_vec());
        self.call(move |s| {
            if !s.runs.contains_key(&id) {
                return Err(missing());
            }
            if !s.waiting(&id, &name, step) {
                return Err(conflict());
            }
            let mut data = Slice::default();
            data.set(value);
            s.emit(Transition {
                kind: "signal".into(),
                run: id,
                signal_step: step,
                signal_name: name,
                at: now_millis(),
                data,
                ..Transition::default()
            })
        })?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
