//! DLIVE016. Immutable edits are the active log. A base builder consumes
//! a frozen prefix, and a later root switches bases without copying tails.
use super::*;
type Image = BTreeMap<(u8, u64), Vec<u8>>;
type Entry = ((u8, u64), Vec<u8>);
type Sorted = Arc<Vec<Entry>>;
// Physical order is by offset or low key, not by file ID. Fixed-width
// stable radix passes canonicalize IDs without tree insertion per descriptor.
fn ordered(mut rows: Vec<Entry>) -> Result<Sorted> {
    if !rows.is_sorted_by_key(|e| e.0) {
        let mut tmp = Vec::with_capacity(rows.len());
        tmp.resize_with(rows.len(), Default::default);
        for shift in (0..=64).step_by(8) {
            let digit = |&((tag, id), _): &Entry| {
                if shift == 64 {
                    tag as usize
                } else {
                    ((id >> shift) & 255u64) as usize
                }
            };
            let mut idx = [0usize; 256];
            for row in &rows {
                idx[digit(row)] += 1;
            }
            if idx.contains(&rows.len()) {
                continue;
            }
            let mut n = 0;
            for x in &mut idx {
                let count = *x;
                *x = n;
                n += count;
            }
            for row in rows.drain(..) {
                let at = &mut idx[digit(&row)];
                tmp[*at] = row;
                *at += 1;
            }
            std::mem::swap(&mut rows, &mut tmp);
            tmp.resize_with(rows.len(), Default::default);
        }
    }
    if rows.windows(2).any(|p| p[0].0 >= p[1].0) {
        return Err(bad());
    }
    Ok(Arc::new(rows))
}
type Build = std::thread::JoinHandle<Result<usize>>;
#[derive(Default)]
pub(super) struct Chain {
    state: Sorted,
    base: u64,
    tip: u64,
    bytes: usize,
    edits: Vec<(u64, usize)>,
    pending: Option<(u64, Build)>,
    ready: Option<(u64, usize)>,
}
impl Drop for Chain {
    fn drop(&mut self) {
        if let Some((_, j)) = self.pending.take() {
            let _ = j.join();
        }
    }
}
fn file(root: &Path, id: u64, base: bool) -> PathBuf {
    let kind = if base { "base" } else { "edit" };
    root.join(format!("semantic-{kind}-{id:016x}.bin"))
}
fn split(m: &[u8], f: &[u8]) -> Result<Sorted> {
    let mut image = Vec::new();
    let mut c = Cursor::new(m);
    // Identity, journal cut, last ID, forward checksum, level serial.
    image.push(((0, 0), c.take(80).ok_or_else(bad)?.to_vec()));
    for tier in 1..=3 {
        for _ in 0..c.u32().ok_or_else(bad)? {
            let start = c.pos;
            let id = c.u64().ok_or_else(bad)?;
            c.take(28).ok_or_else(bad)?;
            for _ in 0..2 {
                let n = c.u32().ok_or_else(bad)? as usize;
                c.take(n).ok_or_else(bad)?;
            }
            image.push(((tier, id), m[start..c.pos].to_vec()));
        }
    }
    // Ordinary merge order is significant and bounded by run pressure.
    image.push(((4, 0), m[c.pos..].to_vec()));
    let mut c = Cursor::new(f);
    for _ in 0..c.u64().ok_or_else(bad)? {
        let start = c.pos;
        let id = c.u64().ok_or_else(bad)?;
        c.take(16).ok_or_else(bad)?;
        let live = c.take(8).ok_or_else(bad)?;
        let n = usize::try_from(c.u64().ok_or_else(bad)?).map_err(|_| bad())?;
        if n == 0 {
            return Err(bad());
        }
        c.take(n.checked_mul(24).ok_or_else(bad)?).ok_or_else(bad)?;
        image.push(((5, id), [&f[start..start + 24], &f[start + 32..c.pos]].concat()));
        image.push(((6, id), live.to_vec()));
    }
    image.push(((7, 0), f[c.pos..].to_vec()));
    ordered(image)
}
fn join(state: &[Entry]) -> Result<(Vec<u8>, Vec<u8>)> {
    let item = |tag, id| {
        state
            .binary_search_by_key(&(tag, id), |e| e.0)
            .map(|i| &state[i].1)
            .map_err(|_| bad())
    };
    let group = |kind| &state[state.partition_point(|e| e.0 .0 < kind)..state.partition_point(|e| e.0 .0 <= kind)];
    let mut m = item(0, 0)?.clone();
    for tier in 1..=3 {
        let mut tables = group(tier).iter().map(|(_, b)| b).collect::<Vec<_>>();
        if tier > 1 {
            let mut by_low = BTreeMap::new();
            for b in tables {
                let mut c = Cursor::new(b);
                c.take(36).ok_or_else(bad)?;
                let n = c.u32().ok_or_else(bad)? as usize;
                if by_low.insert(c.take(n).ok_or_else(bad)?, b).is_some() {
                    return Err(bad());
                }
            }
            tables = by_low.into_values().collect();
        }
        write_u32(&mut m, tables.len().try_into().map_err(|_| limit())?);
        for b in tables {
            m.extend(b)
        }
    }
    m.extend(item(4, 0)?);
    let mut segs = BTreeMap::new();
    for ((_, id), b) in group(5) {
        if b.len() < 56 || segs.insert(number(&b[8..16])?, (*id, b)).is_some() {
            return Err(bad());
        }
    }
    let mut f = vec![];
    write_u64(&mut f, segs.len() as u64);
    for (id, b) in segs.into_values() {
        f.extend(&b[..24]);
        f.extend(item(6, id)?);
        f.extend(&b[24..])
    }
    f.extend(item(7, 0)?);
    Ok((m, f))
}
fn encode(prev: u64, id: u64, old: &[Entry], new: &[Entry]) -> Vec<u8> {
    let mut b = vec![];
    write_u64(&mut b, prev);
    write_u64(&mut b, id);
    let mut src = old.iter().peekable();
    let remove = |b: &mut Vec<u8>, ((tag, k), _): &Entry| {
        b.push(tag | 128);
        write_u64(b, *k);
    };
    for (key, v) in new {
        while src.peek().is_some_and(|p| p.0 < *key) {
            remove(&mut b, src.next().unwrap());
        }
        if src.next_if(|p| p.0 == *key).is_some_and(|p| p.1 == *v) {
            continue;
        }
        b.push(key.0);
        write_u64(&mut b, key.1);
        write_u64(&mut b, v.len() as u64);
        b.extend(v);
    }
    for e in src {
        remove(&mut b, e);
    }
    disk::finish(&mut b);
    b
}
fn apply(b: &[u8], state: &mut Image, prev: u64, id: u64) -> Result<()> {
    let mut c = Cursor::new(disk::check(b)?);
    if c.u64() != Some(prev) || c.u64() != Some(id) {
        return Err(bad());
    }
    while !c.finished() {
        let op = c.u8().ok_or_else(bad)?;
        let key = (op & 127, c.u64().ok_or_else(bad)?);
        if key.0 > 7 {
            return Err(bad());
        }
        if op >= 128 {
            state.remove(&key).ok_or_else(bad)?;
        } else {
            let n = usize::try_from(c.u64().ok_or_else(bad)?).map_err(|_| bad())?;
            state.insert(key, c.take(n).ok_or_else(bad)?.to_vec());
        }
    }
    Ok(())
}
fn snapshot(root: &Path, id: u64, state: &[Entry]) -> Result<usize> {
    let mut n = 0;
    disk::publish(root, &file(root, id, true), |w| {
        let mut crc = 0;
        let mut send = |data: &[u8]| {
            crc = dostoevsky_format::crc32c::update(crc, data);
            n += data.len();
            w.write_all(data)
        };
        send(&0u64.to_le_bytes())?;
        send(&id.to_le_bytes())?;
        for ((tag, k), v) in state {
            send(&[*tag])?;
            send(&k.to_le_bytes())?;
            send(&(v.len() as u64).to_le_bytes())?;
            send(v)?;
        }
        w.write_all(&crc.to_le_bytes())
    })?;
    Ok(n + 4)
}
impl Chain {
    pub(super) fn wait(&mut self) -> Result<()> {
        if let Some((k, j)) = self.pending.take() {
            self.ready = Some((k, j.join().map_err(|_| bad())??));
        }
        Ok(())
    }
    pub(super) fn prepare(
        &mut self,
        root: &Path,
        id: u64,
        prev: u64,
        m: &[u8],
        f: &[u8],
    ) -> Result<(u64, Vec<PathBuf>)> {
        if self.tip != prev || id <= prev {
            return Err(bad());
        }
        let state = split(m, f)?;
        let mut retire = vec![];
        if self.base == 0 {
            self.bytes = snapshot(root, id, &state)?;
            self.base = id;
        } else {
            if self
                .pending
                .as_ref()
                .is_some_and(|(_, j)| j.is_finished() || self.edits.len() >= 256)
            {
                self.wait()?;
            }
            // Reopen loses the in-flight build. Rebase before publishing an unreadable 257th edit.
            if self.edits.len() >= 256 && self.ready.is_none() {
                self.ready = Some((prev, snapshot(root, prev, &self.state)?));
            }
            if let Some((k, size)) = self.ready.take() {
                self.bytes = size;
                retire.push(file(root, self.base, true));
                let n = self.edits.partition_point(|e| e.0 <= k);
                retire.extend(self.edits.drain(..n).map(|(i, _)| file(root, i, false)));
                self.base = k;
            }
            let b = encode(prev, id, &self.state, &state);
            disk::publish(root, &file(root, id, false), |w| w.write_all(&b))?;
            self.edits.push((id, b.len()));
            if self.pending.is_none()
                && (self.edits.len() >= 128 || self.edits.iter().map(|e| e.1).sum::<usize>() >= self.bytes)
            {
                let frozen = state.clone();
                let dir = root.to_owned();
                self.pending = Some((
                    id,
                    std::thread::Builder::new()
                        .name("live-base".into())
                        .spawn(move || snapshot(&dir, id, &frozen))
                        .map_err(from_io)?,
                ));
            }
        }
        self.tip = id;
        self.state = state;
        Ok((self.base, retire))
    }
    #[cfg(test)]
    pub(super) fn open(root: &Path, base: u64, tip: u64) -> Result<Self> {
        Self::open_source(root, base, tip, &Source::default())
    }
    pub(super) fn open_source(root: &Path, base: u64, tip: u64, source: &Source<'_>) -> Result<Self> {
        if base == 0 || tip < base {
            return Err(bad());
        }
        let mut a = Self::default();
        let mut map = Image::new();
        let b = source.bytes(file(root, base, true), 64 << 20)?;
        apply(&b, &mut map, 0, base)?;
        a.bytes = b.len();
        a.base = base;
        a.tip = base;
        let mut cursor = tip;
        let mut edits = vec![];
        while cursor != base {
            if edits.len() >= 256 {
                return Err(bad());
            }
            let b = source.bytes(file(root, cursor, false), 64 << 20)?;
            let p = number(disk::check(&b)?.get(..8).ok_or_else(bad)?)?;
            if p < base || p >= cursor {
                return Err(bad());
            }
            edits.push((cursor, b));
            cursor = p;
        }
        for (id, b) in edits.into_iter().rev() {
            apply(&b, &mut map, a.tip, id)?;
            a.edits.push((id, b.len()));
            a.tip = id;
        }
        a.state = Arc::new(map.into_iter().collect());
        Ok(a)
    }
    pub(super) fn images(&self) -> Result<(Vec<u8>, Vec<u8>)> {
        join(&self.state)
    }
}

#[test]
fn semantic_front_insert_preserves_tail_and_rejects_holes() -> Result<()> {
    let mut seed = Image::new();
    for i in 1..=60000 {
        seed.insert((2, i), vec![1; 150]);
    }
    let mut next = seed.clone();
    next.insert((2, 0), vec![2; 64]);
    let old = ordered(seed.clone().into_iter().rev().collect())?;
    let frozen = old.clone();
    assert!(Arc::ptr_eq(&old, &frozen));
    let root = std::env::temp_dir().join(format!("snapshot20-{}", std::process::id()));
    dostoevsky_core::goos::mkdir_all(&root).map_err(from_io)?;
    let written = snapshot(&root, 1, &frozen)?;
    assert_eq!(written, 20 + 60000 * (150 + 17));
    assert_eq!(Chain::open(&root, 1, 1)?.state, old);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)?;
    let b = encode(1, 2, &old, &ordered(next.clone().into_iter().collect())?);
    assert_eq!(b.len(), 101);
    assert!(apply(&b, &mut seed, 0, 2).is_err());
    assert!(apply(&b[..b.len() - 1], &mut seed, 1, 2).is_err());
    apply(&b, &mut seed, 1, 2)?;
    assert_eq!(seed, next);
    Ok(())
}

#[test]
fn semantic_reopen_at_edit_limit_rebases_before_append() -> Result<()> {
    let root = std::env::temp_dir().join(format!("d-chain-{}", std::process::id()));
    dostoevsky_core::goos::mkdir_all(&root).map_err(from_io)?;
    let m = [0u8; 92];
    let f = [0u8; 8];
    let state = split(&m, &f)?;
    snapshot(&root, 1, &state)?;
    for i in 2..=257 {
        let b = encode(i - 1, i, &state, &state);
        fs::write(file(&root, i, false), b).map_err(from_io)?;
    }
    let mut loaded = Chain::open(&root, 1, 257)?;
    let (base, _) = loaded.prepare(&root, 258, 257, &m, &f)?;
    assert_eq!(base, 257);
    assert_eq!(Chain::open(&root, base, 258)?.state, state);
    drop(loaded);
    dostoevsky_core::goos::remove_all(&root).map_err(from_io)
}

#[test]
fn linear_edit_matches_tree_oracle() -> Result<()> {
    let mut prior = Image::new();
    let mut sorted = ordered(vec![])?;
    let mut seed = 17u64;
    for round in 1..=64 {
        let mut current = prior.clone();
        for _ in 0..50 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let id = (seed >> 56).wrapping_mul(0x0101010101010101);
            let key = ((seed >> 13) as u8 % 8, id);
            if seed & 8 == 0 {
                current.remove(&key);
            } else {
                current.insert(key, seed.to_le_bytes().to_vec());
            }
        }
        let next = ordered(current.clone().into_iter().rev().collect())?;
        let bytes = encode(round - 1, round, &sorted, &next);
        apply(&bytes, &mut prior, round - 1, round)?;
        assert_eq!(prior, current);
        sorted = next;
    }
    assert!(ordered(vec![((7, 0), vec![]), ((7, 0), vec![1])]).is_err());
    Ok(())
}

#[cfg(all(feature = "bundle", any(target_os = "linux", target_os = "macos")))]
pub(in super::super) fn portable(root: &Path, h: &[u8]) -> Result<(Vec<u8>, Vec<u8>, u64)> {
    if h.len() != 64 || &h[..8] != b"DLIVE016" {
        return Err(bad());
    }
    let tip = number(&h[8..16])?;
    let chain = Chain::open_source(root, number(&h[48..56])?, tip, &Source::default())?;
    let (mut m, f) = chain.images()?;
    m[8..24].fill(0);
    let state = split(&m, &f)?;
    let mut header = h[..60].to_vec();
    header[16..48].copy_from_slice(&sha256::digest(&m));
    header[48..56].copy_from_slice(&tip.to_le_bytes());
    disk::finish(&mut header);
    Ok((header, encode(0, tip, &[], &state), tip))
}

#[cfg(all(feature = "bundle", any(target_os = "linux", target_os = "macos")))]
impl Chain {
    pub(super) fn export_paths(&self, root: &Path, out: &mut Vec<PathBuf>) {
        out.push(file(root, self.base, true));
        out.extend(self.edits.iter().map(|(id, _)| file(root, *id, false)));
    }
}
