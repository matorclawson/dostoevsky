//! Exact normalized tokens. All counters are complete images. Bucket
//! transitions need the previous count even on insert-only changes.
use super::*;
pub(super) type Changes = HashMap<Vec<u8>, (u64, u64)>;
pub(super) fn id(t: &[u8]) -> Result<Vec<u8>> {
    if !(1..=64).contains(&t.len()) {
        return Err(limit());
    }
    Ok(mask(t.len() as u8, t))
}
fn encode<T: AsRef<[u8]>>(row: Vec<u8>, terms: &[T]) -> Result<Vec<u8>> {
    if terms.iter().map(|t| t.as_ref().len() + 24).sum::<usize>() > 16 << 20 {
        return Err(limit());
    }
    let mut front = vec![];
    let mut prev: &[u8] = &[];
    for t in terms {
        let t = t.as_ref();
        let n = prev.iter().zip(t).take_while(|(a, b)| a == b).count();
        front.extend([n as u8, (t.len() - n) as u8]);
        front.extend(&t[n..]);
        prev = t;
    }
    encode_front(row, &front)
}
// Encode directly into the destination for short rows. The existing raw
// frame variant has the same checked offset trailer as the compressed one.
#[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
fn short_forward(mut row: Vec<u8>, terms: &[&[u8]]) -> Result<Vec<u8>> {
    if terms.iter().map(|t| t.len() + 2).sum::<usize>() > 384 {
        return encode(row, terms);
    }
    let pos = row.len();
    row.reserve(392);
    write_u32(&mut row, 0);
    let mut prev: &[u8] = &[];
    for &term in terms {
        let prefix = term.iter().zip(prev).take_while(|(a, b)| a == b).count();
        row.extend([prefix as u8, (term.len() - prefix) as u8]);
        row.extend_from_slice(&term[prefix..]);
        prev = term;
    }
    write_u32(&mut row, pos.try_into().map_err(|_| limit())?);
    Ok(row)
}
fn encode_front(mut row: Vec<u8>, front: &[u8]) -> Result<Vec<u8>> {
    let start = row.len();
    if front.len() > 16 << 20 {
        return Err(limit());
    }
    let compressed = (front.len() >= 128).then(|| lz4_flex::block::compress(front));
    if let Some(v) = compressed.filter(|v| v.len() + 4 < front.len()) {
        write_u32(&mut row, front.len() as u32);
        row.extend(v)
    } else {
        write_u32(&mut row, 0);
        row.extend_from_slice(front)
    }
    write_u32(&mut row, start.try_into().map_err(|_| limit())?);
    Ok(row)
}
pub(super) fn decode(v: &[u8]) -> Result<(DocRow, Vec<Vec<u8>>)> {
    let end = v.len().checked_sub(4).ok_or_else(bad)?;
    let pos = u32::from_le_bytes(v[end..].try_into().unwrap()) as usize;
    let row = DocRow::decode(v.get(..pos).ok_or_else(bad)?)?;
    let mut c = Cursor::new(v.get(pos..end).ok_or_else(bad)?);
    let size = c.u32().ok_or_else(bad)? as usize;
    if size > 16 << 20 || !row.terms.is_empty() {
        return Err(bad());
    }
    let tmp;
    if size > 0 {
        tmp = lz4_flex::block::decompress(&v[pos + 4..end], size).map_err(|_| bad())?;
        if tmp.len() != size {
            return Err(bad());
        }
        c = Cursor::new(&tmp)
    }
    let mut terms: Vec<Vec<u8>> = vec![];
    let mut bytes = 0;
    while !c.finished() {
        let n = c.u8().ok_or_else(bad)? as usize;
        let m = c.u8().ok_or_else(bad)? as usize;
        bytes += n + m + 24;
        if m == 0 || n + m > 64 || bytes > 16 << 20 {
            return Err(bad());
        }
        let prev = terms.last().map_or(&[][..], Vec::as_slice);
        let mut t = prev.get(..n).ok_or_else(bad)?.to_vec();
        t.extend(c.take(m).ok_or_else(bad)?);
        if t.as_slice() <= prev {
            return Err(bad());
        }
        terms.push(t);
    }
    Ok((row, terms))
}
pub(super) fn remove(v: &[u8], changes: &mut Changes) -> Result<DocRow> {
    remove_impl(v, changes, false)
}
// Only used for a private fold whose entire delta is discarded on error.
pub(super) fn remove_impl(v: &[u8], changes: &mut Changes, private: bool) -> Result<DocRow> {
    #[cfg(test)]
    let start = Instant::now();
    let end = v.len().checked_sub(4).ok_or_else(bad)?;
    let pos = u32::from_le_bytes(v[end..].try_into().unwrap()) as usize;
    let row = DocRow::decode(v.get(..pos).ok_or_else(bad)?)?;
    #[cfg(test)]
    if pipeline::row_profile() {
        pipeline::measure(|d| {
            d.row_samples += 1;
            d.row_total_bytes += v.len() as u64;
            d.row_meta_bytes += pos as u64;
            d.row_terms_bytes += (v.len() - pos) as u64;
            d.row_producer_bytes += row.producer.len() as u64;
            d.row_path_bytes += row.path.len() as u64;
            d.row_state_bytes += row.state.as_ref().map_or(0, String::len) as u64;
            d.row_key_bytes += producer_parts(&row.producer).map_or(0, |(_, key, _, _)| key.len()) as u64;
        });
    }
    let mut c = Cursor::new(v.get(pos..end).ok_or_else(bad)?);
    let size = c.u32().ok_or_else(bad)? as usize;
    if size > 16 << 20 || !row.terms.is_empty() {
        return Err(bad());
    }
    let tmp;
    if size > 0 {
        tmp = lz4_flex::block::decompress(&v[pos + 4..end], size).map_err(|_| bad())?;
        if tmp.len() != size {
            return Err(bad());
        }
        c = Cursor::new(&tmp);
    }
    // Tokens are capped at 64 bytes. Reuse fixed buffers while decoding;
    // allocate a counter key only when this wave first sees that token.
    let tokens = &c.bytes[c.pos..];
    // Validate the complete sequence before changing counters. A damaged
    // trailing token must not leave partially applied removals.
    for apply in [false, true].into_iter().skip(private as usize) {
        let mut c = Cursor::new(tokens);
        let mut prev = [0u8; 64];
        let mut prev_len = 0usize;
        let mut key = [0u8; 65];
        let mut bytes = 0usize;
        while !c.finished() {
            let n = c.u8().ok_or_else(bad)? as usize;
            let m = c.u8().ok_or_else(bad)? as usize;
            bytes += n + m + 24;
            if m == 0 || n > prev_len || n + m > 64 || bytes > 16 << 20 {
                return Err(bad());
            }
            key[0] = (n + m) as u8;
            key[1..1 + n].copy_from_slice(&prev[..n]);
            key[1 + n..1 + n + m].copy_from_slice(c.take(m).ok_or_else(bad)?);
            let token = &key[1..1 + n + m];
            if token <= &prev[..prev_len] {
                return Err(bad());
            }
            prev[..token.len()].copy_from_slice(token);
            prev_len = token.len();
            let counter_key = &key[..=prev_len];
            if apply {
                let reused = if let Some(count) = changes.get_mut(counter_key) {
                    count.0 += 1;
                    true
                } else {
                    changes.insert(counter_key.to_vec(), (1, 0));
                    false
                };
                #[cfg(test)]
                if pipeline::row_profile() {
                    pipeline::measure(|d| {
                        d.row_token_occurrences += 1;
                        d.row_counter_reuses += u64::from(reused);
                        d.row_counter_inserts += u64::from(!reused);
                    });
                }
                #[cfg(not(test))]
                let _ = reused;
            }
        }
    }
    #[cfg(test)]
    pipeline::measure(|d| d.forward_decode_ns += start.elapsed().as_nanos() as u64);
    Ok(row)
}

#[test]
fn streaming_removal_matches_full_decode_and_rejects_damage() -> Result<()> {
    for count in [0usize, 3, 120] {
        let row = DocRow {
            producer: "source/project/key/hash/1".into(),
            path: "/tmp/example".into(),
            state: Some("state/one".into()),
            terms: vec![],
        };
        let terms: Vec<Vec<u8>> = (0..count).map(|i| format!("token{i:03}").into_bytes()).collect();
        let encoded = encode(row.encode(), &terms)?;
        let (expected, decoded) = decode(&encoded)?;
        let mut reference = Changes::new();
        for term in decoded {
            reference.entry(id(&term)?).or_default().0 += 1;
        }
        // Exercise existing entries as well as newly inserted counter keys.
        let mut actual = Changes::new();
        if let Some(first) = terms.first() {
            let key = id(first)?;
            actual.insert(key.clone(), (7, 3));
            let entry = reference.get_mut(&key).unwrap();
            entry.0 += 7;
            entry.1 = 3;
        }
        let found = remove(&encoded, &mut actual)?;
        assert_eq!(found.producer, expected.producer);
        assert_eq!(found.path, expected.path);
        assert_eq!(found.state, expected.state);
        assert_eq!(actual, reference);
        for i in 0..encoded.len() {
            if decode(&encoded[..i]).is_err() {
                let mut partial = Changes::from([(vec![42], (7, 8))]);
                assert!(remove(&encoded[..i], &mut partial).is_err());
                assert_eq!(partial, Changes::from([(vec![42], (7, 8))]));
            }
        }
        for i in 0..encoded.len() {
            let mut damaged = encoded.clone();
            damaged[i] ^= 0x80;
            let mut actual = Changes::from([(vec![42], (7, 8))]);
            match decode(&damaged) {
                Ok((_, tokens)) => {
                    let mut expected = actual.clone();
                    for token in tokens {
                        expected.entry(id(&token)?).or_default().0 += 1;
                    }
                    remove(&damaged, &mut actual)?;
                    assert_eq!(actual, expected);
                }
                Err(_) => {
                    assert!(remove(&damaged, &mut actual).is_err());
                    assert_eq!(actual, Changes::from([(vec![42], (7, 8))]));
                }
            }
        }
    }
    Ok(())
}
pub(super) fn bucket(n: Counts, t: &[u8]) -> Option<Vec<u8>> {
    if !n.needs_purge() {
        return None;
    }
    let b = if n.live == 0 {
        0
    } else if n.physical / n.live >= 16 {
        1
    } else if n.physical / n.live >= 4 {
        2
    } else {
        3
    };
    Some(mask(b'a', &mask(b, t)))
}
type Winner<'a> = (&'a Record, Option<String>, Option<&'a [u8]>);
fn emit_winners(
    out: &mut Writes,
    changes: &mut Changes,
    serial: u64,
    winners: Vec<Winner<'_>>,
    #[cfg(test)] direct: Option<&verified::VerifiedBatch>,
) -> Result<()> {
    #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
    let mut timer = (MODE4212.get() != 0).then(std::time::Instant::now);
    #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
    let mut arena = (MODE4212.get() >= 2).then(inversion::Arena::default);
    for (r, state, hint) in winners {
        #[cfg(all(test, not(feature = "no-fold-trace")))]
        let start = Instant::now();
        let off = r.offset as u64;
        let (path, body) = stored_content(r.value.get().ok_or_else(bad)?).ok_or_else(bad)?;
        let row = DocRow {
            producer: r.id.clone(),
            state,
            path: path.into(),
            terms: vec![],
        }
        .encode();
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        split4212(&mut timer, 2);
        let mut owned = vec![];
        let mut terms: Vec<&[u8]> = vec![];
        let sorted_hint = hint.is_some_and(|h| matches!(h.first(), Some(0 | 255)));
        let mut front = None;
        #[cfg(test)]
        let sorted_hint = sorted_hint || direct.is_some();
        #[cfg(test)]
        if let Some(d) = direct {
            front = Some(d.direct_terms(off, &mut terms)?);
        }
        if front.is_some() {
            // Borrowed terms and pre-encoded prefix bytes are already populated.
        } else if let Some(h) = hint {
            let mut c = Cursor::new(if sorted_hint { &h[1..] } else { h });
            if h.first() == Some(&255) {
                let n = c.u32().ok_or_else(bad)? as usize;
                front = Some(c.take(n).ok_or_else(bad)?);
            }
            while !c.finished() {
                let n = c.u8().ok_or_else(bad)? as usize;
                if n == 0 {
                    return Err(bad());
                }
                terms.push(c.take(n).ok_or_else(bad)?)
            }
        } else {
            tokenize_raw(body, |t| owned.push(t.to_ascii_lowercase()));
            terms.extend(owned.iter().map(Vec::as_slice));
        }
        #[cfg(all(test, not(feature = "no-fold-trace")))]
        pipeline::detail(2, start.elapsed());
        #[cfg(all(test, not(feature = "no-fold-trace")))]
        let start = Instant::now();
        if sorted_hint {
            if terms.windows(2).any(|w| w[0] >= w[1]) {
                return Err(bad());
            }
            if let Some(encoded) = front {
                if terms.iter().map(|t| t.len() + 24).sum::<usize>() > 16 << 20 {
                    return Err(limit());
                }
                let mut c = Cursor::new(encoded);
                let mut prev: &[u8] = &[];
                for term in &terms {
                    let prefix = c.u8().ok_or_else(bad)? as usize;
                    let suffix = c.u8().ok_or_else(bad)? as usize;
                    let expected = prev.iter().zip(*term).take_while(|(a, b)| a == b).count();
                    if prefix != expected
                        || prefix.checked_add(suffix) != Some(term.len())
                        || c.take(suffix) != Some(&term[prefix..])
                    {
                        return Err(bad());
                    }
                    prev = term;
                }
                if !c.finished() {
                    return Err(bad());
                }
            }
        } else {
            terms.sort_unstable();
            terms.dedup();
        }
        #[cfg(all(test, not(feature = "no-fold-trace")))]
        pipeline::detail(3, start.elapsed());
        #[cfg(all(test, not(feature = "no-fold-trace")))]
        let start = Instant::now();
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        split4212(&mut timer, 1);
        for t in &terms {
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            if let Some(a) = &mut arena {
                a.push(t, off)?;
                continue;
            }
            let k = id(t)?;
            let mut key = mask(b'q', &k);
            let n = &mut changes.entry(k).or_default().1;
            key.extend(serial.to_be_bytes());
            key.extend((*n / postings::PER_BLOCK).to_be_bytes());
            post(out, key, off);
            *n += 1;
        }
        #[cfg(all(test, not(feature = "no-fold-trace")))]
        pipeline::detail(4, start.elapsed());
        #[cfg(all(test, not(feature = "no-fold-trace")))]
        let start = Instant::now();
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        split4212(&mut timer, 3);
        let encoded = if let Some(front) = front {
            encode_front(row, front)?
        } else {
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            let fast = matches!(MODE4212.get(), 5 | 6 | 8..=15 | 19 | 20);
            #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
            let encoded = if fast {
                short_forward(row, &terms)?
            } else {
                encode(row, &terms)?
            };
            #[cfg(not(all(feature = "experimental-v42", feature = "codec-probe")))]
            let encoded = encode(row, &terms)?;
            encoded
        };
        #[cfg(all(test, not(feature = "no-fold-trace")))]
        pipeline::detail(5, start.elapsed());
        #[cfg(all(test, not(feature = "no-fold-trace")))]
        let start = Instant::now();
        out.insert(doc_key(off), encoded);
        #[cfg(all(test, not(feature = "no-fold-trace")))]
        pipeline::detail(6, start.elapsed());
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        {
            split4212(&mut timer, 2);
            drop(terms);
            drop(owned);
            split4212(&mut timer, 4);
        }
    }
    #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
    if let Some(a) = arena {
        a.finish(out, changes, serial)?;
        split4212(&mut timer, 3);
    }
    Ok(())
}

#[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
fn scatter15(
    out: &mut Writes,
    changes: &mut Changes,
    serial: u64,
    mut winners: Vec<Winner<'_>>,
    parts: usize,
) -> Result<()> {
    // Each posting fits a single block. Contiguous ranges preserve offset order.
    if winners.len() > postings::PER_BLOCK as usize || !(2..=4).contains(&parts) {
        return Err(bad());
    }
    let n = winners.len();
    let mut ranges = Vec::with_capacity(parts);
    for j in (1..parts).rev() {
        ranges.push(winners.split_off(n * j / parts));
    }
    let mode = MODE4212.get();
    std::thread::scope(|scope| -> Result<()> {
        let mut jobs = Vec::new();
        for group in ranges.into_iter().rev() {
            jobs.push(
                std::thread::Builder::new()
                    .stack_size(512 << 10)
                    .spawn_scoped(scope, move || -> Result<_> {
                        MODE4212.set(mode);
                        let mut local = Writes::default();
                        let mut inc = Changes::default();
                        emit_winners(
                            &mut local,
                            &mut inc,
                            serial,
                            group,
                            #[cfg(test)]
                            None,
                        )?;
                        Ok((sorted(local), inc))
                    })
                    .map_err(from_io)?,
            );
        }
        emit_winners(
            out,
            changes,
            serial,
            winners,
            #[cfg(test)]
            None,
        )?;
        for job in jobs {
            let (local, inc) = job.join().map_err(|_| bad())??;
            for (k, v) in local {
                if k.first() == Some(&b'q') {
                    #[cfg(any(feature = "live-arena", not(feature = "live-flat")))]
                    out.entry(k).or_default().extend(v);
                    #[cfg(all(not(feature = "live-arena"), feature = "live-flat"))]
                    for bytes in v.chunks_exact(8) {
                        post(out, k.clone(), number(bytes)?);
                    }
                } else {
                    out.insert(k, v);
                }
            }
            for (term, (_, count)) in inc {
                let add = &mut changes.entry(term).or_default().1;
                *add = add.checked_add(count).ok_or_else(limit)?;
            }
        }
        Ok(())
    })
}
#[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
pub(super) fn reduce16(
    cut: &LiveCut,
    out: &mut Writes,
    serial: u64,
    winners: Vec<Winner<'_>>,
    deaths: Vec<Changes>,
    p: usize,
) -> Result<()> {
    if !cut.blind || deaths.len() != p || winners.len() > postings::PER_BLOCK as usize {
        return Err(bad());
    }
    let mut groups: Vec<Vec<_>> = (0..p).map(|_| vec![]).collect();
    for w in winners {
        groups[w.0.offset as usize % p].push(w)
    }
    let inputs = groups.into_iter().zip(deaths).collect();
    let mut outputs = lab16::map(p, inputs, |(group, mut changes)| {
        MODE4212.set(13);
        let mut local = Writes::default();
        let result = emit_winners(
            &mut local,
            &mut changes,
            serial,
            group,
            #[cfg(test)]
            None,
        );
        MODE4212.set(0);
        result?;
        let mut docs = Rows::new();
        let mut boxes = vec![Vec::new(); p];
        for (k, v) in sorted(local) {
            if k.first() == Some(&b'q') {
                let term = k.get(1..k.len().checked_sub(16).ok_or_else(bad)?).ok_or_else(bad)?;
                let (remove, add) = changes.remove(term).ok_or_else(bad)?;
                if add * 8 != v.len() as u64 {
                    return Err(bad());
                }
                boxes[lab16::shard(term, p)].push((term.to_vec(), remove, v));
            } else {
                docs.insert(k, v);
            }
        }
        for (k, (remove, add)) in changes {
            if add != 0 {
                return Err(bad());
            }
            boxes[lab16::shard(&k, p)].push((k, remove, Vec::new()));
        }
        Ok((docs, boxes))
    })?;
    let mut inboxes: Vec<Vec<_>> = (0..p).map(|_| vec![]).collect();
    for (docs, boxes) in outputs.drain(..) {
        for (key, val) in docs {
            out.insert(key, val);
        }
        for (inbox, b) in inboxes.iter_mut().zip(boxes) {
            inbox.push(b)
        }
    }
    let results = lab16::map(p, inboxes, |inbox| {
        let mut terms = HashMap::<Vec<u8>, (u64, Vec<u64>)>::new();
        for (k, remove, v) in inbox.into_iter().flatten() {
            let entry = terms.entry(k).or_default();
            entry.0 = entry.0.checked_add(remove).ok_or_else(limit)?;
            for b in v.chunks_exact(8) {
                entry.1.push(number(b)?);
            }
        }
        let mut rows = Rows::new();
        let mut debt = vec![];
        for (k, (remove, mut ids)) in terms {
            if !ids.is_empty() {
                ids.sort_unstable();
                if ids.windows(2).any(|w| w[0] >= w[1]) {
                    return Err(bad());
                }
                let mut q = mask(b'q', &k);
                q.extend(serial.to_be_bytes());
                q.extend(0u64.to_be_bytes());
                let mut v = Vec::with_capacity(8 * ids.len());
                for &o in &ids {
                    write_u64(&mut v, o)
                }
                rows.insert(q, v);
            }
            rows.insert(mask(b'c', &k), counter::delta(remove, ids.len() as u64));
            if remove > 0 {
                debt.push(k)
            }
        }
        Ok((rows, debt))
    })?;
    for (rows, debt) in results {
        for (key, val) in rows {
            out.insert(key, val);
        }
        let mut ring = cut.candidates.lock().unwrap();
        for term in debt {
            ring.push(term)
        }
    }
    Ok(())
}
pub(super) fn write(
    cut: &LiveCut,
    out: &mut Writes,
    mut changes: Changes,
    serial: u64,
    winners: Vec<Winner<'_>>,
    #[cfg(test)] direct: Option<&verified::VerifiedBatch>,
) -> Result<()> {
    #[allow(unused_mut)]
    let mut parts = 1;
    #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
    if winners.len() >= 4 && winners.len() <= postings::PER_BLOCK as usize {
        parts = match MODE4212.get() {
            14 => 2,
            15 => 4,
            _ => 1,
        };
    }
    #[cfg(test)]
    if direct.is_some() {
        parts = 1;
    }
    if parts == 1 {
        emit_winners(
            out,
            &mut changes,
            serial,
            winners,
            #[cfg(test)]
            direct,
        )?;
    } else {
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        {
            let begin = std::time::Instant::now();
            let before = SUB4212.get();
            scatter15(out, &mut changes, serial, winners, parts)?;
            SUB4212.set(before);
            split4212(&mut Some(begin), 3);
        }
    }
    #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
    let mut timer = (MODE4212.get() != 0).then(std::time::Instant::now);
    #[cfg(all(test, not(feature = "no-fold-trace")))]
    let start = Instant::now();
    if cut.blind {
        let mut ring = cut.candidates.lock().unwrap();
        for (t, (remove, add)) in changes {
            out.insert(mask(b'c', &t), counter::delta(remove, add));
            if remove > 0 {
                ring.push(t)
            }
        }
        #[cfg(all(test, not(feature = "no-fold-trace")))]
        pipeline::detail(7, start.elapsed());
        #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
        split4212(&mut timer, 5);
        return Ok(());
    }
    let mut old = cut.resolve(changes.keys().map(|t| mask(b'c', t)))?;
    for (t, (remove, add)) in changes {
        let k = mask(b'c', &t);
        let before = old
            .remove(&k)
            .map(|v| LiveCut::decode_counts(&v))
            .transpose()?
            .unwrap_or_default();
        let after = Counts {
            physical: before.physical.checked_add(add).ok_or_else(limit)?,
            live: before
                .live
                .checked_sub(remove)
                .ok_or_else(bad)?
                .checked_add(add)
                .ok_or_else(limit)?,
        };
        let (a, b) = (bucket(before, &t), bucket(after, &t));
        if a != b {
            if let Some(x) = a {
                out.insert(x, vec![]);
            }
            if let Some(x) = b {
                out.insert(x, vec![1]);
            }
        }
        out.insert(k, after.encode());
    }
    #[cfg(all(test, not(feature = "no-fold-trace")))]
    pipeline::detail(7, start.elapsed());
    #[cfg(all(feature = "experimental-v42", feature = "codec-probe"))]
    split4212(&mut timer, 5);
    Ok(())
}
// Only durable cuts enter purge. Resolve tombstones against the pinned cut.
pub(super) fn select(cut: &LiveCut, ctx: &Context) -> Result<BTreeMap<Vec<u8>, Counts>> {
    if cut.blind {
        return Err(bad());
    }
    let mut picked = BTreeMap::new();
    for b in 0..4 {
        let prefix = [b'a', b];
        for r in cut.runs.iter().rev() {
            let mut scan = r.scan(&prefix);
            while let Some((k, v)) = scan.read()? {
                ctx.err()?;
                if k.as_slice() < &prefix[..] {
                    continue;
                }
                if !k.starts_with(&prefix) {
                    break;
                }
                if v.is_empty() || cut.get(&k)?.is_none() {
                    continue;
                }
                let t = k.get(3..).ok_or_else(bad)?;
                let key = id(t)?;
                let n = cut.term_counts(t)?;
                if bucket(n, &key).as_ref() != Some(&k) {
                    return Err(bad());
                }
                picked.insert(key, n);
                if picked.len() == 64 {
                    return Ok(picked);
                }
            }
        }
    }
    Ok(picked)
}

#[test]
fn exact_front_codec_and_debt_boundaries() -> Result<()> {
    let row = DocRow {
        producer: "test".into(),
        path: "".into(),
        state: None,
        terms: vec![],
    }
    .encode();
    for (prefix, compress) in [(60, false), (1, true)] {
        let terms: Vec<_> = (0..8)
            .map(|i| format!("{}{}{}", "x".repeat(prefix), i, "a".repeat(63 - prefix)).into_bytes())
            .collect();
        let encoded = encode(row.clone(), &terms)?;
        assert_eq!(encoded[row.len()..row.len() + 4] != [0; 4], compress);
        assert_eq!(decode(&encoded)?.1, terms);
        let mut corrupt = encoded;
        corrupt.truncate(corrupt.len() - 1);
        assert!(decode(&corrupt).is_err());
    }
    for (physical, live, want) in [
        (0, 0, None),
        (1, 0, Some(0)),
        (16, 1, Some(1)),
        (4, 1, Some(2)),
        (3, 1, Some(3)),
        (2, 1, None),
    ] {
        assert_eq!(bucket(Counts { physical, live }, b"x").map(|k| k[1]), want)
    }
    Ok(())
}

const WEIGHTS: [usize; 4] = [32, 16, 10, 6];
#[derive(Default)]
pub(super) struct Choices([BTreeMap<Vec<u8>, Counts>; 4]);
impl Choices {
    pub(super) fn offer(&mut self, t: &[u8], n: Counts) {
        if let Some(key) = bucket(n, t) {
            let q = &mut self.0[key[1] as usize];
            if q.len() < 64 {
                q.insert(t.to_vec(), n);
            }
        }
    }
    // One bounded row at the end of a complete-prefix merge. Omitted
    // candidates remain discoverable from the ordered counter stream.
    pub(super) fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        for (class, q) in self.0.iter().enumerate() {
            for t in q.keys() {
                buf.push(class as u8);
                buf.extend(t)
            }
        }
        buf
    }
    #[cfg(test)]
    fn take(mut self) -> BTreeMap<Vec<u8>, Counts> {
        let mut picked = BTreeMap::new();
        for (q, n) in self.0.iter_mut().zip(WEIGHTS) {
            for _ in 0..n {
                if let Some((k, v)) = q.pop_first() {
                    picked.insert(k, v);
                } else {
                    break;
                }
            }
        }
        for q in self.0 {
            picked.extend(q.into_iter().take(64 - picked.len()))
        }
        picked
    }
}
// Missing or stale progress is conservative. Every restart with uncovered
// removals needs a sweep. Only a successfully installed purge advances it.
#[derive(Clone, Default)]
pub(super) struct Tracker {
    hot: std::collections::VecDeque<Vec<u8>>,
    incomplete: bool,
    again: bool,
    cursor: Vec<u8>,
}
impl Tracker {
    fn push(&mut self, t: Vec<u8>) {
        if self.hot.len() == 4096 {
            self.hot.clear();
            if !self.cursor.is_empty() {
                self.again = true
            }
            self.incomplete = true;
        }
        self.hot.push_back(t);
    }
    pub(super) fn progress(&self, count: u64) -> Vec<u8> {
        let mut b = count.to_le_bytes().to_vec();
        b.push(self.incomplete as u8);
        b.push(self.again as u8);
        b.push((!self.hot.is_empty()) as u8);
        b.extend(&self.cursor);
        b
    }
    pub(super) fn restore(cut: &LiveCut) -> Result<Self> {
        let mut s = Self::default();
        let Some(v) = cut.get(b"a")? else {
            s.incomplete = cut.head.count > 0;
            return Ok(s);
        };
        if v.len() < 11 || v[8..11].iter().any(|&b| b > 1) {
            return Err(bad());
        }
        let through = number(&v[..8])?;
        if through > cut.head.count {
            return Err(bad());
        }
        s.cursor = v[11..].to_vec();
        if !s.cursor.is_empty()
            && (!(2..=65).contains(&s.cursor.len()) || s.cursor[0] as usize + 1 != s.cursor.len() || v[8] == 0)
        {
            return Err(bad());
        }
        let lost = through < cut.head.count || v[10] != 0;
        s.again = v[9] != 0 || (lost && !s.cursor.is_empty());
        s.incomplete = v[8] != 0 || lost;
        Ok(s)
    }
}
pub(super) struct Plan {
    pub(super) tracker: Tracker,
    pub(super) terms: BTreeMap<Vec<u8>, Counts>,
    pub(super) visited: usize,
}
pub(super) fn plan(cut: &LiveCut, ctx: &Context) -> Result<Option<Plan>> {
    let mut tracker = cut.candidates.lock().unwrap().clone();
    if !tracker.incomplete && tracker.hot.is_empty() {
        return Ok(None);
    }
    let mut terms = BTreeMap::new();
    let mut left = WEIGHTS;
    let mut visited = 0;
    if tracker.incomplete {
        let start = tracker.cursor.clone();
        let mut stopped = false;
        store::counters(cut, ctx, &start, |t, n| {
            visited += 1;
            if let Some(k) = bucket(n, t) {
                let avail = &mut left[k[1] as usize];
                if *avail == 0 {
                    stopped = true;
                    return false;
                }
                *avail -= 1;
                terms.insert(t.to_vec(), n);
            }
            tracker.cursor = t.to_vec();
            stopped = visited >= 4096;
            !stopped
        })?;
        if !stopped {
            tracker.cursor.clear();
            tracker.incomplete = tracker.again;
            tracker.again = false;
        }
    }
    // New removals behind a cursor remain in hot. A second overflow requests
    // another pass. Class limits must never discard an unscheduled candidate.
    let hot: BTreeSet<_> = tracker.hot.drain(..).collect();
    for t in hot {
        ctx.err()?;
        if terms.contains_key(&t) {
            continue;
        }
        let n = cut.term_counts(&t[1..])?;
        if let Some(k) = bucket(n, &t) {
            let avail = &mut left[k[1] as usize];
            if *avail == 0 {
                tracker.hot.push_back(t);
                continue;
            }
            *avail -= 1;
            terms.insert(t, n);
        }
    }
    Ok(Some(Plan {
        tracker,
        terms,
        visited,
    }))
}
#[test]
fn quotas_reserve_every_class() {
    let mut c = Choices::default();
    for i in 0..128 {
        for (b, (physical, live)) in [(1, 0), (16, 1), (4, 1), (3, 1)].into_iter().enumerate() {
            c.offer(&[2, b as u8, i], Counts { physical, live })
        }
    }
    let mut n = [0; 4];
    for t in c.take().keys() {
        n[t[1] as usize] += 1
    }
    assert_eq!(n, WEIGHTS);
}
#[test]
fn bounded_debt_cursor_survives_restart_and_clean_ticks() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    let dir = temp_store_dir("cursor11");
    let ctx = Context::background();
    let w = Arc::new(SegmentWriter::open(&dir, &ctx)?);
    let mut active = LiveCut {
        blind: true,
        exact: true,
        ..LiveCut::default()
    };
    let count = if std::env::var_os("DEBT_10M").is_some() {
        10_000_000u32
    } else {
        10_000
    };
    let key = |i: u32| id(&i.to_be_bytes()).unwrap();
    let mut i = 0;
    active.append_sorted(&w.root, count as u64 + 5, || {
        if i < count {
            let n = Counts {
                physical: 1,
                live: u64::from(i >= 5),
            };
            let k = mask(b'c', &key(i));
            i += 1;
            Ok(Some((k, n.encode())))
        } else if i < count + 5 {
            let mut k = mask(b'q', &key(i - count));
            k.extend(1u64.to_be_bytes());
            k.extend(0u64.to_be_bytes());
            i += 1;
            Ok(Some((k, (i as u64).to_le_bytes().to_vec())))
        } else {
            Ok(None)
        }
    })?;
    active.head.count = count as u64;
    active.save(&w.root, &LiveCut::default())?;
    // A complete ring must never scan to fill unused slots.
    for i in 0..5 {
        active.candidates.lock().unwrap().push(key(i))
    }
    let start = Instant::now();
    let a = plan(&active, &ctx)?.unwrap();
    assert_eq!((a.visited, a.terms.len()), (0, 5));
    eprintln!(
        "vocabulary={count} hinted_rows={} hinted_terms={} hinted_us={}",
        a.visited,
        a.terms.len(),
        start.elapsed().as_micros()
    );
    // Lose the volatile queue. Recovery scans one page of at most 4096 terms.
    let loaded = Arc::new(LiveCut::load(&w.root)?);
    let a = plan(&loaded, &ctx)?.unwrap();
    assert_eq!((a.visited, a.terms.len()), (4096, 5));
    *w.delta.lock().unwrap() = Some(loaded.clone());
    assert_eq!(
        w.purge_live_debt_async(Context::background(), loaded)?
            .join()
            .unwrap()?,
        5
    );
    let reopened = Arc::new(LiveCut::load(&w.root)?);
    assert_eq!(reopened.candidates.lock().unwrap().cursor, key(4095));
    assert_eq!(reopened.term_counts(&0u32.to_be_bytes())?, Counts::default());
    *w.delta.lock().unwrap() = Some(reopened.clone());
    let a = plan(&reopened, &ctx)?.unwrap();
    assert_eq!(a.visited, 4096);
    assert_eq!(a.tracker.cursor, key(8191));
    eprintln!("reopen_rows=4096 resumed_rows={} last_id=8191", a.visited);
    if count == 10000 {
        for _ in 0..2 {
            let base = w.delta.lock().unwrap().as_ref().unwrap().clone();
            assert_eq!(
                w.purge_live_debt_async(Context::background(), base)?.join().unwrap()?,
                0
            );
        }
        let clean = LiveCut::load(&w.root)?;
        assert!(plan(&clean, &ctx)?.is_none());
    }
    dostoevsky_core::goos::remove_all(&dir).map_err(from_io)
}

#[test]
fn overflow_behind_cursor_requests_wrap() -> Result<()> {
    let mut tracker = Tracker {
        incomplete: true,
        cursor: id(b"z")?,
        ..Tracker::default()
    };
    for _ in 0..4097 {
        tracker.push(id(b"a")?);
    }
    assert!(tracker.again);
    assert_eq!(tracker.hot.len(), 1);
    Ok(())
}

#[test]
fn sorted_hint_matches_unsorted_token_and_posting_output() -> Result<()> {
    use super::super::super::tests::temp_store_dir;
    use super::super::tests::put;
    let root = temp_store_dir("sorted-hint21");
    let ctx = Context::background();
    let w = SegmentWriter::open(&root, &ctx)?;
    let p = put("a", "rust memory rust rust", 1);
    let r = w
        .node
        .publish_batch(
            &ctx,
            &[Publication {
                topic: TOPIC.into(),
                message: p.0,
            }],
        )?
        .remove(0);
    let mut cut = LiveCut {
        exact: true,
        blind: true,
        ..Default::default()
    };
    let unsorted = [
        4, b'r', b'u', b's', b't', 6, b'm', b'e', b'm', b'o', b'r', b'y', 4, b'r', b'u', b's', b't',
    ];
    let sorted_hint = [0, 6, b'm', b'e', b'm', b'o', b'r', b'y', 4, b'r', b'u', b's', b't'];
    let mut a = Writes::default();
    write(&cut, &mut a, Changes::new(), 1, vec![(&r, None, Some(&unsorted))], None)?;
    let mut b = Writes::default();
    write(
        &cut,
        &mut b,
        Changes::new(),
        1,
        vec![(&r, None, Some(&sorted_hint))],
        None,
    )?;
    let expected = sorted(a);
    assert_eq!(expected, sorted(b));
    let front = [0, 6, b'm', b'e', b'm', b'o', b'r', b'y', 0, 4, b'r', b'u', b's', b't'];
    let mut prepared = vec![255];
    write_u32(&mut prepared, front.len() as u32);
    prepared.extend(front);
    prepared.extend_from_slice(&sorted_hint[1..]);
    let mut c = Writes::default();
    write(&cut, &mut c, Changes::new(), 1, vec![(&r, None, Some(&prepared))], None)?;
    assert_eq!(expected, sorted(c));
    prepared[5] = 1; // Invalid prefix length must not be trusted.
    let mut c = Writes::default();
    assert!(write(&cut, &mut c, Changes::new(), 1, vec![(&r, None, Some(&prepared))], None).is_err());
    let damaged = [0, 4, b'r', b'u', b's', b't', 4, b'r', b'u', b's', b't'];
    let mut c = Writes::default();
    assert!(write(&cut, &mut c, Changes::new(), 1, vec![(&r, None, Some(&damaged))], None).is_err());
    cut.runs.clear();
    drop(w);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[cfg(all(test, feature = "experimental-v42", feature = "codec-probe"))]
#[test]
fn short_forward_and_private_removal_agree() -> Result<()> {
    for n in [0, 1, 20, 90] {
        let raw: Vec<_> = (0..n).map(|i| format!("prefix{i:04}")).collect();
        let terms: Vec<_> = raw.iter().map(|s| s.as_bytes()).collect();
        let row = DocRow {
            producer: "p".into(),
            state: Some("s".into()),
            path: "doc".into(),
            terms: vec![],
        }
        .encode();
        let a = encode(row.clone(), &terms)?;
        let b = short_forward(row, &terms)?;
        let mut x = Changes::new();
        let mut y = Changes::new();
        assert_eq!(remove(&a, &mut x)?.encode(), remove_impl(&b, &mut y, true)?.encode());
        assert_eq!(x, y);
        assert!(remove_impl(&b[..b.len() - 1], &mut Changes::new(), true).is_err());
    }
    Ok(())
}

#[cfg(all(
    test,
    feature = "experimental-v42",
    feature = "codec-probe",
    not(feature = "live-flat")
))]
#[test]
fn scatter15_matches_serial_bytes() -> Result<()> {
    use super::super::tests::put;
    let mut rows = Vec::new();
    for i in 0..513 {
        let m = put("key", &format!("alpha a{} alpha shared", i % 27), 4).0;
        let mut r = Record {
            id: m.id,
            key: m.key,
            offset: i,
            ..Default::default()
        };
        r.value.set(m.value.unwrap());
        rows.push(r);
    }
    let group = || rows.iter().map(|r| (r, None, None)).collect::<Vec<_>>();
    MODE4212.set(13);
    let mut wanted = Writes::default();
    let mut counts = Changes::default();
    counts.insert(id(b"shared")?, (22, 0));
    emit_winners(&mut wanted, &mut counts, 71, group(), None)?;
    for p in 2..=4 {
        let mut out = Writes::default();
        let mut changes = Changes::default();
        changes.insert(id(b"shared")?, (22, 0));
        scatter15(&mut out, &mut changes, 71, group(), p)?;
        assert_eq!(changes, counts);
        assert_eq!(out, wanted);
    }
    MODE4212.set(0);
    Ok(())
}

#[cfg(all(
    test,
    feature = "experimental-v42",
    feature = "codec-probe",
    not(feature = "live-flat")
))]
#[test]
fn partition16_matches_signed_deltas() -> Result<()> {
    use super::super::tests::put;
    let mut rows = Vec::new();
    for i in 0..513 {
        let m = put("key", &format!("alpha a{} alpha shared", i % 27), 4).0;
        let mut r = Record {
            id: m.id,
            key: m.key,
            offset: i * 3,
            ..Default::default()
        };
        r.value.set(m.value.unwrap());
        rows.push(r);
    }
    let group = || rows.iter().map(|r| (r, None, None)).collect::<Vec<_>>();
    MODE4212.set(13);
    let cut = LiveCut {
        blind: true,
        ..Default::default()
    };
    let mut wanted = Writes::default();
    let mut counts = Changes::default();
    counts.insert(id(b"shared")?, (22, 0));
    counts.insert(id(b"gone")?, (1, 0));
    write(&cut, &mut wanted, counts, 71, group(), None)?;
    for p in [2, 4] {
        let mut out = Writes::default();
        let mut changes = vec![Changes::default(); p];
        changes[0].insert(id(b"shared")?, (12, 0));
        changes[p - 1].insert(id(b"shared")?, (10, 0));
        changes[1].insert(id(b"gone")?, (1, 0));
        reduce16(&cut, &mut out, 71, group(), changes, p)?;
        assert_eq!(out, wanted);
    }
    MODE4212.set(0);
    Ok(())
}
