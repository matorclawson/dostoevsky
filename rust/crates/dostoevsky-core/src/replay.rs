//! Mirrors the replayer of `checkpoint3.go` (`replayer3`): frames applied to a [`LogState`] one at a time, the way
//! opening a store applies them. Records and commits advance the state, topic definitions extend the table, and a
//! checkpoint, which is several frames, is checked and adopted when its last frame arrives. A checkpoint adopted
//! into an empty state is the starting point. One that arrives into a state that is not empty must agree with it
//! (same partitions, next offsets and groups; floors may have risen), so a checkpoint that disagrees with the
//! frames before it is reported instead of trusted.
//!
//! Go's replayer calls `OnRecord` and `OnCommit` after it has applied a frame. Here [`Replayer::frame`] returns
//! what it applied, and the caller acts on it: the same order, without a stored callback.

use crate::logstate::{LogError, LogState, Partition};
use dostoevsky_format::checkpoint3::{begin_checkpoint3, Checkpoint3, CheckpointError, CpBuilder, F3_CP_BEGIN};
use dostoevsky_format::frame3::{
    parse_commit3, parse_record3, parse_topic_def3, Commit3, Frame3Error, Record3, F3_COMMIT, F3_FENCE, F3_RECORD,
    F3_TOPIC_DEF,
};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayError {
    Frame(Frame3Error),
    Checkpoint(CheckpointError),
    Log(LogError),
    /// A checkpoint that is valid in itself but does not follow from the frames before it. In Go this wraps both
    /// `errCheckpointInvalid` and the log state's error.
    Disagrees(LogError),
}

impl fmt::Display for ReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReplayError::Frame(e) => e.fmt(f),
            ReplayError::Checkpoint(e) => e.fmt(f),
            ReplayError::Log(e) => e.fmt(f),
            ReplayError::Disagrees(e) => {
                write!(
                    f,
                    "checkpoint: invalid: a checkpoint disagrees with the frames before it: {e}"
                )
            }
        }
    }
}

impl std::error::Error for ReplayError {}

impl From<Frame3Error> for ReplayError {
    fn from(e: Frame3Error) -> ReplayError {
        ReplayError::Frame(e)
    }
}

impl From<CheckpointError> for ReplayError {
    fn from(e: CheckpointError) -> ReplayError {
        ReplayError::Checkpoint(e)
    }
}

impl From<LogError> for ReplayError {
    fn from(e: LogError) -> ReplayError {
        ReplayError::Log(e)
    }
}

/// What one frame did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied<'a> {
    /// A record, already applied to the state.
    Record(Record3<'a>),
    /// A commit, already applied to the state.
    Commit(Commit3<'a>),
    /// A checkpoint was completed and adopted.
    Checkpoint,
    /// Anything else: a topic definition, a fence, or a frame inside a checkpoint that is not yet complete.
    Other,
}

#[derive(Debug, Default)]
pub struct Replayer {
    cp: Option<CpBuilder>,
    /// When set, the segment the frames come from: a checkpoint that names another segment is refused, because a
    /// checkpoint copied or restored from elsewhere must not be trusted.
    pub want_segment: Option<u64>,
    /// Complete checkpoints seen.
    pub checkpoints: usize,
    pub fences: usize,
}

impl Replayer {
    pub fn new() -> Replayer {
        Replayer::default()
    }

    /// True between the first frame of a checkpoint and its last: if the data ends here the checkpoint is torn and
    /// has had no effect on the state.
    pub fn in_checkpoint(&self) -> bool {
        self.cp.is_some()
    }

    /// Applies one frame to `st`.
    pub fn frame<'a>(&mut self, st: &mut LogState, typ: u8, body: &'a [u8]) -> Result<Applied<'a>, ReplayError> {
        if let Some(builder) = self.cp.as_mut() {
            if !builder.add(typ, body)? {
                return Ok(Applied::Other);
            }
            let cp = self.cp.take().expect("checked above").cp;
            if let Some(want) = self.want_segment.filter(|want| *want != cp.segment) {
                return Err(CheckpointError::Invalid(format!(
                    "checkpoint names segment {} inside segment {want}",
                    cp.segment
                ))
                .into());
            }
            self.checkpoints += 1;
            adopt(st, &cp)?;
            return Ok(Applied::Checkpoint);
        }
        match typ {
            F3_CP_BEGIN => self.cp = Some(begin_checkpoint3(body)?),
            F3_RECORD => {
                let rec = parse_record3(body)?;
                st.apply_record(rec.partition, rec.offset)?;
                return Ok(Applied::Record(rec));
            }
            F3_COMMIT => {
                let c = parse_commit3(body)?;
                st.apply_commit(&c)?;
                return Ok(Applied::Commit(c));
            }
            F3_TOPIC_DEF => {
                let d = parse_topic_def3(body)?;
                // Go refuses a number that is negative as an int, which only a 32-bit build can see.
                st.define(
                    d.partition,
                    Partition {
                        topic: d.topic.to_vec(),
                        number: i64::from(d.number),
                    },
                )?;
            }
            F3_FENCE => {
                if !body.is_empty() {
                    return Err(Frame3Error::Invalid(format!("a fence frame with a {}-byte body", body.len())).into());
                }
                self.fences += 1;
            }
            _ => return Err(Frame3Error::Invalid(format!("frame type {typ} outside a checkpoint")).into()),
        }
        Ok(Applied::Other)
    }
}

fn adopt(st: &mut LogState, cp: &Checkpoint3) -> Result<(), ReplayError> {
    let mut other = LogState::new();
    other.load(cp)?;
    if !st.is_empty() {
        st.checkpoint_follows(&other).map_err(ReplayError::Disagrees)?;
    }
    *st = other;
    Ok(())
}
