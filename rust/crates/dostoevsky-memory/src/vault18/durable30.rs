//! Strict compartment protocol. Separate from stream20 and from legacy WAL-only vaults.
use super::*;
const STRIDE: u64 = 16384;
/// The most batches one durability cycle takes (the Council's locked v42.30 parameter). A group holds only what
/// is already queued: there is no linger.
const MAX_GROUP: usize = 8;
const LEN: usize = 128;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalFault {
    MissingWal,
    MissingAnchor,
    AuthFailed,
    /// A frame after the last authenticated anchor cut does not verify. The fields are that cut.
    CorruptWalTail {
        last_verified_seq: u64,
        byte_offset: u64,
    },
    WalTruncatedBelowCheckpoint {
        expected_seq: u64,
        observed_seq: Option<u64>,
        expected_end: u64,
        observed_bytes: u64,
    },
    HistoryDiverged,
    /// A WAL from before anchors, which authenticates under the old key and is never adopted.
    LegacyLineageUnverified,
    Io,
    CommitUnknown,
    WriterFenced,
    AnchorDamaged,
    /// The immutable header at byte 0 of the WAL is not the one written for this incarnation.
    CorruptWalHeader,
}
impl std::fmt::Display for WalFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for WalFault {}
impl WalFault {
    /// The name that stays the same across releases, in Rust, Python and Node.
    pub fn code(self) -> &'static str {
        match self {
            Self::MissingWal => "MissingWal",
            Self::MissingAnchor => "MissingAnchor",
            Self::AuthFailed => "AuthFailed",
            Self::CorruptWalTail { .. } => "CorruptWalTail",
            Self::WalTruncatedBelowCheckpoint { .. } => "WalTruncatedBelowCheckpoint",
            Self::HistoryDiverged => "HistoryDiverged",
            Self::LegacyLineageUnverified => "LegacyLineageUnverified",
            Self::CommitUnknown => "CommitUnknown",
            Self::WriterFenced => "WriterFenced",
            Self::AnchorDamaged => "AnchorDamaged",
            Self::CorruptWalHeader => "CorruptWalHeader",
            Self::Io => "Io",
        }
    }
    /// The fault an error carries, `Io` for an error of the system, and nothing for a refused argument.
    pub fn of(e: &io::Error) -> Option<Self> {
        match e.get_ref().and_then(|x| x.downcast_ref::<Self>()) {
            Some(f) => Some(*f),
            None => e.raw_os_error().map(|_| Self::Io),
        }
    }
    pub(super) fn error(self) -> io::Error {
        io::Error::other(self)
    }
}
/// Magic, incarnation and a tag over it under the incarnation's WAL key, written once when the WAL is created.
fn header(key: &Key, inc: &Salt) -> R<[u8; HEAD as usize]> {
    let mut h = [0; HEAD as usize];
    h[..8].copy_from_slice(b"DOSTWH30");
    h[8..24].copy_from_slice(inc);
    h[24..56].copy_from_slice(&derive(key, inc, b"walhdr30")?);
    Ok(h)
}
pub(super) struct Anchor {
    file: lifecycle::WalGuard,
    master: Key,
    inc: Salt,
    gen: u64,
}
impl Anchor {
    fn publish(&mut self, s: &State) -> R<()> {
        let gen = self.gen.checked_add(1).ok_or_else(bad)?;
        let i = gen % 2;
        let mut p = self.inc.to_vec();
        p.extend(gen.to_be_bytes());
        p.extend(s.seq.to_be_bytes());
        p.extend(s.end.to_be_bytes());
        p.extend(s.head);
        p.resize(LEN - 32, 0);
        let salt = random()?;
        let enc = seal(&cipher(&self.master, &salt, b"anchor30")?, 0, &i.to_be_bytes(), p)?;
        let b = [&salt[..], &enc].concat();
        #[cfg(test)]
        if INJECT.get() == "torn_anchor" {
            self.file.write_all_at(&b[..64], i * STRIDE)?;
            hook("torn_anchor")?;
        }
        self.file.write_all_at(&b, i * STRIDE)?;
        hook("anchor_write")?;
        self.file.sync_all()?;
        hook("anchor_sync")?;
        self.gen = gen;
        Ok(())
    }
    fn load(f: &File, k: &Key, i: u64) -> R<(Salt, u64, u64, u64, Key)> {
        let raw = read(f, i * STRIDE, LEN)?;
        let p = open(
            &cipher(k, raw[..16].try_into().unwrap(), b"anchor30")?,
            0,
            &i.to_be_bytes(),
            raw[16..].to_vec(),
        )?;
        let g = u(&p[16..]);
        if g == 0 || g % 2 != i {
            return Err(bad());
        }
        Ok((
            p[..16].try_into().unwrap(),
            g,
            u(&p[24..]),
            u(&p[32..]),
            p[40..72].try_into().unwrap(),
        ))
    }
}
pub(super) fn acquire(
    base: &Path,
    id: &str,
    master: Key,
    create: Option<bool>,
) -> R<(Anchor, lifecycle::WalGuard, Key, State, bool, u8)> {
    use WalFault::*;
    let ap = base.join(format!("{id}.anchor"));
    let wp = base.join(format!("{id}.wal"));
    let exists = |p: &Path| match fs::symlink_metadata(p) {
        Ok(m) if m.is_file() => Ok(true),
        Ok(_) => Err(bad()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    };
    let a = exists(&ap)?;
    let w = exists(&wp)?;
    let fresh = create.unwrap_or(!a && !w);
    if fresh && (a || w) {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    if !fresh && !a {
        if w {
            let old = File::open(&wp)?;
            if slot_at(&old, &master, 0, 0).is_ok() || slot_at(&old, &master, 1, 0).is_ok() {
                return Err(LegacyLineageUnverified.error());
            }
        }
        return Err(MissingAnchor.error());
    }
    let lock = |p: &Path| {
        lifecycle::WalGuard::acquire(
            OpenOptions::new()
                .mode(0o600)
                .create_new(fresh)
                .read(true)
                .write(true)
                .open(p)?,
        )
    };
    let af = lock(&ap)?;
    if fresh {
        let inc = random()?;
        let key = derive(&master, &inc, b"wal30")?;
        let file = lock(&wp)?;
        let state = initialize(&file, &key)?;
        file.write_all_at(&header(&key, &inc)?, 0)?;
        file.sync_data()?;
        af.set_len(STRIDE * 2)?;
        let mut anchor = Anchor {
            file: af,
            master,
            inc,
            gen: 0,
        };
        anchor.publish(&state)?;
        anchor.publish(&state)?;
        File::open(base)?.sync_all()?;
        return Ok((anchor, file, key, state, true, 0));
    }
    if af.metadata()?.len() != STRIDE * 2 {
        return Err(AnchorDamaged.error());
    }
    let (mut lo, mut hi) = match (Anchor::load(&af, &master, 0), Anchor::load(&af, &master, 1)) {
        (Ok(x), Ok(y)) => (x, y),
        (Err(x), Err(_)) if x.raw_os_error().is_some() => return Err(x),
        (Err(_), Err(_)) => return Err(AuthFailed.error()),
        _ => return Err(AnchorDamaged.error()),
    };
    if lo.1 > hi.1 {
        std::mem::swap(&mut lo, &mut hi)
    }
    if lo.0 != hi.0 || hi.1 - lo.1 != 1 || lo.2 > hi.2 || lo.3 > hi.3 {
        return Err(HistoryDiverged.error());
    }
    if !w {
        return Err(MissingWal.error());
    }
    let file = lock(&wp)?;
    let key = derive(&master, &hi.0, b"wal30")?;
    let size = file.metadata()?.len();
    if size < hi.3 {
        let held = scan_to(false, |_, _| Ok(()), &file, &key, State::empty(), false, size);
        return Err(WalTruncatedBelowCheckpoint {
            expected_seq: hi.2,
            observed_seq: held.ok().map(|r| r.state.seq),
            expected_end: hi.3,
            observed_bytes: size,
        }
        .error());
    }
    if read(&file, 0, HEAD as usize)? != header(&key, &hi.0)? {
        return Err(CorruptWalHeader.error());
    }
    // Authenticate through both exact witness boundaries, even on a cache hit.
    let mut state = State::empty();
    for (_, _, seq, end, head) in [lo, hi] {
        let tail = CorruptWalTail {
            last_verified_seq: state.seq,
            byte_offset: state.end,
        };
        let r = scan_to(false, |_, _| Ok(()), &file, &key, state, false, end).map_err(|_| tail.error())?;
        state = r.state;
        if r.incomplete != 0 || (state.seq, state.end, state.head) != (seq, end, head) {
            return Err(HistoryDiverged.error());
        }
    }
    let tail = CorruptWalTail {
        last_verified_seq: state.seq,
        byte_offset: state.end,
    };
    // A process that stops between a group's WAL writes and its anchor leaves whole frames past the anchor, at
    // most `MAX_GROUP` of them. No call returned for them. Frames that authenticate and chain from the anchored
    // head are adopted below, after every other check; anything else is refused and no file changes.
    let adopt = size > state.end;
    if adopt {
        let r = scan_to(false, |_, _| Ok(()), &file, &key, state, false, size).map_err(|_| tail.error())?;
        if r.incomplete != 0 {
            return Err(tail.error());
        }
        if r.replayed > MAX_GROUP as u64 {
            return Err(CommitUnknown.error());
        }
        state = r.state;
    }
    let current = recover(&file, &key).map_err(|_| tail.error())?;
    if current.state != state || current.incomplete != 0 {
        return Err(HistoryDiverged.error());
    }
    persistent::check_floor(base, &key, &state)?;
    // The second checkpoint slot is blank until the first checkpoint: only a slot that should hold one counts.
    let degraded = [0, 1]
        .into_iter()
        .filter(|&n| n == 0 || state.seq >= W as u64)
        .filter(|&n| slot(&file, &key, n).is_err())
        .count() as u8;
    let mut anchor = Anchor {
        file: af,
        master,
        inc: hi.0,
        gen: hi.1,
    };
    if adopt {
        // The frames may be only in the page cache: they are made durable before the anchor names them.
        file.sync_data()?;
        #[allow(clippy::manual_is_multiple_of)]
        if state.seq % W as u64 == 0 {
            checkpoint(&file, &key, &state)?;
        }
        anchor.publish(&state)?;
    }
    Ok((anchor, file, key, state, false, degraded))
}
#[cfg(test)]
thread_local! {static INJECT:std::cell::Cell<&'static str>=const{std::cell::Cell::new("")};}
pub(super) fn hook(_at: &str) -> R<()> {
    #[cfg(test)]
    if INJECT.get() == _at && std::env::var_os("DOST30_CHILD").is_some() {
        std::process::Command::new("kill")
            .args(["-9", &std::process::id().to_string()])
            .status()?;
        panic!("kill failed")
    }
    #[cfg(test)]
    if INJECT.get() == _at {
        return Err(bad());
    }
    Ok(())
}
impl Compartment {
    #[allow(clippy::manual_is_multiple_of)] // v42.30 code, kept as delivered
    pub(super) fn strict(&mut self, batches: &[&[u8]]) -> R<Vec<u64>> {
        if self.failed {
            return Err(WalFault::WriterFenced.error());
        }
        if !(1..=MAX_GROUP).contains(&batches.len()) || self.state.seq + batches.len() as u64 > u32::MAX as u64 {
            return Err(bad());
        }
        let rows = batches
            .iter()
            .map(|b| if b.len() > MAX { Err(bad()) } else { decode(b) })
            .collect::<R<Vec<_>>>()?;
        self.ranked = None;
        if self.live.reader.is_some() {
            self.live = Projection::new(self.scratch.0.clone(), true)?;
        }
        self.failed = true;
        let run = || -> R<Vec<u64>> {
            let mut ids = Vec::new();
            for body in batches {
                let g = self.state.seq;
                let id = ((g / W as u64) << 32) | g;
                let b = frame_mode(false, &self.key, &self.state, 0, id, body)?;
                #[cfg(test)]
                if INJECT.get() == "torn_wal" {
                    self.file.write_all_at(&b[..b.len() / 2], self.state.end)?;
                    hook("torn_wal")?;
                }
                self.file.write_all_at(&b, self.state.end)?;
                hook("wal_write")?;
                self.state.suffix = suffix(body);
                self.state.accept(
                    Receipt {
                        scope: 0,
                        id,
                        seq: g + 1,
                        digest: hash(body),
                    },
                    b.len(),
                    hash(&b),
                );
                if self.state.seq % W as u64 == 0 {
                    stage_checkpoint(&self.file, &self.key, &self.state)?
                }
                ids.push(g + 1);
            }
            hook("group_written")?;
            self.file.sync_data()?;
            hook("wal_sync")?;
            self.anchor.publish(&self.state)?;
            for r in rows {
                self.live.push(r)?;
            }
            Ok(ids)
        };
        let result = run().map_err(|_| WalFault::CommitUnknown.error())?;
        self.failed = false;
        Ok(result)
    }
}

use std::sync::mpsc::{sync_channel, SyncSender};
enum Request {
    Write(Vec<u8>, SyncSender<R<u64>>),
    Flush(SyncSender<R<()>>),
    Close(SyncSender<()>),
}
/// Blocking callers share one owner. Each group closes before its first WAL write.
#[derive(Clone)]
pub struct GroupWriter(SyncSender<Request>);
impl Compartment {
    pub fn into_writer(mut self) -> R<GroupWriter> {
        let (tx, rx) = sync_channel(16);
        std::thread::Builder::new()
            .name("compartment30".into())
            .spawn(move || {
                let mut closing = None;
                while let Ok(first) = rx.recv() {
                    let mut writes = Vec::with_capacity(MAX_GROUP);
                    let mut barrier = None;
                    let mut next = Some(first);
                    while let Some(msg) = next {
                        match msg {
                            Request::Flush(done) => {
                                barrier = Some(done);
                                break;
                            }
                            Request::Write(data, done) => writes.push((data, done)),
                            Request::Close(done) => {
                                closing = Some(done);
                                break;
                            }
                        }
                        if writes.len() == MAX_GROUP {
                            break;
                        }
                        next = rx.try_recv().ok();
                    }
                    if !writes.is_empty() {
                        let inputs = writes.iter().map(|(d, _)| d.as_slice()).collect::<Vec<_>>();
                        let result = self.strict(&inputs);
                        for (i, (_, done)) in writes.into_iter().enumerate() {
                            let _ = done.send(match &result {
                                Ok(ids) => Ok(ids[i]),
                                Err(e) => Err(match e.get_ref().and_then(|x| x.downcast_ref::<WalFault>()) {
                                    Some(f) => f.error(),
                                    None => io::Error::new(e.kind(), e.to_string()),
                                }),
                            });
                        }
                    }
                    if let Some(done) = barrier {
                        let _ = done.send(self.flush());
                    }
                    if closing.is_some() {
                        break;
                    }
                }
                // The compartment's locks are released before `close` returns.
                drop(self);
                if let Some(done) = closing {
                    let _ = done.send(());
                }
            })?;
        Ok(GroupWriter(tx))
    }
}
impl GroupWriter {
    pub fn put_many(&self, data: &[u8]) -> R<u64> {
        if data.starts_with(ranked::MAGIC) {
            return Err(bad());
        }
        decode(data)?;
        let (tx, rx) = sync_channel(1);
        self.0
            .send(Request::Write(data.to_vec(), tx))
            .map_err(|_| WalFault::WriterFenced.error())?;
        rx.recv().map_err(|_| WalFault::CommitUnknown.error())?
    }
    pub fn flush(&self) -> R<()> {
        let (tx, rx) = sync_channel(1);
        self.0
            .send(Request::Flush(tx))
            .map_err(|_| WalFault::WriterFenced.error())?;
        rx.recv().map_err(|_| WalFault::WriterFenced.error())?
    }
    /// Writes what was queued first, then releases the compartment. Every clone is fenced afterwards.
    pub fn close(&self) {
        let (tx, rx) = sync_channel(1);
        if self.0.send(Request::Close(tx)).is_ok() {
            let _ = rx.recv();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    const B: &[u8] = b"lab/doc/k\t1\talpha\n";
    const K: &[u8] = &[9; 32];
    fn fixture() -> R<(Temp, Vault)> {
        let t = Temp(std::env::temp_dir().join(format!("w30-{}", u(&random::<8>()?))));
        let v = Vault::open(&t.0)?;
        Ok((t, v))
    }
    fn snap(path: &Path) -> Vec<(PathBuf, Key)> {
        let mut v = vec![];
        for e in dostoevsky_core::goos::read_dir(path).ok().unwrap() {
            let p = path.join(&e.name);
            if p.is_dir() {
                v.extend(snap(&p));
                v.push((p, [0; 32]))
            } else {
                v.push((p.clone(), hash(&fs::read(p).unwrap())))
            }
        }
        v.sort();
        v
    }
    #[test]
    fn fence30() -> R<()> {
        for at in ["wal_write", "wal_sync", "anchor_write", "anchor_sync"] {
            let (_t, v) = fixture()?;
            let mut c = v.create_new("a", K)?;
            INJECT.set(at);
            let r = c.put_many(B);
            INJECT.set("");
            assert_eq!(r.unwrap_err().to_string(), "CommitUnknown");
            assert_eq!(c.put_many(B).unwrap_err().to_string(), "WriterFenced");
            assert_eq!(c.flush().unwrap_err().to_string(), "WriterFenced");
            assert_eq!(c.search("alpha", 1).unwrap_err().to_string(), "WriterFenced");
        }
        Ok(())
    }
    #[test]
    fn truncation30() -> R<()> {
        let (t, v) = fixture()?;
        assert!(v.open_existing("a", K).is_err());
        assert!(snap(&t.0).is_empty());
        let mut c = v.create_new("a", K)?;
        for _ in 0..31 {
            c.put_many(B)?;
        }
        let prev = c.state.end;
        assert_eq!(c.strict(&[B; 4])?, [32, 33, 34, 35]);
        c.flush()?;
        drop(c);
        assert_eq!(v.open_existing("a", K)?.state.seq, 35);
        let p = t.0.join("a.wal");
        for n in [prev, 0] {
            OpenOptions::new().write(true).open(&p)?.set_len(n)?;
            let before = snap(&t.0);
            let e = v.open_existing("a", K).err().unwrap();
            assert!(matches!(
                WalFault::of(&e),
                Some(WalFault::WalTruncatedBelowCheckpoint { expected_seq: 35, observed_bytes, .. })
                    if observed_bytes == n
            ));
            assert_eq!(snap(&t.0), before);
        }
        fs::remove_file(p)?;
        let before = snap(&t.0);
        assert!(v.compartment("a", K).is_err());
        assert!(v.create_new("a", K).is_err());
        assert_eq!(snap(&t.0), before);
        Ok(())
    }
    /// The handoff's release counts, on each side of the checkpoint interval and of twice it, with and without an
    /// explicit flush: every acknowledged batch is there after a reopen, and a WAL or anchor that lost its end is
    /// refused without a file changing.
    #[test]
    fn release_counts30() -> R<()> {
        for count in [1u64, 31, 32, 33, 40, 63, 64, 65] {
            for flush in [false, true] {
                let (t, v) = fixture()?;
                let mut c = v.create_new("a", K)?;
                let mut ends = vec![c.state.end];
                for n in 1..=count {
                    let row = format!("lab/doc/k{n}\t1\tvalue{n}\n");
                    assert_eq!(c.put_many(row.as_bytes())?, n);
                    ends.push(c.state.end);
                }
                if flush {
                    c.flush()?;
                }
                drop(c);
                let c = v.open_existing("a", K)?;
                assert_eq!(c.state.seq, count, "count {count} flush {flush}");
                assert_eq!(c.search(&format!("value{count}"), 1)?, [format!("lab/doc/k{count}")]);
                drop(c);

                let wal = t.0.join("a.wal");
                let whole = fs::read(&wal)?;
                // Around the start of the last acknowledged frame, and one byte short of its end.
                let last = ends[ends.len() - 1];
                let before_last = ends[ends.len() - 2];
                for cut in [before_last - 1, before_last, before_last + 1, last - 1] {
                    fs::write(&wal, &whole[..cut as usize])?;
                    let before = snap(&t.0);
                    assert!(
                        v.open_existing("a", K).is_err(),
                        "count {count} flush {flush} cut {cut}"
                    );
                    assert_eq!(snap(&t.0), before, "count {count} flush {flush} cut {cut}");
                }
                fs::write(&wal, &whole)?;
                assert!(v.open_existing("a", &[8; 32]).is_err());
                fs::remove_file(t.0.join("a.anchor"))?;
                let before = snap(&t.0);
                assert!(v.open_existing("a", K).is_err());
                assert!(v.compartment("a", K).is_err());
                assert_eq!(snap(&t.0), before);
            }
        }
        Ok(())
    }
    #[test]
    fn a_wal_from_before_anchors_is_named_and_left_alone() -> R<()> {
        let (t, v) = fixture()?;
        let key = derive(&[9; 32], b"dost-v42.18-test", b"a")?;
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(t.0.join("a.wal"))?;
        initialize(&f, &key)?;
        // Such a WAL had no file header: its slot started at byte 0.
        let salt = [7; 16];
        let mut p = 0u64.to_be_bytes().to_vec();
        p.extend(BASE.to_be_bytes());
        p.resize(PAGE as usize - 32, 0);
        let enc = seal(&cipher(&key, &salt, b"r423.slot")?, 0, &0u64.to_be_bytes(), p)?;
        f.write_all_at(&[&salt[..], &enc].concat(), 0)?;
        drop(f);
        let before = snap(&t.0);
        for e in [v.open_existing("a", K).err(), v.compartment("a", K).err()] {
            assert_eq!(WalFault::of(&e.unwrap()), Some(WalFault::LegacyLineageUnverified));
        }
        assert_eq!(snap(&t.0), before);
        Ok(())
    }
    /// One bad checkpoint slot opens with a warning count; both bad are refused.
    #[test]
    fn one_damaged_slot_is_counted_and_two_are_refused() -> R<()> {
        let (t, v) = fixture()?;
        let mut c = v.create_new("a", K)?;
        for _ in 0..70 {
            c.put_many(B)?;
        }
        assert_eq!(c.degraded_slots(), 0);
        drop(c);
        let wal = t.0.join("a.wal");
        let whole = fs::read(&wal)?;
        for n in [0, 1] {
            let mut one = whole.clone();
            one[n * PAGE as usize + HEAD as usize] ^= 1;
            fs::write(&wal, &one)?;
            let c = v.open_existing("a", K)?;
            assert_eq!((c.degraded_slots(), c.state.seq), (1, 70));
        }
        let mut both = whole.clone();
        both[HEAD as usize] ^= 1;
        both[(PAGE + HEAD) as usize] ^= 1;
        fs::write(&wal, &both)?;
        let before = snap(&t.0);
        assert!(v.open_existing("a", K).is_err());
        assert_eq!(snap(&t.0), before);
        Ok(())
    }
    /// A damaged file header is refused at every count, checkpointed or not, and no file changes.
    #[test]
    fn a_damaged_file_header_is_refused_at_every_count() -> R<()> {
        for count in [1u64, 31, 32, 40, 70] {
            let (t, v) = fixture()?;
            let mut c = v.create_new("a", K)?;
            for _ in 0..count {
                c.put_many(B)?;
            }
            drop(c);
            let wal = t.0.join("a.wal");
            let whole = fs::read(&wal)?;
            for at in [0, 8, 24, HEAD as usize - 1] {
                let mut bad = whole.clone();
                bad[at] ^= 1;
                fs::write(&wal, &bad)?;
                let before = snap(&t.0);
                let e = v.open_existing("a", K).err().unwrap();
                assert_eq!(
                    WalFault::of(&e),
                    Some(WalFault::CorruptWalHeader),
                    "count {count} at {at}"
                );
                assert_eq!(snap(&t.0), before, "count {count} at {at}");
            }
        }
        Ok(())
    }
    #[test]
    fn queue30() -> R<()> {
        let (_t, v) = fixture()?;
        let w = v.create_new("a", K)?.into_writer()?;
        assert_eq!(w.put_many(B)?, 1);
        let hs = (0..16)
            .map(|_| {
                let x = w.clone();
                std::thread::spawn(move || x.put_many(B).unwrap())
            })
            .collect::<Vec<_>>();
        let mut ids = hs.into_iter().map(|h| h.join().unwrap()).collect::<Vec<_>>();
        ids.sort();
        assert_eq!(ids, (2..=17).collect::<Vec<_>>());
        w.flush()?;
        let other = w.clone();
        w.close();
        assert_eq!(other.put_many(B).unwrap_err().to_string(), "WriterFenced");
        assert_eq!(v.open_existing("a", K)?.state.seq, 17);
        Ok(())
    }
    #[test]
    fn pinned30() -> R<()> {
        use std::os::unix::fs::MetadataExt;
        let (_t, v) = fixture()?;
        let mut c = v.create_new("a", K)?;
        c.put_many(B)?;
        c.flush()?;
        let pin = c.live.cut()?;
        let fd = File::open(c.root26.as_ref().unwrap().path.join("1/inventory"))?;
        let (tx, rx) = sync_channel(1);
        let h = std::thread::spawn(move || {
            rx.recv().unwrap();
            assert_eq!(fd.metadata().unwrap().nlink(), 0);
            assert_eq!(
                pin.search(&Context::background(), &["alpha"], "", 5)
                    .unwrap()
                    .results
                    .len(),
                1
            );
        });
        for n in 2..=3 {
            c.put_many(format!("lab/doc/k\t{n}\tbeta\n").as_bytes())?;
            c.flush()?;
        }
        tx.send(()).unwrap();
        h.join().unwrap();
        assert!(c.search("alpha", 5)?.is_empty());
        Ok(())
    }
    /// What a stop between the WAL write and the anchor leaves, made by putting an older anchor back: up to a
    /// group of frames is adopted, on both sides of a checkpoint boundary; more, a cut frame or a changed byte
    /// is refused without a file changing.
    #[test]
    fn adopt30() -> R<()> {
        for base in [0u64, 2, 26, 31, 32, 60] {
            for extra in [1, MAX_GROUP as u64, MAX_GROUP as u64 + 1] {
                let (t, v) = fixture()?;
                let mut c = v.create_new("a", K)?;
                for n in 1..=base {
                    c.put_many(format!("lab/doc/k{n}\t1\tvalue{n}\n").as_bytes())?;
                }
                let anchor = t.0.join("a.anchor");
                let old = fs::read(&anchor)?;
                for n in base + 1..=base + extra {
                    c.put_many(format!("lab/doc/k{n}\t1\tvalue{n}\n").as_bytes())?;
                }
                drop(c);
                fs::write(&anchor, &old)?;
                let wal = t.0.join("a.wal");
                let whole = fs::read(&wal)?;
                if extra > MAX_GROUP as u64 {
                    let before = snap(&t.0);
                    let e = v.open_existing("a", K).err().unwrap();
                    assert_eq!(WalFault::of(&e), Some(WalFault::CommitUnknown), "{base} {extra}");
                    assert_eq!(snap(&t.0), before);
                    continue;
                }
                let mut changed = whole.clone();
                *changed.last_mut().unwrap() ^= 1;
                for bad in [&whole[..whole.len() - 1], &changed[..]] {
                    fs::write(&wal, bad)?;
                    let before = snap(&t.0);
                    let e = v.open_existing("a", K).err().unwrap();
                    assert!(matches!(WalFault::of(&e), Some(WalFault::CorruptWalTail { .. })), "{e}");
                    assert_eq!(snap(&t.0), before);
                }
                fs::write(&wal, &whole)?;
                let mut c = v.open_existing("a", K)?;
                assert_eq!(c.state.seq, base + extra);
                // The history goes on past the next checkpoint, and every record is there.
                for n in base + extra + 1..=base + extra + 70 {
                    c.put_many(format!("lab/doc/k{n}\t1\tvalue{n}\n").as_bytes())?;
                }
                drop(c);
                let c = v.open_existing("a", K)?;
                assert_eq!(c.state.seq, base + extra + 70);
                for n in 1..=base + extra + 70 {
                    assert_eq!(c.search(&format!("value{n}"), 1)?, [format!("lab/doc/k{n}")]);
                }
            }
        }
        Ok(())
    }
    #[test]
    fn process30() -> R<()> {
        use std::os::unix::process::ExitStatusExt;
        if let Some(d) = std::env::var_os("DOST30_CHILD") {
            let mut c = Vault::open(Path::new(&d))?.open_existing("a", K)?;
            let at = std::env::var("AT30").unwrap();
            let g = std::env::var("G30").unwrap().parse::<usize>().unwrap();
            INJECT.set(Box::leak(at.into_boxed_str()));
            hook("before")?;
            let _pin = c.live.cut()?;
            c.strict(&vec![B; g])?;
            c.flush()?;
            panic!("missed hook")
        }
        for g in [1, 2, 4, MAX_GROUP as u64] {
            for at in [
                "before",
                "torn_wal",
                "wal_write",
                "group_written",
                "wal_sync",
                "torn_anchor",
                "anchor_write",
                "anchor_sync",
                "retired",
            ] {
                let (t, v) = fixture()?;
                let mut c = v.create_new("a", K)?;
                for _ in 0..2 {
                    c.put_many(B)?;
                    c.flush()?;
                }
                drop(c);
                let s = std::process::Command::new(std::env::current_exe()?)
                    .args(["--exact", std::thread::current().name().unwrap()])
                    .env("DOST30_CHILD", &t.0)
                    .env("AT30", at)
                    .env("G30", g.to_string())
                    .status()?;
                assert_eq!(s.signal(), Some(9));
                let before = snap(&t.0);
                let result = v.open_existing("a", K);
                let observed = match at {
                    "torn_wal" | "torn_anchor" => {
                        let e = result.err().unwrap().to_string();
                        assert_eq!(
                            e,
                            if at == "torn_wal" {
                                "CorruptWalTail"
                            } else {
                                "AnchorDamaged"
                            }
                        );
                        assert_eq!(snap(&t.0), before);
                        e
                    }
                    // Whole frames past the anchor are adopted. `wal_write` stops after a group's first frame.
                    "wal_write" | "group_written" | "wal_sync" => {
                        let seq = 2 + if at == "wal_write" { 1 } else { g };
                        let mut c = result?;
                        assert_eq!(c.state.seq, seq);
                        assert_eq!(c.put_many(B)?, seq + 1);
                        drop(c);
                        assert_eq!(v.open_existing("a", K)?.state.seq, seq + 1);
                        format!("Opened({seq})")
                    }
                    _ => {
                        let c = result?;
                        assert_eq!(c.state.seq, if at == "before" { 2 } else { 2 + g });
                        format!("Opened({})", c.state.seq)
                    }
                };
                println!("NATIVE30,{at},{g},{observed},9");
            }
        }
        Ok(())
    }
}
