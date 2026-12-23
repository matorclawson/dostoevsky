//! Experimental single-consumer encrypted stream. One sequence per atomic batch.
use super::*;
use std::io::Write;
use std::os::unix::fs::FileExt;
// Isolate the prior durable cut from the next header write and the payload.
const SLOT: u64 = 16384;
const HEADER: u64 = 2 * SLOT;
fn uncertain() -> io::Error {
    io::Error::other("ReconciliationRequired")
}
struct Location {
    first: u64,
    pos: u32,
    size: u32,
    digest: Key,
}
const LIMIT: u64 = 1 << 20;
struct Segment {
    first: u64,
    last: u64,
    bytes: u64,
    tip: Key,
}
pub struct Stream {
    dir: PathBuf,
    _lock: lifecycle::WalGuard,
    key: Key,
    lossy: bool,
    quota: u64,
    floor: u64,
    ack: u64,
    anchor: Key,
    segs: VecDeque<Segment>,
    failed: bool,
    uncertain: bool,
    index: VecDeque<Location>,
}
pub enum Next {
    Empty,
    Gap(u64, u64),
    Batch(Vec<u8>),
}
fn boxed(k: &Key, domain: &[u8], seq: u64, prev: &Key, b: Vec<u8>) -> R<Vec<u8>> {
    let salt = random::<16>()?;
    let mut out = salt.to_vec();
    out.extend(seal(&cipher(k, &salt, domain)?, seq, prev, b)?);
    Ok(out)
}
fn unbox(k: &Key, domain: &[u8], seq: u64, prev: &Key, b: &[u8]) -> R<Vec<u8>> {
    if b.len() < 32 {
        return Err(bad());
    }
    open(
        &cipher(k, b[..16].try_into().unwrap(), domain)?,
        seq,
        prev,
        b[16..].to_vec(),
    )
}
impl Vault {
    pub fn stream(&self, id: &str, master: &[u8], lossy: bool, quota: u64) -> R<Stream> {
        if id.is_empty()
            || id.len() > 64
            || !id
                .bytes()
                .all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || x == b'-')
            || !(64..=32 * LIMIT).contains(&quota)
        {
            return Err(bad());
        }
        let key = derive(
            master.try_into().map_err(err)?,
            b"dost-stream-4222",
            format!("{id}/{lossy}/{quota}").as_bytes(),
        )?;
        let dir = self.0.join(format!("stream-{id}"));
        let fresh = match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => true,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
            Err(e) => return Err(e),
        };
        let lock = lifecycle::WalGuard::acquire(File::open(&dir)?)?;
        let mut s = Stream {
            dir,
            _lock: lock,
            key,
            lossy,
            quota,
            floor: 0,
            ack: 0,
            anchor: [0; 32],
            segs: VecDeque::new(),
            failed: false,
            uncertain: false,
            index: VecDeque::new(),
        };
        if fresh {
            s.commit()?;
            File::open(&self.0)?.sync_all()?
        } else {
            s.restore()?
        }
        Ok(s)
    }
}
impl Stream {
    pub fn head(&self) -> u64 {
        self.segs.back().map_or(self.floor, |s| s.last)
    }
    pub fn acknowledged(&self) -> u64 {
        self.ack
    }
    fn name(&self, n: u64) -> PathBuf {
        self.dir.join(format!("{n:016x}.seg"))
    }
    fn commit(&self) -> R<()> {
        let mut data = self.floor.to_be_bytes().to_vec();
        data.extend(self.ack.to_be_bytes());
        data.extend(self.anchor);
        for s in &self.segs {
            for n in [s.first, s.last, s.bytes] {
                data.extend(n.to_be_bytes())
            }
            data.extend(s.tip)
        }
        let tmp = self.dir.join("pending");
        let mut f = OpenOptions::new()
            .mode(0o600)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)?;
        f.write_all(&boxed(&self.key, b"checkpoint", 0, &[0; 32], data)?)?;
        f.sync_all()?;
        fs::rename(tmp, self.dir.join("cursors.chk"))?;
        self._lock.sync_all()
    }
    fn restore(&mut self) -> R<()> {
        let f = File::open(self.dir.join("cursors.chk"))?;
        if f.metadata()?.len() > 8192 {
            return Err(bad());
        }
        let d = unbox(
            &self.key,
            b"checkpoint",
            0,
            &[0; 32],
            &read(&f, 0, f.metadata()?.len() as usize)?,
        )?;
        if d.len() < 48 || (d.len() - 48) % 56 != 0 {
            return Err(bad());
        }
        self.floor = u(&d);
        self.ack = u(&d[8..]);
        self.anchor.copy_from_slice(&d[16..48]);
        let mut total = 0;
        for (i, row) in d[48..].chunks_exact(56).enumerate() {
            let s = Segment {
                first: u(row),
                last: u(&row[8..]),
                bytes: u(&row[16..]),
                tip: row[24..].try_into().unwrap(),
            };
            if s.first != self.head() + 1 || s.last < s.first || s.bytes > LIMIT {
                return Err(bad());
            }
            let f = OpenOptions::new().read(true).write(true).open(self.name(s.first))?;
            // Only the active segment may advance beyond the durable descriptor cut.
            let prev = self.segs.back().map_or(self.anchor, |t| t.tip);
            let active = 48 + (i + 1) * 56 == d.len();
            let physical = f.metadata()?.len();
            let mut candidates = Vec::new();
            let mut malformed = false;
            for slot in 0..2 {
                let raw = read(&f, slot * SLOT, 80)?;
                if raw.iter().all(|&b| b == 0) {
                    continue;
                }
                let Ok(h) = unbox(&self.key, b"head", s.first, &prev, &raw) else {
                    malformed = true;
                    continue;
                };
                let last = u(&h);
                if last < s.first || last >= 1 << 53 || (last - s.first) % 2 != slot {
                    return Err(bad());
                }
                candidates.push(Segment {
                    first: s.first,
                    last,
                    bytes: u(&h[8..]),
                    tip: h[16..].try_into().unwrap(),
                });
            }
            candidates.sort_by_key(|v| v.last);
            if candidates.len() == 2 && candidates[0].last + 1 != candidates[1].last {
                return Err(bad());
            }
            let count = candidates.len();
            let mut chosen = None;
            let start = self.index.len();
            // Try only authenticated cuts. A failed scan must not leak partial index entries.
            while let Some(v) = candidates.pop() {
                if v.last < s.last || (!active && v.last != s.last) {
                    return Err(bad());
                }
                if v.bytes <= LIMIT && physical >= HEADER + v.bytes && self.scan(&v, prev, &s).is_ok() {
                    chosen = Some(v);
                    break;
                }
                self.index.truncate(start);
                malformed = true;
            }
            let s = chosen.ok_or_else(bad)?;
            if malformed || physical != HEADER + s.bytes || (count < 2 && s.last > s.first) {
                if !active {
                    return Err(bad());
                }
                self.uncertain = true;
            }
            total += s.bytes;
            if total > self.quota {
                return Err(bad());
            }
            self.segs.push_back(s)
        }
        if self.ack > self.head() || (!self.lossy && self.floor > self.ack) {
            return Err(bad());
        }
        if self.uncertain {
            return Ok(());
        }
        for entry in dostoevsky_core::goos::read_dir(&self.dir).map_err(std::io::Error::from)? {
            let p = self.dir.join(&entry.name);
            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                if let Ok(n) = u64::from_str_radix(stem, 16) {
                    if self.name(n) == p && !self.segs.iter().any(|s| s.first == n) {
                        fs::remove_file(p)?
                    }
                }
            }
        }
        self._lock.sync_all()
    }
    fn scan(&mut self, s: &Segment, mut prev: Key, checkpoint: &Segment) -> R<()> {
        let bytes = read(&File::open(self.name(s.first))?, HEADER, s.bytes as usize)?;
        let mut pos = 0;

        for seq in s.first..=s.last {
            if pos + 4 > bytes.len() {
                return Err(bad());
            }
            let n = u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
            pos += 4;
            let end = pos.checked_add(n).ok_or_else(bad)?;
            let raw = bytes.get(pos..end).ok_or_else(bad)?;
            unbox(&self.key, b"group", seq, &prev, raw)?;
            prev = hash(raw);
            if seq == checkpoint.last && (prev != checkpoint.tip || end as u64 != checkpoint.bytes) {
                return Err(bad());
            }
            self.index.push_back(Location {
                first: s.first,
                pos: (pos - 4) as u32,
                size: (n + 4) as u32,
                digest: prev,
            });
            pos = end
        }
        if pos != bytes.len() || prev != s.tip {
            return Err(bad());
        }
        Ok(())
    }
    /// True when only a prefix could be established. Preserve the source for reconciliation.
    pub fn needs_reconciliation(&self) -> bool {
        self.uncertain
    }
    pub fn poll(&self, after: u64) -> R<Next> {
        if self.uncertain && after >= self.head() {
            return Err(uncertain());
        }
        if self.failed || after > self.head() {
            return Err(bad());
        }
        if after < self.floor {
            return Ok(Next::Gap(after + 1, self.floor));
        }
        if after == self.head() {
            return Ok(Next::Empty);
        }
        let i = (after - self.floor) as usize;
        let loc = self.index.get(i).ok_or_else(bad)?;
        let prev = if i == 0 { self.anchor } else { self.index[i - 1].digest };
        let frame = read(
            &File::open(self.name(loc.first))?,
            HEADER + u64::from(loc.pos),
            loc.size as usize,
        )?;
        if u32::from_be_bytes(frame[..4].try_into().unwrap()) != loc.size - 4 || hash(&frame[4..]) != loc.digest {
            return Err(bad());
        }
        Ok(Next::Batch(unbox(&self.key, b"group", after + 1, &prev, &frame[4..])?))
    }
    pub fn ack(&mut self, n: u64) -> R<()> {
        if self.uncertain {
            return Err(uncertain());
        }
        if self.failed || n < self.ack || n > self.head() {
            return Err(bad());
        }
        self.failed = true;
        self.ack = n;
        self.commit()?;
        self.failed = false;
        Ok(())
    }
    pub fn append_many(&mut self, data: &[u8]) -> R<u64> {
        if self.uncertain {
            return Err(uncertain());
        }
        if self.failed || data.is_empty() || data.len() > 300000 || self.head() >= (1 << 53) - 1 {
            return Err(bad());
        }
        let size = data.len() as u64 + 36;
        let mut used = self.segs.iter().map(|s| s.bytes).sum::<u64>();
        let mut remove = 0;
        for s in &self.segs {
            if used + size <= self.quota || (!self.lossy && s.last > self.ack) {
                break;
            }
            used -= s.bytes;
            remove += 1
        }
        if used + size > self.quota {
            return Err(io::Error::other("QuotaExceeded"));
        }
        self.failed = true;
        if remove > 0 {
            let mut retired = vec![];
            for _ in 0..remove {
                let s = self.segs.pop_front().unwrap();
                self.index.drain(..(s.last - self.floor) as usize);
                self.floor = s.last;
                self.anchor = s.tip;
                retired.push(self.name(s.first))
            }
            self.commit()?;
            for path in retired {
                fs::remove_file(path)?
            }
            self._lock.sync_all()?;
        }
        let seq = self.head() + 1;
        let prev = self.segs.back().map_or(self.anchor, |s| s.tip);
        let raw = boxed(&self.key, b"group", seq, &prev, data.to_vec())?;
        let roll = self.segs.back().is_none_or(|s| s.bytes + size > LIMIT);
        if roll {
            self.segs.push_back(Segment {
                first: seq,
                last: seq,
                bytes: 0,
                tip: prev,
            })
        }
        let path = self.name(self.segs.back().unwrap().first);
        let base = self.segs.iter().rev().nth(1).map_or(self.anchor, |s| s.tip);
        let s = self.segs.back_mut().unwrap();
        let f = OpenOptions::new().mode(0o600).create_new(roll).write(true).open(path)?;
        if f.metadata()?.len() != if roll { 0 } else { HEADER + s.bytes } {
            return Err(bad());
        }
        let digest = hash(&raw);
        let mut h = seq.to_be_bytes().to_vec();
        h.extend((s.bytes + size).to_be_bytes());
        h.extend(digest);
        let head = boxed(&self.key, b"head", s.first, &base, h)?;
        f.write_all_at(&(raw.len() as u32).to_be_bytes(), HEADER + s.bytes)?;
        f.write_all_at(&raw, HEADER + s.bytes + 4)?;
        f.write_all_at(&head, ((seq - s.first) % 2) * SLOT)?;
        f.sync_data()?;
        self.index.push_back(Location {
            first: s.first,
            pos: s.bytes as u32,
            size: size as u32,
            digest,
        });
        s.last = seq;
        s.bytes += size;
        s.tip = digest;
        if roll {
            self._lock.sync_all()?;
            self.commit()?;
        }
        self.failed = false;
        Ok(seq)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stream21_active_cut() {
        let path = std::env::temp_dir().join(format!("stream21-{}", u(&random::<8>().unwrap())));
        let v = Vault::open(&path).unwrap();
        let k = [43; 32];
        let open = || v.stream("events", &k, false, LIMIT);
        let mut s = open().unwrap();
        s.append_many(&[0]).unwrap();
        let chk = s.dir.join("cursors.chk");
        let before = fs::read(&chk).unwrap();
        for n in 1..100 {
            s.append_many(&[n]).unwrap();
        }
        assert_eq!(before, fs::read(chk).unwrap());
        drop(s);
        let s = open().unwrap();
        assert_eq!(s.head(), 100);
        for i in (0..100).rev() {
            assert!(matches!(s.poll(i).unwrap(),Next::Batch(b) if b==[i as u8]));
        }
        let f = OpenOptions::new().write(true).open(s.name(1)).unwrap();
        f.set_len(HEADER + 99 * 37).unwrap();
        assert!(s.poll(99).is_err());
        drop(s);
        let mut prefix = open().unwrap();
        assert!(prefix.needs_reconciliation());
        assert_eq!(prefix.head(), 99);
        assert!(prefix.ack(99).is_err());
        assert!(prefix.append_many(b"stop").is_err());
        assert!(prefix.poll(99).is_err());
        drop(prefix);
        dostoevsky_core::goos::remove_all(&path).unwrap();
    }
    #[test]
    fn stream22_torn_head() {
        let path = std::env::temp_dir().join(format!("stream22-{}", u(&random::<8>().unwrap())));
        let v = Vault::open(&path).unwrap();
        let open = || v.stream("test", &[1; 32], false, LIMIT);
        let mut s = open().unwrap();
        for i in 0..99 {
            s.append_many(&[i]).unwrap();
        }
        let file = s.name(1);
        let old = fs::read(&file).unwrap();
        s.append_many(b"next").unwrap();
        drop(s);
        let new = fs::read(&file).unwrap();
        for cut in [0, 8, 16, 32, 40, 64, 72, 80] {
            let mut image = new.clone();
            let slot = SLOT as usize;
            image[slot + cut..slot + 80].copy_from_slice(&old[slot + cut..slot + 80]);
            fs::write(&file, &image).unwrap();
            let mut s = open().unwrap();
            for i in 0..99 {
                assert!(matches!(s.poll(i).unwrap(),Next::Batch(x) if x==[i as u8]));
            }
            assert_eq!(s.needs_reconciliation(), cut != 80);
            if cut != 80 {
                assert!(s.poll(99).is_err());
                assert!(s.ack(99).is_err());
                assert!(s.append_many(b"x").is_err());
            }
            assert_eq!(fs::read(&file).unwrap(), image);
        }
        let mut s = open().unwrap();
        s.ack(100).unwrap();
        drop(s);
        fs::write(&file, old).unwrap();
        assert!(open().is_err());
        dostoevsky_core::goos::remove_all(&path).unwrap();
    }
    #[test]
    fn stream20_retention() {
        let path = std::env::temp_dir().join(format!("stream20-{}", u(&random::<8>().unwrap())));
        let v = Vault::open(&path).unwrap();
        let k = [35; 32];
        let mut s = v.stream("events", &k, false, 80).unwrap();
        assert!(v.stream("events", &k, false, 80).is_err());
        s.append_many(b"abcd").unwrap();
        s.append_many(b"efgh").unwrap();
        assert!(s.append_many(b"next").is_err());
        assert!(s.ack(3).is_err());
        s.ack(2).unwrap();
        assert_eq!(s.append_many(b"next").unwrap(), 3);
        let file = s.name(3);
        drop(s);
        assert!(v.stream("events", &[9; 32], false, 80).is_err());
        assert!(v.stream("events", &k, true, 80).is_err());
        OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(b"torn")
            .unwrap();
        let s = v.stream("events", &k, false, 80).unwrap();
        assert_eq!(s.acknowledged(), 2);
        assert!(matches!(s.poll(2).unwrap(),Next::Batch(b) if b==b"next"));
        drop(s);
        let mut other = v.stream("other", &k, true, 80).unwrap();
        for _ in 0..3 {
            other.append_many(b"xxxx").unwrap();
        }
        assert!(matches!(other.poll(0).unwrap(), Next::Gap(1, 2)));
        let mut bytes = fs::read(&file).unwrap();
        bytes[22] ^= 1;
        fs::write(&file, bytes).unwrap();
        assert!(v.stream("events", &k, false, 80).is_err());
        assert!(matches!(other.poll(2).unwrap(), Next::Batch(_)));
        drop(other);
        dostoevsky_core::goos::remove_all(&path).unwrap()
    }
}

#[test]
fn stream_lock_control28() -> R<()> {
    let path = std::env::temp_dir().join(format!("stream28-{}", u(&random::<8>()?)));
    let v = Vault::open(&path)?;
    let _clean = Temp(path);
    let acquire = || v.stream("test", &[1; 32], false, LIMIT);
    let mut a = acquire()?;
    a.append_many(b"one")?;
    let duplicate = a._lock.try_clone()?;
    assert!(acquire().is_err());
    drop(a);
    let b = acquire()?;
    assert_eq!(b.head(), 1);
    drop(duplicate);
    assert!(acquire().is_err());
    Ok(())
}
