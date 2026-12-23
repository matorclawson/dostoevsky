//! Stateful live-head projection (`state_key`, `supersedes_offset`, `HEAD` and `AS OF` views,
//! and bounded `LIVE_HEAD` role manifests) backed by a rebuildable invalidation bitmap.
use crate::handles::{
    format_handle, normalize_state_key, normalize_tag, parse_query_tags, split_front_matter, strip_cr, truncate_utf8,
    HandleRow,
};
use crate::{checked_content, corrupt, invalid, producer_parts, TOPIC};
use dostoevsky_core::errors::{Kind, Result};
use dostoevsky_core::node::{Context, Node, Partition};
use dostoevsky_format::gojson::{self, Value};
use std::collections::BTreeMap;
use std::path::Path;

pub(crate) const STATE_MAGIC: &[u8; 8] = b"DMISTA01";
const MAX_HINT_LINES: usize = 3;
const MAX_HINT_LINE_BYTES: usize = 160;
pub const DEFAULT_MANIFEST_POINTERS: usize = 10;
pub const DEFAULT_MANIFEST_MAX_BYTES: usize = 4096;

/// One log record in the rebuildable state index, retaining full append-only history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StateEntry {
    pub(crate) offset: i64,
    pub(crate) order: u64,
    pub(crate) key: String,
    pub(crate) revision_id: String,
    pub(crate) sha256: String,
    pub(crate) repo_path: String,
    pub(crate) parent_offset: Option<u64>,
    pub(crate) state_key: Option<String>,
    pub(crate) supersedes_offset: Option<u64>,
    pub(crate) tags: Vec<String>,
    pub(crate) summary: String,
    pub(crate) superseded_at: Option<u64>,
}

impl StateEntry {
    pub(crate) fn to_handle_row(&self) -> HandleRow {
        HandleRow {
            handle: format_handle(self.offset, &self.revision_id, self.order),
            offset: self.offset,
            key: self.key.clone(),
            revision_id: self.revision_id.clone(),
            order: self.order,
            path: self.repo_path.clone(),
            sha256: self.sha256.clone(),
            parent_offset: self.parent_offset,
            state_key: self.state_key.clone(),
            supersedes_offset: self.supersedes_offset,
            tags: self.tags.clone(),
            summary: self.summary.clone(),
        }
    }
}

/// Rebuildable append-only state index with a `HEAD` invalidation bitmap.
#[derive(Clone, Debug, Default)]
pub(crate) struct StateIndex {
    pub(crate) entries: Vec<StateEntry>,
    pub(crate) invalidation_bitmap: Vec<u64>,
    latest_by_state_key: BTreeMap<String, usize>,
}

impl StateIndex {
    fn set_invalidated(&mut self, idx: usize) {
        let word = idx >> 6;
        if word >= self.invalidation_bitmap.len() {
            self.invalidation_bitmap.resize(word + 1, 0);
        }
        self.invalidation_bitmap[word] |= 1u64 << (idx & 63);
    }

    pub(crate) fn is_invalidated_at_head(&self, idx: usize) -> bool {
        let word = idx >> 6;
        self.invalidation_bitmap
            .get(word)
            .is_some_and(|w| (*w & (1u64 << (idx & 63))) != 0)
    }

    /// Evaluate whether `entries[idx]` is live at `HEAD` (`None`) or `AS OF offset` (`Some`).
    pub(crate) fn is_live(&self, idx: usize, as_of: Option<u64>) -> bool {
        match as_of {
            None => !self.is_invalidated_at_head(idx),
            Some(limit) => {
                let entry = &self.entries[idx];
                let off = entry.offset as u64;
                off <= limit && entry.superseded_at.is_none_or(|sup| sup > limit)
            }
        }
    }

    /// Evaluate whether the record at `offset` is live (not invalidated) at `HEAD`.
    pub(crate) fn is_offset_live_at_head(&self, offset: i64) -> bool {
        match self.entries.binary_search_by_key(&offset, |e| e.offset) {
            Ok(idx) => !self.is_invalidated_at_head(idx),
            Err(_) => true,
        }
    }

    /// Append one record in strict offset order and update invalidation bits for any
    /// prior offset it supersedes (via explicit `supersedes_offset` or matching `state_key`).
    pub(crate) fn push(&mut self, mut entry: StateEntry) {
        entry.superseded_at = None;
        let new_idx = self.entries.len();
        let new_off = entry.offset as u64;

        if let Some(target_off) = entry.supersedes_offset {
            if target_off < new_off {
                if let Ok(old_idx) = self.entries.binary_search_by_key(&(target_off as i64), |e| e.offset) {
                    if self.entries[old_idx].superseded_at.is_none() {
                        self.entries[old_idx].superseded_at = Some(new_off);
                    }
                    self.set_invalidated(old_idx);
                }
            }
        }

        if let Some(ref sk) = entry.state_key {
            if let Some(prev_idx) = self.latest_by_state_key.insert(sk.clone(), new_idx) {
                if self.entries[prev_idx].superseded_at.is_none() {
                    self.entries[prev_idx].superseded_at = Some(new_off);
                }
                self.set_invalidated(prev_idx);
            }
        }

        self.entries.push(entry);
        let needed_words = self.entries.len().div_ceil(64);
        if self.invalidation_bitmap.len() < needed_words {
            self.invalidation_bitmap.resize(needed_words, 0);
        }
    }

    fn rebuild_latest_map(&mut self) {
        self.latest_by_state_key.clear();
        for (idx, entry) in self.entries.iter().enumerate() {
            if !self.is_invalidated_at_head(idx) {
                if let Some(ref sk) = entry.state_key {
                    self.latest_by_state_key.insert(sk.clone(), idx);
                }
            }
        }
    }
}

fn write_u32(dst: &mut Vec<u8>, v: u32) {
    dst.extend_from_slice(&v.to_le_bytes());
}

fn write_u64(dst: &mut Vec<u8>, v: u64) {
    dst.extend_from_slice(&v.to_le_bytes());
}

fn write_i64(dst: &mut Vec<u8>, v: i64) {
    dst.extend_from_slice(&v.to_le_bytes());
}

fn write_str(dst: &mut Vec<u8>, s: &str) {
    write_u32(dst, s.len() as u32);
    dst.extend_from_slice(s.as_bytes());
}

fn write_opt_u64(dst: &mut Vec<u8>, v: Option<u64>) {
    match v {
        None => dst.push(0),
        Some(n) => {
            dst.push(1);
            write_u64(dst, n);
        }
    }
}

fn write_opt_str(dst: &mut Vec<u8>, v: Option<&str>) {
    match v {
        None => dst.push(0),
        Some(s) => {
            dst.push(1);
            write_str(dst, s);
        }
    }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        if end > self.bytes.len() {
            return None;
        }
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Some(slice)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn str(&mut self) -> Option<String> {
        let len = self.u32()? as usize;
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes).ok().map(str::to_owned)
    }

    fn opt_u64(&mut self) -> Option<Option<u64>> {
        match self.u8()? {
            0 => Some(None),
            1 => Some(Some(self.u64()?)),
            _ => None,
        }
    }

    fn opt_str(&mut self) -> Option<Option<String>> {
        match self.u8()? {
            0 => Some(None),
            1 => Some(Some(self.str()?)),
            _ => None,
        }
    }

    fn finished(&self) -> bool {
        self.pos == self.bytes.len()
    }
}

pub(crate) fn encode_state(state: &StateIndex) -> Vec<u8> {
    let mut out = Vec::with_capacity(32 + state.entries.len() * 144 + state.invalidation_bitmap.len() * 8);
    out.extend_from_slice(STATE_MAGIC);
    write_u32(&mut out, state.entries.len() as u32);
    for e in &state.entries {
        write_i64(&mut out, e.offset);
        write_u64(&mut out, e.order);
        write_str(&mut out, &e.key);
        write_str(&mut out, &e.revision_id);
        write_str(&mut out, &e.sha256);
        write_str(&mut out, &e.repo_path);
        write_opt_u64(&mut out, e.parent_offset);
        write_opt_str(&mut out, e.state_key.as_deref());
        write_opt_u64(&mut out, e.supersedes_offset);
        write_u32(&mut out, e.tags.len() as u32);
        for t in &e.tags {
            write_str(&mut out, t);
        }
        write_str(&mut out, &e.summary);
        write_opt_u64(&mut out, e.superseded_at);
    }
    write_u32(&mut out, state.invalidation_bitmap.len() as u32);
    for &word in &state.invalidation_bitmap {
        write_u64(&mut out, word);
    }
    out
}

pub(crate) fn decode_state(bytes: &[u8]) -> Option<StateIndex> {
    let mut c = Cursor::new(bytes);
    if c.take(8)? != STATE_MAGIC {
        return None;
    }
    let count = c.u32()? as usize;
    let mut entries = Vec::with_capacity(count.min(4096));
    let mut prev_offset: Option<i64> = None;
    for _ in 0..count {
        let offset = c.i64()?;
        if let Some(prev) = prev_offset {
            if offset <= prev {
                return None;
            }
        }
        prev_offset = Some(offset);
        let order = c.u64()?;
        let key = c.str()?;
        let revision_id = c.str()?;
        let sha256 = c.str()?;
        let repo_path = c.str()?;
        let parent_offset = c.opt_u64()?;
        let state_key = c.opt_str()?;
        let supersedes_offset = c.opt_u64()?;
        let tag_count = c.u32()? as usize;
        let mut tags = Vec::with_capacity(tag_count.min(64));
        for _ in 0..tag_count {
            tags.push(c.str()?);
        }
        let summary = c.str()?;
        let superseded_at = c.opt_u64()?;
        entries.push(StateEntry {
            offset,
            order,
            key,
            revision_id,
            sha256,
            repo_path,
            parent_offset,
            state_key,
            supersedes_offset,
            tags,
            summary,
            superseded_at,
        });
    }
    let bitmap_words = c.u32()? as usize;
    if bitmap_words != entries.len().div_ceil(64) {
        return None;
    }
    let mut invalidation_bitmap = Vec::with_capacity(bitmap_words);
    for _ in 0..bitmap_words {
        invalidation_bitmap.push(c.u64()?);
    }
    if !c.finished() {
        return None;
    }
    let mut state = StateIndex {
        entries,
        invalidation_bitmap,
        latest_by_state_key: BTreeMap::new(),
    };
    for (idx, entry) in state.entries.iter().enumerate() {
        if entry.superseded_at.is_some() != state.is_invalidated_at_head(idx) {
            return None;
        }
    }
    state.rebuild_latest_map();
    Some(state)
}

/// Result of a `HEAD` or `AS OF` live-state query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveStateResult {
    pub snapshot: String,
    pub view: String,
    pub as_of_offset: Option<u64>,
    pub tags: Vec<String>,
    pub state_prefix: Option<String>,
    pub total: usize,
    pub invalidated_count: usize,
    pub results: Vec<HandleRow>,
    pub warnings: Vec<&'static str>,
}

/// Optional 3-line intent hint carried inside a `RoleManifest`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntentHint {
    pub handle: String,
    pub offset: i64,
    pub lines: Vec<String>,
}

/// Bounded starting-context packet projected from `LIVE_HEAD` (or `AS OF`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleManifest {
    pub snapshot: String,
    pub view: String,
    pub as_of_offset: Option<u64>,
    pub role: String,
    pub task: Option<String>,
    pub standing_rules: Vec<HandleRow>,
    pub frontier: Vec<HandleRow>,
    pub pointers: Vec<u64>,
    pub intent_hint: Option<IntentHint>,
    pub packet_bytes: usize,
    pub truncated: bool,
    pub warnings: Vec<&'static str>,
}

/// Convert a `HandleRow` to its canonical JSON representation.
pub fn handle_row_value(row: &HandleRow) -> Value {
    Value::Object(vec![
        ("handle".into(), Value::text(&row.handle)),
        ("offset".into(), Value::Number(row.offset.to_string())),
        ("key".into(), Value::text(&row.key)),
        ("revision_id".into(), Value::text(&row.revision_id)),
        ("order".into(), Value::Number(row.order.to_string())),
        ("path".into(), Value::text(&row.path)),
        ("sha256".into(), Value::text(&row.sha256)),
        (
            "parent_offset".into(),
            row.parent_offset.map_or(Value::Null, |p| Value::Number(p.to_string())),
        ),
        (
            "state_key".into(),
            row.state_key.as_deref().map_or(Value::Null, Value::text),
        ),
        (
            "supersedes_offset".into(),
            row.supersedes_offset
                .map_or(Value::Null, |s| Value::Number(s.to_string())),
        ),
        ("tags".into(), Value::Array(row.tags.iter().map(Value::text).collect())),
        ("summary".into(), Value::text(&row.summary)),
    ])
}

impl RoleManifest {
    /// Serialize this manifest into its canonical JSON `Value`.
    pub fn to_json_value(&self) -> Value {
        let hint = match &self.intent_hint {
            None => Value::Null,
            Some(h) => Value::Object(vec![
                ("handle".into(), Value::text(&h.handle)),
                ("offset".into(), Value::Number(h.offset.to_string())),
                ("lines".into(), Value::Array(h.lines.iter().map(Value::text).collect())),
            ]),
        };
        Value::Object(vec![
            ("snapshot".into(), Value::text(&self.snapshot)),
            ("view".into(), Value::text(&self.view)),
            (
                "as_of_offset".into(),
                self.as_of_offset.map_or(Value::Null, |o| Value::Number(o.to_string())),
            ),
            ("role".into(), Value::text(&self.role)),
            ("task".into(), self.task.as_deref().map_or(Value::Null, Value::text)),
            (
                "standing_rules".into(),
                Value::Array(self.standing_rules.iter().map(handle_row_value).collect()),
            ),
            (
                "frontier".into(),
                Value::Array(self.frontier.iter().map(handle_row_value).collect()),
            ),
            (
                "pointers".into(),
                Value::Array(self.pointers.iter().map(|p| Value::Number(p.to_string())).collect()),
            ),
            ("intent_hint".into(), hint),
            ("packet_bytes".into(), Value::Number(self.packet_bytes.to_string())),
            ("truncated".into(), Value::Bool(self.truncated)),
            (
                "warnings".into(),
                Value::Array(self.warnings.iter().copied().map(Value::text).collect()),
            ),
        ])
    }

    fn encoded_len(&self) -> usize {
        gojson::encode_line(&self.to_json_value()).len()
    }
}

fn has_tag(entry: &StateEntry, tag: &str) -> bool {
    entry.tags.binary_search_by(|t| t.as_str().cmp(tag)).is_ok()
}

fn has_tag_prefix(entry: &StateEntry, prefix: &str) -> bool {
    entry.tags.iter().any(|t| t.starts_with(prefix))
}

fn is_standing_rule(entry: &StateEntry) -> bool {
    has_tag(entry, "type:rule") || entry.state_key.as_deref().is_some_and(|sk| sk.starts_with("rule:"))
}

fn is_intent_hint(entry: &StateEntry) -> bool {
    has_tag(entry, "type:intent_hint") || entry.state_key.as_deref().is_some_and(|sk| sk.starts_with("intent:"))
}

fn read_intent_hint_lines(node: &Node, entry: &StateEntry) -> Result<Vec<String>> {
    let partition = Partition::new(TOPIC, 0);
    let context = Context::background();
    let record = match node.read(&context, &partition, entry.offset, false) {
        Ok(r) => r,
        Err(e) if e.is(Kind::Empty) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let (_, key, hash, _) = producer_parts(&record.id).ok_or_else(|| corrupt(&record))?;
    if record.key != key {
        return Err(corrupt(&record));
    }
    let (_, bytes) = checked_content(&record, hash)?;
    let (_, body) = split_front_matter(bytes);
    let mut lines = Vec::with_capacity(MAX_HINT_LINES);
    for raw_line in body.split(|&b| b == b'\n') {
        if lines.len() >= MAX_HINT_LINES {
            break;
        }
        if let Ok(text) = std::str::from_utf8(strip_cr(raw_line)) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                lines.push(truncate_utf8(trimmed, MAX_HINT_LINE_BYTES).0.to_owned());
            }
        }
    }
    if lines.is_empty() && !entry.summary.is_empty() {
        lines.push(entry.summary.clone());
    }
    Ok(lines)
}

/// Query live (non-superseded) records at `HEAD` (`as_of_offset = None`) or at a historical
/// point-in-time `AS OF offset` (`as_of_offset = Some(offset)`), applying `result AND NOT invalidated`.
pub fn live_head(
    node: &Node,
    store_dir: &Path,
    raw_tags: &[&str],
    state_prefix: Option<&str>,
    as_of_offset: Option<u64>,
    limit: usize,
) -> Result<LiveStateResult> {
    if limit == 0 || limit > 10_000 {
        return Err(invalid("limit must be in 1..=10000"));
    }
    let tags = parse_query_tags(raw_tags)?;
    let normalized_prefix = match state_prefix {
        Some(raw) if !raw.is_empty() => {
            Some(normalize_state_key(raw).ok_or_else(|| invalid("invalid state_key prefix"))?)
        }
        _ => None,
    };

    let (snapshot, state, warnings) = crate::index::sync_state_index(node, store_dir)?;
    let mut results = Vec::new();
    let mut total = 0usize;
    let mut invalidated_count = 0usize;

    for (idx, entry) in state.entries.iter().enumerate() {
        if let Some(limit_off) = as_of_offset {
            if (entry.offset as u64) > limit_off {
                break;
            }
        }
        if !tags.iter().all(|t| has_tag(entry, t)) {
            continue;
        }
        if let Some(ref prefix) = normalized_prefix {
            if !entry
                .state_key
                .as_deref()
                .is_some_and(|sk| sk.starts_with(prefix.as_str()))
            {
                continue;
            }
        }
        if state.is_live(idx, as_of_offset) {
            total += 1;
            if results.len() < limit {
                results.push(entry.to_handle_row());
            }
        } else {
            invalidated_count += 1;
        }
    }

    let view = match as_of_offset {
        None => "head".to_owned(),
        Some(off) => format!("as-of:{off}"),
    };

    Ok(LiveStateResult {
        snapshot,
        view,
        as_of_offset,
        tags,
        state_prefix: normalized_prefix,
        total,
        invalidated_count,
        results,
        warnings,
    })
}

/// Project a deterministic, bounded starting-context role manifest from `LIVE_HEAD` (or `AS OF`),
/// containing non-superseded standing rules, the role's live frontier, a compact offset pointer
/// table for `fetch-slice`, and the optional latest 3-line `intent_hint`.
pub fn role_manifest(
    node: &Node,
    store_dir: &Path,
    role: &str,
    task: Option<&str>,
    as_of_offset: Option<u64>,
    max_pointers: usize,
    max_bytes: usize,
) -> Result<RoleManifest> {
    let norm_role = normalize_tag(role).ok_or_else(|| invalid("invalid role name"))?;
    let role_tag = format!("role:{norm_role}");
    let norm_task = match task {
        Some(raw) if !raw.is_empty() => Some(normalize_tag(raw).ok_or_else(|| invalid("invalid task name"))?),
        _ => None,
    };
    let task_tag = norm_task.as_ref().map(|t| format!("task:{t}"));
    if max_pointers == 0 || max_pointers > 100 {
        return Err(invalid("max-pointers must be in 1..=100"));
    }
    if !(256..=65_536).contains(&max_bytes) {
        return Err(invalid("max-bytes must be in 256..=65536"));
    }

    let (snapshot, state, warnings) = crate::index::sync_state_index(node, store_dir)?;
    let mut standing_rules = Vec::new();
    let mut frontier = Vec::new();
    let mut latest_hint: Option<&StateEntry> = None;

    for (idx, entry) in state.entries.iter().enumerate() {
        if let Some(limit_off) = as_of_offset {
            if (entry.offset as u64) > limit_off {
                break;
            }
        }
        if !state.is_live(idx, as_of_offset) {
            continue;
        }
        if is_standing_rule(entry) {
            let role_applies =
                has_tag(entry, &role_tag) || has_tag(entry, "role:all") || !has_tag_prefix(entry, "role:");
            if role_applies {
                standing_rules.push(entry.to_handle_row());
            }
            continue;
        }
        if is_intent_hint(entry) {
            let role_matches = has_tag(entry, &role_tag);
            let task_matches = task_tag
                .as_deref()
                .is_none_or(|tt| has_tag(entry, tt) || !has_tag_prefix(entry, "task:"));
            if role_matches && task_matches {
                latest_hint = Some(entry);
            }
            continue;
        }
        let role_matches = has_tag(entry, &role_tag);
        let task_matches = task_tag.as_deref().is_none_or(|tt| has_tag(entry, tt));
        if role_matches && task_matches {
            frontier.push(entry.to_handle_row());
        }
    }

    let pointers: Vec<u64> = {
        let start = frontier.len().saturating_sub(max_pointers);
        frontier[start..].iter().map(|r| r.offset as u64).collect()
    };

    let intent_hint = match latest_hint {
        Some(entry) => Some(IntentHint {
            handle: format_handle(entry.offset, &entry.revision_id, entry.order),
            offset: entry.offset,
            lines: read_intent_hint_lines(node, entry)?,
        }),
        None => None,
    };

    let view = match as_of_offset {
        None => "head".to_owned(),
        Some(off) => format!("as-of:{off}"),
    };

    let mut manifest = RoleManifest {
        snapshot,
        view,
        as_of_offset,
        role: norm_role,
        task: norm_task,
        standing_rules,
        frontier,
        pointers,
        intent_hint,
        packet_bytes: 0,
        truncated: false,
        warnings,
    };

    // Enforce max_bytes as a hard bound without ever silently dropping standing rules:
    // trim oldest frontier rows first, then oldest pointers, then optional intent_hint.
    // If standing rules and the manifest envelope still exceed max_bytes, refuse explicitly.
    loop {
        let len = manifest.encoded_len();
        manifest.packet_bytes = len;
        let final_len = manifest.encoded_len();
        if final_len <= max_bytes {
            manifest.packet_bytes = final_len;
            break;
        }
        manifest.truncated = true;
        if !manifest.frontier.is_empty() {
            manifest.frontier.remove(0);
        } else if !manifest.pointers.is_empty() {
            manifest.pointers.remove(0);
        } else if manifest.intent_hint.is_some() {
            manifest.intent_hint = None;
        } else {
            return Err(invalid(&format!(
                "role manifest exceeds max-bytes ({max_bytes}) with {} standing rule(s) ({final_len} bytes); increase --max-bytes or supersede stale rules",
                manifest.standing_rules.len()
            )));
        }
    }

    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dostoevsky_format::sha256;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Instant;

    fn temp_store_dir(tag: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "dostoevsky-memory-state-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        dostoevsky_core::goos::mkdir_all(&base).unwrap();
        base
    }

    fn put_doc(node: &Arc<Node>, key: &str, order: u64, body: &[u8]) {
        let digest = sha256::hex(&sha256::digest(body));
        let id = format!("{key}/r{order}/{digest}");
        crate::PreparedPut::from_bytes(&id, &digest, body, order, "event.md")
            .unwrap()
            .publish(node)
            .unwrap();
    }

    #[test]
    fn head_and_as_of_views_preserve_history_and_ignore_invalid_supersedes() {
        let dir = temp_store_dir("head-asof");
        let node = crate::open(&dir).unwrap();

        // Offset 0: role=viewer
        put_doc(
            &node,
            "org/state/user-123",
            1,
            b"---\nstate_key: entity:user_123:role\ntags: [entity:user_123]\nsummary: role=viewer\n---\nviewer\n",
        );
        // Offset 1: role=editor (supersedes 0)
        put_doc(
            &node,
            "org/state/user-123",
            2,
            b"---\nstate_key: entity:user_123:role\nsupersedes_offset: 0\ntags: [entity:user_123]\nsummary: role=editor\n---\neditor\n",
        );
        // Offset 2: role=admin (supersedes 1 via state_key even without explicit supersedes_offset)
        put_doc(
            &node,
            "org/state/user-123",
            3,
            b"---\nstate_key: entity:user_123:role\ntags: [entity:user_123]\nsummary: role=admin\n---\nadmin\n",
        );
        // Offset 3: malformed forward/self supersedes_offset (>= self) must NOT self-invalidate.
        put_doc(
            &node,
            "org/state/bad-sup",
            1,
            b"---\nstate_key: entity:user_123:note\nsupersedes_offset: 3\ntags: [entity:user_123]\nsummary: self-sup ignored\n---\nok\n",
        );

        let head = live_head(&node, &dir, &["entity:user_123"], Some("entity:user_123:"), None, 20).unwrap();
        assert_eq!(head.view, "head");
        assert_eq!(head.total, 2);
        assert_eq!(head.invalidated_count, 2);
        let summaries: Vec<&str> = head.results.iter().map(|r| r.summary.as_str()).collect();
        assert_eq!(summaries, vec!["role=admin", "self-sup ignored"]);

        // AS OF offset 0: role=viewer is still truth; history is never deleted.
        let as_of_0 = live_head(&node, &dir, &[], Some("entity:user_123:role"), Some(0), 20).unwrap();
        assert_eq!(as_of_0.view, "as-of:0");
        assert_eq!(as_of_0.total, 1);
        assert_eq!(as_of_0.invalidated_count, 0);
        assert_eq!(as_of_0.results[0].summary, "role=viewer");

        // AS OF offset 1: role=editor is truth; offset 0 is invalidated.
        let as_of_1 = live_head(&node, &dir, &[], Some("entity:user_123:role"), Some(1), 20).unwrap();
        assert_eq!(as_of_1.total, 1);
        assert_eq!(as_of_1.invalidated_count, 1);
        assert_eq!(as_of_1.results[0].summary, "role=editor");

        // Deleting rebuildable .dostoevsky-memory/ yields identical answers.
        dostoevsky_core::goos::remove_all(&dir.join(".dostoevsky-memory")).unwrap();
        let rebuilt = live_head(&node, &dir, &["entity:user_123"], Some("entity:user_123:"), None, 20).unwrap();
        assert_eq!(rebuilt, head);

        node.close().unwrap();
        let _ = dostoevsky_core::goos::remove_all(&dir);
    }

    #[test]
    fn role_manifest_50_step_crash_recovery_acceptance() {
        let dir = temp_store_dir("manifest-50");
        let node = crate::open(&dir).unwrap();

        // Steps 0..6: 6 standing rules (4 of them will be superseded mid-run).
        for r in 0u64..6 {
            let body = format!(
                "---\nstate_key: rule:r{r}\ntags: [type:rule, role:builder]\nsummary: standing rule {r} v1\n---\nrule {r} v1\n"
            );
            put_doc(&node, &format!("org/rule/r{r}"), 1, body.as_bytes());
        }
        // Step 6: initial intent hint (will be superseded later).
        put_doc(
            &node,
            "org/hint/builder",
            1,
            b"---\nstate_key: intent:builder\ntags: [type:intent_hint, role:builder, task:t42]\nsummary: initial hint\n---\nstarted step 1\nchecking index layout\nnext: write bitmap\n",
        );

        // Steps 7..45: continuous checkpoints, rule supersessions, and resolved blockers.
        let mut last_claim_offset: Option<u64> = None;
        for step in 7u64..45 {
            if step == 10 || step == 15 || step == 20 || step == 25 {
                let rule_idx = (step - 10) / 5;
                let body = format!(
                    "---\nstate_key: rule:r{rule_idx}\nsupersedes_offset: {rule_idx}\ntags: [type:rule, role:builder]\nsummary: standing rule {rule_idx} v2-updated\n---\nrule {rule_idx} v2\n"
                );
                put_doc(&node, &format!("org/rule/r{rule_idx}"), 2, body.as_bytes());
            } else if step % 4 == 0 {
                let sup_line = last_claim_offset
                    .map(|o| format!("supersedes_offset: {o}\n"))
                    .unwrap_or_default();
                let body = format!(
                    "---\nstate_key: claim:task-t42\n{sup_line}tags: [role:builder, task:t42, type:claim]\nsummary: active claim step {step}\n---\nlease renewed at step {step}\n"
                );
                put_doc(&node, "org/claim/t42", step, body.as_bytes());
                last_claim_offset = Some(step);
            } else {
                let body = format!(
                    "---\nparent_offset: {}\ntags: [role:builder, task:t42, type:checkpoint]\nsummary: checkpoint step {step} completed\n---\ndetail for step {step}\n",
                    step - 1
                );
                put_doc(&node, &format!("org/step/s{step:02}"), 1, body.as_bytes());
            }
        }

        // Steps 45..50: final intent_hint superseding offset 6, plus 4 final checkpoints before crash.
        put_doc(
            &node,
            "org/hint/builder",
            2,
            b"---\nstate_key: intent:builder\nsupersedes_offset: 6\ntags: [type:intent_hint, role:builder, task:t42]\nsummary: latest hint\n---\ntried bitmap v1\nfixed catch-up ordering\ntest crash recovery next\nignored fourth line\n",
        );
        for step in 46u64..50 {
            let body = format!(
                "---\nparent_offset: {}\ntags: [role:builder, task:t42, type:checkpoint]\nsummary: pre-crash checkpoint {step}\n---\nstep {step}\n",
                step - 1
            );
            put_doc(&node, &format!("org/step/s{step:02}"), 1, body.as_bytes());
        }

        // Simulate abrupt mid-task crash: close node without writing any cooperative handover.
        node.close().unwrap();

        // Waking seat reopens the store and projects the role manifest directly from LIVE_HEAD.
        let reopened = crate::open(&dir).unwrap();
        let manifest = role_manifest(
            &reopened,
            &dir,
            "builder",
            Some("t42"),
            None,
            DEFAULT_MANIFEST_POINTERS,
            DEFAULT_MANIFEST_MAX_BYTES,
        )
        .unwrap();

        // 1. Zero stale-rule leaks: 6 live standing rules, 0 v1 versions of superseded rules 0..4.
        assert_eq!(manifest.standing_rules.len(), 6);
        for rule in &manifest.standing_rules {
            assert!(
                !rule.summary.contains("rule 0 v1")
                    && !rule.summary.contains("rule 1 v1")
                    && !rule.summary.contains("rule 2 v1")
                    && !rule.summary.contains("rule 3 v1"),
                "stale rule leaked into LIVE_HEAD: {}",
                rule.summary
            );
        }

        // 2. Packet size <= 4 KB and compact pointer table <= 10 offsets.
        assert!(
            manifest.packet_bytes <= DEFAULT_MANIFEST_MAX_BYTES,
            "manifest exceeded 4 KB: {} bytes",
            manifest.packet_bytes
        );
        assert!(manifest.pointers.len() <= DEFAULT_MANIFEST_POINTERS);
        assert_eq!(*manifest.pointers.last().unwrap(), 49);

        // 3. Latest 3-line intent_hint present (4th line capped, old hint at offset 6 superseded).
        let hint = manifest.intent_hint.as_ref().expect("intent_hint present");
        assert_eq!(hint.offset, 45);
        assert_eq!(
            hint.lines,
            vec!["tried bitmap v1", "fixed catch-up ordering", "test crash recovery next"]
        );

        // 4. Historical AS OF query at offset 8 still sees v1 standing rules and old intent_hint.
        let past = role_manifest(
            &reopened,
            &dir,
            "builder",
            Some("t42"),
            Some(8),
            DEFAULT_MANIFEST_POINTERS,
            DEFAULT_MANIFEST_MAX_BYTES,
        )
        .unwrap();
        assert_eq!(past.standing_rules.len(), 6);
        assert!(past.standing_rules.iter().all(|r| r.summary.ends_with("v1")));
        assert_eq!(past.intent_hint.as_ref().unwrap().offset, 6);

        // 5. Warm query latency check (50 iterations).
        let start = Instant::now();
        for _ in 0..50 {
            let m = role_manifest(
                &reopened,
                &dir,
                "builder",
                Some("t42"),
                None,
                DEFAULT_MANIFEST_POINTERS,
                DEFAULT_MANIFEST_MAX_BYTES,
            )
            .unwrap();
            assert_eq!(m.packet_bytes, manifest.packet_bytes);
        }
        assert!(start.elapsed().as_millis() < 5_000);

        reopened.close().unwrap();
        let _ = dostoevsky_core::goos::remove_all(&dir);
    }

    #[test]
    fn role_manifest_never_drops_standing_rules_and_enforces_hard_max_bytes() {
        let dir = temp_store_dir("manifest-bounds");
        let node = crate::open(&dir).unwrap();

        // 15 live standing rules exceed the default 4 KB packet budget: must refuse, never silently drop.
        for r in 0u64..15 {
            let body = format!(
                "---\nstate_key: rule:standing-{r:02}\ntags: [type:rule, role:builder]\nsummary: mandatory standing rule number {r:02} with detail\n---\nrule {r:02}\n"
            );
            put_doc(&node, &format!("org/rule/s{r:02}"), 1, body.as_bytes());
        }
        let err = role_manifest(
            &node,
            &dir,
            "builder",
            None,
            None,
            DEFAULT_MANIFEST_POINTERS,
            DEFAULT_MANIFEST_MAX_BYTES,
        )
        .unwrap_err();
        assert!(err.is(Kind::Invalid));
        assert!(err.to_string().contains("15 standing rule(s)"));

        // With a larger budget, all 15 standing rules are returned intact.
        let full = role_manifest(&node, &dir, "builder", None, None, DEFAULT_MANIFEST_POINTERS, 16_384).unwrap();
        assert_eq!(full.standing_rules.len(), 15);
        assert!(full.packet_bytes <= 16_384);

        node.close().unwrap();
        let _ = dostoevsky_core::goos::remove_all(&dir);

        // 60 frontier records + 3-line intent_hint with tight --max-bytes: never returns Ok over budget.
        let dir2 = temp_store_dir("manifest-tight");
        let node2 = crate::open(&dir2).unwrap();
        put_doc(
            &node2,
            "org/hint/builder",
            1,
            b"---\nstate_key: intent:builder\ntags: [type:intent_hint, role:builder]\nsummary: hint\n---\nline one\nline two\nline three\n",
        );
        for i in 0u64..60 {
            let body = format!(
                "---\ntags: [role:builder, type:checkpoint]\nsummary: frontier checkpoint {i:02}\n---\nbody {i:02}\n"
            );
            put_doc(&node2, &format!("org/step/f{i:02}"), 1, body.as_bytes());
        }

        // At 512 bytes, trims frontier/pointers/hint to fit strictly <= 512 bytes.
        let tight = role_manifest(&node2, &dir2, "builder", None, None, DEFAULT_MANIFEST_POINTERS, 512).unwrap();
        assert!(tight.truncated);
        assert!(tight.packet_bytes <= 512);
        assert_eq!(tight.encoded_len(), tight.packet_bytes);

        // At 256 bytes, even the empty envelope exceeds 256 bytes, so it refuses instead of returning over budget.
        match role_manifest(&node2, &dir2, "builder", None, None, DEFAULT_MANIFEST_POINTERS, 256) {
            Ok(m) => assert!(m.packet_bytes <= 256),
            Err(e) => assert!(e.is(Kind::Invalid)),
        }

        node2.close().unwrap();
        let _ = dostoevsky_core::goos::remove_all(&dir2);
    }
}
