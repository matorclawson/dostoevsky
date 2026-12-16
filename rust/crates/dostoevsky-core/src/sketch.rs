//! Mirrors the Go package `sketch`: approximate analytics for streaming workloads. Row 13 of the port.
//!
//! Go's `time.Duration` and `Time.UnixNano` are counts of nanoseconds in an `int64`, and they are that here: a
//! duration and an instant are an `i64` of nanoseconds, so that every value Go can be given can be given here,
//! a negative one among them.

pub mod hll;
pub mod hot_topics;
pub mod latency;

pub use hll::HyperLogLog;
pub use hot_topics::{HotTopics, TopicScore};
pub use latency::LatencyHistogram;

/// What a sketch refuses, in Go's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error(pub(crate) &'static str);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Error {}
