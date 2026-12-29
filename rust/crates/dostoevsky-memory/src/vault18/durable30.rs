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
/// What recovery saw, before any repair. A repair is applied only while the files still give the same report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TailReport {
    pub incarnation: [u8; 16],
    pub generation: u64,
    /// One anchor slot does not verify.
    pub degraded: bool,
    /// The batch count the surviving anchor vouches for.
    pub witnessed: u64,
    /// The batch count of the WAL's authenticated whole frames.
    pub complete: u64,
    pub end: u64,
    pub head: [u8; 32],
    /// Bytes of an unfinished frame after the whole ones.
    pub partial_bytes: u64,
    /// SHA-256 of those bytes, so that a repair does not act on bytes that changed since it was inspected.
    pub partial_digest: [u8; 32],
}
/// Look first, then name the repair and hand back what was seen.
#[derive(Clone, Copy, Debug)]
pub enum TailPolicy {
    Inspect,
    /// Rewrite the damaged anchor slot, when the WAL ends exactly where the surviving one says.
    RepairSlot(TailReport),
    /// Cut an unfinished last frame that has a whole, authenticated frame header. Whole frames before it stay;
    /// if some are past the anchor, as after a group stopped part way, inspect again and `AdoptComplete`.
    /// Refused while an anchor slot is damaged: that together with an unfinished frame has no repair here.
    TrimIncomplete(TailReport),
    /// Keep the whole frames past the anchor. Their callers may never have had an answer, and an anchor older
    /// than the WAL looks the same as an unfinished group: compare with your own receipts first.
    AdoptComplete(TailReport),
    /// Cut an unfinished last frame too short to hold a frame header. Nothing authenticates those bytes; the
    /// report pins them by length and digest. Otherwise as `TrimIncomplete`.
    TrimShort(TailReport),
}
impl Vault {
    /// Inspects, and on request repairs, a compartment that `open_existing` refuses. A repair that fails or is
    /// stopped part way can leave the files changed: inspect again and act on the new report. Nothing here is
    /// automatic,
    /// and nothing detects a WAL and anchor rolled back together. Stop every writer and keep a copy of the
    /// vault before a repair.
    pub fn recover_compartment(&self, id: &str, master: &[u8], policy: TailPolicy) -> R<TailReport> {
        let key = compartment_key(id, master)?;
        let mut seen = None;
        acquire_inner(&self.0, id, key, Some(false), Some(policy), &mut seen)?;
        seen.ok_or_else(bad)
    }
}
/// The end of the frame that follows `s`, from its authenticated descriptor, when the whole of it is there.
fn next_end(f: &File, k: &Key, s: &State, size: u64) -> R<Option<u64>> {
    if size - s.end < HEADER as u64 {
        return Ok(None);
    }
    let h = read(f, s.end, HEADER)?;
    let ctx = cipher(k, &h[..16].try_into().unwrap(), b"r423.wal")?;
    let id = s.seq.checked_add(1).ok_or_else(bad)?;
    let aad = [s.head.as_slice(), &id.to_be_bytes()].concat();
    let desc = open(&ctx, 0, &aad, h[16..].to_vec())?;
    let len = u(&desc[8..]);
    if len > MAX as u64 + 80 {
        return Err(bad());
    }
    Ok((size - s.end >= HEADER as u64 + len).then(|| s.end + HEADER as u64 + len))
}
pub(super) fn acquire(
    base: &Path,
    id: &str,
    master: Key,
    create: Option<bool>,
) -> R<(Anchor, lifecycle::WalGuard, Key, State, bool, u8)> {
    acquire_inner(base, id, master, create, None, &mut None)
}
fn acquire_inner(
    base: &Path,
    id: &str,
    master: Key,
    create: Option<bool>,
    policy: Option<TailPolicy>,
    seen: &mut Option<TailReport>,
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
    // An anchor is written under this name and renamed when complete, so its presence without an anchor means a
    // creation stopped part way. No handle was returned, so no batch can be in the WAL; its length is checked
    // all the same before anything is discarded. The inference has a limit: a WAL that held batches, was later
    // cut back to its initial length, lost its anchor and has a stray file of this name looks the same, and its
    // remains are discarded. Length cannot tell them apart.
    let np = base.join(format!("{id}.anchor.new"));
    let a = exists(&ap)?;
    let w = exists(&wp)?;
    let unfinished = !a && exists(&np)? && (!w || fs::metadata(&wp)?.len() <= BASE);
    let fresh = create.unwrap_or(!a && (!w || unfinished));
    if fresh && (a || (w && !unfinished)) {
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
    let lock = |p: &Path, new: bool| {
        lifecycle::WalGuard::acquire(
            OpenOptions::new()
                .mode(0o600)
                .create_new(new)
                .read(true)
                .write(true)
                .open(p)?,
        )
    };
    if fresh {
        #[cfg(test)]
        pause();
        // The lock is on the file, so it stays held across the rename.
        let af = lifecycle::WalGuard::acquire(
            OpenOptions::new()
                .mode(0o600)
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(&np)?,
        )?;
        // Another creator may have finished between the first look and the lock.
        if exists(&ap)? {
            // The file just opened is a stray beside a real anchor: it must not be left to mark it unfinished.
            // The winner's rename may already have taken the path: that leaves no stray.
            if let Err(e) = fs::remove_file(&np) {
                if e.kind() != io::ErrorKind::NotFound {
                    return Err(e);
                }
            }
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        if exists(&wp)? {
            if fs::metadata(&wp)?.len() > BASE {
                return Err(MissingAnchor.error());
            }
            fs::remove_file(&wp)?;
        }
        af.set_len(0)?;
        hook("create_anchor")?;
        let inc = random()?;
        let key = derive(&master, &inc, b"wal30")?;
        let file = lock(&wp, true)?;
        hook("create_wal")?;
        let state = initialize(&file, &key)?;
        hook("create_state")?;
        file.write_all_at(&header(&key, &inc)?, 0)?;
        file.sync_data()?;
        hook("create_header")?;
        af.set_len(STRIDE * 2)?;
        hook("create_sized")?;
        let mut anchor = Anchor {
            file: af,
            master,
            inc,
            gen: 0,
        };
        anchor.publish(&state)?;
        hook("create_one_slot")?;
        anchor.publish(&state)?;
        hook("create_slots")?;
        fs::rename(&np, &ap)?;
        hook("create_renamed")?;
        File::open(base)?.sync_all()?;
        return Ok((anchor, file, key, state, true, 0));
    }
    let af = lock(&ap, false)?;
    if af.metadata()?.len() != STRIDE * 2 {
        return Err(AnchorDamaged.error());
    }
    let mut degraded = false;
    let (mut lo, mut hi) = match (Anchor::load(&af, &master, 0), Anchor::load(&af, &master, 1)) {
        (Ok(x), Ok(y)) => (x, y),
        (Err(x), Err(_)) if x.raw_os_error().is_some() => return Err(x),
        (Err(_), Err(_)) => return Err(AuthFailed.error()),
        (Ok(x), Err(_)) | (Err(_), Ok(x)) if policy.is_some() => {
            degraded = true;
            (x, x)
        }
        _ => return Err(AnchorDamaged.error()),
    };
    if lo.1 > hi.1 {
        std::mem::swap(&mut lo, &mut hi)
    }
    if lo.0 != hi.0 || (!degraded && hi.1 - lo.1 != 1) || lo.2 > hi.2 || lo.3 > hi.3 {
        return Err(HistoryDiverged.error());
    }
    if !w {
        return Err(MissingWal.error());
    }
    let file = lock(&wp, false)?;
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
    if let Some(policy) = policy {
        // Whole frames past the anchor, one at a time, keeping the state at each checkpoint boundary.
        let witnessed = state.seq;
        let mut boundaries = Vec::new();
        while let Some(end) = next_end(&file, &key, &state, size).map_err(|_| tail.error())? {
            // A writer leaves at most one group past its anchor.
            if state.seq - witnessed == MAX_GROUP as u64 {
                return Err(CommitUnknown.error());
            }
            let visit = |scope: u64, body: &[u8]| {
                if scope != 0 {
                    return Err(bad());
                }
                // Document frames too: one that does not parse, once adopted, would leave nothing to repair.
                decode(body)?;
                Ok(())
            };
            state = scan_to(false, visit, &file, &key, state, false, end)
                .map_err(|_| tail.error())?
                .state;
            #[allow(clippy::manual_is_multiple_of)]
            if state.seq % W as u64 == 0 {
                boundaries.push(state.clone());
            }
        }
        let partial = size - state.end;
        let current = recover(&file, &key).map_err(|_| tail.error())?;
        if current.state != state || current.incomplete != partial {
            return Err(HistoryDiverged.error());
        }
        persistent::check_floor(base, &key, &state)?;
        let report = TailReport {
            incarnation: hi.0,
            generation: hi.1,
            degraded,
            witnessed,
            complete: state.seq,
            end: state.end,
            head: state.head,
            partial_bytes: partial,
            partial_digest: hash(&read(&file, state.end, partial as usize)?),
        };
        *seen = Some(report);
        let mut anchor = Anchor {
            file: af,
            master,
            inc: hi.0,
            gen: hi.1,
        };
        let extra = state.seq - witnessed;
        match policy {
            TailPolicy::Inspect => {}
            TailPolicy::RepairSlot(x) if x == report && degraded && extra == 0 && partial == 0 => {
                file.sync_data()?;
                hook("repair_sync")?;
                anchor.publish(&state)?;
            }
            TailPolicy::TrimIncomplete(x) if x == report && !degraded && partial >= HEADER as u64 => {
                // `next_end` authenticated the frame's length and found the file ends before it does.
                file.set_len(state.end)?;
                hook("trim_cut")?;
                file.sync_all()?;
                hook("trim_sync")?;
            }
            TailPolicy::TrimShort(x) if x == report && !degraded && partial > 0 && partial < HEADER as u64 => {
                file.set_len(state.end)?;
                hook("trim_cut")?;
                file.sync_all()?;
                hook("trim_sync")?;
            }
            TailPolicy::AdoptComplete(x) if x == report && extra > 0 && partial == 0 => {
                for boundary in &boundaries {
                    stage_checkpoint(&file, &key, boundary)?;
                }
                hook("adopt_checkpoint")?;
                file.sync_data()?;
                hook("adopt_sync")?;
                anchor.publish(&state)?;
            }
            _ => return Err(HistoryDiverged.error()),
        }
        return Ok((anchor, file, key, state, false, u8::from(degraded)));
    }
    if size > state.end {
        let r = scan_to(false, |_, _| Ok(()), &file, &key, state, false, size).map_err(|_| tail.error())?;
        return Err(if r.incomplete != 0 { tail } else { CommitUnknown }.error());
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
    Ok((
        Anchor {
            file: af,
            master,
            inc: hi.0,
            gen: hi.1,
        },
        file,
        key,
        state,
        false,
        degraded,
    ))
}
#[cfg(test)]
thread_local! {pub(super) static INJECT:std::cell::Cell<&'static str>=const{std::cell::Cell::new("")};}
/// Stops a test's creator after its first look at the files, until the test lets it go on.
#[cfg(test)]
type Pause = (SyncSender<()>, std::sync::mpsc::Receiver<()>);
#[cfg(test)]
thread_local! {static PAUSE:std::cell::RefCell<Option<Pause>>=const{std::cell::RefCell::new(None)};}
#[cfg(test)]
fn pause() {
    if let Some((reached, go)) = PAUSE.take() {
        let _ = reached.send(());
        let _ = go.recv();
    }
}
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
        self.rank_status = "cold";
        if self.live.as_ref().is_some_and(|l| l.reader.is_some()) {
            let scratch = self.scratch()?.to_path_buf();
            self.live = Some(Projection::new(scratch, true)?);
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
            if let Some(live) = self.live.as_mut() {
                for r in rows {
                    live.push(r)?;
                }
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
                // Both are released before any `close` returns: the locks first, since dropping the queue is what
                // returns a second `close` queued behind the first. A write sent after `close` then fails to send,
                // and is `WriterFenced`, not `CommitUnknown`.
                drop(self);
                drop(rx);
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
    /// Once `close` has returned, a write is known not to have happened.
    #[test]
    fn closed30() -> R<()> {
        let (_t, v) = fixture()?;
        drop(v.create_new("a", K)?);
        for round in 0..300 {
            let w = v.open_existing("a", K)?.into_writer()?;
            let other = w.clone();
            w.close();
            let e = other.put_many(B).unwrap_err().to_string();
            assert_eq!(e, "WriterFenced", "round {round}");
        }
        Ok(())
    }
    /// Every `close` returns only once the compartment is released, the one that is never answered included.
    /// The writes keep the writer busy while both closes are queued behind them.
    #[test]
    fn closed_twice30() -> R<()> {
        let (_t, v) = fixture()?;
        drop(v.create_new("a", K)?);
        for round in 0..20 {
            let w = v.open_existing("a", K)?.into_writer()?;
            let mut replies = Vec::new();
            for _ in 0..4 {
                let (tx, rx) = sync_channel(1);
                w.0.send(Request::Write(B.to_vec(), tx)).unwrap();
                replies.push(rx);
            }
            let (first, _first) = sync_channel(1);
            let (second, answer) = sync_channel(1);
            w.0.send(Request::Close(first)).unwrap();
            w.0.send(Request::Close(second)).unwrap();
            assert!(
                answer.recv().is_err(),
                "round {round}: the second close is never answered"
            );
            // What `close` promises on return.
            assert!(v.open_existing("a", K).is_ok(), "round {round}");
        }
        Ok(())
    }
    #[test]
    fn pinned30() -> R<()> {
        use std::os::unix::fs::MetadataExt;
        let (_t, v) = fixture()?;
        let mut c = v.create_new("a", K)?;
        c.put_many(B)?;
        c.flush()?;
        let pin = c.live.as_ref().unwrap().cut()?;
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
    #[test]
    fn p10_malformed_ranked_tail() -> R<()> {
        let (t, v) = fixture()?;
        let mut c = v.compartment_with_persistence("a", K, Some(false))?;
        rows(&mut c, 1, 1)?;
        let mut body = ranked::MAGIC.to_vec();
        body.extend_from_slice(b"[{bad json");
        let b = frame_mode(false, &c.key, &c.state, 0, 1, &body)?;
        c.file.write_all_at(&b, c.state.end)?;
        c.file.sync_data()?;
        drop(c);
        unchanged(&t.0, || v.recover_compartment("a", K, TailPolicy::Inspect));
        Ok(())
    }
    #[test]
    fn p10_degraded_tail_matrix() -> R<()> {
        for whole in [0, 1] {
            for part in [0, 13, HEADER] {
                let (t, v) = fixture()?;
                let mut c = v.compartment_with_persistence("a", K, Some(false))?;
                rows(&mut c, 1, 2)?;
                let a = t.0.join("a.anchor");
                let mut prior = fs::read(&a)?;
                // Generation 4 in slot zero remains. Corrupt only its predecessor.
                prior[STRIDE as usize] ^= 1;
                rows(&mut c, 3, 2 + whole)?;
                let end = c.state.end;
                rows(&mut c, 3 + whole, 3 + whole)?;
                drop(c);
                fs::write(&a, prior)?;
                OpenOptions::new()
                    .write(true)
                    .open(t.0.join("a.wal"))?
                    .set_len(end + part as u64)?;
                let inspect = || v.recover_compartment("a", K, TailPolicy::Inspect);
                let x = inspect()?;
                assert!(x.degraded);
                assert_eq!((x.witnessed, x.complete, x.partial_bytes), (2, 2 + whole, part as u64));
                let fix = |p| v.recover_compartment("a", K, p);
                if whole == 0 && part == 0 {
                    fix(TailPolicy::RepairSlot(x))?;
                } else {
                    unchanged(&t.0, || fix(TailPolicy::RepairSlot(x)));
                    if part > 0 {
                        unchanged(&t.0, || fix(TailPolicy::TrimShort(x)));
                        unchanged(&t.0, || fix(TailPolicy::TrimIncomplete(x)));
                        unchanged(&t.0, || fix(TailPolicy::AdoptComplete(x)));
                        continue;
                    }
                    fix(TailPolicy::AdoptComplete(x))?;
                }
                all_there(&v.open_existing("a", K)?, 2 + whole)?;
            }
        }
        Ok(())
    }
    fn rows(c: &mut Compartment, from: u64, to: u64) -> R<()> {
        for n in from..=to {
            c.put_many(format!("lab/doc/k{n}\t1\tvalue{n}\n").as_bytes())?;
        }
        Ok(())
    }
    fn all_there(c: &Compartment, n: u64) -> R<()> {
        assert_eq!(c.state.seq, n);
        for i in 1..=n {
            assert_eq!(c.search(&format!("value{i}"), 1)?, [format!("lab/doc/k{i}")]);
        }
        Ok(())
    }
    fn unchanged<T>(root: &Path, f: impl FnOnce() -> R<T>) -> Option<WalFault> {
        let before = snap(root);
        let e = f().err().expect("refused");
        assert_eq!(snap(root), before, "{e}");
        WalFault::of(&e)
    }
    /// A group left past the anchor, made by putting an older anchor back, on both sides of a checkpoint
    /// boundary: strict open refuses, and only a repair that names the current report changes anything.
    #[test]
    fn recover_adopt30() -> R<()> {
        for base in [0u64, 2, 26, 30, 31, 32, 60] {
            for extra in [1, 4, MAX_GROUP as u64, MAX_GROUP as u64 + 1] {
                let (t, v) = fixture()?;
                let mut c = v.create_new("a", K)?;
                rows(&mut c, 1, base)?;
                let old = fs::read(t.0.join("a.anchor"))?;
                rows(&mut c, base + 1, base + extra)?;
                drop(c);
                fs::write(t.0.join("a.anchor"), &old)?;
                assert_eq!(
                    unchanged(&t.0, || v.open_existing("a", K)),
                    Some(WalFault::CommitUnknown)
                );
                if extra > MAX_GROUP as u64 {
                    let e = unchanged(&t.0, || v.recover_compartment("a", K, TailPolicy::Inspect));
                    assert_eq!(e, Some(WalFault::CommitUnknown));
                    continue;
                }
                let before = snap(&t.0);
                let seen = v.recover_compartment("a", K, TailPolicy::Inspect)?;
                assert_eq!(
                    (seen.witnessed, seen.complete, seen.partial_bytes),
                    (base, base + extra, 0)
                );
                assert_eq!(snap(&t.0), before);
                let mut stale = seen;
                stale.complete -= 1;
                for policy in [
                    TailPolicy::AdoptComplete(stale),
                    TailPolicy::TrimIncomplete(seen),
                    TailPolicy::RepairSlot(seen),
                ] {
                    unchanged(&t.0, || v.recover_compartment("a", K, policy));
                }
                v.recover_compartment("a", K, TailPolicy::AdoptComplete(seen))?;
                let mut c = v.open_existing("a", K)?;
                assert_eq!(c.degraded_slots, 0, "{base} {extra}");
                all_there(&c, base + extra)?;
                // On through two more checkpoints, reopening on the way.
                let mut n = base + extra;
                while n < base + extra + 70 {
                    rows(&mut c, n + 1, n + 7)?;
                    n += 7;
                    drop(c);
                    c = v.open_existing("a", K)?;
                    all_there(&c, n)?;
                }
            }
        }
        Ok(())
    }
    /// A repair stopped at each of its writes leaves a compartment that can be inspected and repaired again.
    #[test]
    fn recover_interrupted30() -> R<()> {
        for at in ["adopt_sync", "anchor_write", "anchor_sync", "torn_anchor"] {
            let (t, v) = fixture()?;
            let mut c = v.create_new("a", K)?;
            rows(&mut c, 1, 30)?;
            let old = fs::read(t.0.join("a.anchor"))?;
            rows(&mut c, 31, 34)?;
            drop(c);
            fs::write(t.0.join("a.anchor"), &old)?;
            let seen = v.recover_compartment("a", K, TailPolicy::Inspect)?;
            INJECT.set(at);
            let failed = v.recover_compartment("a", K, TailPolicy::AdoptComplete(seen));
            INJECT.set("");
            assert!(failed.is_err(), "{at}");
            let again = v.recover_compartment("a", K, TailPolicy::Inspect)?;
            assert_eq!(again.complete, 34, "{at}");
            if again.witnessed < again.complete {
                v.recover_compartment("a", K, TailPolicy::AdoptComplete(again))?;
            } else if again.degraded {
                v.recover_compartment("a", K, TailPolicy::RepairSlot(again))?;
            }
            all_there(&v.open_existing("a", K)?, 34)?;
        }
        Ok(())
    }
    #[test]
    fn recover_trim30() -> R<()> {
        for base in [2u64, 31, 32] {
            let (t, v) = fixture()?;
            // Without the persistent floor: a clean drop would save it past the frame cut below, which a
            // stopped process does not do.
            let mut c = v.compartment_with_persistence("a", K, Some(false))?;
            rows(&mut c, 1, base)?;
            let old = fs::read(t.0.join("a.anchor"))?;
            let end = c.state.end;
            let earlier = fs::read(t.0.join("a.wal"))?;
            rows(&mut c, base + 1, base + 1)?;
            drop(c);
            fs::write(t.0.join("a.anchor"), &old)?;
            let wal = t.0.join("a.wal");
            // The checkpoint slots as they were: a stopped write has not yet staged the next one.
            let mut whole = fs::read(&wal)?;
            whole[..BASE as usize].copy_from_slice(&earlier[..BASE as usize]);
            // A frame header that is itself cut short is left alone.
            fs::write(&wal, &whole[..end as usize + HEADER - 1])?;
            let seen = v.recover_compartment("a", K, TailPolicy::Inspect)?;
            unchanged(&t.0, || v.recover_compartment("a", K, TailPolicy::TrimIncomplete(seen)));
            fs::write(&wal, &whole[..whole.len() - 1])?;
            let fault = unchanged(&t.0, || v.open_existing("a", K));
            assert!(matches!(fault, Some(WalFault::CorruptWalTail { .. })));
            let seen = v.recover_compartment("a", K, TailPolicy::Inspect)?;
            assert_eq!(
                (seen.complete, seen.partial_bytes),
                (base, whole.len() as u64 - 1 - end)
            );
            unchanged(&t.0, || v.recover_compartment("a", K, TailPolicy::AdoptComplete(seen)));
            // The same length with one byte changed is not what was inspected.
            let mut changed = fs::read(&wal)?;
            *changed.last_mut().unwrap() ^= 1;
            fs::write(&wal, &changed)?;
            unchanged(&t.0, || v.recover_compartment("a", K, TailPolicy::TrimIncomplete(seen)));
            let seen = v.recover_compartment("a", K, TailPolicy::Inspect)?;
            v.recover_compartment("a", K, TailPolicy::TrimIncomplete(seen))?;
            all_there(&v.open_existing("a", K)?, base)?;
        }
        Ok(())
    }
    /// A fragment shorter than a frame header, alone or behind whole frames past the anchor.
    #[test]
    fn recover_trim_short30() -> R<()> {
        for (base, whole) in [(2u64, 0u64), (2, 3), (31, 0), (31, 1), (32, MAX_GROUP as u64 - 1)] {
            let (t, v) = fixture()?;
            let mut c = v.compartment_with_persistence("a", K, Some(false))?;
            rows(&mut c, 1, base)?;
            let old = fs::read(t.0.join("a.anchor"))?;
            rows(&mut c, base + 1, base + whole)?;
            let end = c.state.end as usize;
            let wal = t.0.join("a.wal");
            let earlier = fs::read(&wal)?;
            rows(&mut c, base + whole + 1, base + whole + 1)?;
            drop(c);
            let all = fs::read(&wal)?;
            let torn = |n: usize| [&earlier[..end], &all[end..end + n]].concat();
            fs::write(t.0.join("a.anchor"), &old)?;
            for n in 1..HEADER {
                fs::write(t.0.join("a.anchor"), &old)?;
                fs::write(&wal, torn(n))?;
                let seen = v.recover_compartment("a", K, TailPolicy::Inspect)?;
                assert_eq!(
                    (seen.complete, seen.partial_bytes),
                    (base + whole, n as u64),
                    "{base} {whole}"
                );
                unchanged(&t.0, || v.recover_compartment("a", K, TailPolicy::TrimIncomplete(seen)));
                unchanged(&t.0, || v.recover_compartment("a", K, TailPolicy::AdoptComplete(seen)));
                // The same length with one byte changed is not what was inspected.
                let mut changed = torn(n);
                *changed.last_mut().unwrap() ^= 1;
                fs::write(&wal, &changed)?;
                unchanged(&t.0, || v.recover_compartment("a", K, TailPolicy::TrimShort(seen)));
                fs::write(&wal, torn(n))?;
                v.recover_compartment("a", K, TailPolicy::TrimShort(seen))?;
                assert_eq!(fs::metadata(&wal)?.len(), end as u64);
                all_there(&repair(&v)?, base + whole)?;
            }
            // A fragment that holds a whole header is not for this repair.
            fs::write(t.0.join("a.anchor"), &old)?;
            fs::write(&wal, torn(HEADER))?;
            let seen = v.recover_compartment("a", K, TailPolicy::Inspect)?;
            unchanged(&t.0, || v.recover_compartment("a", K, TailPolicy::TrimShort(seen)));
        }
        Ok(())
    }
    /// Applies whatever the current report calls for until strict open succeeds.
    fn repair(v: &Vault) -> R<Compartment> {
        for _ in 0..3 {
            if let Ok(c) = v.open_existing("a", K) {
                return Ok(c);
            }
            let seen = v.recover_compartment("a", K, TailPolicy::Inspect)?;
            let policy = if seen.partial_bytes >= HEADER as u64 {
                TailPolicy::TrimIncomplete(seen)
            } else if seen.partial_bytes > 0 {
                TailPolicy::TrimShort(seen)
            } else if seen.complete > seen.witnessed {
                TailPolicy::AdoptComplete(seen)
            } else {
                TailPolicy::RepairSlot(seen)
            };
            v.recover_compartment("a", K, policy)?;
        }
        v.open_existing("a", K)
    }
    /// SIGKILL at each write and sync of each repair. Every acknowledged batch is there after repairing again.
    #[test]
    fn recover_sigkill30() -> R<()> {
        use std::os::unix::process::ExitStatusExt;
        if let Some(d) = std::env::var_os("DOST30_CHILD") {
            let v = Vault::open(Path::new(&d))?;
            INJECT.set(Box::leak(std::env::var("AT30").unwrap().into_boxed_str()));
            repair(&v)?;
            panic!("missed hook")
        }
        let adopt: &[&str] = &[
            "adopt_checkpoint",
            "adopt_sync",
            "torn_anchor",
            "anchor_write",
            "anchor_sync",
        ];
        let trim: &[&str] = &["trim_cut", "trim_sync"];
        let slot: &[&str] = &["repair_sync", "torn_anchor", "anchor_write", "anchor_sync"];
        let mixed: &[&str] = &[
            "trim_cut",
            "trim_sync",
            "adopt_checkpoint",
            "adopt_sync",
            "anchor_write",
        ];
        for (kind, points) in [("adopt", adopt), ("trim", trim), ("slot", slot), ("mixed", mixed)] {
            for at in points {
                let (t, v) = fixture()?;
                let mut c = v.compartment_with_persistence("a", K, Some(false))?;
                rows(&mut c, 1, 30)?;
                let old = fs::read(t.0.join("a.anchor"))?;
                let earlier = fs::read(t.0.join("a.wal"))?;
                let end = c.state.end as usize;
                let acknowledged = match kind {
                    "adopt" => 34,
                    "trim" => 30,
                    "mixed" => 33,
                    _ => 31,
                };
                rows(&mut c, 31, if kind == "trim" { 31 } else { acknowledged })?;
                // Where the last whole frame of a mixed tail ends, before one more is written and cut.
                let (mixed_end, mixed_earlier) = (c.state.end as usize, fs::read(t.0.join("a.wal"))?);
                if kind == "mixed" {
                    rows(&mut c, acknowledged + 1, acknowledged + 1)?;
                }
                let generation = c.anchor.gen;
                drop(c);
                let wal = t.0.join("a.wal");
                let anchor = t.0.join("a.anchor");
                match kind {
                    "adopt" => fs::write(&anchor, &old)?,
                    "trim" => {
                        fs::write(&anchor, &old)?;
                        let whole = fs::read(&wal)?;
                        let mut torn = earlier.clone();
                        torn.extend_from_slice(&whole[end..whole.len() - 1]);
                        fs::write(&wal, torn)?;
                    }
                    "mixed" => {
                        fs::write(&anchor, &old)?;
                        let whole = fs::read(&wal)?;
                        let mut torn = mixed_earlier.clone();
                        torn.extend_from_slice(&whole[mixed_end..whole.len() - 1]);
                        fs::write(&wal, torn)?;
                    }
                    // The older slot is damaged, so the survivor already names the end of the WAL.
                    _ => {
                        let mut bytes = fs::read(&anchor)?;
                        bytes[((generation + 1) % 2 * STRIDE) as usize + 40] ^= 1;
                        fs::write(&anchor, bytes)?;
                    }
                }
                drop(v);
                let s = std::process::Command::new(std::env::current_exe()?)
                    .args(["--exact", std::thread::current().name().unwrap()])
                    .env("DOST30_CHILD", &t.0)
                    .env("AT30", at)
                    .status()?;
                assert_eq!(s.signal(), Some(9), "{kind} {at}");
                let v = Vault::open(&t.0)?;
                let mut c = repair(&v)?;
                let n = if kind == "trim" { 30 } else { acknowledged };
                all_there(&c, n)?;
                rows(&mut c, n + 1, n + 40)?;
                drop(c);
                all_there(&v.open_existing("a", K)?, n + 40)?;
                println!("REPAIR30,{kind},{at},{n}");
            }
        }
        Ok(())
    }
    /// SIGKILL at each step of a creation: the next `compartment` or `create_new` completes it, and
    /// `open_existing` changes nothing.
    #[test]
    fn create_sigkill30() -> R<()> {
        use std::os::unix::process::ExitStatusExt;
        if let Some(d) = std::env::var_os("DOST30_CHILD") {
            INJECT.set(Box::leak(std::env::var("AT30").unwrap().into_boxed_str()));
            Vault::open(Path::new(&d))?.create_new("a", K)?;
            panic!("missed hook")
        }
        for at in [
            "create_anchor",
            "create_wal",
            "create_state",
            "create_header",
            "create_sized",
            "anchor_write",
            "anchor_sync",
            "create_one_slot",
            "create_slots",
            "create_renamed",
        ] {
            for explicit in [false, true] {
                let (t, v) = fixture()?;
                let s = std::process::Command::new(std::env::current_exe()?)
                    .args(["--exact", std::thread::current().name().unwrap()])
                    .env("DOST30_CHILD", &t.0)
                    .env("AT30", at)
                    .status()?;
                assert_eq!(s.signal(), Some(9), "{at}");
                let done = at == "create_renamed";
                if !done {
                    unchanged(&t.0, || v.open_existing("a", K));
                }
                let mut c = match (done, explicit) {
                    (false, true) => v.create_new("a", K)?,
                    _ => v.compartment("a", K)?,
                };
                rows(&mut c, 1, 3)?;
                drop(c);
                all_there(&v.open_existing("a", K)?, 3)?;
            }
        }
        Ok(())
    }
    /// A group stopped inside a later frame leaves whole frames and then an unfinished one past the anchor:
    /// trim, then adopt, on both sides of a checkpoint boundary.
    #[test]
    fn recover_interrupted_group30() -> R<()> {
        for base in [2u64, 29, 30, 31] {
            for whole in [1u64, 2, MAX_GROUP as u64 - 1] {
                let (t, v) = fixture()?;
                let mut c = v.compartment_with_persistence("a", K, Some(false))?;
                rows(&mut c, 1, base)?;
                let old = fs::read(t.0.join("a.anchor"))?;
                rows(&mut c, base + 1, base + whole)?;
                let end = c.state.end as usize;
                let earlier = fs::read(t.0.join("a.wal"))?;
                rows(&mut c, base + whole + 1, base + whole + 1)?;
                drop(c);
                // The stopped write: the new frame cut short, and no checkpoint staged for it.
                let wal = t.0.join("a.wal");
                let all = fs::read(&wal)?;
                let mut torn = earlier.clone();
                torn.extend_from_slice(&all[end..all.len() - 1]);
                fs::write(&wal, torn)?;
                fs::write(t.0.join("a.anchor"), &old)?;
                let seen = v.recover_compartment("a", K, TailPolicy::Inspect)?;
                assert_eq!((seen.witnessed, seen.complete), (base, base + whole), "{base} {whole}");
                assert!(seen.partial_bytes >= HEADER as u64);
                unchanged(&t.0, || v.recover_compartment("a", K, TailPolicy::AdoptComplete(seen)));
                v.recover_compartment("a", K, TailPolicy::TrimIncomplete(seen))?;
                let fault = unchanged(&t.0, || v.open_existing("a", K));
                assert_eq!(fault, Some(WalFault::CommitUnknown));
                let seen = v.recover_compartment("a", K, TailPolicy::Inspect)?;
                assert_eq!((seen.complete, seen.partial_bytes), (base + whole, 0));
                v.recover_compartment("a", K, TailPolicy::AdoptComplete(seen))?;
                let mut c = v.open_existing("a", K)?;
                all_there(&c, base + whole)?;
                rows(&mut c, base + whole + 1, base + whole + 40)?;
                drop(c);
                all_there(&v.open_existing("a", K)?, base + whole + 40)?;
            }
        }
        Ok(())
    }
    /// Two creators, the second finishing between the first one's look and its lock: one succeeds, and the
    /// loser leaves nothing behind.
    #[test]
    fn create_race30() -> R<()> {
        let (t, v) = fixture()?;
        let (reached, at_pause) = sync_channel(1);
        let (go, resume) = sync_channel(1);
        std::thread::scope(|s| {
            let first = s.spawn(|| {
                PAUSE.set(Some((reached, resume)));
                v.create_new("a", K).map(drop)
            });
            at_pause.recv().unwrap();
            let mut c = v.create_new("a", K)?;
            go.send(()).unwrap();
            let lost = first.join().unwrap().unwrap_err();
            assert_eq!(lost.kind(), io::ErrorKind::AlreadyExists);
            assert!(!t.0.join("a.anchor.new").exists());
            rows(&mut c, 1, 2)?;
            drop(c);
            all_there(&v.open_existing("a", K)?, 2)
        })
    }
    /// A WAL that holds a batch is never discarded, whatever is left beside it.
    #[test]
    fn create_never_discards30() -> R<()> {
        let (t, v) = fixture()?;
        let mut c = v.create_new("a", K)?;
        rows(&mut c, 1, 1)?;
        drop(c);
        fs::rename(t.0.join("a.anchor"), t.0.join("a.anchor.new"))?;
        assert_eq!(unchanged(&t.0, || v.compartment("a", K)), Some(WalFault::MissingAnchor));
        unchanged(&t.0, || v.create_new("a", K));
        Ok(())
    }
    /// An authenticated document frame that does not parse, as another build might leave it, is not adopted.
    #[test]
    fn recover_unreadable_documents30() -> R<()> {
        let (t, v) = fixture()?;
        let mut c = v.create_new("a", K)?;
        rows(&mut c, 1, 2)?;
        let body = [ranked::MAGIC, b"[{\"order\":1}]\n"].concat();
        let g = c.state.seq;
        let frame = frame_mode(false, &c.key, &c.state, 0, ((g / W as u64) << 32) | g, &body)?;
        c.file.write_all_at(&frame, c.state.end)?;
        drop(c);
        let fault = unchanged(&t.0, || v.recover_compartment("a", K, TailPolicy::Inspect));
        assert!(matches!(fault, Some(WalFault::CorruptWalTail { .. })), "{fault:?}");
        Ok(())
    }
    /// Document frames past the anchor that do parse are adopted, and only on the report that saw them.
    #[test]
    fn recover_adopt_documents30() -> R<()> {
        let (t, v) = fixture()?;
        let mut c = v.create_new("a", K)?;
        let put = |c: &mut Compartment, n: u64| {
            c.d0(&format!(
                r#"{{"op":"put","rows":[{{"id":"lab/doc/k{n}","order":1,"text":"value{n}"}}]}}"#
            ))
        };
        put(&mut c, 1)?;
        let old = fs::read(t.0.join("a.anchor"))?;
        put(&mut c, 2)?;
        drop(c);
        fs::write(t.0.join("a.anchor"), &old)?;
        let seen = v.recover_compartment("a", K, TailPolicy::Inspect)?;
        assert_eq!((seen.witnessed, seen.complete), (1, 2));
        let mut stale = seen;
        stale.head[0] ^= 1;
        unchanged(&t.0, || v.recover_compartment("a", K, TailPolicy::AdoptComplete(stale)));
        v.recover_compartment("a", K, TailPolicy::AdoptComplete(seen))?;
        all_there(&v.open_existing("a", K)?, 2)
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
            let _pin = c.live.as_ref().unwrap().cut()?;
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
                // Shown when the test fails: a failed call returns an error that does not say where it came from.
                let step = |name: &str| println!("STEP30,{at},{g},{name}");
                step("create");
                let (t, v) = fixture()?;
                let mut c = v.create_new("a", K)?;
                for _ in 0..2 {
                    c.put_many(B)?;
                    c.flush()?;
                }
                drop(c);
                step("child");
                let s = std::process::Command::new(std::env::current_exe()?)
                    .args(["--exact", std::thread::current().name().unwrap()])
                    .env("DOST30_CHILD", &t.0)
                    .env("AT30", at)
                    .env("G30", g.to_string())
                    .status()?;
                assert_eq!(s.signal(), Some(9));
                let before = snap(&t.0);
                step("reopen");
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
                    "wal_write" | "group_written" | "wal_sync" => {
                        let e = result.err().unwrap().to_string();
                        assert_eq!(e, "CommitUnknown");
                        assert_eq!(snap(&t.0), before);
                        e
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
