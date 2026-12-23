//! DLIVE014. Group reads can stop at the key and token stream. The
//! revision suffix lives behind the anchor directory in the same inode.
use super::*;
pub(super) fn pack(v: &[u8], off: u64, cold: &mut impl Write, pos: &mut u32) -> Result<Vec<u8>> {
    let n = u32::from_le_bytes(v.get(..4).ok_or_else(bad)?.try_into().unwrap()) as usize;
    let id = std::str::from_utf8(v.get(4..4 + n).ok_or_else(bad)?).map_err(|_| bad())?;
    let (_, key, _, _) = producer_parts(id).ok_or_else(bad)?;
    let suffix = &id.as_bytes()[key.len()..];
    let mut hot = replace(v, key)?;
    write_u32(&mut hot, *pos);
    let len = u16::try_from(suffix.len()).map_err(|_| limit())?;
    hot.extend(len.to_le_bytes());
    let sum = dostoevsky_format::crc32c::update(checksum(&off.to_le_bytes()), suffix);
    write_u32(&mut hot, sum);
    cold.write_all(suffix).map_err(from_io)?;
    *pos = pos.checked_add(len.into()).ok_or_else(limit)?;
    Ok(hot)
}
fn replace(v: &[u8], id: &str) -> Result<Vec<u8>> {
    let end = v.len().checked_sub(4).ok_or_else(bad)?;
    let start = u32::from_le_bytes(v[end..].try_into().unwrap()) as usize;
    let old = 4 + u32::from_le_bytes(v.get(..4).ok_or_else(bad)?.try_into().unwrap()) as usize;
    if start < old || start > end || id.len() > 256 {
        return Err(bad());
    }
    let mut row = Vec::with_capacity(v.len() - old + id.len() + 4);
    write_str(&mut row, id);
    row.extend(&v[old..end]);
    write_u32(&mut row, (start - old + id.len() + 4) as u32);
    Ok(row)
}
pub(super) fn unpack(s: &Segment, off: u64, v: &[u8], hot_only: bool) -> Result<Vec<u8>> {
    let (v, tail) = v
        .split_at_checked(v.len().checked_sub(10).ok_or_else(bad)?)
        .ok_or_else(bad)?;
    if hot_only {
        return Ok(v.to_vec());
    }
    let pos = u32::from_le_bytes(tail[..4].try_into().unwrap());
    let len = u16::from_le_bytes(tail[4..6].try_into().unwrap()) as usize;
    let g = s.groups.last().ok_or_else(bad)?;
    let at =
        g.at.checked_add(g.len.into())
            .and_then(|a| a.checked_add(pos.into()))
            .ok_or_else(bad)?;
    let mut data = [0; 256];
    let suffix = data.get_mut(..len).ok_or_else(bad)?;
    s.file.read_exact_at(suffix, at).map_err(from_io)?;
    if dostoevsky_format::crc32c::update(checksum(&off.to_le_bytes()), suffix).to_le_bytes() != tail[6..] {
        return Err(bad());
    }
    let mut id = Cursor::new(v).str().ok_or_else(bad)?;
    if !crate::valid_key(&id) || suffix.first() != Some(&b'/') {
        return Err(bad());
    }
    id.push_str(std::str::from_utf8(suffix).map_err(|_| bad())?);
    producer_parts(&id).ok_or_else(bad)?;
    replace(v, &id)
}

impl LiveCut {
    fn full_hit(&self, off: u64, expected: &str) -> Result<SearchHit> {
        let v = self.get(&doc_key(off))?.ok_or_else(bad)?;
        let (row, _) = exact::decode(&v)?;
        let (rev, key, hash, order) = producer_parts(&row.producer).ok_or_else(bad)?;
        if expected != key {
            return Err(bad());
        }
        Ok(SearchHit {
            offset: off as i64,
            key: key.into(),
            revision_id: rev.into(),
            sha256: hash.into(),
            path: row.path,
            order,
            score: None,
        })
    }
    // An empty revision is a pending singleton. Resolve competitive ties
    // immediately so even one enormous tie group uses at most K slots.
    pub(in super::super) fn vertical_search(
        &self,
        ctx: &Context,
        ids: &[(Vec<u8>, Counts)],
        id: &[u8],
        n: Counts,
        prefix: &str,
        k: usize,
    ) -> Result<LivePage> {
        let mut top = BTreeMap::<(String, String), u64>::new();
        self.visit(ctx, id, n, |off, row, terms| {
            let key = if crate::valid_key(&row.producer) {
                row.producer.as_str()
            } else {
                producer_parts(&row.producer).ok_or_else(bad)?.1
            };
            if !matches_prefix(key, prefix)
                || !ids.iter().all(|(t, _)| postings::contains(true, &row, &terms, t))
                || (top.len() == k && top.last_key_value().is_some_and(|((last, _), _)| last.as_str() < key))
            {
                return Ok(());
            }
            let probe = (key.to_owned(), String::new());
            if top
                .range(probe.clone()..)
                .next()
                .is_some_and(|((prev, _), _)| prev == key)
            {
                if let Some(prev) = top.remove(&probe) {
                    let hit = self.full_hit(prev, key)?;
                    top.insert((hit.key, hit.revision_id), prev);
                }
                let hit = self.full_hit(off, key)?;
                top.insert((hit.key, hit.revision_id), off);
            } else {
                top.insert(probe, off);
            }
            if top.len() > k {
                top.pop_last();
            }
            Ok(())
        })?;
        let results = top
            .into_iter()
            .map(|((key, _), off)| {
                ctx.err()?;
                self.full_hit(off, &key)
            })
            .collect::<Result<_>>()?;
        Ok(LivePage {
            indexed_count: self.head.count,
            snapshot: self.head.token(),
            results,
        })
    }
}

#[test]
fn checked_suffix_survives_gc_and_detects_corruption() -> Result<()> {
    let root = super::super::super::super::tests::temp_store_dir("crc17");
    let mut f = Forward {
        vertical: true,
        managed: true,
        ..Forward::hinted()
    };
    let mut rows = (0..4).map(|i| {
        let mut row = DocRow {
            producer: format!("p/s/key{i}/r/{}/2", "a".repeat(64)),
            path: "test".into(),
            state: Some(format!("account{i}")),
            terms: vec![],
        }
        .encode();
        let n = row.len();
        write_u32(&mut row, 0);
        write_u32(&mut row, n as u32);
        (doc_key(i), row)
    });
    let mut hints = vec![];
    f.append(&root, 1, &mut hints, || Ok(rows.next()))?;
    let pin = f.clone();
    let mut del = (0..3).map(|i| (doc_key(i), vec![]));
    f.append(&root, 2, &mut vec![], || Ok(del.next()))?;
    assert_eq!(f.collect(&root, 4, true)?, 1);
    assert_eq!(pin.get(3)?, f.get(3)?);
    let hot = f.direct(3, hints[3].1, &mut Frame::default())?.unwrap();
    let (row, _) = exact::decode(&hot)?;
    assert_eq!(row.producer, "p/s/key3");
    assert_eq!(row.state.as_deref(), Some("account3"));
    let s = &f.segments[0];
    let g = s.groups.last().unwrap();
    let file = fs::OpenOptions::new()
        .write(true)
        .open(path(&root, s.id))
        .map_err(from_io)?;
    file.write_all_at(b"!", g.at + u64::from(g.len)).map_err(from_io)?;
    assert!(f.get(3).is_err());
    assert!(pin.get(3)?.is_some());
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}
