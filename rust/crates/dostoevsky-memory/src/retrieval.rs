use crate::event::{EventV1, Source};
use crate::event::{Reference, UtcTimestamp};
use std::collections::BTreeSet;
use std::time::Instant;

pub struct TopicEvent {
    pub domain: String,
    pub event: EventV1,
}

#[derive(Default)]
pub struct Filters {
    pub collection: Option<String>,
    pub event_type: Option<String>,
    pub actor: Option<String>,
    pub from_inclusive: Option<UtcTimestamp>,
    pub until_exclusive: Option<UtcTimestamp>,
}

pub struct SearchRequest {
    pub text: String,
    pub filters: Filters,
    /// Supplied by the caller's authorization layer. An empty set grants no access.
    pub allowed_domains: BTreeSet<String>,
    pub max_results: usize,
    pub max_bytes: usize,
    pub deadline: Instant,
}

pub struct Hit {
    pub event_id: String,
    pub source: Source,
    pub references: Vec<Reference>,
    pub snippet: String,
    pub score: f64,
}

pub struct IndexStats {
    pub schema_version: u32,
    pub events: u64,
    pub disk_bytes: u64,
}

pub trait Retrieval {
    type Error;

    fn build(&mut self, events: &mut dyn Iterator<Item = TopicEvent>) -> Result<(), Self::Error>;
    fn append(&mut self, event: TopicEvent) -> Result<(), Self::Error>;
    /// Restrict the domains opened or queried before inspecting any event.
    fn search(&self, request: &SearchRequest) -> Result<Vec<Hit>, Self::Error>;
    fn stats(&self) -> Result<IndexStats, Self::Error>;
}
