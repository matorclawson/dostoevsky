//! Test-only alternative for disposable, fresh direct pipelines. No migration,
//! incremental purge scheduling or general-purpose query API.
use super::*;
use std::cell::Cell;
thread_local! {pub(super) static MODE:Cell<u8>=const{Cell::new(0)};}
pub(super) fn enabled() -> bool {
    MODE.with(Cell::get) != 0
}

// Unkeyed BLAKE3, first 128 bits, single block (normalizer caps at 64).
fn digest(term: &[u8]) -> [u8; 16] {
    assert!(term.len() <= 64);
    let mut b = [0u8; 64];
    b[..term.len()].copy_from_slice(term);
    let mut m: [u32; 16] = std::array::from_fn(|i| u32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap()));
    let mut v = [
        0x6a09e667u32,
        0xbb67ae85,
        0x3c6ef372,
        0xa54ff53a,
        0x510e527f,
        0x9b05688c,
        0x1f83d9ab,
        0x5be0cd19,
        0x6a09e667,
        0xbb67ae85,
        0x3c6ef372,
        0xa54ff53a,
        0,
        0,
        term.len() as u32,
        1 | 2 | 8,
    ];
    #[inline(always)]
    fn g(v: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, x: u32, y: u32) {
        v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
        v[d] = (v[d] ^ v[a]).rotate_right(16);
        v[c] = v[c].wrapping_add(v[d]);
        v[b] = (v[b] ^ v[c]).rotate_right(12);
        v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
        v[d] = (v[d] ^ v[a]).rotate_right(8);
        v[c] = v[c].wrapping_add(v[d]);
        v[b] = (v[b] ^ v[c]).rotate_right(7);
    }
    for _ in 0..7 {
        g(&mut v, 0, 4, 8, 12, m[0], m[1]);
        g(&mut v, 1, 5, 9, 13, m[2], m[3]);
        g(&mut v, 2, 6, 10, 14, m[4], m[5]);
        g(&mut v, 3, 7, 11, 15, m[6], m[7]);
        g(&mut v, 0, 5, 10, 15, m[8], m[9]);
        g(&mut v, 1, 6, 11, 12, m[10], m[11]);
        g(&mut v, 2, 7, 8, 13, m[12], m[13]);
        g(&mut v, 3, 4, 9, 14, m[14], m[15]);
        m = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8].map(|i| m[i]);
    }
    let mut out = [0; 16];
    for i in 0..4 {
        out[4 * i..4 * i + 4].copy_from_slice(&(v[i] ^ v[i + 8]).to_le_bytes());
    }
    out
}
fn identity(term: &[u8]) -> Vec<u8> {
    let mut k = Vec::with_capacity(term.len() + 17);
    if MODE.with(Cell::get) == 1 {
        k.extend(digest(term))
    }
    k.push(term.len() as u8);
    k.extend(term);
    k
}
pub(super) type Changes = BTreeMap<Vec<u8>, (u64, u64)>;
fn split(v: &[u8]) -> Result<(DocRow, &[u8])> {
    let end = v.len().checked_sub(4).ok_or_else(bad)?;
    let start = u32::from_le_bytes(v[end..].try_into().unwrap()) as usize;
    Ok((
        DocRow::decode(v.get(..start).ok_or_else(bad)?)?,
        v.get(start..end).ok_or_else(bad)?,
    ))
}
fn next<'a>(c: &mut Cursor<'a>) -> Result<&'a [u8]> {
    let n = c.u8().ok_or_else(bad)? as usize;
    c.take(n).ok_or_else(bad)
}
pub(super) fn remove(v: &[u8], changes: &mut Changes) -> Result<DocRow> {
    let (r, t) = split(v)?;
    let mut c = Cursor::new(t);
    while !c.finished() {
        changes.entry(next(&mut c)?.to_vec()).or_default().0 += 1
    }
    Ok(r)
}
type Winner<'a> = (&'a Record, Option<String>, Option<&'a [u8]>);
pub(super) fn write(out: &mut Writes, mut changes: Changes, serial: u64, winners: Vec<Winner<'_>>) -> Result<()> {
    for (r, state, hint) in winners {
        let off = r.offset as u64;
        let (path, _) = stored_content(r.value.get().ok_or_else(bad)?).ok_or_else(bad)?;
        let mut v = DocRow {
            producer: r.id.clone(),
            state,
            path: path.into(),
            terms: vec![],
        }
        .encode();
        let start = v.len();
        let mut c = Cursor::new(hint.ok_or_else(bad)?);
        while !c.finished() {
            let k = identity(next(&mut c)?);
            v.push(k.len() as u8);
            v.extend(&k);
            let mut key = mask(b'x', &k);
            let n = &mut changes.entry(k).or_default().1;
            key.extend(serial.to_be_bytes());
            key.extend((*n / postings::PER_BLOCK).to_be_bytes());
            post(out, key, off);
            *n += 1;
        }
        write_u32(&mut v, start as u32);
        out.insert(doc_key(off), v);
    }
    for (k, (removed, added)) in changes {
        out.insert(mask(b'c', &k), counter::delta(removed, added));
    }
    Ok(())
}
pub(super) fn counts(cut: &LiveCut, t: &[u8]) -> Result<Counts> {
    let mut base = Counts::default().encode();
    for (i, r) in cut.runs.iter().enumerate() {
        if let Some(v) = r.lookup(&mask(b'c', &identity(t)), cut, i)? {
            base = counter::combine(&base, &v)?
        }
    }
    LiveCut::decode_counts(&base)
}
pub(super) fn verify(cut: &LiveCut, t: &[u8]) -> Result<u64> {
    let id = identity(t);
    let prefix = mask(b'x', &id);
    let mut top = BTreeMap::new();
    let mut seen = Counts::default();
    let mut prev = None;
    for run in &cut.runs {
        let mut scan = run.scan(&prefix);
        while let Some((k, v)) = scan.read()? {
            if k < prefix {
                continue;
            }
            if !k.starts_with(&prefix) {
                break;
            }
            let mut c = Cursor::new(&v);
            while !c.finished() {
                let off = c.u64().ok_or_else(bad)?;
                assert!(prev.is_none_or(|p| p < off));
                prev = Some(off);
                seen.physical += 1;
                if let Some(v) = cut.get(&doc_key(off))? {
                    let (row, ts) = split(&v)?;
                    let mut cursor = Cursor::new(ts);
                    let mut found = false;
                    while !cursor.finished() {
                        found |= next(&mut cursor)? == id
                    }
                    assert!(found);
                    seen.live += 1;
                    let (rev, key, _, order) = producer_parts(&row.producer).ok_or_else(bad)?;
                    top.insert((key.to_owned(), rev.to_owned()), off.wrapping_mul(7919) ^ order);
                    if top.len() > 100 {
                        top.pop_last();
                    }
                }
            }
        }
    }
    assert_eq!(seen, counts(cut, t)?);
    Ok(top.values().sum())
}
#[test]
fn short_term_vectors() {
    for (s, expected) in [
        (&b""[..], "af1349b9f5f9a1a6a0404dea36dcc949"),
        (b"abc", "6437b3ac38465133ffb63b75273a8db5"),
        (&(0u8..64).collect::<Vec<_>>()[..], "4eed7141ea4a5cd4b788606bd23f46e2"),
    ] {
        let got: String = digest(s).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(got, expected);
    }
}
