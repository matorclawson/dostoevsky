//! Mirrors `logstate.go`: the state a log's frames add up to. Partition IDs and their names, each partition's
//! retention floor and next offset, and each consumer group's position. Replaying frames builds it, a checkpoint
//! carries it, and a checkpoint that arrives later must agree with it.
//!
//! Go keeps these in maps, and where several things are wrong at once it reports whichever its map order reaches
//! first, which differs from run to run. Here the maps are ordered, so the first in ascending order is reported.
//! The kind of the error is the same either way except in `retain`, `equal` and `checkpoint_follows`, where two
//! faults of different kinds can be present together.

use dostoevsky_format::checkpoint3::{Checkpoint3, CpGroup3, CpPartition3, CpTopic3};
use dostoevsky_format::frame3::Commit3;
use dostoevsky_format::goquote::quote_bytes;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// A topic and a partition number. Go's `Partition`, whose topic is a string that can hold any bytes when it comes
/// from a frame.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Partition {
    pub topic: Vec<u8>,
    pub number: i64,
}

/// Go's `%v` of a `Partition`.
impl fmt::Display for Partition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{{{} {}}}", String::from_utf8_lossy(&self.topic), self.number)
    }
}

/// A group's position: the next offset it will read and the state it stored with it. Go's `Position`; an empty
/// state is `None`, as Go's `cloneState` makes it nil.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Position {
    pub next: i64,
    pub state: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartState {
    /// The retention floor and the next offset to assign.
    pub base: i64,
    pub next: i64,
    pub groups: BTreeMap<Vec<u8>, Position>,
}

/// Which of Go's sentinels an error wraps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogKind {
    /// `errLogUndefinedPartition`
    UndefinedPartition,
    /// `errLogOffset`
    Offset,
    /// `errLogConflict`
    Conflict,
    /// `errLogLagging`
    Lagging,
    /// `errLogInvalid`
    Invalid,
    /// An error that wraps none of them.
    Plain,
}

/// An error of the log state, with Go's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogError {
    pub kind: LogKind,
    pub message: String,
}

impl LogError {
    fn new(kind: LogKind, rest: String) -> LogError {
        let lead = match kind {
            LogKind::UndefinedPartition => "log state: record or commit for a partition id with no definition: ",
            LogKind::Offset => "log state: record offset is not the partition's next offset: ",
            LogKind::Conflict => "log state: commit does not follow the group's position: ",
            LogKind::Lagging => "log state: a group is behind the requested retention floor: ",
            LogKind::Invalid => "log state: invalid: ",
            LogKind::Plain => "",
        };
        LogError {
            kind,
            message: format!("{lead}{rest}"),
        }
    }
}

impl fmt::Display for LogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for LogError {}

fn clone_state(b: &[u8]) -> Option<Vec<u8>> {
    (!b.is_empty()).then(|| b.to_vec())
}

fn state_bytes(s: &Option<Vec<u8>>) -> &[u8] {
    s.as_deref().unwrap_or_default()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogState {
    /// The manifest (JSON of the configuration), as the last checkpoint carried it.
    config: Vec<u8>,
    by_pid: BTreeMap<u32, Partition>,
    by_part: BTreeMap<Partition, u32>,
    parts: BTreeMap<u32, PartState>,
    next_pid: u32,
}

impl LogState {
    pub fn new() -> LogState {
        LogState::default()
    }

    pub fn is_empty(&self) -> bool {
        self.config.is_empty() && self.by_pid.is_empty()
    }

    pub fn config(&self) -> &[u8] {
        &self.config
    }

    pub fn set_config(&mut self, b: &[u8]) {
        self.config = b.to_vec();
    }

    /// How many partitions are defined.
    pub fn partition_count(&self) -> usize {
        self.by_pid.len()
    }

    pub fn partition(&self, pid: u32) -> Option<&Partition> {
        self.by_pid.get(&pid)
    }

    pub fn pid(&self, p: &Partition) -> Option<u32> {
        self.by_part.get(p).copied()
    }

    pub fn part(&self, pid: u32) -> Option<&PartState> {
        self.parts.get(&pid)
    }

    pub(crate) fn part_mut(&mut self, pid: u32) -> Option<&mut PartState> {
        self.parts.get_mut(&pid)
    }

    /// The ID the next new partition gets.
    pub(crate) fn next_pid(&self) -> u32 {
        self.next_pid
    }

    /// Every partition ID with its state, in ascending order.
    pub fn parts(&self) -> impl Iterator<Item = (u32, &PartState)> {
        self.parts.iter().map(|(pid, ps)| (*pid, ps))
    }

    /// Records that `pid` names `p`. Defining the same pair again is fine; any other reuse of the ID or the name
    /// is an error.
    pub fn define(&mut self, pid: u32, p: Partition) -> Result<(), LogError> {
        if let Some(old) = self.by_pid.get(&pid) {
            if *old != p {
                return Err(LogError::new(
                    LogKind::Invalid,
                    format!("partition id {pid} is {old}, redefined as {p}"),
                ));
            }
            return Ok(());
        }
        if let Some(other) = self.by_part.get(&p) {
            return Err(LogError::new(
                LogKind::Invalid,
                format!("{p} already has id {other}, redefined as {pid}"),
            ));
        }
        self.by_pid.insert(pid, p.clone());
        self.by_part.insert(p, pid);
        self.parts.insert(pid, PartState::default());
        if pid >= self.next_pid {
            // Go's uint32 wraps here when pid is the largest; `ensure` then refuses to hand out IDs only when the
            // counter is exactly the largest, so the wrap is kept.
            self.next_pid = pid.wrapping_add(1);
        }
        Ok(())
    }

    /// The ID of `p`, defining the next free one if it has none. Returns the ID and whether it was created.
    pub fn ensure(&mut self, p: Partition) -> Result<(u32, bool), LogError> {
        if let Some(pid) = self.by_part.get(&p) {
            return Ok((*pid, false));
        }
        if self.next_pid == u32::MAX {
            return Err(LogError::new(
                LogKind::Plain,
                "log state: partition ids exhausted".into(),
            ));
        }
        let pid = self.next_pid;
        self.define(pid, p)?;
        Ok((pid, true))
    }

    pub fn apply_record(&mut self, pid: u32, offset: u64) -> Result<(), LogError> {
        let Some(ps) = self.parts.get_mut(&pid) else {
            return Err(LogError::new(LogKind::UndefinedPartition, format!("id {pid}")));
        };
        if offset != ps.next as u64 {
            return Err(LogError::new(
                LogKind::Offset,
                format!("partition id {pid} expects {}, got {offset}", ps.next),
            ));
        }
        if ps.next == i64::MAX {
            return Err(LogError::new(LogKind::Offset, format!("partition id {pid} is full")));
        }
        ps.next += 1;
        Ok(())
    }

    pub fn apply_commit(&mut self, c: &Commit3) -> Result<(), LogError> {
        let Some(ps) = self.parts.get_mut(&c.partition) else {
            return Err(LogError::new(
                LogKind::UndefinedPartition,
                format!("id {}", c.partition),
            ));
        };
        if c.next == 0 && c.expected.is_none() {
            return Err(LogError::new(
                LogKind::Conflict,
                "next offset 0 without an expected offset".into(),
            ));
        }
        let expected = c.expected.unwrap_or(c.next.wrapping_sub(1));
        let at = ps.groups.get(c.group).map_or(0, |p| p.next);
        if expected != at as u64 || c.next <= expected || c.next > ps.next as u64 {
            return Err(LogError::new(
                LogKind::Conflict,
                format!(
                    "group {} at {at}, commit expects {expected} and moves to {} (partition ends at {})",
                    quote_bytes(c.group),
                    c.next,
                    ps.next
                ),
            ));
        }
        ps.groups.insert(
            c.group.to_vec(),
            Position {
                next: c.next as i64,
                state: clone_state(c.state),
            },
        );
        Ok(())
    }

    /// Raises the retention floors, all or none. A floor may not fall, may not pass the partition's end, and may
    /// not pass a group's position.
    pub fn retain(&mut self, floors: &BTreeMap<u32, i64>) -> Result<(), LogError> {
        for (pid, floor) in floors {
            let Some(ps) = self.parts.get(pid) else {
                return Err(LogError::new(LogKind::UndefinedPartition, format!("id {pid}")));
            };
            if *floor < ps.base || *floor > ps.next {
                return Err(LogError::new(
                    LogKind::Invalid,
                    format!(
                        "floor {floor} outside [{}, {}] for partition id {pid}",
                        ps.base, ps.next
                    ),
                ));
            }
            for (g, pos) in &ps.groups {
                if pos.next < *floor {
                    return Err(LogError::new(
                        LogKind::Lagging,
                        format!(
                            "group {} is at {}, floor {floor}, partition id {pid}",
                            quote_bytes(g),
                            pos.next
                        ),
                    ));
                }
            }
        }
        for (pid, floor) in floors {
            self.parts.get_mut(pid).expect("checked above").base = *floor;
        }
        Ok(())
    }

    /// The state as a checkpoint, in canonical order: partitions by ID, groups by partition ID and then name.
    pub fn snapshot(&self, id: u64, segment: u64) -> Checkpoint3 {
        let mut cp = Checkpoint3 {
            id,
            segment,
            config: self.config.clone(),
            ..Default::default()
        };
        for (pid, p) in &self.by_pid {
            let ps = &self.parts[pid];
            cp.topics.push(CpTopic3 {
                partition: *pid,
                number: p.number as u32,
                topic: p.topic.clone(),
            });
            cp.partitions.push(CpPartition3 {
                partition: *pid,
                base: ps.base as u64,
                next: ps.next as u64,
            });
            for (g, pos) in &ps.groups {
                cp.groups.push(CpGroup3 {
                    partition: *pid,
                    group: g.clone(),
                    next: pos.next as u64,
                    state: clone_state(state_bytes(&pos.state)),
                });
            }
        }
        cp
    }

    /// Replaces the state with a checkpoint's, after checking that the checkpoint is consistent in itself. On an
    /// error the state is unchanged.
    pub fn load(&mut self, cp: &Checkpoint3) -> Result<(), LogError> {
        let mut n = LogState::new();
        n.config = cp.config.clone();
        for t in &cp.topics {
            // Go refuses a number that is negative as an int, which a 32-bit build can see. On 64 bits none is.
            n.define(
                t.partition,
                Partition {
                    topic: t.topic.clone(),
                    number: i64::from(t.number),
                },
            )?;
        }
        let mut seen = BTreeSet::new();
        for p in &cp.partitions {
            if !n.parts.contains_key(&p.partition) || seen.contains(&p.partition) {
                return Err(LogError::new(
                    LogKind::Invalid,
                    format!("partition entry for id {} is undefined or repeated", p.partition),
                ));
            }
            if p.base > p.next || p.next > i64::MAX as u64 {
                return Err(LogError::new(
                    LogKind::Invalid,
                    format!("partition id {} has floor {} and next {}", p.partition, p.base, p.next),
                ));
            }
            seen.insert(p.partition);
            let ps = n.parts.get_mut(&p.partition).expect("checked above");
            (ps.base, ps.next) = (p.base as i64, p.next as i64);
        }
        if seen.len() != n.by_pid.len() {
            return Err(LogError::new(
                LogKind::Invalid,
                format!("{} partitions defined, {} described", n.by_pid.len(), seen.len()),
            ));
        }
        for g in &cp.groups {
            let Some(ps) = n.parts.get_mut(&g.partition) else {
                return Err(LogError::new(
                    LogKind::Invalid,
                    format!("group for undefined partition id {}", g.partition),
                ));
            };
            if g.next > ps.next as u64 {
                return Err(LogError::new(
                    LogKind::Invalid,
                    format!(
                        "group {} at {}, past the end {} of partition id {}",
                        quote_bytes(&g.group),
                        g.next,
                        ps.next,
                        g.partition
                    ),
                ));
            }
            if ps.groups.contains_key(&g.group) {
                return Err(LogError::new(
                    LogKind::Invalid,
                    format!(
                        "group {} repeated for partition id {}",
                        quote_bytes(&g.group),
                        g.partition
                    ),
                ));
            }
            ps.groups.insert(
                g.group.clone(),
                Position {
                    next: g.next as i64,
                    state: clone_state(state_bytes(&g.state)),
                },
            );
        }
        *self = n;
        Ok(())
    }

    fn same_names(&self, o: &LogState) -> Result<(), LogError> {
        let plain = |m: String| LogError::new(LogKind::Plain, m);
        if self.config != o.config {
            return Err(plain("manifest differs".into()));
        }
        if self.by_pid.len() != o.by_pid.len() {
            return Err(plain(format!(
                "{} partitions against {}",
                self.by_pid.len(),
                o.by_pid.len()
            )));
        }
        Ok(())
    }

    fn groups_differ(a: &PartState, b: &PartState, pid: u32) -> Result<(), LogError> {
        for (g, pos) in &a.groups {
            let same = b
                .groups
                .get(g)
                .is_some_and(|q| q.next == pos.next && state_bytes(&q.state) == state_bytes(&pos.state));
            if !same {
                return Err(LogError::new(
                    LogKind::Plain,
                    format!("group {} of partition id {pid} differs", quote_bytes(g)),
                ));
            }
        }
        Ok(())
    }

    /// Whether two states hold the same content; the error says what differs.
    pub fn equal(&self, o: &LogState) -> Result<(), LogError> {
        self.same_names(o)?;
        let none = Partition::default();
        for (pid, p) in &self.by_pid {
            // Go reads a missing entry as the zero partition.
            let theirs = o.by_pid.get(pid).unwrap_or(&none);
            if theirs != p {
                return Err(LogError::new(
                    LogKind::Plain,
                    format!("partition id {pid} is {p} against {theirs}"),
                ));
            }
            let a = &self.parts[pid];
            let Some(b) = o
                .parts
                .get(pid)
                .filter(|b| a.base == b.base && a.next == b.next && a.groups.len() == b.groups.len())
            else {
                return Err(LogError::new(
                    LogKind::Plain,
                    format!("partition id {pid} ({p}) differs"),
                ));
            };
            LogState::groups_differ(a, b, *pid)?;
        }
        Ok(())
    }

    /// Whether `o`, a checkpoint's state, can follow this state, which the frames before it built: everything
    /// matches except that floors may have risen, because retention is recorded only by a checkpoint. A raised
    /// floor may not pass a group.
    pub fn checkpoint_follows(&self, o: &LogState) -> Result<(), LogError> {
        self.same_names(o)?;
        let none = Partition::default();
        for (pid, p) in &self.by_pid {
            let theirs = o.by_pid.get(pid).unwrap_or(&none);
            if theirs != p {
                return Err(LogError::new(
                    LogKind::Plain,
                    format!("partition id {pid} is {p} against {theirs}"),
                ));
            }
            let a = &self.parts[pid];
            // The other state can lack this ID and still pass the check above: Go reads the missing name as the
            // zero partition, and this one may be exactly that (the empty topic, number 0). Go then dereferences
            // a nil part and panics. That is a fault in Go; here it is the error it should have been.
            let Some(b) = o.parts.get(pid) else {
                return Err(LogError::new(
                    LogKind::Plain,
                    format!("partition id {pid} ({p}) is not in the checkpoint"),
                ));
            };
            if a.next != b.next || b.base < a.base || a.groups.len() != b.groups.len() {
                return Err(LogError::new(
                    LogKind::Plain,
                    format!(
                        "partition id {pid} ({p}): next {}, floor {} here; the checkpoint says next {}, floor {}",
                        a.next, a.base, b.next, b.base
                    ),
                ));
            }
            if b.base > a.base {
                for (g, pos) in &b.groups {
                    if pos.next < b.base {
                        return Err(LogError::new(
                            LogKind::Lagging,
                            format!(
                                "floor of partition id {pid} ({p}) raised to {} past group {} at {}",
                                b.base,
                                quote_bytes(g),
                                pos.next
                            ),
                        ));
                    }
                }
            }
            LogState::groups_differ(a, b, *pid)?;
        }
        Ok(())
    }

    /// Every partition's next offset: what a segment index starts from. Go's `startNextOf`.
    pub fn start_next(&self) -> BTreeMap<u32, u64> {
        self.parts.iter().map(|(pid, ps)| (*pid, ps.next as u64)).collect()
    }
}

/// Go's `logState.String`.
impl fmt::Display for LogState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (pid, p) in &self.by_pid {
            let ps = &self.parts[pid];
            write!(f, "{pid}={p}[{},{}) groups={}; ", ps.base, ps.next, ps.groups.len())?;
        }
        Ok(())
    }
}
