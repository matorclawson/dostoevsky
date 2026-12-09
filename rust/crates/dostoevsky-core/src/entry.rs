//! The content of a frame of the legacy journal: Go's `entry` and the types it points to (`journal.go`, `node.go`,
//! `retention.go`), with `json.Marshal` and `json.Unmarshal` for them.
//!
//! Writing follows Go's encoder: fields in declaration order, embedded structs flattened in place, a nil slice or
//! map as `null`, bytes as base64, a pointer left out when nil. Reading follows Go's decoder as `gobind` describes
//! it, with unknown keys ignored, because that is what decides whether Go accepts a frame and what it then holds.
//!
//! The zone of a record's time is carried only where it must be. A time is moved to UTC when it is read, as long as
//! its year in UTC is within 0 to 9999, which is every time the engine writes. A time at either edge of those years,
//! written by another program in a zone that puts its UTC year outside them, keeps its zone, and is written back
//! with it: in UTC it could not be written at all, and a journal that held it could not be rewritten.

use dostoevsky_format::frame3::ZERO_INSTANT;
use dostoevsky_format::gobind::{
    field_of, kind, members_of_value, set_bytes, set_int, set_int_of, set_list_at, set_map_at, set_string, wrong,
    Decoded, Slice,
};
use dostoevsky_format::gojson::{self, Value, WriteOptions};
use dostoevsky_format::gotime::{self, Instant};

/// Go's `Config`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Config {
    pub node: String,
    pub nodes: Slice<String>,
    /// Topic names and their partition counts; `None` is Go's nil map.
    pub topics: Option<Vec<(String, i64)>>,
}

/// Go's `Record`: a `Partition`, a `Message`, the offset and the time.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub topic: String,
    pub number: i64,
    pub key: String,
    pub value: Slice<u8>,
    pub id: String,
    pub offset: i64,
    pub time: Instant,
    /// The zone the time is written in, in seconds east of UTC. Zero, which is UTC, for every time whose year in
    /// UTC is within 0 to 9999; otherwise the zone the time was read with.
    pub zone: i32,
}

impl Default for Record {
    /// Go's zero `time.Time` is the first instant of year 1, not of 1970.
    fn default() -> Record {
        Record {
            topic: String::new(),
            number: 0,
            key: String::new(),
            value: Slice::default(),
            id: String::new(),
            offset: 0,
            time: ZERO_INSTANT,
            zone: 0,
        }
    }
}

/// Go's `Position`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Position {
    pub next: i64,
    pub state: Slice<u8>,
}

/// Go's `retentionSeed`: where a partition starts after retention rewrote the journal, and its groups.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RetentionSeed {
    pub topic: String,
    pub number: i64,
    pub base: i64,
    pub groups: Option<Vec<(String, Position)>>,
}

/// Go's `checkpoint`: a group's commit.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Checkpoint {
    pub expected: Option<i64>,
    pub topic: String,
    pub number: i64,
    pub group: String,
    pub next: i64,
    pub state: Slice<u8>,
}

/// Go's `entry`. A frame holds one of the four, or a fence.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Entry {
    pub config: Option<Config>,
    pub record: Option<Record>,
    pub seed: Option<RetentionSeed>,
    pub check: Option<Checkpoint>,
    /// The marker frame written when 0.3.0 first opens a 0.2.x journal.
    pub fence: i64,
}

pub(crate) fn object(members: Vec<(&str, Value)>) -> Value {
    Value::Object(members.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

pub(crate) fn position_value(p: &Position) -> Value {
    object(vec![
        ("Next", Value::int(p.next)),
        ("State", Value::bytes(p.state.get())),
    ])
}

/// A `Record` as Go's `json.Marshal` writes it. It fails only for a time that cannot be written in its zone.
pub(crate) fn record_value(r: &Record) -> Result<Value, MarshalError> {
    let time = gotime::format_rfc3339(r.time, r.zone).ok_or_else(|| {
        // Go looks at the year first and at the zone after it.
        let zone_only = gotime::format_rfc3339(r.time, r.zone % 3600).is_some();
        let what = if zone_only {
            "zone hour outside of range [0,23]"
        } else {
            "year outside of range [0,9999]"
        };
        MarshalError(format!(
            "json: error calling MarshalJSON for type time.Time: Time.MarshalJSON: {what}"
        ))
    })?;
    Ok(object(vec![
        ("Topic", Value::text(r.topic.as_str())),
        ("Number", Value::int(r.number)),
        ("Key", Value::text(r.key.as_str())),
        ("Value", Value::bytes(r.value.get())),
        ("ID", Value::text(r.id.as_str())),
        ("Offset", Value::int(r.offset)),
        ("Time", Value::text(time)),
    ]))
}

/// Why an entry cannot be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarshalError(pub String);

impl Entry {
    /// Go's `json.Marshal(e)`. It fails only for a record whose time cannot be written in its zone: a year outside
    /// 0 to 9999 there, or a zone of 24 hours or more.
    pub fn marshal(&self) -> Result<Vec<u8>, MarshalError> {
        let mut top = Vec::new();
        if let Some(c) = &self.config {
            let nodes = match c.nodes.get() {
                None => Value::Null,
                Some(nodes) => Value::Array(nodes.iter().map(|n| Value::text(n.as_str())).collect()),
            };
            let topics = match &c.topics {
                None => Value::Null,
                Some(topics) => Value::map(topics.iter().map(|(k, n)| (k.clone(), Value::int(*n))).collect()),
            };
            top.push((
                "Config",
                object(vec![
                    ("Node", Value::text(c.node.as_str())),
                    ("Nodes", nodes),
                    ("Topics", topics),
                ]),
            ));
        }
        if let Some(r) = &self.record {
            top.push(("Record", record_value(r)?));
        }
        if let Some(s) = &self.seed {
            let groups = match &s.groups {
                None => Value::Null,
                Some(groups) => Value::map(groups.iter().map(|(k, p)| (k.clone(), position_value(p))).collect()),
            };
            top.push((
                "Seed",
                object(vec![
                    ("Topic", Value::text(s.topic.as_str())),
                    ("Number", Value::int(s.number)),
                    ("Base", Value::int(s.base)),
                    ("Groups", groups),
                ]),
            ));
        }
        if let Some(c) = &self.check {
            let mut fields = Vec::new();
            if let Some(expected) = c.expected {
                fields.push(("Expected", Value::int(expected)));
            }
            fields.extend([
                ("Topic", Value::text(c.topic.as_str())),
                ("Number", Value::int(c.number)),
                ("Group", Value::text(c.group.as_str())),
                ("Next", Value::int(c.next)),
                ("State", Value::bytes(c.state.get())),
            ]);
            top.push(("Check", object(fields)));
        }
        if self.fence != 0 {
            top.push(("Fence", Value::int(self.fence)));
        }
        let mut out = Vec::new();
        gojson::write_value(&mut out, &object(top), WriteOptions::default());
        Ok(out)
    }

    /// Go's `json.Unmarshal(payload, &e)` into a zero entry: the text must be one JSON value and nothing else, and
    /// it must bind. The error has Go's words, except where a field's own decoder speaks: a time, or base64 text.
    pub fn unmarshal(payload: &[u8]) -> Decoded<Entry> {
        let value = gojson::unmarshal(payload)?;
        let mut e = Entry::default();
        bind_entry(&mut e, &value)?;
        Ok(e)
    }
}

impl Config {
    /// Go's `json.Unmarshal(raw, &c)` into a zero `Config`, with Go's words for an error.
    pub fn from_json(raw: &[u8]) -> Decoded<Config> {
        let value = gojson::unmarshal(raw)?;
        let mut c = Config::default();
        if let Some(fields) = members_of_value(&value, "dostoevsky.Config")? {
            bind_config_fields(&mut c, fields, "Config")?;
        }
        Ok(c)
    }
}

/// A field that is a pointer to a struct: `null` makes it nil, anything else binds into what is there or into a
/// new zero value.
fn pointer<T: Default>(to: &mut Option<T>, v: &Value, bind: impl Fn(&mut T, &Value) -> Decoded<()>) -> Decoded<()> {
    if matches!(v, Value::Null) {
        *to = None;
        return Ok(());
    }
    bind(to.get_or_insert_with(T::default), v)
}

/// The fields of a struct field of the entry. Go's error for a value of another kind names the field and its
/// type: `entry.Record of type dostoevsky.Record`.
fn fields<'a>(v: &'a Value, field: &str, go_type: &str) -> Decoded<&'a [(String, Value)]> {
    match v {
        Value::Object(m) => Ok(m),
        Value::Null => Ok(&[]),
        _ => wrong(field, v, go_type),
    }
}

// The names below are the ones Go 1.27.0's errors give the fields: the type the text is bound to, then each
// name on the way as the text wrote it, a member's key or an element's place among them. The embedded structs
// (`Partition`, `Message`, `Position`) are not in it. (Go 1.24.7 named the struct that holds the field, used the
// field's own spelling, put the embedded structs in, and stopped at a map or a list.)

fn bind_entry(e: &mut Entry, v: &Value) -> Decoded<()> {
    for (key, v) in members_of_value(v, "dostoevsky.entry")?.unwrap_or_default() {
        let name = format!("entry.{key}");
        match field_of(key, &["Config", "Record", "Seed", "Check", "Fence"]) {
            Some("Config") => pointer(&mut e.config, v, |c, v| {
                bind_config_fields(c, fields(v, &name, "dostoevsky.Config")?, &name)
            })?,
            Some("Record") => pointer(&mut e.record, v, |r, v| bind_record(r, v, &name))?,
            Some("Seed") => pointer(&mut e.seed, v, |s, v| bind_seed(s, v, &name))?,
            Some("Check") => pointer(&mut e.check, v, |c, v| bind_check(c, v, &name))?,
            Some("Fence") => set_int(&mut e.fence, &name, v)?,
            _ => {}
        }
    }
    Ok(())
}

/// Binds a `Config`'s fields. `path` is what Go's errors call the value here: `Config` when the whole text is a
/// `Config`, `entry.Config` (as the text spelled the key) inside an entry.
fn bind_config_fields(c: &mut Config, members: &[(String, Value)], path: &str) -> Decoded<()> {
    for (key, v) in members {
        let name = format!("{path}.{key}");
        match field_of(key, &["Node", "Nodes", "Topics"]) {
            Some("Node") => set_string(&mut c.node, &name, v)?,
            // An element of a list is not a struct field, and Go's error does not call it one.
            Some("Nodes") => set_list_at(&mut c.nodes, &name, "[]string", v, |at, s, v| match v {
                Value::Null | Value::String(_) => set_string(s, &name, v),
                _ => Err(format!(
                    "json: cannot unmarshal {} into {name}.{at} of type string",
                    kind(v)
                )),
            })?,
            Some("Topics") => set_map_at(&mut c.topics, &name, "map[string]int", v, |topic, n, v| {
                set_int(n, &format!("{name}.{topic}"), v)
            })?,
            _ => {}
        }
    }
    Ok(())
}

/// Go 1.27.0 binding a JSON value to a `time.Time`: `null` leaves the time alone; a string is decoded like any
/// other, escapes included, and then read as RFC 3339; anything else is refused. (Go 1.24.7 read the text between
/// the quotes as it stood, so it refused a time written with an escape.)
///
/// The time is then moved to UTC, unless its year in UTC is outside 0 to 9999: such a time keeps the zone it was
/// written with, because it can be written in no other.
fn set_time(to: &mut Instant, zone: &mut i32, v: &Value) -> Decoded<()> {
    match v {
        Value::Null => Ok(()),
        Value::String(text) => match gotime::parse_rfc3339_zoned(text.as_bytes()) {
            Some((t, written_in)) => {
                *to = t;
                *zone = if gotime::format_rfc3339_utc(t).is_some() {
                    0
                } else {
                    written_in
                };
                Ok(())
            }
            None => Err(format!("parsing time {text:?}")),
        },
        _ => Err("Time.UnmarshalJSON: input is not a JSON string".into()),
    }
}

pub(crate) fn bind_record(r: &mut Record, v: &Value, path: &str) -> Decoded<()> {
    for (key, v) in fields(v, path, "dostoevsky.Record")? {
        let name = format!("{path}.{key}");
        match field_of(key, &["Topic", "Number", "Key", "Value", "ID", "Offset", "Time"]) {
            Some("Topic") => set_string(&mut r.topic, &name, v)?,
            Some("Number") => set_int(&mut r.number, &name, v)?,
            Some("Key") => set_string(&mut r.key, &name, v)?,
            Some("Value") => set_bytes(&mut r.value, &name, v)?,
            Some("ID") => set_string(&mut r.id, &name, v)?,
            Some("Offset") => set_int_of(&mut r.offset, &name, "int64", v)?,
            Some("Time") => set_time(&mut r.time, &mut r.zone, v)?,
            _ => {}
        }
    }
    Ok(())
}

pub(crate) fn bind_position(p: &mut Position, v: &Value, path: &str) -> Decoded<()> {
    for (key, v) in fields(v, path, "dostoevsky.Position")? {
        let name = format!("{path}.{key}");
        match field_of(key, &["Next", "State"]) {
            Some("Next") => set_int_of(&mut p.next, &name, "int64", v)?,
            Some("State") => set_bytes(&mut p.state, &name, v)?,
            _ => {}
        }
    }
    Ok(())
}

fn bind_seed(s: &mut RetentionSeed, v: &Value, path: &str) -> Decoded<()> {
    for (key, v) in fields(v, path, "dostoevsky.retentionSeed")? {
        let name = format!("{path}.{key}");
        match field_of(key, &["Topic", "Number", "Base", "Groups"]) {
            Some("Topic") => set_string(&mut s.topic, &name, v)?,
            Some("Number") => set_int(&mut s.number, &name, v)?,
            Some("Base") => set_int_of(&mut s.base, &name, "int64", v)?,
            Some("Groups") => set_map_at(
                &mut s.groups,
                &name,
                "map[string]dostoevsky.Position",
                v,
                |group, p, v| bind_position(p, v, &format!("{name}.{group}")),
            )?,
            _ => {}
        }
    }
    Ok(())
}

fn bind_check(c: &mut Checkpoint, v: &Value, path: &str) -> Decoded<()> {
    for (key, v) in fields(v, path, "dostoevsky.checkpoint")? {
        let name = format!("{path}.{key}");
        match field_of(key, &["Expected", "Topic", "Number", "Group", "Next", "State"]) {
            Some("Expected") => match v {
                Value::Null => c.expected = None,
                Value::Number(_) => set_int_of(c.expected.get_or_insert(0), &name, "int64", v)?,
                _ => return wrong(&name, v, "int64"),
            },
            Some("Topic") => set_string(&mut c.topic, &name, v)?,
            Some("Number") => set_int(&mut c.number, &name, v)?,
            Some("Group") => set_string(&mut c.group, &name, v)?,
            Some("Next") => set_int_of(&mut c.next, &name, "int64", v)?,
            Some("State") => set_bytes(&mut c.state, &name, v)?,
            _ => {}
        }
    }
    Ok(())
}
