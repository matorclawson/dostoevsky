//! Mirrors `stream.go`: the interfaces a store offers, and the two loops built on them.

use crate::errors::{Error, Kind, Result};
use crate::node::{Context, Message, Node, Partition, Position, Record};
use std::sync::Arc;

/// Go's `Publisher`.
pub trait Publisher {
    fn publish(&self, ctx: &Context, topic: &str, m: Message) -> Result<Record>;
}

/// Go's `Reader`.
pub trait Reader {
    fn read(&self, ctx: &Context, p: &Partition, offset: i64, wait: bool) -> Result<Record>;
}

/// Go's `Checkpointer`.
pub trait Checkpointer {
    fn position(&self, ctx: &Context, p: &Partition, group: &str) -> Result<Position>;
    fn commit(&self, ctx: &Context, p: &Partition, group: &str, offset: i64, state: Option<&[u8]>) -> Result<()>;
}

/// Go's `Store`.
pub trait Store: Publisher + Reader + Checkpointer {}
impl<T: Publisher + Reader + Checkpointer> Store for T {}

impl Publisher for Arc<Node> {
    fn publish(&self, ctx: &Context, topic: &str, m: Message) -> Result<Record> {
        Node::publish(self, ctx, topic, m)
    }
}

impl Reader for Arc<Node> {
    fn read(&self, ctx: &Context, p: &Partition, offset: i64, wait: bool) -> Result<Record> {
        Node::read(self, ctx, p, offset, wait)
    }
}

impl Checkpointer for Arc<Node> {
    fn position(&self, ctx: &Context, p: &Partition, group: &str) -> Result<Position> {
        Node::position(self, ctx, p, group)
    }
    fn commit(&self, ctx: &Context, p: &Partition, group: &str, offset: i64, state: Option<&[u8]>) -> Result<()> {
        Node::commit(self, ctx, p, group, offset, state)
    }
}

/// How a fold's state is stored with a commit. Go's `Fold` uses `encoding/json` on any type; here the caller
/// says how its type is written and read.
pub struct StateCodec<'a, S> {
    pub encode: &'a dyn Fn(&S) -> Result<Vec<u8>>,
    pub decode: &'a dyn Fn(&[u8]) -> Result<S>,
}

/// Processes a partition until cancellation or an error. Each successful reduction commits its state with the
/// input offset. Use a pure reducer. It may run again after a crash or a competing consumer's commit. Go's
/// `Fold`.
pub fn fold<S, T: Reader + Checkpointer>(
    ctx: &Context,
    s: &T,
    p: &Partition,
    group: &str,
    initial: S,
    codec: StateCodec<'_, S>,
    reduce: &mut dyn FnMut(&Context, S, &Record) -> Result<S>,
) -> Result<()> {
    let mut pos = s.position(ctx, p, group)?;
    let mut state = initial;
    if pos.next > 0 {
        state = (codec.decode)(pos.state.as_deref().unwrap_or_default())
            .map_err(|e| Error::other(format!("decode {group} state: {e}")))?;
    }
    loop {
        let r = s.read(ctx, p, pos.next, true)?;
        let next = reduce(ctx, state, &r)?;
        let data = (codec.encode)(&next)?;
        s.commit(ctx, p, group, pos.next, Some(&data))?;
        state = next;
        pos.next += 1;
    }
}

/// What `pipe` makes of a record: the key and the value of the record it publishes.
pub type Transform<'a> = dyn FnMut(&Context, &Record) -> Result<(String, Option<Vec<u8>>)> + 'a;

/// Transforms one input record into one output record, then checkpoints the input. Its deterministic output ID
/// makes replay after a lost response safe even when input and output belong to different owners. The transform
/// must produce identical keys and values on every replay. Go's `Pipe`.
pub fn pipe<T: Store>(
    ctx: &Context,
    s: &T,
    from: &Partition,
    group: &str,
    to: &str,
    transform: &mut Transform<'_>,
) -> Result<()> {
    if from.topic == to {
        return Err(Error::new(
            Kind::Invalid,
            "invalid argument: pipe requires distinct topics",
        ));
    }
    let mut pos = s.position(ctx, from, group)?;
    loop {
        let r = s.read(ctx, from, pos.next, true)?;
        let (key, value) = transform(ctx, &r)?;
        let id = format!("pipe/{group}/{}/{}/{}", from.topic, from.number, r.offset);
        s.publish(ctx, to, Message { key, value, id })?;
        s.commit(ctx, from, group, r.offset, None)?;
        pos.next += 1;
    }
}
