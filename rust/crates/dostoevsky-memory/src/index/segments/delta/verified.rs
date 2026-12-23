//! Experimental validated batch. No publication path relies on it yet.
use super::*;
#[cfg(feature = "codec-probe")]
use dostoevsky_core::segmented_node::RecordRef;
#[cfg(not(feature = "codec-probe"))]
pub(super) struct RecordRef<'a> {
    offset: u64,
    key: &'a str,
    id: &'a str,
    value: &'a [u8],
}
pub(super) fn borrowed(r: &Record) -> Result<RecordRef<'_>> {
    Ok(RecordRef {
        offset: r.offset.try_into().map_err(|_| bad())?,
        key: &r.key,
        id: &r.id,
        value: r.value.get().ok_or_else(bad)?,
    })
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Span {
    start: u32,
    len: u32,
}
impl Span {
    fn push(arena: &mut Vec<u8>, bytes: &[u8]) -> Result<Self> {
        let start = u32::try_from(arena.len()).map_err(|_| limit())?;
        let len = u32::try_from(bytes.len()).map_err(|_| limit())?;
        start.checked_add(len).ok_or_else(limit)?;
        arena.extend_from_slice(bytes);
        Ok(Self { start, len })
    }
    fn get(self, arena: &[u8]) -> Result<&[u8]> {
        let end = self.start.checked_add(self.len).ok_or_else(bad)?;
        arena.get(self.start as usize..end as usize).ok_or_else(bad)
    }
}
#[derive(Clone, Copy, Debug)]
struct Term {
    text: Span,
    frequency: u32,
}
#[derive(Clone, Debug)]
struct Item {
    offset: Option<u64>,
    producer: Span,
    key: Span,
    path: Span,
    state: Option<Span>,
    supersedes: Option<u64>,
    order: u64,
    content_hash: [u8; 32],
    previous_chain: [u8; 32],
    next_chain: [u8; 32],
    terms: std::ops::Range<usize>,
    token_count: u32,
    front: Span,
}
#[derive(Default)]
pub(super) struct VerifiedBatch {
    #[cfg(feature = "codec-probe")]
    pub(super) arena: dostoevsky_core::segmented_node::SealedBatch,
    pub(super) keep_records: bool,
    #[cfg(feature = "codec-probe")]
    pub(super) sealed: Vec<dostoevsky_core::segmented_node::VerifiedPublication>,
    pub(super) scratch_records: Vec<Record>,
    metadata: Vec<u8>,
    tokens: Vec<u8>,
    terms: Vec<Term>,
    scratch: Vec<Span>,
    items: Vec<Item>,
    previous: [u8; 32],
    pub(super) chain: [u8; 32],
}
fn hex24(h: [u8; 32]) -> [u8; 64] {
    let mut bytes = [0; 64];
    let alphabet = b"0123456789abcdef";
    for (pair, b) in bytes.chunks_exact_mut(2).zip(h) {
        pair[0] = alphabet[(b >> 4) as usize];
        pair[1] = alphabet[(b & 15) as usize];
    }
    bytes
}
impl VerifiedBatch {
    #[cfg(feature = "codec-probe")]
    pub(super) fn arena_fixture(mut batch: Self, ids: &[u32], order: u64) -> Result<(Vec<PreparedPut>, Self)> {
        use std::fmt::Write;
        if !(1..=crate::MAX_ORDER).contains(&order) {
            return Err(bad());
        }
        let mut arena = std::mem::take(&mut batch.arena);
        arena.clear();
        let mut key = String::new();
        let mut value = String::new();
        for i in ids {
            key.clear();
            value.clear();
            write!(key, "p/s/k{i}").unwrap();
            write!(value, "doc\0fresh item{i}").unwrap();
            arena.seal_into(&key, value.as_bytes(), 4, None, |hash, out| {
                write!(out, "{key}/r/{}/{order}", std::str::from_utf8(&hex24(hash)).unwrap()).unwrap();
            })?;
        }
        let hashes = arena.rows().map(|r| r.3).collect::<Vec<_>>();
        let mut batch = Self::prepare_inner(batch, arena.rows().map(|(k, id, v, _)| (k, id, Some(v))), Some(&hashes))?;
        batch.keep_records = true;
        batch.arena = arena;
        Ok((vec![], batch))
    }
    #[cfg(feature = "codec-probe")]
    pub(super) fn bind_arena(
        &mut self,
        slots: &[dostoevsky_core::segmented_node::CommitSlot],
        head: &Snapshot,
        chains: &[[u8; 32]],
    ) -> Result<Vec<Record>> {
        use dostoevsky_core::segmented_node::CommitSlot::*;
        if slots.len() != self.arena.len() || slots.len() != self.items.len() || chains.len() != slots.len() {
            return Err(bad());
        }
        let mut rows = std::mem::take(&mut self.scratch_records);
        let mut n = 0;
        self.previous = head.chain;
        self.chain = head.chain;
        for (i, (key, id, value, _)) in self.arena.rows().enumerate() {
            let expected = head.count + n as u64;
            let offset = match slots[i] {
                Duplicate(x) if x >= 0 && (x as u64) < expected => continue,
                Fresh(x) if x >= 0 && x as u64 == expected => x,
                _ => return Err(bad()),
            };
            if n == rows.len() {
                rows.push(Record {
                    topic: TOPIC.into(),
                    ..Default::default()
                })
            }
            let r = &mut rows[n];
            r.key.clear();
            r.key.push_str(key);
            r.id.clear();
            r.id.push_str(id);
            r.offset = offset;
            r.value.copy_bytes(value);
            self.items.swap(n, i);
            let item = &mut self.items[n];
            item.offset = Some(offset as u64);
            item.previous_chain = self.chain;
            item.next_chain = chains[i];
            self.chain = chains[i];
            n += 1;
        }
        rows.truncate(n);
        self.items.truncate(n);
        Ok(rows)
    }

    pub(super) fn slab() -> Self {
        Self {
            metadata: Vec::with_capacity(512 << 10),
            tokens: Vec::with_capacity(256 << 10),
            terms: Vec::with_capacity(32768),
            scratch: Vec::with_capacity(32768),
            items: Vec::with_capacity(1024),
            ..Default::default()
        }
    }
    pub(super) fn prepare(input: &[PreparedPut]) -> Result<Self> {
        Self::prepare_reusing(Self::default(), input)
    }
    pub(super) fn prepare_reusing(batch: Self, input: &[PreparedPut]) -> Result<Self> {
        Self::prepare_inner(
            batch,
            input
                .iter()
                .map(|p| (p.0.key.as_str(), p.0.id.as_str(), p.0.value.as_deref())),
            None,
        )
    }
    // The fixture owns the body and derives its ID from that same immutable byte string.
    // Never accept an externally supplied unchecked hash.
    pub(super) fn fixture(batch: Self, ids: &[u32], order: u64) -> Result<(Vec<PreparedPut>, Self)> {
        let mut docs = Vec::with_capacity(ids.len());
        let mut hashes = Vec::with_capacity(ids.len());
        for i in ids {
            let body = format!("fresh item{i}");
            let hash = sha256::digest(body.as_bytes());
            let hex = sha256::hex(&hash);
            let id = format!("p/s/k{i}/r/{hex}");
            let key = crate::validate_put(&id, &hex, order, "doc")?;
            docs.push(PreparedPut(
                crate::Message {
                    key: key.into(),
                    id: format!("{id}/{order}"),
                    value: Some(format!("doc\0{body}").into_bytes()),
                },
                #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
                None,
            ));
            hashes.push(hash);
        }
        let batch = Self::prepare_inner(
            batch,
            docs.iter()
                .map(|p| (p.0.key.as_str(), p.0.id.as_str(), p.0.value.as_deref())),
            Some(&hashes),
        )?;
        Ok((docs, batch))
    }
    #[cfg(feature = "codec-probe")]
    pub(super) fn sealed_fixture(batch: Self, ids: &[u32], order: u64) -> Result<(Vec<PreparedPut>, Self)> {
        use dostoevsky_core::segmented_node::VerifiedPublication;
        let mut sealed = Vec::with_capacity(ids.len());
        let mut hashes = Vec::with_capacity(ids.len());
        for i in ids {
            let p = VerifiedPublication::seal(
                TOPIC,
                format!("p/s/k{i}"),
                format!("doc\0fresh item{i}").into_bytes(),
                4,
                None,
                |hash| format!("p/s/k{i}/r/{}/{order}", sha256::hex(&hash)),
            )?;
            let (id, _) = p.message().id.rsplit_once('/').ok_or_else(bad)?;
            crate::validate_put(id, &sha256::hex(&p.digest()), order, "doc")?;
            hashes.push(p.digest());
            sealed.push(p);
        }
        let mut batch = Self::prepare_inner(
            batch,
            sealed.iter().map(|p| {
                let m = p.message();
                (m.key.as_str(), m.id.as_str(), m.value.as_deref())
            }),
            Some(&hashes),
        )?;
        batch.sealed = sealed;
        Ok((vec![], batch))
    }
    fn prepare_inner<'a>(
        mut batch: Self,
        input: impl ExactSizeIterator<Item = (&'a str, &'a str, Option<&'a [u8]>)>,
        hashes: Option<&[[u8; 32]]>,
    ) -> Result<Self> {
        if input.len() > 1024 {
            return Err(limit());
        }
        batch.items.clear();
        batch.metadata.clear();
        batch.tokens.clear();
        batch.terms.clear();
        batch.scratch.clear();
        for (msg_key, id, value) in input {
            let (_, key, digest, order) = producer_parts(id).ok_or_else(bad)?;
            if key != msg_key {
                return Err(bad());
            }
            let (path, body) = stored_content(value.ok_or_else(bad)?).ok_or_else(bad)?;
            let content_hash = hashes.map_or_else(|| sha256::digest(body), |h| h[batch.items.len()]);
            if hex24(content_hash).as_slice() != digest.as_bytes() {
                return Err(bad());
            }
            admission(value.ok_or_else(bad)?)?;
            let meta = extract_meta(body);
            let producer = Span::push(&mut batch.metadata, id.as_bytes())?;
            let key = Span::push(&mut batch.metadata, key.as_bytes())?;
            let path = Span::push(&mut batch.metadata, path.as_bytes())?;
            let state = meta
                .state_key
                .as_ref()
                .map(|s| Span::push(&mut batch.metadata, s.as_bytes()))
                .transpose()?;
            batch.scratch.clear();
            let mut overflow = false;
            tokenize_raw(body, |t| match Span::push(&mut batch.tokens, t) {
                Ok(span) => {
                    let start = span.start as usize;
                    batch.tokens[start..start + span.len as usize].make_ascii_lowercase();
                    batch.scratch.push(span);
                }
                Err(_) => overflow = true,
            });
            if overflow {
                return Err(limit());
            }
            let token_count = u32::try_from(batch.scratch.len()).map_err(|_| limit())?;
            batch.scratch.sort_unstable_by(|a, b| {
                let a = a.get(&batch.tokens).expect("spans just created");
                let b = b.get(&batch.tokens).expect("spans just created");
                a.cmp(b)
            });
            let start = batch.terms.len();
            let mut i = 0;
            let front_start = batch.metadata.len();
            let mut prev = &[][..];
            while i < batch.scratch.len() {
                let mut j = i + 1;
                let text = batch.scratch[i];
                let word = text.get(&batch.tokens)?;
                while j < batch.scratch.len() && batch.scratch[j].get(&batch.tokens)? == word {
                    j += 1;
                }
                batch.terms.push(Term {
                    text,
                    frequency: u32::try_from(j - i).map_err(|_| limit())?,
                });
                let n = prev.iter().zip(word).take_while(|(a, b)| a == b).count();
                batch.metadata.extend([n as u8, (word.len() - n) as u8]);
                batch.metadata.extend_from_slice(&word[n..]);
                prev = word;
                i = j;
            }
            let front = Span {
                start: u32::try_from(front_start).map_err(|_| limit())?,
                len: u32::try_from(batch.metadata.len() - front_start).map_err(|_| limit())?,
            };
            batch.items.push(Item {
                offset: None,
                producer,
                key,
                path,
                state,
                supersedes: meta.supersedes_offset,
                order,
                content_hash,
                previous_chain: [0; 32],
                next_chain: [0; 32],
                terms: start..batch.terms.len(),
                token_count,
                front,
            });
        }
        Ok(batch)
    }
    pub(super) fn clear_and_cap(&mut self) {
        self.items.clear();
        self.metadata.clear();
        self.tokens.clear();
        self.terms.clear();
        self.scratch.clear();
        if self.metadata.capacity() > 1 << 20 {
            self.metadata.shrink_to(512 << 10);
        }
        if self.tokens.capacity() > 512 << 10 {
            self.tokens.shrink_to(256 << 10);
        }
        if self.terms.capacity() > 65536 {
            self.terms.shrink_to(32768);
        }
        if self.scratch.capacity() > 65536 {
            self.scratch.shrink_to(32768);
        }
    }
    pub(super) fn direct_terms<'a>(&'a self, offset: u64, out: &mut Vec<&'a [u8]>) -> Result<&'a [u8]> {
        let base = self.items.first().and_then(|r| r.offset).ok_or_else(bad)?;
        let i = offset.checked_sub(base).ok_or_else(bad)?;
        let item = self.items.get(i as usize).ok_or_else(bad)?;
        if item.offset != Some(offset) {
            return Err(bad());
        }
        for t in &self.terms[item.terms.clone()] {
            out.push(t.text.get(&self.tokens)?);
        }
        item.front.get(&self.metadata)
    }
    pub(super) fn metadata_at(&self, i: usize, r: RecordRef<'_>, prev: [u8; 32]) -> Result<hints::Hint<'_>> {
        let item = self.items.get(i).ok_or_else(bad)?;
        if item.previous_chain != prev
            || item.offset != Some(r.offset)
            || item.producer.get(&self.metadata)? != r.id.as_bytes()
            || item.key.get(&self.metadata)? != r.key.as_bytes()
        {
            return Err(bad());
        }
        Ok(hints::Hint {
            chain: item.next_chain,
            state: item
                .state
                .map(|s| {
                    std::str::from_utf8(s.get(&self.metadata)?)
                        .map(str::to_owned)
                        .map_err(|_| bad())
                })
                .transpose()?,
            target: item.supersedes,
            tokens: &[],
        })
    }
    // This private path accepts only the outcome slice produced for these exact
    // publications under the node's serialized deduplication check.
    #[cfg(feature = "codec-probe")]
    pub(super) fn positional(
        &mut self,
        publications: Vec<Publication>,
        slots: &[dostoevsky_core::segmented_node::CommitSlot],
        head: &Snapshot,
    ) -> Result<Vec<Record>> {
        self.bind_rows(publications, slots, head, None)
    }
    #[cfg(feature = "codec-probe")]
    pub(super) fn bind_rows<T: std::borrow::Borrow<Publication> + Into<Publication>>(
        &mut self,
        publications: Vec<T>,
        slots: &[dostoevsky_core::segmented_node::CommitSlot],
        head: &Snapshot,
        chains: Option<&[[u8; 32]]>,
    ) -> Result<Vec<Record>> {
        use dostoevsky_core::segmented_node::CommitSlot::*;
        if slots.len() != publications.len() || slots.len() != self.items.len() || slots.len() > 1024 {
            return Err(bad());
        }
        let mut next = head.count;
        let mut at = [0usize; 1024];
        for (i, slot) in slots.iter().enumerate() {
            let m = &publications[i].borrow().message;
            if self.items[i].producer.get(&self.metadata)? != m.id.as_bytes()
                || self.items[i].key.get(&self.metadata)? != m.key.as_bytes()
                || m.value.is_none()
            {
                return Err(bad());
            }
            match *slot {
                Fresh(off) if off >= 0 && off as u64 == next => {
                    at[(next - head.count) as usize] = i;
                    next += 1;
                }
                Duplicate(off) if off >= 0 && (off as u64) < next => {
                    if off as u64 >= head.count
                        && publications[at[(off as u64 - head.count) as usize]].borrow().message != *m
                    {
                        return Err(bad());
                    }
                }
                _ => return Err(bad()),
            }
        }
        let mut cursor = Snapshot {
            count: head.count,
            chain: head.chain,
        };
        let mut rows = std::mem::take(&mut self.scratch_records);
        rows.clear();
        for (i, (p, slot)) in publications.into_iter().zip(slots).enumerate() {
            let Fresh(offset) = *slot else { continue };
            let p: Publication = p.into();
            let m = p.message;
            let mut r = Record {
                key: m.key,
                id: m.id,
                offset,
                topic: p.topic,
                ..Default::default()
            };
            r.value.set(m.value.expect("validated"));
            self.items.swap(rows.len(), i);
            let item = &mut self.items[rows.len()];
            item.offset = Some(offset as u64);
            item.previous_chain = cursor.chain;
            if let Some(chains) = chains {
                cursor.chain = *chains.get(i).ok_or_else(bad)?;
                cursor.count += 1;
            } else {
                cursor.apply(offset as u64, &r.key, &r.id, r.value.get().expect("set"));
            }
            item.next_chain = cursor.chain;
            rows.push(r);
        }
        self.items.truncate(rows.len());
        self.previous = head.chain;
        self.chain = cursor.chain;
        Ok(rows)
    }
    // Core returns one Record per input, including old and same-batch duplicates.
    // Validate the complete receipt before changing any header or chain.
    pub(super) fn bind(&mut self, input: &[PreparedPut], records: &[Record], head: &Snapshot) -> Result<()> {
        if input.len() != self.items.len() || records.len() != input.len() {
            return Err(bad());
        }
        let mut next = Snapshot {
            count: head.count,
            chain: head.chain,
        };
        let mut selected = Vec::new();
        let mut seen = std::collections::HashMap::<i64, usize>::new();
        let mut producer_offsets = std::collections::HashMap::<&str, i64>::new();
        let mut offset_producers = std::collections::HashMap::<i64, &str>::new();
        for (i, (put, r)) in input.iter().zip(records).enumerate() {
            if r.id != put.0.id || r.key != put.0.key || r.value.get() != put.0.value.as_deref() || r.offset < 0 {
                return Err(bad());
            }
            if producer_offsets
                .insert(&r.id, r.offset)
                .is_some_and(|prior| prior != r.offset)
                || offset_producers
                    .insert(r.offset, &r.id)
                    .is_some_and(|prior| prior != r.id)
            {
                return Err(bad());
            }
            let off = r.offset as u64;
            if off < next.count {
                if off >= head.count && seen.get(&r.offset).is_none_or(|j| records[*j].id != r.id) {
                    return Err(bad());
                }
                continue;
            }
            if off != next.count {
                return Err(bad());
            }
            let previous = next.chain;
            next.apply(off, &r.key, &r.id, r.value.get().ok_or_else(bad)?);
            seen.insert(r.offset, i);
            selected.push((i, off, previous, next.chain));
        }
        let mut dst = 0;
        for (src, off, previous, next) in selected {
            let mut item = self.items[src].clone();
            item.offset = Some(off);
            item.previous_chain = previous;
            item.next_chain = next;
            self.items[dst] = item;
            dst += 1;
        }
        self.items.truncate(dst);
        self.previous = head.chain;
        self.chain = next.chain;
        Ok(())
    }
    pub(super) fn projector_hints(&self, records: &[Record], head: &Snapshot) -> Result<Vec<u8>> {
        if records.len() != self.items.len() {
            return Err(bad());
        }
        let mut hints = hints::Hints::default();
        hints.direct = Some(Vec::new());
        let mut cursor = Snapshot {
            count: head.count,
            chain: head.chain,
        };
        for (item, r) in self.items.iter().zip(records) {
            if item.offset != Some(cursor.count) || r.offset as u64 != cursor.count {
                return Err(bad());
            }
            let mut tokens = vec![0; 4];
            tokens.push(255); // sorted terms plus precomputed front coding
            let front = item.front.get(&self.metadata)?;
            write_u32(&mut tokens, u32::try_from(front.len()).map_err(|_| limit())?);
            tokens.extend_from_slice(front);
            for term in &self.terms[item.terms.clone()] {
                let t = term.text.get(&self.tokens)?;
                tokens.push(u8::try_from(t.len()).map_err(|_| limit())?);
                tokens.extend_from_slice(t);
            }
            let n = u32::try_from(tokens.len() - 4).map_err(|_| limit())?;
            tokens[..4].copy_from_slice(&n.to_le_bytes());
            let state = item
                .state
                .map(|s| {
                    s.get(&self.metadata)
                        .and_then(|s| std::str::from_utf8(s).map(str::to_owned).map_err(|_| bad()))
                })
                .transpose()?;
            let meta = crate::handles::EventMeta {
                state_key: state,
                supersedes_offset: item.supersedes,
                ..Default::default()
            };
            if cursor.chain != item.previous_chain {
                return Err(bad());
            }
            cursor.count += 1;
            cursor.chain = item.next_chain;
            hints.add(r, item.previous_chain, item.next_chain, &meta, tokens);
        }
        if cursor.chain != self.chain {
            return Err(bad());
        }
        hints.direct.take().ok_or_else(bad)
    }
    // Experimental historical insertion. Current segment postings encode
    // term presence. The frequencies remain available for BM25 consumers.
    pub(super) fn apply_history(&self, w: &SegmentWriter, job: &mut Job, records: &[Record]) -> Result<()> {
        if records.len() != self.items.len() {
            return Err(bad());
        }
        let (mut head, mut charge) = {
            let v = w.view.read().unwrap();
            (
                Snapshot {
                    count: v.head.count,
                    chain: v.head.chain,
                },
                v.charge,
            )
        };
        if head.chain != self.previous {
            return Err(bad());
        }
        let mut shape = w.shape.lock().unwrap();
        let mut mini = Mem::default();
        let mut terms = Vec::new();
        for (r, item) in records.iter().zip(&self.items) {
            if item.offset != Some(head.count) {
                return Err(bad());
            }
            let record = borrowed(r)?;
            if record.offset != head.count {
                return Err(bad());
            }
            let value = record.value;
            if charge + mini.charge > 0 && charge + mini.charge + 4096 + value.len() * 104 > TARGET {
                w.publish_table(std::mem::take(&mut mini), &head);
                w.freeze(job)?;
                charge = 0;
            }
            terms.clear();
            for t in &self.terms[item.terms.clone()] {
                terms.push(t.text.get(&self.tokens)?);
            }
            mini.add(
                &mut head,
                r,
                true,
                &mut shape,
                None,
                #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
                None,
                Some((&terms, item.previous_chain, item.next_chain)),
            )?;
        }
        if head.chain != self.chain {
            return Err(bad());
        }
        w.publish_table(mini, &head);
        if w.view.read().unwrap().charge >= TARGET {
            w.freeze(job)?;
        }
        Ok(())
    }
}

#[test]
fn verified_multiplicity_and_receipt_match_actual_journal() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    let root = temp_store_dir("verified21");
    let ctx = Context::background();
    let w = SegmentWriter::open(&root, &ctx)?;
    let inputs = vec![
        put("a", "rust memory rust rust", 1),
        put("a", "rust memory rust rust", 1),
        put("b", "second", 1),
    ];
    let mut b = VerifiedBatch::prepare(&inputs)?;
    assert_eq!(b.items[0].token_count, 4);
    let t = &b.terms[b.items[0].terms.clone()];
    assert_eq!(
        t.iter()
            .map(|x| (x.text.get(&b.tokens).unwrap(), x.frequency))
            .collect::<Vec<_>>(),
        [(b"memory".as_slice(), 1), (b"rust".as_slice(), 3)]
    );
    assert!(!b.items[0].front.get(&b.metadata)?.is_empty());
    assert_eq!(b.items[0].key.get(&b.metadata)?, b"p/s/a");
    assert_eq!(b.items[0].path.get(&b.metadata)?, b"doc");
    assert_eq!(b.items[0].order, 1);
    assert_eq!(b.items[0].content_hash, sha256::digest(b"rust memory rust rust"));
    assert!(b.items[0].state.is_none() && b.items[0].supersedes.is_none());
    let publications: Vec<_> = inputs
        .iter()
        .map(|v| Publication {
            topic: TOPIC.into(),
            message: v.0.clone(),
        })
        .collect();
    let records = w.node.publish_batch(&ctx, &publications)?;
    assert_eq!(records[0].offset, records[1].offset);
    let head = Snapshot::default();
    let mut corrupt = records.clone();
    corrupt[2].offset += 1;
    assert!(b.bind(&inputs, &corrupt, &head).is_err());
    assert_eq!(b.items.len(), 3);
    let mut inconsistent = records.clone();
    inconsistent[1].offset = 1;
    assert!(b.bind(&inputs, &inconsistent, &head).is_err());
    b.bind(&inputs, &records, &head)?;
    assert_eq!(b.items.len(), 2);
    assert_eq!(b.items.iter().map(|x| x.offset.unwrap()).collect::<Vec<_>>(), [0, 1]);
    assert_eq!(b.items[0].producer.get(&b.metadata)?, records[0].id.as_bytes());
    let mut expected = Snapshot::default();
    for r in [&records[0], &records[2]] {
        expected.apply(r.offset as u64, &r.key, &r.id, r.value.get().ok_or_else(bad)?);
    }
    assert_eq!(b.chain, expected.chain);
    // All duplicates return their original offsets and advance no chain.
    let old = w.node.publish_batch(&ctx, &publications)?;
    let mut duplicate = VerifiedBatch::prepare(&inputs)?;
    duplicate.bind(&inputs, &old, &expected)?;
    assert!(duplicate.items.is_empty());
    assert_eq!(duplicate.previous, expected.chain);
    assert_eq!(duplicate.chain, expected.chain);
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}
#[test]
fn term_frequency_does_not_wrap_at_u16() -> Result<()> {
    use super::super::tests::put;
    let text = "x ".repeat(65536);
    let b = VerifiedBatch::prepare(&[put("large", &text, 1)])?;
    assert_eq!(b.items[0].token_count, 65536);
    assert_eq!(b.terms[0].frequency, 65536);
    Ok(())
}
#[test]
fn recycled_preparation_keeps_counts_and_reuses_arena() -> Result<()> {
    use super::super::tests::put;
    let first = VerifiedBatch::prepare_reusing(VerifiedBatch::slab(), &[put("a", "One one TWO", 1)])?;
    let address = first.tokens.as_ptr();
    let second = VerifiedBatch::prepare_reusing(first, &[put("b", "THREE three", 1)])?;
    assert_eq!(second.tokens.as_ptr(), address);
    assert_eq!(second.items.len(), 1);
    assert_eq!(second.items[0].token_count, 2);
    assert_eq!(second.terms.len(), 1);
    assert_eq!(second.terms[0].frequency, 2);
    assert_eq!(second.terms[0].text.get(&second.tokens)?, b"three");
    Ok(())
}

// A lease is an ordinary Arc. Its final drop returns ownership of the batch.
// No shared mutable alias, manual reference count, or unsafe code is needed.
struct Recycled {
    batch: Option<VerifiedBatch>,
    free: std::sync::mpsc::SyncSender<VerifiedBatch>,
}
impl Drop for Recycled {
    fn drop(&mut self) {
        if let Some(mut batch) = self.batch.take() {
            batch.clear_and_cap();
            let _ = self.free.try_send(batch);
        }
    }
}
#[test]
fn three_slab_pool_returns_only_after_last_reader() {
    eprintln!(
        "verified_item_bytes={} term_bytes={}",
        std::mem::size_of::<Item>(),
        std::mem::size_of::<Term>()
    );
    let (tx, rx) = std::sync::mpsc::sync_channel(3);
    for _ in 0..3 {
        tx.send(VerifiedBatch::default())
            .unwrap_or_else(|_| panic!("pool unavailable"));
    }
    let batch = rx.recv().unwrap();
    let historical = Arc::new(Recycled {
        batch: Some(batch),
        free: tx.clone(),
    });
    let projector = Arc::clone(&historical);
    drop(historical);
    let _second = rx.recv().unwrap();
    let _third = rx.recv().unwrap();
    assert!(rx.try_recv().is_err());
    drop(projector);
    assert!(rx.try_recv().is_ok());
    assert!(rx.try_recv().is_err());
}

#[test]
fn upstream_matches_checked_preparation() -> Result<()> {
    let (docs, b) = VerifiedBatch::fixture(VerifiedBatch::slab(), &[12, 123], 4)?;
    let checked = VerifiedBatch::prepare(&docs)?;
    assert_eq!(checked.metadata, b.metadata);
    assert_eq!(checked.tokens, b.tokens);
    for (a, z) in b.items.iter().zip(checked.items) {
        assert_eq!(a.content_hash, z.content_hash);
    }
    Ok(())
}

#[cfg(feature = "codec-probe")]
#[test]
fn positional_receipt_handles_old_and_in_batch_duplicates() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    use dostoevsky_core::segmented_node::CommitSlot::*;
    let ctx = Context::background();
    let root = temp_store_dir("positional22");
    let w = SegmentWriter::open(&root, &ctx)?;
    let docs = vec![put("a", "one", 1), put("a", "one", 1), put("b", "two", 1)];
    let mut verified = VerifiedBatch::prepare(&docs)?;
    let input = docs
        .into_iter()
        .map(|p| Publication {
            topic: TOPIC.into(),
            message: p.0,
        })
        .collect::<Vec<_>>();
    let mut dst = [Duplicate(-1); 3];
    assert!(w.node.publish_verified_slice(&ctx, &input, &mut dst[..2]).is_err());
    w.node.publish_verified_slice(&ctx, &input, &mut dst)?;
    assert_eq!(dst, [Fresh(0), Duplicate(0), Fresh(1)]);
    for bad in [
        [Fresh(0), Duplicate(1), Fresh(1)],
        [Fresh(0), Duplicate(0), Fresh(2)],
        [Fresh(0), Duplicate(0), Duplicate(0)],
    ] {
        assert!(verified.positional(input.clone(), &bad, &Snapshot::default()).is_err());
        assert!(verified.items.iter().all(|v| v.offset.is_none()));
    }
    let rows = verified.positional(input.clone(), &dst, &Snapshot::default())?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].key, "p/s/b");
    w.node.publish_verified_slice(&ctx, &input, &mut dst)?;
    assert_eq!(dst, [Duplicate(0), Duplicate(0), Duplicate(1)]);
    let mut changed = input;
    changed[0].message.value = Some(vec![1]);
    assert!(w.node.publish_verified_slice(&ctx, &changed, &mut dst).is_err());
    drop(w);
    let recovered = SegmentWriter::open(&root, &ctx)?;
    assert_eq!(verified.chain, recovered.view.read().unwrap().head.chain);
    drop(recovered);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[cfg(feature = "codec-probe")]
#[test]
fn sealed_chain_matches_scalar_duplicates_and_reopen() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use dostoevsky_core::segmented_node::{CommitSlot::*, VerifiedPublication};
    let ctx = Context::background();
    let root = temp_store_dir("sealed23");
    let w = SegmentWriter::open(&root, &ctx)?;
    assert!(VerifiedPublication::seal(TOPIC, "k".into(), vec![1], 2, None, |_| "id".into()).is_err());
    assert!(VerifiedPublication::seal(TOPIC, "k".into(), vec![1], 0, Some([0; 32]), |_| "id".into()).is_err());
    let mut scalar = Snapshot::default();
    for (ids, want) in [
        ([1, 1, 2], [Fresh(0), Duplicate(0), Fresh(1)]),
        ([1, 2, 3], [Duplicate(0), Duplicate(1), Fresh(2)]),
        ([3, 1, 1], [Duplicate(2), Duplicate(0), Duplicate(0)]),
    ] {
        let (_, mut batch) = VerifiedBatch::sealed_fixture(VerifiedBatch::slab(), &ids, 2)?;
        let input = std::mem::take(&mut batch.sealed);
        let mut dst = [Duplicate(-1); 3];
        let mut chains = [[0; 32]; 3];
        let base = (scalar.count, scalar.chain);
        assert!(w
            .node
            .publish_chained(&ctx, (base.0 + 1, base.1), &input, &mut dst, &mut chains)
            .is_err());
        assert!(w
            .node
            .publish_chained(&ctx, base, &input, &mut dst, &mut chains[..2])
            .is_err());
        let summary = w.node.publish_chained(&ctx, base, &input, &mut dst, &mut chains)?;
        assert_eq!(dst, want);
        let body_ptrs: Vec<_> = input
            .iter()
            .zip(dst)
            .filter(|(_, s)| matches!(s, Fresh(_)))
            .map(|(v, _)| v.message().value.as_ref().unwrap().as_ptr())
            .collect();
        let rows = batch.bind_rows(input, &dst, &scalar, Some(&chains))?;
        assert_eq!(rows.len(), body_ptrs.len());
        for ((r, item), ptr) in rows.iter().zip(&batch.items).zip(body_ptrs) {
            let value = r.value.get().unwrap();
            assert_eq!(value.as_ptr(), ptr);
            scalar.apply(r.offset as u64, &r.key, &r.id, value);
            assert_eq!(scalar.chain, item.next_chain);
        }
        assert_eq!(
            (summary.new_head, summary.committed_chain),
            (scalar.count, scalar.chain)
        );
    }
    drop(w);
    let w = SegmentWriter::open(&root, &ctx)?;
    assert_eq!(w.view.read().unwrap().head.chain, scalar.chain);
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[cfg(feature = "codec-probe")]
#[test]
fn arena_receipts_preserve_ties_and_recycled_buffers() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use dostoevsky_core::segmented_node::{CommitSlot::*, SealedBatch};
    let mut invalid = SealedBatch::default();
    assert!(invalid.seal_into("k", b"x", 2, None, |_, _| {}).is_err());
    assert!(invalid.seal_into("k", b"x", 0, Some([0; 32]), |_, _| {}).is_err());
    assert!(invalid.is_empty());
    assert_eq!(invalid.arena_len(), 0);
    let ctx = Context::background();
    let root = temp_store_dir("arena24");
    let writer = SegmentWriter::open(&root, &ctx)?;
    let mut head = Snapshot::default();
    let mut b = VerifiedBatch::slab();
    let mut ptr = None;
    for (ids, want) in [
        ([1, 1, 2], [Fresh(0), Duplicate(0), Fresh(1)]),
        ([3, 2, 4], [Fresh(2), Duplicate(1), Fresh(3)]),
        ([1, 2, 3], [Duplicate(0), Duplicate(1), Duplicate(2)]),
    ] {
        let (_, mut batch) = VerifiedBatch::arena_fixture(b, &ids, 4)?;
        let (_, control) = VerifiedBatch::fixture(VerifiedBatch::slab(), &ids, 4)?;
        assert_eq!(batch.metadata, control.metadata);
        assert_eq!(batch.tokens, control.tokens);
        let mut slots = [Duplicate(-1); 3];
        let mut chains = [[0; 32]; 3];
        let receipt = writer.node.publish_arena(
            &ctx,
            (head.count, head.chain),
            TOPIC,
            &batch.arena,
            &mut slots,
            &mut chains,
        )?;
        assert_eq!(slots, want);
        let rows = batch.bind_arena(&slots, &head, &chains)?;
        if let Some(first) = rows.first() {
            let p = first.value.get().unwrap().as_ptr();
            assert_eq!(*ptr.get_or_insert(p), p);
        }
        for r in &rows {
            head.apply(r.offset as u64, &r.key, &r.id, r.value.get().unwrap())
        }
        assert_eq!(receipt.committed_chain, head.chain);
        batch.scratch_records = rows;
        batch.clear_and_cap();
        b = batch;
    }
    drop(writer);
    let writer = SegmentWriter::open(&root, &ctx)?;
    assert_eq!(writer.view.read().unwrap().head.chain, head.chain);
    drop(writer);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[cfg(feature = "codec-probe")]
pub(super) struct Raw25 {
    data: [u8; 40],
    split: u8,
    end: u8,
}
#[cfg(feature = "codec-probe")]
impl Raw25 {
    pub(super) fn new(i: u32) -> Self {
        use std::io::Write;
        let mut data = [0; 40];
        let mut dst = &mut data[..];
        write!(dst, "p/s/k{i}").unwrap();
        let split = 40 - dst.len() as u8;
        write!(dst, "doc\0fresh item{i}").unwrap();
        let end = 40 - dst.len() as u8;
        Self { data, split, end }
    }
}
#[cfg(feature = "codec-probe")]
impl VerifiedBatch {
    pub(super) fn prepare25(mut batch: Self, inputs: &[Raw25], order: u64) -> Result<(Vec<PreparedPut>, Self)> {
        use std::fmt::Write;
        if !(1..=crate::MAX_ORDER).contains(&order) {
            return Err(bad());
        }
        let mut arena = std::mem::take(&mut batch.arena);
        arena.clear();
        for r in inputs {
            let key = std::str::from_utf8(&r.data[..r.split as usize]).map_err(|_| bad())?;
            let body = &r.data[r.split as usize..r.end as usize];
            arena.seal_into(key, body, 4, None, |hash, out| {
                write!(out, "{key}/r/{}/{order}", std::str::from_utf8(&hex24(hash)).unwrap()).unwrap();
            })?;
        }
        let hashes = arena.rows().map(|r| r.3).collect::<Vec<_>>();
        let mut batch = Self::prepare_inner(batch, arena.rows().map(|(k, id, v, _)| (k, id, Some(v))), Some(&hashes))?;
        batch.keep_records = true;
        batch.arena = arena;
        Ok((vec![], batch))
    }
}

#[test]
#[cfg(feature = "codec-probe")]
fn external_fixture_matches_arena_strings() -> Result<()> {
    let ids = [0, 999999, 1000000, 1999999];
    let raw = ids.map(Raw25::new);
    let (_, a) = VerifiedBatch::arena_fixture(VerifiedBatch::slab(), &ids, 4)?;
    let (_, b) = VerifiedBatch::prepare25(VerifiedBatch::slab(), &raw, 4)?;
    assert!(a.arena.rows().eq(b.arena.rows()));
    assert_eq!(Raw25::new(u32::MAX).end, 39);
    Ok(())
}
