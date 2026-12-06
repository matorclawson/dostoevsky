use serde::{Deserialize, Serialize};

/// The event body is independent of the access domain of its transport topic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventV1 {
    pub id: String,
    pub collections: Vec<String>,
    #[serde(rename = "type")]
    pub event_type: String,
    pub actor: String,
    pub timestamp: UtcTimestamp,
    pub content: String,
    pub references: Vec<Reference>,
    pub source: Source,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub relation: String,
    pub event_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub repo: String,
    pub commit: String,
    pub path: String,
    /// Inclusive, one-based first and last lines in the cited revision.
    pub lines: SourceLines,
}

/// Inclusive, one-based line range. The wire representation is [first, last].
#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "[u32; 2]", into = "[u32; 2]")]
pub struct SourceLines([u32; 2]);

impl TryFrom<[u32; 2]> for SourceLines {
    type Error = &'static str;

    fn try_from([first, last]: [u32; 2]) -> Result<Self, Self::Error> {
        if first == 0 || last < first {
            return Err("source lines require 1 <= first <= last");
        }
        Ok(Self([first, last]))
    }
}

impl From<SourceLines> for [u32; 2] {
    fn from(lines: SourceLines) -> Self {
        lines.0
    }
}

/// UTC RFC 3339 with nanosecond precision. Store a sortable timestamp without its zone suffix.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct UtcTimestamp(String);

impl TryFrom<String> for UtcTimestamp {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let error = "expected a UTC RFC 3339 timestamp with at most nine fractional digits";
        let body = text.strip_suffix('Z').or_else(|| text.strip_suffix("+00:00")).ok_or(error)?;
        let (whole, fraction) = match body.split_once('.') {
            Some((whole, digits)) if (1..=9).contains(&digits.len()) && digits.bytes().all(|d| d.is_ascii_digit()) => {
                (whole, digits.trim_end_matches('0'))
            }
            Some(_) => return Err(error),
            None => (body, ""),
        };
        if whole.len() != 19 || whole.as_bytes()[13] != b':' || whole.as_bytes()[16] != b':'
            || dostoevsky_format::gotime::parse_rfc3339(text.as_bytes()).is_none()
        {
            return Err(error);
        }
        let canonical = if fraction.is_empty() { whole.to_owned() } else { format!("{whole}.{fraction}") };
        Ok(Self(canonical))
    }
}

impl From<UtcTimestamp> for String {
    fn from(timestamp: UtcTimestamp) -> Self {
        timestamp.0 + "Z"
    }
}
